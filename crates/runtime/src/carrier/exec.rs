//! Induction + exec carriers (ADR-0035): out-of-process booths in two shapes
//! that do NOT share a protocol — the fcgi/cgi split, named precisely.
//!
//! **induction (resident, framed)**: the child lives as long as the residency
//! and speaks the line protocol — request
//! frames in, result frames out, ctx round trips inline (host frames the
//! parent answers). The author's code runs a loop: its own, or the
//! nushell fifo adapter (the "fcgi-adapts-cgi" move — see `CarrierShape`).
//! Frame line:
//!   parent → child: {"id":N,"kind":"call|iterate_start|iterate_next|iterate_dispose","event":"...","op":"start|next|dispose","args":...,"stream_id":"..."}
//!   child → parent: {"host":{"type":"invoke|iterate.start|iterate.next|iterate.dispose|store|schema",…}} — TYPED frames (ADR-0037 §2): the discriminator fails at decode, never as a silent unknown-op string lookup. Arms are the ctx method paths (ADR-0043): a wrong type is a decode error, never a table miss.
//!   → parent answers {"host_reply":{"ok":...}}
//!   child → parent: {"result":...} (terminates one request; success only — failures ride the outer Result, ADR-0012)
//!
//! Frame ENCODING is declared per booth (ADR-0037 §2, user ruling
//! 2026-09-30 — dual-protocol, replacing the single-encoding plan):
//! JSON-lines (stdlib-reachable — nu rides it) or acc (one unframed acc
//! variant value per frame; see induction ADR-0004).
//! The carrier speaks the declared codec on both directions and the
//! host frame vocabulary is typed under BOTH (orthogonal axes). The
//! child learns the encoding through the `INDUCTION_ENCODING` env var
//! ("json" | "acc"; absent = json) — an env, not an appended argv:
//! the fifo shape passes exactly [req rep] and a runtime-generated
//! argument would break the author's `def main` arity.
//! Several calls may be in flight on one child: every request carries an id,
//! results come back by that id, and a ctx frame names the request it serves
//! (`host.call`) so the answer comes from the right call's bridge. The reader
//! is a thread for exactly that reason. A booth that cannot be re-entered says
//! so in its declaration and the realm never hands it two calls at once. The source string IS the argv (whitespace-split — the
//! spawn spec; remote content-addressed binaries are a recorded
//! residual). The node's class is what contains the process, not the spawn:
//! the child's capability surface = the channels + jail).
//!
//! The dispatch contract (user ruling 2026-09-29): the event frame
//! enters the child's SINGLE entry point (induction: the loop reads frames and
//! calls the author's dispatch — `main` for nushell, a match in the loop
//! body for Rust fixtures; embedded carriers hand the name to a native
//! registry: python/steel collect `on` declarations, wasm address
//! exports). No language needs eval; languages without a runtime name
//! lookup dispatch by hand (literal match arms).
//!
//! **exec (bare one-shot)**: no protocol. Spawn per call — one JSON
//! document written to stdin (closed = the script's cue), stdout read
//! whole as the result; the script implements nothing (the php-fpm
//! lineage refined from the user's fcgi-vs-cgi analysis: stateless by
//! DEFINITION — iterate is a named error, no ctx channel exists, nothing
//! to sweep).
//!
//! ADR-0035's "B is A-without-a-loop" phrasing is superseded by this
//! file's shape: B is NOT a degraded protocol — it has no protocol.

use super::executor::{Executor, StreamOp};
use super::HostBridge;
use anyhow::{anyhow, Result};
use induction_protocol::{
    Arm, CallFrame, Encoding, FrameBytes, FrameKind, IterateKind, Reply, ResultFrame,
};
use serde_json::Value;
use std::collections::HashMap;
use std::ffi::CString;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};

// ----------------------------------------------------------- frames --

// The frame vocabulary is NOT defined here (ADR-0001 §Consequences): a
// request is `induction_protocol::CallFrame`, the child's ctx calls are
// `HostFrame`/`Arm`, this side's answers are `Reply`, and the child's answer
// is `ResultFrame`. One vocabulary home for every host of the protocol —
// which is the whole point of the extraction (three spellings produced drift
// no single side could see). The carrier's own job is the CHANNEL: spawn,
// codec, the correlation counter, and routing an arm onto the bridge's
// named-function table (the arm names ARE the bridge keys — the dotted ctx
// method paths, ADR-0043).

// ---------------------------------------------------------- induction --

/// One resident induction executor: the framed child, in one of two shapes.
/// Where a connected booth lives, so the lease's expiry has somewhere to go
/// back to (ADR-0004 C2). A spawn-shaped carrier has no dial: its life is the
/// child's, and a dead child is dead.
struct Dial {
    path: PathBuf,
    lease: Option<std::time::Duration>,
    deadline: Option<std::time::Duration>,
}

pub struct InductionExecutor {
    /// The resident child and everything shared with the reader thread.
    shared: Arc<Shared>,
    /// Set on `Endpoint::Connect`: how to dial this booth again after a lease
    /// expired. `None` on every carrier that owns its process.
    dial: Option<Dial>,
    /// How long one call may wait for its answer on a connected booth (see
    /// `Endpoint::Connect`). `None` on every carrier that owns its process: a
    /// child this host started is not a peer that can stay silent.
    deadline: Option<std::time::Duration>,
    /// This call's stop handle (ADR-0047 stage two), armed by the dispatch seam.
    /// Per-call state on a per-SLOT object: the serial path arms and then runs with
    /// nothing in between, so it cannot be another call's handle.
    control: Option<crate::carrier::CallControl>,
    /// Owner-side handles: the process (kill/reap), the fifo executor dir, the
    /// reader thread. Nothing a call needs — a call only touches `shared`.
    child: Option<Child>,
    dir: Option<PathBuf>,
    reader: Option<std::thread::JoinHandle<()>>,
}

/// One frame on its way out, with everything the call carries that is not the carrier's own
/// state: which frame, which stream, whose bridge answers ctx frames, the caller's stop handle,
/// and how long the caller will wait.
struct Ask<'a> {
    kind: FrameKind,
    event: &'a str,
    args: Value,
    stream_id: Option<String>,
    host: Option<&'a HostBridge>,
    control: Option<&'a crate::carrier::CallControl>,
    deadline: Option<std::time::Duration>,
}

/// What a call shares with the reader thread: the write side of the channel, the
/// correlation counter, the frames waiting for answers, and the bridges that
/// answer ctx frames.
///
/// The reader is a THREAD, not the call's own loop, because one process may serve
/// several calls at once (a concurrent guest: induction pairs replies by request
/// id and runs each handler on its own thread). A reader owned by the call would
/// make the process serial no matter what the guest could do.
struct Shared {
    /// Write side: stdin for the pipe shape, the two fifos for the nu adapter.
    /// Held for one frame's write, never across a call.
    out: Mutex<Out>,
    encoding: Encoding,
    next_id: std::sync::atomic::AtomicU64,
    /// Requests waiting for their result, by request id.
    pending: Mutex<HashMap<u64, mpsc::Sender<Result<Value>>>>,
    /// The enclosing call's bridge, by request id — a concurrent guest's ctx
    /// frame carries `host.call` (the request it serves), so the answer comes
    /// from the right call's host functions.
    bridges: Mutex<HashMap<u64, HostBridge>>,
    /// The bridge armed by `set_host`: the SERIAL answer, and the fallback for a
    /// guest that does not label its ctx frames (pre-`host.call` wire form).
    armed: Mutex<HostBridge>,
    /// Why the channel died. Set once; every waiter present and future reads it
    /// instead of parking forever on a child that will never answer.
    dead: Mutex<Option<String>>,
    /// When this connection was last used: a connected booth is held by a LEASE
    /// (ADR-0004 C2), and the lease is renewed by work, not by owning a
    /// descriptor. A spawn-shaped carrier never reads these three fields.
    last_use: Mutex<std::time::Instant>,
    /// Calls (and stream pulls) in flight. A lease does not expire under one:
    /// the peer is working, just not answering yet.
    in_flight: std::sync::atomic::AtomicUsize,
    /// The socket this channel rides, when it rides one: a connected booth's
    /// deadline has to be able to shut it (a pipe belongs to a child this host
    /// can kill, so it never needs this).
    stream: std::sync::OnceLock<std::os::unix::net::UnixStream>,
    /// The lease ran out and the connection was released. Distinct from `dead`:
    /// a dead channel is a fault, an expired lease is the design — the next call
    /// dials again.
    expired: std::sync::atomic::AtomicBool,
    /// This object's own weak handle, set once at assembly. A call's stop hook has
    /// to outlive the call's `&self` (the control holds it), and the hook's job —
    /// writing one frame — is `&self` work; the weak is what makes that possible
    /// without inventing a second write path.
    me: std::sync::OnceLock<std::sync::Weak<Shared>>,
}

/// The write side of the channel. The request channel and the reply channel are
/// the same fd on the pipe shape (frames are self-describing) and two fifos on
/// the nu adapter — two readers on one fifo race, measured (ADR-0035 §8).
/// Where a booth's frames travel (ADR-0004 C1): the transport, named.
///
/// One implementation today — this host starts the guest and its EOF ends it. The enum exists
/// so that fact is stated at the seam rather than implied by the code path: a `Connect` variant
/// (a socket to a booth this host did not start, held by a lease) joins here, and nothing above
/// it changes.
pub enum Endpoint<'a> {
    /// This host starts the child; the descriptor's EOF is its end (today's rule).
    Spawn(&'a [String]),
    /// A booth someone else started, reached over a unix socket. This host owns no process
    /// here: there is no `Child` to kill and EOF is the peer going away, so the lifetime is
    /// the lease's (ADR-0004 C2) — not the descriptor's.
    ///
    /// `lease` is that lifetime. Idle for longer than it, with nothing in flight, and this
    /// side releases the connection so the booth can reap what it kept for it; the next call
    /// dials again. `None` keeps the connection until the carrier is dropped.
    Connect {
        path: &'a Path,
        lease: Option<std::time::Duration>,
        /// How long one call may wait for its answer. `None` waits as long as the caller does:
        /// a turn can think for minutes, and silence during a call is not a fault. Set, a call
        /// that outstays it is treated as the peer being gone — the connection is marked
        /// expired, so the next call dials again instead of writing into a pair that is out of
        /// step.
        deadline: Option<std::time::Duration>,
    },
}

enum Out {
    Pipes(ChildStdin),
    /// A connected booth's write side (ADR-0004 C2): a socket, not a child's stdin.
    Stream(Box<dyn std::io::Write + Send>),
    Fifo {
        req: PathBuf,
        rep: PathBuf,
    },
    /// Torn down: the writer is gone, so every further frame is that error
    /// rather than a guess at a half-closed channel.
    Closed,
}

impl Shared {
    fn dead_reason(&self) -> Option<String> {
        self.dead
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Work happened: the lease starts over.
    fn renew(&self) {
        *self
            .last_use
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = std::time::Instant::now();
    }

    /// A call is in flight: the lease may not expire under it.
    fn enter(&self) {
        self.in_flight
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.renew();
    }

    fn leave(&self) {
        self.in_flight
            .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        self.renew();
    }

    /// The lease ran out: release the connection and say so once, so the next
    /// call can tell "the peer went quiet" from "this channel is broken".
    fn expire(&self, lease: std::time::Duration) {
        if self
            .expired
            .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            return;
        }
        self.fail(format!(
            "induction carrier: the lease expired (idle {}ms)",
            lease.as_millis()
        ));
    }

    /// Close the transport from another thread. Used when this side has DECIDED the
    /// conversation is over (a lease expired, a call outstayed its deadline) — not as a
    /// liveness probe, and never as the way a normal call ends.
    fn shut(&self) {
        if let Some(stream) = self.stream.get() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    }

    fn lease_expired(&self) -> bool {
        self.expired.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The channel is unusable: one reason for every waiter, and no new call
    /// starts against a corpse (the caller's own error, not a hang).
    fn fail(&self, why: String) {
        let mut dead = self
            .dead
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if dead.is_some() {
            return;
        }
        *dead = Some(why.clone());
        drop(dead);
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (_, tx) in pending.drain() {
            let _ = tx.send(Err(anyhow!("{why}")));
        }
    }

    /// One frame onto the channel (JSON line or self-delimiting acc value;
    /// the fifo shape is JSON by construction — the nu adapter asserts it).
    fn write_frame(&self, frame: &Value, host_reply: bool) -> Result<()> {
        if let Some(why) = self.dead_reason() {
            return Err(anyhow!("{why}"));
        }
        let mut out = self
            .out
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match &mut *out {
            Out::Pipes(stdin) => encode_into(stdin, self.encoding, frame),
            Out::Stream(w) => encode_into(&mut **w, self.encoding, frame),
            Out::Closed => Err(anyhow!("induction carrier: executor channel closed")),
            Out::Fifo { req, rep } => {
                let path = if host_reply { rep } else { req };
                let writing = if host_reply { "host_reply" } else { "request" };
                fifo_write(path, &frame.to_string()).map_err(|e| {
                    anyhow!(
                        "induction/nu adapter: write {writing} {}: {e}",
                        path.display()
                    )
                })
            }
        }
    }

    /// One request frame out, one result in — the correlation is the frame's
    /// id, so several of these run at once on one child.
    fn exchange(&self, ask: Ask<'_>) -> Result<Value> {
        let Ask {
            kind,
            event,
            args,
            stream_id,
            host,
            control,
            deadline,
        } = ask;
        // The carrier owns the frame's identity (its own counter); the typed
        // SHAPE comes from the protocol crate — including the `op` tag the
        // iterate kinds write beside `kind`, which is that type's business.
        // A frame's kind and its stream id are one decision, not two: an
        // iterate kind without an id would silently ride out as a `call`, and
        // a `call` with an id as a stream frame. Both are this carrier's own
        // bug, so they return rather than reach the child.
        let frame_id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let frame = match (IterateKind::try_from(kind), stream_id) {
            (Ok(kind), Some(stream)) => CallFrame::iterate(frame_id, kind, event, args, stream),
            (Err(_), None) => CallFrame::call(frame_id, event, args),
            (Ok(_), None) | (Err(_), Some(_)) => {
                return Err(anyhow!(
                    "induction carrier: frame kind `{}` and its stream id disagree",
                    kind.as_str()
                ));
            }
        };
        // STAGE TWO (ADR-0047): the call's stop handle addresses the frame that is
        // about to go out. Two things follow from arming it here — the guest is told
        // (its token, in-band out-of-band), and this wait stops waiting, which is the
        // half that cannot depend on the guest cooperating.
        if let Some(control) = control {
            if let Some(shared) = self.self_weak() {
                control.arm(std::sync::Arc::new(move || {
                    shared
                        .write_frame(
                            &induction_protocol::InterruptFrame::new(frame_id).to_value(),
                            false,
                        )
                        .is_ok()
                }));
            }
        }
        let (tx, rx) = mpsc::channel();
        self.enter();
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(frame_id, tx);
        if let Some(host) = host {
            self.bridges
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(frame_id, host.clone());
        }
        let written = self
            .write_frame(&frame.to_value(), false)
            .map(|()| Self::await_answer(&rx, frame_id, control, self, deadline));
        // The entries leave whether the frame went out, the child answered, or
        // the send failed: nothing accumulates on a channel that is done.
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&frame_id);
        self.bridges
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&frame_id);
        self.leave();
        match written {
            Err(e) => Err(e),
            Ok(answer) => answer,
        }
    }

    /// The self-handle a stop hook needs (`me`, set at assembly).
    fn self_weak(&self) -> Option<Arc<Shared>> {
        self.me.get().and_then(std::sync::Weak::upgrade)
    }

    /// Wait for the guest's answer, but not indefinitely when the caller has already
    /// stopped wanting one: the stop flag is re-read every tick, and a raised flag
    /// leaves the answer on the floor exactly as the interrupt frame tells the guest
    /// to abandon it.
    fn await_answer(
        rx: &mpsc::Receiver<Result<Value>>,
        frame_id: u64,
        control: Option<&crate::carrier::CallControl>,
        shared: &Shared,
        deadline: Option<std::time::Duration>,
    ) -> Result<Value> {
        let started = std::time::Instant::now();
        loop {
            // A call that is still waiting is a booth still working: the lease measures
            // silence, not duration.
            shared.renew();
            match rx.recv_timeout(std::time::Duration::from_millis(50)) {
                // The stop flag wins over an answer that arrives behind it. A guest
                // told to abandon its work usually says so on the way out
                // (`{"cancelled": true}` is the shim's own fixture), and that reply
                // can land in the same tick the flag turns. Once the caller has
                // stopped waiting, a value it never waited for is not its answer —
                // so the flag is read on the answer path too, not only on timeout.
                Ok(answer) => {
                    if control.is_some_and(crate::carrier::CallControl::is_cancelled) {
                        return Err(anyhow!("induction carrier: request {frame_id} was stopped"));
                    }
                    return answer;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if control.is_some_and(crate::carrier::CallControl::is_cancelled) {
                        return Err(anyhow!("induction carrier: request {frame_id} was stopped"));
                    }
                    // A deadline is the CALLER's patience, not a liveness probe: silence is a
                    // legitimate state for a turn that is thinking, so this only fires when the
                    // caller said how long it would wait. Outstaying it means the answer, if it
                    // ever comes, lands on a pair that is out of step — so the connection is
                    // marked expired and the next call dials again (a pipe carrier has no dial
                    // and simply stays dead, which is the truth: the child is ours).
                    if let Some(deadline) = deadline {
                        if started.elapsed() >= deadline {
                            let reason = format!(
                                "induction carrier: request {frame_id} outstayed its deadline ({}ms) — the peer did not answer",
                                deadline.as_millis()
                            );
                            shared.fail(reason.clone());
                            shared
                                .expired
                                .store(true, std::sync::atomic::Ordering::Relaxed);
                            // Shut it: the answer this call will never read must not arrive
                            // on a socket this side intends to abandon.
                            shared.shut();
                            return Err(anyhow!(reason));
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(anyhow!(
                        "induction carrier: the child never answered request {frame_id} (channel closed)"
                    ));
                }
            }
        }
    }

    /// The bridge that answers a ctx frame: the one registered for the request
    /// the frame names, else the armed one (a serial guest, or the pre-`call`
    /// wire form — unambiguous only while one call is in flight, which is
    /// exactly when such a guest sends frames).
    fn bridge_for(&self, call: Option<u64>) -> HostBridge {
        if let Some(call) = call {
            let bridges = self
                .bridges
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(bridge) = bridges.get(&call) {
                return bridge.clone();
            }
        }
        self.armed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// The reader: one frame at a time off the child's stdout, routed by id. Results
/// wake their request; ctx frames are answered here (the child is blocked on
/// them, so any other order would deadlock a concurrent guest); anything else
/// ends the channel for everybody.
fn read_loop<R: std::io::BufRead>(shared: Arc<Shared>, mut reader: R) {
    let mut acc_pending: Vec<u8> = Vec::new();
    loop {
        // The frame's JSON half, plus the opaque bytes it carried if any. A byte cell is the
        // one acc value with no JSON counterpart, so it is LIFTED out of the tree instead of
        // failing the decode (`serde_json::Value` would refuse it and the link would die on the
        // first booth that sent real bytes). A JSON line can carry none: that codec spells an
        // opaque payload as base64 text, which is data, not a lift.
        let (msg, bytes): (Value, Option<FrameBytes>) = match shared.encoding {
            Encoding::Json => {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        shared.fail(
                            "induction carrier: child closed stdout (exited or crashed)"
                                .to_string(),
                        );
                        return;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        shared.fail(format!("induction carrier: read: {e}"));
                        return;
                    }
                }
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                match serde_json::from_str(trimmed) {
                    Ok(v) => (v, None),
                    Err(e) => {
                        shared.fail(format!("induction carrier: malformed frame {trimmed}: {e}"));
                        return;
                    }
                }
            }
            Encoding::Acc => {
                // One self-delimiting acc variant value off the pipe: grow `acc_pending` until a
                // value decodes (`Error::Eof` means "needs more bytes"), then lift the byte cell
                // beside the JSON-shaped frame the way the JSON arm carries none.
                let split = loop {
                    let decoded = {
                        let mut r = acc::Reader::new(&acc_pending);
                        match <acc::Value as acc::Decode>::decode(&mut r) {
                            Ok(value) => Some(Ok((value, r.position()))),
                            Err(acc::Error::Eof) => None,
                            Err(e) => Some(Err(e)),
                        }
                    };
                    match decoded {
                        Some(Ok((value, used))) => {
                            acc_pending.drain(..used);
                            match induction_protocol::split_bytes(value) {
                                Ok(split) => break split,
                                Err(e) => {
                                    shared.fail(format!("induction carrier: {e}"));
                                    return;
                                }
                            }
                        }
                        Some(Err(e)) => {
                            shared.fail(format!("malformed acc frame: {e}"));
                            return;
                        }
                        None => {
                            let mut chunk = [0u8; 8192];
                            match reader.read(&mut chunk) {
                                Ok(0) => {
                                    shared.fail(
                                        "induction carrier: child closed stdout (exited or crashed)"
                                            .to_string(),
                                    );
                                    return;
                                }
                                Ok(n) => {
                                    let Some(taken) = chunk.get(..n) else {
                                        shared.fail("induction carrier: read chunk".to_string());
                                        return;
                                    };
                                    acc_pending.extend_from_slice(taken);
                                }
                                Err(e) => {
                                    shared.fail(format!("induction carrier: read: {e}"));
                                    return;
                                }
                            }
                        }
                    }
                };
                split
            }
        };
        // A frame arrived, so the peer is alive and the lease starts over. Renewing on the
        // reader (not only on the caller) is what keeps a stream's long pull from looking
        // like silence.
        shared.renew();
        if let Some(result) = ResultFrame::from_value(&msg) {
            // A byte payload belongs to a ctx frame's argument. On a result it would be
            // dropped silently, and a result is the one frame a caller is waiting for.
            if bytes.is_some() {
                shared.fail(format!(
                    "induction carrier: byte payload on a result frame (only an arm's `data` \
                     may carry bytes): {msg}"
                ));
                return;
            }
            let Some(id) = result.id.as_u64() else {
                shared.fail(format!(
                    "induction carrier: result without a request id: {msg}"
                ));
                return;
            };
            let waiter = shared
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&id);
            match waiter {
                Some(tx) => {
                    let _ = tx.send(Ok(result.result));
                }
                // A result nobody waits for is a guest answering twice or
                // answering a request that already failed: noise would hide a
                // real protocol break, so it ends the channel.
                None => {
                    shared.fail(format!(
                        "induction carrier: result for unknown request {id}"
                    ));
                    return;
                }
            }
            continue;
        }
        if msg.get("host").is_some() {
            // ONE dispatch through the shared arm core (induction-host
            // `route_frame` — the same dispatcher mudra's host runs): an unknown
            // arm or a malformed shape is a decode failure — an error value back
            // into the child, never a silent unknown-op table miss. The store
            // payload is never parsed here (schema-blind). The bridge's sync fns
            // run to completion inside `route_frame`'s future; block_on polls it
            // from this thread (no io inside — the future cannot actually block
            // on the runtime, it parks only until the sync fn returns).
            let frame = match induction_host::parse_guest_value(&msg) {
                // The lift rides the frame: `route_frame` hands the bytes to a host that
                // takes them, and to one that does not via the `$acc` fallback.
                Some(induction_protocol::GuestFrame::Host(f)) => f.with_bytes(bytes),
                Some(induction_protocol::GuestFrame::Result(_)) | None => {
                    let reply = Reply::error(format!(
                        "induction carrier: bad host frame: {}",
                        msg["host"]
                    ));
                    // An undecodable arm is answered, not fatal: the guest gets
                    // the error and keeps its executor (the serial rule, kept).
                    if let Err(e) = shared.write_frame(&reply.to_value(), true) {
                        shared.fail(format!("{e}"));
                        return;
                    }
                    continue;
                }
            };
            let bridge = shared.bridge_for(frame.call);
            // The ctx call's own id, echoed on the answer: several handlers of one
            // child may be waiting at once, so "answer the next reply" is not an
            // answer (ADR-0002 — the echo is what lets a concurrent guest pair).
            let host_id = frame.id;
            match block_serve(induction_host::route_frame(
                &BridgeOps { bridge: &bridge },
                induction_protocol::GuestFrame::Host(frame),
            )) {
                induction_host::Routed::Reply(reply) => {
                    let answer = match host_id {
                        Some(id) => reply.to_value_with_id(id),
                        None => reply.to_value(),
                    };
                    if let Err(e) = shared.write_frame(&answer, true) {
                        shared.fail(format!("{e}"));
                        return;
                    }
                }
                // `emit` is fire-and-forget by CONTRACT (ADR-0043 §5): the frame
                // carries no reply — route_frame accepted it, and its failure (if
                // the bridge fn errored) is already logged by the dispatcher,
                // never written as an error value into a guest that stopped
                // listening.
                induction_host::Routed::Accepted | induction_host::Routed::Result(_) => {}
                induction_host::Routed::DecodeFailed => {
                    shared.fail(format!("induction carrier: unexpected frame {msg}"));
                    return;
                }
            }
            continue;
        }
        shared.fail(format!("induction carrier: unexpected frame {msg}"));
        return;
    }
}

/// Executor dirs carry the process pid + a sequence so concurrent effectors
/// never collide (same rule as the PTY carrier).
static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl InductionExecutor {
    /// The concurrent surface: this carrier pairs replies by request id, so one
    /// instance can serve several calls at once (`Concurrency::Unbounded`).
    pub fn concurrent_handle(&self) -> Arc<dyn super::executor::SharedExecutor> {
        self.shared.clone()
    }

    /// Spawn and keep (JSON-lines).
    pub fn spawn(argv: &[String], host: Option<&HostBridge>) -> Result<Self> {
        Self::spawn_encoded(argv, host, Encoding::Json)
    }

    /// Spawn with the declared frame codec (ADR-0037 §2). The CBOR shape is the
    /// pipes channel only: the fifo adapter exists FOR nushell (nu has
    /// no CBOR codec in its stdlib — the entrance criterion routes it to
    /// JSON), so `nu` specs are asserted Json (a CBOR-declared nu booth
    /// is a declaration error, not a silent downgrade).
    /// Where a booth's frames travel (ADR-0004 C1 — the transport seam).
    ///
    /// `Spawn` is the only shape today: this host starts the child and owns its descriptor.
    /// A `Connect` variant (a socket to a booth someone else started, kept alive by a lease)
    /// is the next implementation, and everything ABOVE this enum — the call surface, the
    /// frame codec, the reader thread — stays as it is when it arrives. Naming the seam now
    /// is what keeps "spawn a child" from being a fact other code quietly depends on.
    pub fn open(
        endpoint: Endpoint<'_>,
        host: Option<&HostBridge>,
        encoding: Encoding,
    ) -> Result<Self> {
        match endpoint {
            Endpoint::Spawn(argv) => Self::spawn_encoded(argv, host, encoding),
            Endpoint::Connect {
                path,
                lease,
                deadline,
            } => Self::connect_encoded(path, lease, deadline, host, encoding),
        }
    }

    /// Join a booth another host started: one unix socket, split into this side's writer and
    /// reader. There is no `Child` here, so teardown has nothing to kill and the peer going away
    /// is the only end this side can observe — which is why a connected booth needs a lease
    /// (ADR-0004 C2) and why the spawn shape's EOF rule cannot be reused for it.
    fn connect_encoded(
        path: &Path,
        lease: Option<std::time::Duration>,
        deadline: Option<std::time::Duration>,
        host: Option<&HostBridge>,
        encoding: Encoding,
    ) -> Result<Self> {
        let (shared, dial, reader) = Self::connect_parts(path, lease, deadline, host, encoding)?;
        Ok(Self {
            shared,
            dial: Some(dial),
            deadline,
            control: None,
            child: None,
            dir: None,
            reader,
        })
    }

    /// One dial, in pieces. The pieces are what a re-dial needs: a whole second `Self` would
    /// run `Drop` on the way out, and `Drop` fails the very channel this side just adopted.
    fn connect_parts(
        path: &Path,
        lease: Option<std::time::Duration>,
        deadline: Option<std::time::Duration>,
        host: Option<&HostBridge>,
        encoding: Encoding,
    ) -> Result<(Arc<Shared>, Dial, Option<std::thread::JoinHandle<()>>)> {
        let stream = std::os::unix::net::UnixStream::connect(path)
            .map_err(|e| anyhow!("induction carrier: connect {}: {e}", path.display()))?;
        let writer = stream.try_clone().map_err(|e| {
            anyhow!("induction carrier: clone the socket {} : {e}", path.display())
        })?;
        // The reader owns this end of the socket; the lease reaper needs its own handle to
        // shut the connection down from a third thread.
        let guard = stream.try_clone().map_err(|e| {
            anyhow!("induction carrier: clone the socket {} : {e}", path.display())
        })?;
        let (shared, reader) = Self::assemble(
            Out::Stream(Box::new(writer)),
            BufReader::new(stream),
            host,
            encoding,
        );
        let _ = shared.stream.set(guard);
        if let Some(lease) = lease {
            let Some(handle) = shared.stream.get() else {
                anyhow::bail!("induction carrier: the socket handle was not stored");
            };
            let handle = handle
                .try_clone()
                .map_err(|e| anyhow!("induction carrier: clone the socket for the lease: {e}"))?;
            Self::arm_lease(&shared, lease, handle);
        }
        let dial = Dial {
            path: path.to_path_buf(),
            lease,
            deadline,
        };
        Ok((shared, dial, reader))
    }

    /// The lease's clock (ADR-0004 C2): a thread that releases the connection once the lease
    /// runs out with no work in flight.
    ///
    /// Expiry is the CARRIER's act, not a guess about the peer: this host promised not to hold
    /// a resident booth's per-connection state longer than the lease, and the release is the
    /// only way to keep that promise — a quiet descriptor is indistinguishable from a live one.
    /// Nothing is renewed by frames on the wire (that would be new protocol for a fact this
    /// side already knows); the renewal is the work itself.
    fn arm_lease(shared: &Arc<Shared>, lease: std::time::Duration, stream: std::os::unix::net::UnixStream) {
        let weak = Arc::downgrade(shared);
        let tick = std::cmp::max(lease / 4, std::time::Duration::from_millis(20));
        let _ = std::thread::Builder::new()
            .name("induction-lease".to_string())
            .spawn(move || loop {
                std::thread::sleep(tick);
                let Some(shared) = weak.upgrade() else {
                    return;
                };
                if shared.lease_expired() || shared.dead_reason().is_some() {
                    return;
                }
                let idle = shared
                    .last_use
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .elapsed();
                let busy = shared
                    .in_flight
                    .load(std::sync::atomic::Ordering::Relaxed);
                if busy == 0 && idle >= lease {
                    shared.expire(lease);
                    let _ = std::os::unix::net::UnixStream::shutdown(
                        &stream,
                        std::net::Shutdown::Both,
                    );
                    return;
                }
            });
    }

    pub fn spawn_encoded(
        argv: &[String],
        host: Option<&HostBridge>,
        encoding: Encoding,
    ) -> Result<Self> {
        // The nushell adapter shape: `["nu", "<author.nu>"]` — the spawn
        // spec's argv head selects the channel, the protocol stays ONE.
        if argv.first().map(|s| s.as_str()) == Some("nu") {
            let author = argv.get(1).filter(|_| argv.len() == 2).ok_or_else(|| {
                anyhow!("induction/nu adapter: spawn spec must be exactly [nu <author.nu>]")
            })?;
            anyhow::ensure!(
                encoding == Encoding::Json,
                "induction/nu adapter: nushell speaks JSON-lines only (no acc codec in its stdlib) — declare encoding json"
            );
            return Self::spawn_fifo(Path::new(author), host);
        }
        let (child, stdin, reader) = spawn_child(argv, encoding)?;
        Ok(Self::from_parts(
            Some(child),
            Out::Pipes(stdin),
            reader,
            None,
            host,
            encoding,
        ))
    }

    /// Assemble the executor: one `Shared` for the calls and the reader, one
    /// owner for the process.
    fn from_parts<R: std::io::BufRead + Send + 'static>(
        child: Option<Child>,
        out: Out,
        reader: R,
        dir: Option<PathBuf>,
        host: Option<&HostBridge>,
        encoding: Encoding,
    ) -> Self {
        let (shared, reader) = Self::assemble(out, reader, host, encoding);
        Self {
            shared,
            dial: None,
            deadline: None,
            control: None,
            child,
            dir,
            reader,
        }
    }

    /// The channel and its reader thread, without the owner's handles: a connected booth has
    /// no child, no dir and no `Self` to speak of (its pieces are replaced on re-dial).
    fn assemble<R: std::io::BufRead + Send + 'static>(
        out: Out,
        reader: R,
        host: Option<&HostBridge>,
        encoding: Encoding,
    ) -> (Arc<Shared>, Option<std::thread::JoinHandle<()>>) {
        let shared = Arc::new(Shared {
            out: Mutex::new(out),
            encoding,
            next_id: std::sync::atomic::AtomicU64::new(0),
            pending: Mutex::new(HashMap::new()),
            bridges: Mutex::new(HashMap::new()),
            armed: Mutex::new(host.cloned().unwrap_or_default()),
            dead: Mutex::new(None),
            stream: std::sync::OnceLock::new(),
            last_use: Mutex::new(std::time::Instant::now()),
            in_flight: std::sync::atomic::AtomicUsize::new(0),
            expired: std::sync::atomic::AtomicBool::new(false),
            me: std::sync::OnceLock::new(),
        });
        let _ = shared.me.set(std::sync::Arc::downgrade(&shared));
        let reader = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("induction-reader".to_string())
                .spawn(move || read_loop(shared, reader))
                .ok()
        };
        (shared, reader)
    }

    /// The lease released this connection; a call wants a booth again. Dialing again is the
    /// other half of expiry: an expiry nobody follows with a dial is a carrier that works once.
    ///
    /// Only an expired lease re-dials. A channel that died for any other reason stays dead —
    /// retrying a broken guest would turn a protocol fault into a slow call. The bridge is the
    /// armed one (the dispatch seam re-arms per call), so the fresh connection answers with
    /// the same host functions the old one did.
    fn redial_if_expired(&mut self) -> Result<()> {
        if !self.shared.lease_expired() {
            return Ok(());
        }
        let Some(dial) = &self.dial else {
            return Ok(());
        };
        let (path, lease, deadline) = (dial.path.clone(), dial.lease, dial.deadline);
        let host = self
            .shared
            .armed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let encoding = self.shared.encoding;
        let (shared, dial, reader) =
            Self::connect_parts(&path, lease, deadline, Some(&host), encoding)?;
        // The old reader is already unblocked (the lease shut the socket); its handle is
        // dropped rather than joined — a teardown that waits on a thread is a teardown that
        // can hang, and nothing here needs its return value.
        self.reader = None;
        self.shared = shared;
        self.dial = Some(dial);
        self.reader = reader;
        Ok(())
    }

    /// The fifo-backed spawn (nushell): executor dir + two fifos, child =
    /// `nu --no-config-file <author> <req> <rep>` with stdout piped (the
    /// result frames); stderr inherits — diagnostics, never frames.
    fn spawn_fifo(author: &Path, host: Option<&HostBridge>) -> Result<Self> {
        if !author.exists() {
            anyhow::bail!(
                "induction/nu adapter: author script {} not found",
                author.display()
            );
        }
        // The executor dir lives in the temp dir: nothing wraps this process, so a plain temp path
        // is visible to the child by construction (the old jail could not see it, which is the only
        // reason this used to follow a policy cwd).
        let id = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("effector-induction-nu-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let req = dir.join("req");
        let rep = dir.join("rep");
        for fifo in [&req, &rep] {
            // Unlink a same-named node first: mkfifo fails on leftovers.
            let _ = std::fs::remove_file(fifo);
            let c = CString::new(fifo.to_string_lossy().as_bytes())
                .map_err(|_| anyhow!("induction/nu adapter: fifo path has interior NUL"))?;
            if unsafe { libc::mkfifo(c.as_ptr(), 0o600) } != 0 {
                anyhow::bail!(
                    "induction/nu adapter: mkfifo {}: {}",
                    fifo.display(),
                    std::io::Error::last_os_error()
                );
            }
        }
        let (child, stdin, reader) = spawn_child(
            &[
                "nu".to_string(),
                "--no-config-file".to_string(),
                author.display().to_string(),
                req.display().to_string(),
                rep.display().to_string(),
            ],
            Encoding::Json,
        )?;
        // The fifos replaced stdin as the channels; drop the pipe writer
        // (nu never reads it — leaving it open only delays child exit).
        drop(stdin);
        Ok(Self::from_parts(
            Some(child),
            Out::Fifo { req, rep },
            reader,
            Some(dir),
            host,
            // The fifo shape is the nu adapter — JSON by construction
            // (asserted at the spawn entry).
            Encoding::Json,
        ))
    }

    /// Liveness for the registry sweep (Executors::sweep_dead): a child
    /// that exited is a broken cache entry — evict so the next call
    /// cold-starts.
    ///
    /// NOT `Child::try_wait`: without a reaping parent it leaves the
    /// exited child as a zombie whose pid never resolves, so a crashed
    /// child would read alive forever. WNOHANG waitpid reaps directly —
    /// 0 still-alive, negative ESRCH (already reaped), other = exited.
    pub fn is_alive(&mut self) -> bool {
        if self.shared.dead_reason().is_some() {
            return false;
        }
        match self.child.as_mut() {
            None => false,
            Some(child) => {
                let pid = libc::pid_t::try_from(child.id()).unwrap_or(-1);
                let res = unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
                res == 0
            }
        }
    }

    /// The executor dir for the fifo shape (test surface: teardown must
    /// leave no fifo litter). Pipes executors have none.
    pub fn executor_dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    /// The child pid (test surface: crash-the-child-behind-the-registry
    /// scenarios need to signal it externally).
    pub fn child_pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    /// End the child: drop the writer (the loop's EOF), kill and reap, then
    /// remove the executor dir. The reader wakes on the closed stdout and exits
    /// on its own — joining it here would block on a pipe the kernel is still
    /// draining.
    fn teardown(&mut self) {
        {
            let mut out = self
                .shared
                .out
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // Dropping the writer closes the pipe (pipes) — the loop's EOF.
            *out = Out::Closed;
        }
        if let Some(mut child) = self.child.take() {
            // Killing first is the reliable exit: the fifo child blocks in
            // `open --raw` and an unlink race (open before unlink) can leave it
            // waiting on a dead inode.
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(dir) = self.dir.as_ref() {
            let _ = std::fs::remove_dir_all(dir);
        }
        self.reader.take();
        self.shared
            .fail("induction carrier: executor torn down".to_string());
    }
}

/// Write one line to a fifo with a fresh writer fd, close (EOF) after —
/// the per-batch writer-close discipline the child's read wakes on.
fn fifo_write(path: &Path, line: &str) -> std::io::Result<()> {
    let c = CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "interior NUL"))?;
    let fd = unsafe { libc::open(c.as_ptr(), libc::O_WRONLY) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let bytes = format!("{line}\n");
    let mut written = 0usize;
    let res = loop {
        let n = unsafe {
            libc::write(
                fd,
                bytes.as_ptr().add(written) as *const libc::c_void,
                bytes.len() - written,
            )
        };
        if n < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break Err(e);
        }
        written += n as usize;
        if written >= bytes.len() {
            break Ok(());
        }
    };
    unsafe { libc::close(fd) };
    res
}

impl Executor for InductionExecutor {
    /// The source was consumed by spawn (the argv); the child's module
    /// state is its own.
    fn load(&mut self, _source: &str) -> Result<()> {
        Ok(())
    }

    fn call(&mut self, handler: &str, args: &Value) -> Result<Value> {
        self.redial_if_expired()?;
        let control = self.control.clone();
        self.shared.exchange(Ask {
            kind: FrameKind::Call,
            event: handler,
            args: args.clone(),
            stream_id: None,
            host: None,
            control: control.as_ref(),
            deadline: self.deadline,
        })
    }

    /// The one carrier that can be told: a resident induction guest reads its own
    /// frames, so a stop can reach the handler AND release this wait.
    fn arm_interrupt(&mut self, control: &crate::carrier::CallControl) {
        self.control = Some(control.clone());
    }

    /// ADR-0034 over the induction seam, unified envelope (ADR-0036): the
    /// stream verbs are request frames — the child keeps whatever guard
    /// state or generator its language offers — and the child's reply is
    /// envelope-validated here: a plain Start reply (no `done`) wraps to
    /// `{done: true, value: <reply>}` at the carrier; mid-stream rounds
    /// must write the envelope. The seam op set is FROZEN (ADR-0037 —
    /// this transitional JSON document retires with CBOR).
    fn iterate(&mut self, op: StreamOp) -> Result<Value> {
        self.redial_if_expired()?;
        let (kind, event, args, stream_id, fresh) = decompose(&op);
        let control = self.control.clone();
        let reply = self.shared.exchange(Ask {
            kind,
            event: &event,
            args,
            stream_id,
            host: None,
            control: control.as_ref(),
            deadline: self.deadline,
        })?;
        finish(reply, fresh, &event)
    }

    /// The child's ctx frames ride the bridge of the call that is running
    /// now (the dispatch seam re-arms it on every call — a resident executor
    /// spawned by an earlier call must not answer with that call's id).
    fn set_host(&mut self, host: Option<&HostBridge>) {
        if let Some(host) = host {
            *self
                .shared
                .armed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = host.clone();
        }
    }

    fn as_any(&mut self) -> &mut dyn std::any::Any {
        self
    }

    /// This child pairs every reply with its request id and runs each handler
    /// on its own thread, so the instance can serve calls concurrently — the
    /// declaration's `Unbounded` case.
    fn shared(&self) -> Option<Arc<dyn super::executor::SharedExecutor>> {
        Some(self.shared.clone())
    }
}

/// One stream verb sliced into the frame it becomes, and whether it is a fresh
/// round (an envelope the carrier must validate) or a dispose (no envelope).
fn decompose(op: &StreamOp) -> (FrameKind, String, Value, Option<String>, Option<bool>) {
    match op {
        StreamOp::Start {
            stream_id,
            handler,
            args,
        } => (
            FrameKind::IterateStart,
            handler.clone(),
            args.clone(),
            Some(stream_id.clone()),
            Some(true),
        ),
        StreamOp::Next {
            stream_id,
            handler,
            args,
        } => (
            FrameKind::IterateNext,
            handler.clone(),
            args.clone(),
            Some(stream_id.clone()),
            Some(false),
        ),
        StreamOp::Dispose {
            stream_id,
            handler,
            args,
        } => (
            FrameKind::IterateDispose,
            handler.clone(),
            args.clone(),
            Some(stream_id.clone()),
            None,
        ),
    }
}

/// The envelope rule for one round: dispose is bare, Start and Next are rounds
/// (Start's plain reply wraps to terminal, Next's missing `done` is an error).
fn finish(reply: Value, fresh: Option<bool>, event: &str) -> Result<Value> {
    match fresh {
        None => Ok(reply),
        Some(fresh) => super::executor::validate_envelope(reply, fresh, event),
    }
}

impl super::executor::SharedExecutor for Shared {
    fn iterate(
        &self,
        op: StreamOp,
        host: Option<&HostBridge>,
        control: Option<&crate::carrier::CallControl>,
    ) -> Result<Value> {
        let (kind, event, args, stream_id, fresh) = decompose(&op);
        // The stop handle rides the CALL here, never the carrier: one unbounded
        // executor serves every call on this booth at once, so a handle kept beside
        // it would stop whichever call armed last.
        let reply = self.exchange(Ask {
            kind,
            event: &event,
            args,
            stream_id,
            host,
            control,
            deadline: None,
        })?;
        finish(reply, fresh, &event)
    }

    fn call(
        &self,
        handler: &str,
        args: &Value,
        host: Option<&HostBridge>,
        control: Option<&crate::carrier::CallControl>,
    ) -> Result<Value> {
        self.exchange(Ask {
            kind: FrameKind::Call,
            event: handler,
            args: args.clone(),
            stream_id: None,
            host,
            control,
            deadline: None,
        })
    }
}

impl Drop for InductionExecutor {
    fn drop(&mut self) {
        self.teardown();
    }
}

// -------------------------------------------------------------- exec --

/// The bare one-shot carrier: NO Executor, NO protocol — the cgi
/// shape. Spawn, feed the whole request as one JSON document on stdin,
/// close, read stdout to EOF as the result. Nothing survives the call
/// (php-fpm semantics, on purpose: the SKILL downgrade; nushell takes
/// this shape bare — no loop needed — or the induction fifo via `CarrierShape::Fifo`).
pub struct ExecOneShot {
    argv: Vec<String>,
    encoding: Encoding,
}

impl ExecOneShot {
    pub fn new(argv: &[String], encoding: Encoding) -> Self {
        Self {
            argv: argv.to_vec(),
            encoding,
        }
    }
    /// One invocation = one process = one document in, one document out
    /// (the codec is the declaration; the request SHAPE is protocol-free
    /// — `{handler, args}` with no host seam either way).
    pub fn run(
        &self,
        handler: &str,
        args: &Value,
        control: Option<&crate::carrier::CallControl>,
    ) -> Result<Value> {
        let (child, mut stdin, mut stdout) = spawn_child(&self.argv, self.encoding)?;
        // THE CHILD IS THE WORK HERE (ADR-0047 stage two, the kill-shaped carrier): it
        // has no in-band channel to be told anything, and a script mid-run would not
        // read one. So the handle that can reach it is its pid — the strongest form of
        // stop this stack has, and the one the roadmap already keeps as the fallback.
        let child = std::sync::Arc::new(std::sync::Mutex::new(Some(child)));
        if let Some(control) = control {
            let child = std::sync::Arc::clone(&child);
            control.arm(std::sync::Arc::new(move || {
                let mut slot = child
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match slot.as_mut() {
                    Some(child) => child.kill().is_ok(),
                    None => false,
                }
            }));
        }
        let request = serde_json::json!({ "handler": handler, "args": args });
        // Write the whole request, then CLOSE — EOF is the script's cue
        // to run (and nushell's `open /dev/stdin` shape needs exactly
        // this: it delivers at writer-EOF).
        match self.encoding {
            Encoding::Json => {
                stdin
                    .write_all(request.to_string().as_bytes())
                    .map_err(|e| anyhow!("exec carrier: write request: {e}"))?;
            }
            Encoding::Acc => {
                let bytes = induction_protocol::encode_acc_value(&request)
                    .map_err(|e| anyhow!("exec carrier: encode acc request: {e}"))?;
                stdin
                    .write_all(&bytes)
                    .map_err(|e| anyhow!("exec carrier: write acc request: {e}"))?;
            }
        }
        stdin.flush()?;
        // Close the writer NOW — the child sees EOF and runs (the
        // original block-scope discipline, explicit drop keeps it).
        drop(stdin);
        let mut out = Vec::new();
        stdout
            .read_to_end(&mut out)
            .map_err(|e| anyhow!("exec carrier: read stdout: {e}"))?;
        let waited = {
            let mut slot = child
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match slot.take() {
                Some(mut child) => child.wait(),
                // Only the stop hook takes the child, and it takes it to kill it.
                None => anyhow::bail!("exec carrier: interrupted — the child was killed"),
            }
        };
        // The kill closes the pipe, so the read above returns like any other end of
        // stream. This is what tells the two apart: the value the caller wants is an
        // interruption, not a script that printed half a document.
        if control.is_some_and(crate::carrier::CallControl::is_cancelled) {
            anyhow::bail!("exec carrier: interrupted — the child was killed");
        }
        let status = waited.map_err(|e| anyhow!("exec carrier: wait: {e}"))?;
        match self.encoding {
            Encoding::Json => {
                let out = String::from_utf8_lossy(&out);
                let trimmed = out.trim();
                if trimmed.is_empty() {
                    anyhow::bail!(
                        "exec carrier: empty stdout (exit {:?}) — a one-shot script must print its result JSON",
                        status.code()
                    );
                }
                serde_json::from_str(trimmed)
                    .map_err(|e| anyhow!("exec carrier: stdout is not one JSON document: {e}"))
            }
            Encoding::Acc => {
                if out.is_empty() {
                    anyhow::bail!(
                        "exec carrier: empty stdout (exit {:?}) — a one-shot script must write its result document",
                        status.code()
                    );
                }
                let (mut value, bytes) = induction_protocol::decode_acc_value(out.as_slice())
                    .map_err(|e| anyhow!("exec carrier: stdout is not one acc document: {e}"))?;
                if let Some(bytes) = bytes {
                    if !bytes.embed(&mut value) {
                        anyhow::bail!(
                            "exec carrier: stdout carries bytes outside a resolvable field"
                        );
                    }
                }
                Ok(value)
            }
        }
    }
}

/// The executor-seam wrapper so the dispatch machinery (aura run_job, the
/// remote carrier path, the introspection throwaway) keeps ONE shape:
/// this parks no process between calls — every `call` spawns, feeds,
/// reaps. `iterate` is an error value on principle: a one-shot booth has
/// no residency to hold a stream (same ruling as Rust closure bodies,
/// ADR-0034 — the cgi lineage is stateless by definition, not by
/// omission). Sweep ignores these slots (not a InductionExecutor: nothing can
/// die that was never promised to live).
pub struct OneShotExecutor {
    inner: ExecOneShot,
    /// This call's stop handle, if the dispatch gave one. It is never stored on the
    /// carrier for later: a one-shot executor runs ONE call and dies with it.
    control: Option<crate::carrier::CallControl>,
}

impl OneShotExecutor {
    pub fn new(argv: &[String], encoding: Encoding) -> Self {
        Self {
            inner: ExecOneShot::new(argv, encoding),
            control: None,
        }
    }
}

impl Executor for OneShotExecutor {
    /// Nothing to load — the spawn spec is the whole program.
    fn load(&mut self, _source: &str) -> Result<()> {
        Ok(())
    }

    fn call(&mut self, handler: &str, args: &Value) -> Result<Value> {
        self.inner.run(handler, args, self.control.as_ref())
    }

    /// The kill-shaped arm: a one-shot call's work is a child process, and killing it
    /// is not a courtesy but the only thing that can reach it (ADR-0047 §4).
    fn arm_interrupt(&mut self, control: &crate::carrier::CallControl) {
        self.control = Some(control.clone());
    }

    /// Unified seam (ADR-0036): a Start runs the one-shot and the
    /// carrier wraps its bare stdout into `{done: true, value}` — the
    /// invoke shape (the script stays protocol-free, ADR-0035 §4: the
    /// exec form has no envelope to write). Next/Dispose stay named
    /// errors: a one-shot booth has no residency to hold a stream
    /// (same ruling as Rust closure bodies, ADR-0034 — the cgi lineage
    /// is stateless by definition, not by omission).
    fn iterate(&mut self, op: StreamOp) -> Result<Value> {
        match op {
            StreamOp::Start { handler, args, .. } => {
                let value = self.inner.run(&handler, &args, self.control.as_ref())?;
                Ok(serde_json::json!({ "done": true, "value": value }))
            }
            StreamOp::Next { .. } | StreamOp::Dispose { .. } => Err(anyhow!(
                "exec carrier: one-shot booths carry no stream state (ADR-0035 — \
                 the cgi shape is stateless by definition; use induction for residency) \
                 — no stream is started"
            )),
        }
    }

    fn as_any(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

// ---------------------------------------------------- bridge adapter --

/// Poll one routing future to completion from this synchronous
/// (spawn_blocking) thread. The routing future holds no io and the bridge
/// fns are synchronous — `block_on` here can never actually block on a
/// runtime resource; it parks only while the future's sync body runs.
/// (`futures_util::executor::block_on` would do, but its `executor` module
/// is not a stable API surface; this is the same five lines.)
fn block_serve<R>(fut: impl std::future::Future<Output = R>) -> R {
    let mut fut = std::pin::pin!(fut);
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    loop {
        match fut.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(v) => return v,
            std::task::Poll::Pending => std::thread::yield_now(),
        }
    }
}

/// The named-function bridge as a `HostOps`: one dispatcher shape for every
/// host of the protocol. The arm name IS the table key, so this is a lookup,
/// nothing more — semantics live in the functions (aura's ctx handles) and
/// the arm names (the protocol's).
struct BridgeOps<'a> {
    bridge: &'a super::HostBridge,
}

impl induction_host::HostOps for BridgeOps<'_> {
    fn invoke<'a>(
        &'a self,
        call: &'a induction_protocol::InvokeCall,
    ) -> induction_host::OpsFuture<'a> {
        // The flat `verb` shape has no bridge fn (verbs are a mudra host's
        // surface); the canonical nested booth shape maps onto the
        // `invoke` table entry the ctx handles were registered under.
        let args = match call {
            induction_protocol::InvokeCall::Booth {
                target_type,
                target_key,
                handler,
                args,
            } => {
                serde_json::json!({
                    "type": target_type, "key": target_key, "handler": handler, "args": args,
                })
            }
            induction_protocol::InvokeCall::Verb { .. } => {
                return Box::pin(async {
                    Err("induction carrier: host fn 'invoke' cannot serve the flat `verb` shape (no verbs on this host)".to_string())
                });
            }
        };
        let f = self.bridge.functions.get("invoke").cloned();
        Box::pin(async move {
            let f =
                f.ok_or_else(|| "induction carrier: host fn 'invoke' not bridged".to_string())?;
            (f)(args).map_err(|e| e.to_string())
        })
    }

    /// `ctx.dispatch` (aura ADR-0056): the arm name is the bridge key, like every
    /// other arm — the host decides what a job is, and this carrier only carries it.
    fn dispatch<'a>(&'a self, job: &'a Value) -> induction_host::OpsFuture<'a> {
        let f = self.bridge.functions.get("dispatch").cloned();
        let job = job.clone();
        Box::pin(async move {
            let f = f.ok_or_else(|| {
                "induction carrier: this host offers no `dispatch` (no job door bridged)"
                    .to_string()
            })?;
            (f)(job).map_err(|e| e.to_string())
        })
    }

    fn emit(&self, event: &str, data: &Value) -> Result<(), String> {
        let f = self
            .bridge
            .functions
            .get("emit")
            .ok_or_else(|| "host fn 'emit' not bridged".to_string())?;
        (f)(serde_json::json!({ "event": event, "data": data }))
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// The bytes crossed the pipe as a acc byte cell and are still bytes here: a host that
    /// takes them (a realm whose storage carries native bytes) gets them untouched. A host that
    /// does not gets the `$acc` fallback — its `emit` fn, with the base64 spelling put back
    /// where the bytes were, which is byte-for-byte the frame it handled before this arm
    /// existed. Losing the compactness of one hop is a cost; a host that cannot hold bytes must
    /// still get its frame.
    fn emit_bytes(
        &self,
        event: &str,
        data: &Value,
        bytes: &induction_protocol::FrameBytes,
    ) -> Result<(), String> {
        if let Some(f) = &self.bridge.emit_bytes {
            return (f)(event, data, bytes)
                .map(|_| ())
                .map_err(|e| e.to_string());
        }
        let mut data = data.clone();
        if !bytes.embed(&mut data) {
            return Err(format!(
                "host fn 'emit': byte payload path {:?} is not in the frame (event `{event}`)",
                bytes.path
            ));
        }
        self.emit(event, &data)
    }

    fn store<'a>(&'a self, op: &'a Value) -> induction_host::OpsFuture<'a> {
        // `store` carries its instruction beside `type`, not under `args`
        // (the schema-blind rule) — route_frame hands it over verbatim.
        let f = self.bridge.functions.get("store").cloned();
        Box::pin(async move {
            let f =
                f.ok_or_else(|| "induction carrier: host fn 'store' not bridged".to_string())?;
            (f)(op.clone()).map_err(|e| e.to_string())
        })
    }

    fn resource<'a>(&'a self, op: &'a Value) -> induction_host::OpsFuture<'a> {
        // `ctx.resource`. Two shapes, and which one applies is decided by whether the bridge
        // mints material: if it does, the PLANE is not the node, so this machine must move the
        // bytes itself — a path beside the plane would be useless to a script running here
        // (ADR-0003 §1). If it does not, the host serves the whole arm (the in-process venue,
        // which IS the node) and this carrier is only a courier.
        let mint = self.bridge.functions.get("resource.material").cloned();
        let broker = self.bridge.functions.get("resource").cloned();
        Box::pin(async move {
            let Some(mint) = mint else {
                let f = broker.ok_or_else(|| {
                    "induction carrier: host fn 'resource' not bridged".to_string()
                })?;
                return (f)(op.clone()).map_err(|e| e.to_string());
            };
            let text = |k: &str| {
                op.get(k)
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string()
            };
            let kind = text("kind");
            let remote = text("remote");
            let verb = text("op");
            if kind.is_empty() || remote.is_empty() || verb.is_empty() {
                return Err("a resource op names `op` (`get` or `publish`), `kind` and `remote`"
                    .to_string());
            }
            // One vocabulary, the protocol's: the carrier does not decide which words mean what.
            let verb = effector_protocol::resource::Verb::parse(&verb)
                .map_err(|e| e.to_string())?;
            // `ref` is the field's name in the op document; `at` is what the Spec calls it.
            let at = op
                .get("ref")
                .or_else(|| op.get("at"))
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let mount = op
                .get("mount")
                .and_then(|v| v.as_str())
                .map(std::path::PathBuf::from);

            let minted = (mint)(serde_json::json!({ "kind": kind, "verb": verb.as_str() }))
                .map_err(|e| e.to_string())?;
            let part = |k: &str| minted.get(k).and_then(|v| v.as_str());
            let spec = crate::resource::Spec::from_plane(&kind, part("mode").unwrap_or("r"), at.as_deref())
                .map_err(|e| e.to_string())?;
            let material = crate::resource::Material {
                base: part("base").unwrap_or_default().to_string(),
                credential: part("credential").map(str::to_string),
            };
            // The root is the node's own convention, not the plane's (the same variable the
            // in-process venue reads, because it is the same fact).
            let root = std::env::var("EFFECTOR_RESOURCES_ROOT")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|_| std::path::PathBuf::from("resources"));
            let path = crate::resource::ensure(&spec, &material, &remote, mount.as_deref(), &root, None)
                .map_err(|e| e.to_string())?;
            Ok(Value::String(path.display().to_string()))
        })
    }

    fn iterate<'a>(&'a self, arm: Arm, args: &'a Value) -> induction_host::OpsFuture<'a> {
        let name = arm.as_str();
        let f = self.bridge.functions.get(name).cloned();
        Box::pin(async move {
            let f = f.ok_or_else(|| format!("induction carrier: host fn '{name}' not bridged"))?;
            (f)(args.clone()).map_err(|e| e.to_string())
        })
    }

    fn timer_register<'a>(&'a self, args: &'a Value) -> induction_host::OpsFuture<'a> {
        table_fn(&self.bridge.functions, "timer.register", args)
    }

    fn timer_cancel<'a>(&'a self, args: &'a Value) -> induction_host::OpsFuture<'a> {
        table_fn(&self.bridge.functions, "timer.cancel", args)
    }

    fn queue_depth<'a>(&'a self, args: &'a Value) -> induction_host::OpsFuture<'a> {
        table_fn(&self.bridge.functions, "queue.depth", args)
    }

    fn queue_skip_to_head<'a>(&'a self, args: &'a Value) -> induction_host::OpsFuture<'a> {
        table_fn(&self.bridge.functions, "queue.skip_to_head", args)
    }

    /// Stage one of a stop (aura ADR-0047): the guest asks at a boundary it
    /// already has, and the answer is the bit the realm holds for THIS
    /// activation. Not bridged = the host cannot answer, and `table_fn` says so
    /// rather than answering `false` (a false no is a stop that never lands).
    fn stop_poll<'a>(&'a self, args: &'a Value) -> induction_host::OpsFuture<'a> {
        table_fn(&self.bridge.functions, "stop.poll", args)
    }

    fn stop_clear<'a>(&'a self, args: &'a Value) -> induction_host::OpsFuture<'a> {
        table_fn(&self.bridge.functions, "stop.clear", args)
    }

    fn schema<'a>(&'a self) -> induction_host::OpsFuture<'a> {
        let f = self.bridge.functions.get("schema").cloned();
        Box::pin(async move {
            let f =
                f.ok_or_else(|| "induction carrier: host fn 'schema' not bridged".to_string())?;
            (f)(Value::Null).map_err(|e| e.to_string())
        })
    }
}

/// One table lookup + call, the shape every non-invoke arm shares.
fn table_fn<'a>(
    functions: &'a std::collections::BTreeMap<String, super::HostFn>,
    name: &'static str,
    args: &'a Value,
) -> induction_host::OpsFuture<'a> {
    let f = functions.get(name).cloned();
    Box::pin(async move {
        let f = f.ok_or_else(|| format!("induction carrier: host fn '{name}' not bridged"))?;
        (f)(args.clone()).map_err(|e| e.to_string())
    })
}

// -------------------------------------------------------------- spawn --

/// Fork/exec argv[0] with piped stdio; stderr is
/// inherited (the child's diagnostics reach the effector's log, never the
/// result channel). The declared frame codec crosses as the
/// `INDUCTION_ENCODING` env ("json" | "acc") — the child-side protocol
/// library branches on it (an env, not an appended argv: the fifo shape passes
/// exactly [req rep] and a generated argument would break `def main`). The
/// name is the protocol's own constant, not a literal kept here.
/// One frame onto a byte channel, in the declared codec (ADR-0037 §2). Shared by the pipe write
/// side and a connected booth's socket, so the codec has one home and a second transport cannot
/// quietly speak a different one.
fn encode_into(w: &mut dyn std::io::Write, encoding: Encoding, frame: &Value) -> Result<()> {
    match encoding {
        Encoding::Json => writeln!(w, "{frame}")
            .map_err(|e| anyhow!("induction carrier: write frame: {e}"))?,
        Encoding::Acc => {
            let bytes = induction_protocol::encode_acc_value(frame)
                .map_err(|e| anyhow!("induction carrier: encode acc frame: {e}"))?;
            w.write_all(&bytes)
                .map_err(|e| anyhow!("induction carrier: write acc frame: {e}"))?;
        }
    }
    w.flush()?;
    Ok(())
}

fn spawn_child(
    argv: &[String],
    encoding: Encoding,
) -> Result<(Child, ChildStdin, BufReader<std::process::ChildStdout>)> {
    let (head, rest) = argv
        .split_first()
        .ok_or_else(|| anyhow!("exec/induction carrier: empty spawn spec"))?;
    // No wrapper: what contains this process is the node's class (ADR-0003 §1), decided by the
    // launcher that started it, not by argv surgery here. A node that cannot contain a call refuses
    // it before this point (`class_refusal`), which is the only place the decision belongs.
    let mut cmd = Command::new(head);
    cmd.args(rest);
    // The codec crosses the exec edge as an ordinary environment variable.
    cmd.env(
        induction_protocol::ENCODING_ENV,
        match encoding {
            Encoding::Json => "json",
            Encoding::Acc => "acc",
        },
    );
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| anyhow!("exec/induction carrier: spawn {head}: {e}"))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("exec/induction carrier: no stdin"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("exec/induction carrier: no stdout"))?;
    Ok((child, stdin, BufReader::new(stdout)))
}

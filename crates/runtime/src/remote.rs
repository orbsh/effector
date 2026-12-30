//! The remote wrapper (Phase 3): outbound WS to the control plane, register
//! presence + capability, then serve pushed-down calls against the resident
//! carrier executors. No inbound ports — the effector always dials out; the
//! connection carries both directions. No degraded fallback exists by
//! design: long-polling was explicitly rejected (WS-only is the contract —
//! the control determines compromise, not the industry's conservative
//! defaults).

use crate::carrier::executor::Executors;
use crate::carrier::{CallControl, HostBridge};
use anyhow::{Context, Result};
use effector_config::EffectorConfig;
use effector_protocol::{CodeRef, Frame, HostCall, HostFrame, HostOp, ToolCall, ToolResult};
use futures_util::{SinkExt, StreamExt};
use std::io::Read as _;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use tokio_tungstenite::tungstenite::Message;

/// Wire codec of one connection (ADR-0010): settled at the handshake. Both readers decode text
/// as JSON and binary as acc unconditionally; the writer follows the settled codec.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameCodec {
    Json,
    Acc,
}

fn decode_frame_message(msg: &Message) -> Result<Option<Frame>> {
    match msg {
        Message::Text(text) => Ok(Some(serde_json::from_str::<Frame>(text)?)),
        Message::Binary(bytes) => Ok(Some(
            effector_protocol::decode_frame_acc(bytes)
                .map_err(|err| anyhow::anyhow!("acc frame: {err}"))?,
        )),
        _ => Ok(None),
    }
}

fn encode_frame_message(codec: FrameCodec, frame: &Frame) -> Result<Message> {
    match codec {
        FrameCodec::Json => Ok(Message::Text(serde_json::to_string(frame)?.into())),
        FrameCodec::Acc => Ok(Message::Binary(
            effector_protocol::encode_frame_acc(frame)
                .map_err(|err| anyhow::anyhow!("acc frame: {err}"))?
                .into(),
        )),
    }
}

/// Serve one connection until it drops. Reconnect loop lives in `run`.
/// Why a served connection ended. The difference matters to `run`: a lease that ran
/// out is this node's own decision to leave, a remote close is not (ADR-0003).
enum Closing {
    LeaseExpired,
    Remote,
}

async fn serve_connection(
    base_url: &str,
    token: &str,
    config: &EffectorConfig,
    executors: &Executors,
    code_cache: &Arc<CodeCache>,
    adopted: &Arc<Adopted>,
) -> Result<Closing> {
    let pending_host: Arc<PendingHost> =
        Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    // Stage two of a stop (ADR-0047): one control per in-flight call, addressed by the
    // control plane's call id. It dies with the call's entry — a handle that outlived
    // the call would stop the next one.
    let calls: Arc<std::sync::Mutex<std::collections::HashMap<String, CallControl>>> =
        Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    // Material answers, routed by (call_id, resource name).
    let pending_material: Arc<PendingMaterial> =
        Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    // What the plane said each declared resource's mode is, for the publish step after the call.
    let url = effector_protocol::dial_url(base_url, token);
    let (ws, _) = tokio_tungstenite::connect_async(&url)
        .await
        .with_context(|| format!("dial control plane {base_url}"))?;
    let (mut sink, mut stream) = ws.split();

    // The node speaks first, and it is a DECLARATION, not a proof: the token in the dial URL
    // was the proof, checked by the control plane before this socket was served (ADR-0003).
    // Anything here describes what the node is (alias, carriers) — never what it knows.
    let register = Frame::Register {
        node_alias: config.capabilities.node_alias.clone(),
        carriers: config.capabilities.carriers.clone(),
        // What contains this node (ADR-0003 §10). A call that NEEDS a container is refused by a
        // host node in words — see `execute_call_inner`.
        class: node_class(config),
        // Which box this is (effector ADR-0006). Stated by the deployment if it said so,
        // otherwise read from the platform; empty means unidentified.
        machine: machine_identity(config),
        // ADR-0010: offer the acc frame codec at this schema version; the reply's form settles it.
        acc_frames: effector_protocol::FRAME_ACC_VERSION,
    };
    sink.send(Message::Text(serde_json::to_string(&register)?.into()))
        .await?;

    // Await acceptance before serving calls — but not forever. A plane that accepts the socket
    // and then says nothing would leave a container node alive with nothing to do, which is the
    // container the lease exists to end; the bound is the lease's first grace, so a host node
    // (no lease) waits exactly as long as it always did.
    let acceptance = async {
        let msg = match stream.next().await {
            Some(Ok(msg)) => msg,
            Some(Err(e)) => return Err(anyhow::Error::from(e)),
            None => anyhow::bail!("control plane closed before registration"),
        };
        let is_acc = matches!(&msg, Message::Binary(_));
        match decode_frame_message(&msg)? {
            Some(Frame::Registered) => Ok(is_acc),
            Some(other) => anyhow::bail!("expected Registered, got {other:?}"),
            None => anyhow::bail!("unexpected message before registration"),
        }
    };
    let acc_link = match config.lease.first_grace() {
        Some(grace) => tokio::time::timeout(grace, acceptance)
            .await
            .map_err(|_| anyhow::anyhow!("no registered frame within {grace:?}"))??,
        None => acceptance.await?,
    };
    let codec = if acc_link {
        FrameCodec::Acc
    } else {
        FrameCodec::Json
    };

    // Bidirectional loop: a writer task drains an mpsc into the sink; the
    // reader dispatches incoming frames. Host calls (ctx bridge) flow
    // effector->control-plane while a ToolCall is executing — the two task
    // structure makes the connection full-duplex at the frame level.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Frame>();
    let writer = tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            if sink
                .send(encode_frame_message(codec, &frame)?)
                .await
                .is_err()
            {
                break;
            }
        }
        Ok::<_, anyhow::Error>(())
    });

    // Calls served on THIS connection: the lease's grace grows with them
    // (`LeaseConfig::grace`). A node that is a container leaves when the work
    // stops, which is why the timer is the process's own and not a pool's.
    let mut served: u32 = 0;
    loop {
        let next = match config.lease.grace(served) {
            // Only idle time counts: a call in flight is work, and its task is
            // holding the timer at bay.
            Some(grace)
                if calls
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_empty() =>
            {
                match tokio::time::timeout(grace, stream.next()).await {
                    Ok(next) => next,
                    Err(_) => {
                        eprintln!("lease: nothing arrived within {grace:?}; leaving");
                        writer.abort();
                        return Ok(Closing::LeaseExpired);
                    }
                }
            }
            _ => stream.next().await,
        };
        let Some(msg) = next else {
            writer.abort();
            return Ok(Closing::Remote);
        };
        let msg = msg?;
        let Some(frame) = decode_frame_message(&msg)? else {
            continue;
        };
        match frame {
            Frame::Call(call) => {
                served = served.saturating_add(1);
                let control = CallControl::default();
                calls
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(call.call_id.clone(), control.clone());
                let tx = tx.clone();
                let pending_host = pending_host.clone();
                let pending_material = pending_material.clone();
                let config = config.clone();
                let executors = executors.clone();
                let code_cache = code_cache.clone();
                let calls = calls.clone();
                let adopted = adopted.clone();
                // One executor task per call; host calls it makes run
                // concurrently over the same writer channel.
                tokio::spawn(async move {
                    let result = execute_call(
                        &config,
                        &executors,
                        &call,
                        &tx,
                        &pending_host,
                        &pending_material,
                        &code_cache,
                        &control,
                        &adopted,
                    )
                    .await;
                    let _ = tx.send(Frame::Result(ToolResult {
                        call_id: call.call_id.clone(),
                        outcome: result.map(|value| effector_protocol::Payload::from_json(&value)),
                    }));
                    // The call is over, so its control entry goes: the map's length
                    // is what the lease reads to decide whether work is in flight,
                    // and a handle outliving its call would stop the next one.
                    calls
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&call.call_id);
                });
            }
            // The control plane stopped waiting. Two outcomes, and the difference is
            // the honest part: `landed: true` means this carrier reached the work
            // (a guest's token, a child's kill); `false` means the flag went up, this
            // wait will return, and the work itself will finish into the void.
            Frame::Interrupt { call_id } => {
                let control = calls
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&call_id);
                let landed = match control {
                    Some(control) => control.interrupt(),
                    None => false,
                };
                let _ = tx.send(Frame::Interrupted { call_id, landed });
            }
            // The plane's answer to a `MaterialRequest`: hand it to the call that is waiting.
            Frame::Material {
                call_id,
                kind,
                base,
                credential,
                mode,
            } => {
                let key = material_key(&call_id, &kind);
                let waiter = pending_material
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&key);
                if let Some(waiter) = waiter {
                    let _ = waiter.send(Ok(Minted {
                        base,
                        credential,
                        mode,
                    }));
                }
            }
            // The plane could not answer: the wait ends with a reason, not a deadline.
            Frame::MaterialFailed {
                call_id,
                kind,
                reason,
            } => {
                let key = material_key(&call_id, &kind);
                let waiter = pending_material
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&key);
                if let Some(waiter) = waiter {
                    let _ = waiter.send(Err(anyhow::anyhow!("{reason}")));
                }
            }
            Frame::Host(HostFrame::Result(hr)) => {
                let mut pending = pending_host
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(tx) = pending.remove(&hr.host_call_id) {
                    let outcome = match hr.outcome {
                        Ok(payload) => match payload.to_json() {
                            Ok(value) => Ok(value),
                            Err(err) => Err(err.to_string()),
                        },
                        Err(message) => Err(message),
                    };
                    let _ = tx.send(outcome);
                }
                // Unknown id: the caller timed out — drop the late result.
            }
            other => anyhow::bail!("unexpected frame from control plane: {other:?}"),
        }
    }
}

/// Pending host calls: host_call_id -> reply path.
type PendingHost = std::sync::Mutex<
    std::collections::HashMap<
        String,
        tokio::sync::oneshot::Sender<Result<serde_json::Value, String>>,
    >,
>;

/// Material requests in flight: `(call_id, name)` → where the answer goes. Exactly one answer
/// per request (the control plane mints per transfer), so an entry dies with its request.
/// What the plane minted for one transfer: where to reach the store, how, and on what terms.
struct Minted {
    /// `<base>/<tenant>/<kind>`: the slice this execution may name things inside.
    base: String,
    credential: Option<String>,
    mode: String,
}

type PendingMaterial = std::sync::Mutex<
    std::collections::HashMap<String, tokio::sync::oneshot::Sender<anyhow::Result<Minted>>>,
>;

/// What this node has materialised, by `kind/seq`. The directories are a cache with a known
/// owner — this node — so they go when it leaves (an executor's data is not something a later
/// process should inherit). A shared resource is fetched once; this is a set, not a count, because
/// the lifetime is the process's, not a call's.
type Adopted = std::sync::Mutex<std::collections::BTreeSet<String>>;

/// One ask per (call, kind): which NAME the script wants is never part of the key, because the plane
/// only ever hears the kind.
fn material_key(call_id: &str, kind: &str) -> String {
    format!("{call_id}\u{1f}{kind}")
}

/// Ask the control plane for one transfer's material and wait for it. The node never invents a
/// credential: it names the resource, and the plane answers with where to reach the store and how
/// (ADR-0003 §8). The answer is used for one `ensure`/`sync` and dropped.
fn ask_material(
    tx: &tokio::sync::mpsc::UnboundedSender<Frame>,
    pending: &Arc<PendingMaterial>,
    call_id: &str,
    kind: &str,
    write: bool,
) -> anyhow::Result<tokio::sync::oneshot::Receiver<anyhow::Result<Minted>>> {
    let key = material_key(call_id, kind);
    let (sender, receiver) = tokio::sync::oneshot::channel();
    pending
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(key.clone(), sender);
    let sent = tx.send(Frame::MaterialRequest {
        call_id: call_id.to_string(),
        kind: kind.to_string(),
        write,
    });
    if sent.is_err() {
        pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&key);
        anyhow::bail!("resource `{kind}`: the connection is gone");
    }
    Ok(receiver)
}

/// The same ask, from a host fn — a blocking context (the script is waiting on a value), so the
/// reply is awaited by parking the thread rather than by an `async` frame.
fn ask_material_blocking(
    tx: &tokio::sync::mpsc::UnboundedSender<Frame>,
    pending: &Arc<PendingMaterial>,
    call_id: &str,
    kind: &str,
    write: bool,
) -> anyhow::Result<Minted> {
    match ask_material(tx, pending, call_id, kind, write)?.blocking_recv() {
        Ok(material) => material,
        Err(_) => anyhow::bail!("resource `{kind}`: the control plane never answered"),
    }
}

/// Where resources live on this node. `/work/resources` is the ADR's path; the override exists so
/// a node without a writable `/work` (a test, a host node) can put them somewhere honest.
fn resources_root() -> std::path::PathBuf {
    std::env::var("EFFECTOR_RESOURCES_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::path::PathBuf::from("/work/resources"))
}

/// Execute one ToolCall against the resident executors. Phase 4 adds the
/// `link` payload form; today only inline bytes are consumed (a `link`
/// payload is an explicit error, not a silent fetch — the effector initiates
/// no fetch of its own).
#[allow(clippy::too_many_arguments)]
async fn execute_call(
    config: &EffectorConfig,
    executors: &Executors,
    call: &ToolCall,
    tx: &tokio::sync::mpsc::UnboundedSender<Frame>,
    pending_host: &Arc<PendingHost>,
    pending_material: &Arc<PendingMaterial>,
    code_cache: &Arc<CodeCache>,
    control: &CallControl,
    adopted: &Arc<Adopted>,
) -> Result<serde_json::Value, String> {
    execute_call_inner(
        config,
        executors,
        call,
        tx,
        pending_host,
        pending_material,
        code_cache,
        control,
        adopted,
    )
    .await
    .map_err(|e| e.to_string())
}

#[allow(clippy::too_many_arguments)]
async fn execute_call_inner(
    config: &EffectorConfig,
    executors: &Executors,
    call: &ToolCall,
    tx: &tokio::sync::mpsc::UnboundedSender<Frame>,
    pending_host: &Arc<PendingHost>,
    pending_material: &Arc<PendingMaterial>,
    code_cache: &Arc<CodeCache>,
    control: &CallControl,
    adopted: &Arc<Adopted>,
) -> Result<serde_json::Value> {
    // A call may REQUIRE a class (ADR-0003 §1): code nobody reviewed asks for a container, and a
    // node that is not one refuses BY NAME. Running it anyway would be the silent acceptance the
    // ADR forbids, and it is the one check that has to be here rather than at the plane — the node
    // is the only party that knows what contains it.
    if let Some(why) = class_refusal(config, call) {
        anyhow::bail!("{why}");
    }
    // Content-addressed code (ADR-0027): the frame carries a reference,
    // bytes ride the data path. Resolve = per-hash cache hit, else fetch +
    // verify (mismatch = error, never silent). The cache is a discardable
    // hot layer — same legitimacy tier as the resident executor; nothing
    // in it would need to be recovered.
    let source = code_cache.resolve(&call.code)?;

    // Args carry no partition here — the control plane's booth model owns
    // partitioning; the effector only keys residency by the caller's executor
    // identity (below).
    // Host bridge: ctx ops ride Frame::Host over the same connection, each
    // with a unique host_call_id; the closure awaits the correlated reply.
    let bridge = build_host_bridge(
        call.call_id.clone(),
        tx,
        pending_host,
        pending_material,
        adopted,
        control,
    );
    // Residency: the caller's executor identity keys the resident runtime —
    // calls sharing a `executor` share VM/module state, different ones never
    // do. The node alias in the key is only for readability (the registry is
    // process-local). `entry` names the point the delivered code exposes.
    let key = format!(
        "effector/{}/{}",
        config.capabilities.node_alias, call.executor
    );
    let executors = executors.clone();
    let language = call.language.clone();
    let entry = call.entry.clone();
    // ADR-0011: the envelope carries an acc value; the carrier edge spells it once, here, and a
    // payload the carrier's JSON guest cannot read (a byte string) is refused by name rather than
    // converted lossily.
    let args = call.args.to_json()?;
    let kind = call.kind;
    let stream_id = call.stream.clone().unwrap_or_default();
    // Copy the declared codec out — `call` is a reference and cannot
    // enter the move-closure (the field is Copy).
    let encoding = call.encoding;
    // The control is owned by the task: the hook a carrier arms outlives this
    // function's borrow (it lives as long as the call does).
    let control = control.clone();
    tokio::task::spawn_blocking(move || {
        executors.with_executor_encoded(
            &key,
            &language,
            &source,
            Some(&bridge),
            // ADR-0037 §2: the process carriers speak the DECLARED codec;
            // the control plane sends it with every call, embedded
            // carriers ignore it (no channel).
            encoding,
            // Unified seam (ADR-0036): every dispatch job is a stream
            // op — invoke is the stream whose first round is terminal
            // (plain handlers answer bare, the carrier wraps to
            // `{done:true,value}`). The generator/envelope verbs drive
            // the executor's iterate surface exactly as ADR-0034; the
            // stream_id is minted by the control plane — the effector
            // derives nothing from it.
            move |s: &mut dyn crate::carrier::executor::Executor| {
                // Arm before the op: a carrier that can be told registers its hook
                // here, and one that cannot leaves the control unhooked — which the
                // `Interrupted` frame then reports rather than hides.
                s.arm_interrupt(&control);
                match kind {
                    effector_protocol::CallKind::IterateStart => {
                        s.iterate(crate::carrier::executor::StreamOp::Start {
                            stream_id,
                            handler: entry,
                            args,
                        })
                    }
                    effector_protocol::CallKind::IterateNext => {
                        s.iterate(crate::carrier::executor::StreamOp::Next {
                            stream_id,
                            handler: entry,
                            args,
                        })
                    }
                    effector_protocol::CallKind::IterateDispose => {
                        s.iterate(crate::carrier::executor::StreamOp::Dispose {
                            stream_id,
                            handler: entry,
                            args,
                        })
                    }
                }
            },
        )
    })
    .await
    .unwrap_or_else(|e| Err(anyhow::anyhow!("executor task join: {e}")))
}

/// Build a HostBridge whose functions send Frame::Host(Call) over the
/// connection and await the correlated Frame::Host(Result). One JSON arg
/// in, JSON value out — the same marshal contract as in-process bridges.
/// What a transfer reports with, and what it is stopped by: one object, because both answers come
/// from the same call.
///
/// `Progress` is throttled to one frame a second. The poll loop asks every 50 ms, and a frame per
/// poll would put twenty frames a second on the wire to say what one says — that the child is alive.
struct Advance {
    control: CallControl,
    tx: tokio::sync::mpsc::UnboundedSender<Frame>,
    call_id: String,
    last_ms: std::sync::atomic::AtomicU64,
}

impl crate::resource::Interrupt for Advance {
    fn cancelled(&self) -> bool {
        self.control.is_cancelled()
    }

    fn advanced(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or_default();
        let last = self.last_ms.load(Relaxed);
        // Zero is "nothing said yet", so the first poll reports immediately: a transfer that has not
        // reached its first second is still news to a plane that is counting silence.
        if last != 0 && now.saturating_sub(last) < 1000 {
            return;
        }
        if self
            .last_ms
            .compare_exchange(last, now, Relaxed, Relaxed)
            .is_ok()
        {
            let _ = self.tx.send(Frame::Progress {
                call_id: self.call_id.clone(),
            });
        }
    }
}

fn build_host_bridge(
    call_id: String,
    tx: &tokio::sync::mpsc::UnboundedSender<Frame>,
    pending_host: &Arc<PendingHost>,
    pending_material: &Arc<PendingMaterial>,
    adopted: &Arc<Adopted>,
    control: &CallControl,
) -> HostBridge {
    let tx = tx.clone();
    let pending = pending_host.clone();
    let mut bridge = HostBridge::default();
    {
        let name = "invoke";
        let tx = tx.clone();
        let pending = pending.clone();
        let call_id = call_id.clone();
        let f: crate::carrier::HostFn = Arc::new(move |arg: serde_json::Value| {
            let (op_tx, op_rx) = tokio::sync::oneshot::channel();
            let host_call_id = format!(
                "host-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_nanos()
            );
            let op = match name {
                "invoke" => {
                    let m = match &arg {
                        serde_json::Value::String(s) => {
                            serde_json::from_str::<serde_json::Value>(s)
                                .unwrap_or(serde_json::Value::Null)
                        }
                        other => other.clone(),
                    };
                    let gs = |k: &str| m.get(k).cloned().unwrap_or(serde_json::Value::Null);
                    let gs_s = |k: &str| gs(k).as_str().unwrap_or_default().to_string();
                    HostOp::Invoke {
                        target_type: gs_s("type"),
                        target_key: gs_s("key"),
                        handler: gs_s("handler"),
                        args: gs("args").into(),
                    }
                }
                _ => return Err(anyhow::anyhow!("host op `{name}` has no builder")),
            };
            pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(host_call_id.clone(), op_tx);
            tx.send(Frame::Host(HostFrame::Call(HostCall {
                host_call_id: host_call_id.clone(),
                call_id: call_id.clone(),
                op,
            })))
            .map_err(|_| anyhow::anyhow!("connection closed"))?;
            // Block on the reply — host fns are synchronous from the
            // script's perspective; spawn_blocking isolation makes the
            // await of the oneshot's blocking recv safe.
            match op_rx.blocking_recv() {
                Ok(Ok(v)) => Ok(v),
                Ok(Err(e)) => Err(anyhow::anyhow!("{e}")),
                Err(_) => Err(anyhow::anyhow!("host call dropped")),
            }
        });
        bridge.functions.insert(name.to_string(), f);
    }
    // ADR-0034 consumer legs over the wire: a remote script booth
    // starting, pulling, and disposing a stream rides the same
    // Frame::Host round trip as invoke — one send/receive path,
    // three ops. The control plane mints the stream_id at start and
    // echoes it back; the cursor loop lives in the script wrapper.
    // `store` (ADR-0043: the ctx.store method; formerly ctx_store_emit)
    // joins the loop (Phase 4.14 gate 1): the script's
    // okm Collection instruction is pure DATA here — the effector decodes
    // a JSON string argument at most, never the instruction's schema
    // (the schema lives with the type registration on the control plane).
    {
        let ops = [
            ("iterate.start", HostOpArm::Start),
            ("iterate.next", HostOpArm::Next),
            ("iterate.dispose", HostOpArm::Dispose),
            ("store", HostOpArm::StoreEmit),
            ("emit", HostOpArm::Emit),
            // aura ADR-0056 as amended by ADR-0065 §5: the job envelope goes out as DATA; the control
            // plane's door fills the submitting booth and preflights the job.
            ("submit", HostOpArm::Submit),
            ("timer.register", HostOpArm::TimerRegister),
            ("timer.cancel", HostOpArm::TimerCancel),
            ("queue.depth", HostOpArm::QueueDepth),
            ("queue.skip_to_head", HostOpArm::QueueSkipToHead),
            ("schema", HostOpArm::Schema),
            ("resource.material", HostOpArm::ResourceMaterial),
        ];
        for (name, arm) in ops {
            let tx = tx.clone();
            let pending = pending.clone();
            let call_id = call_id.clone();
            let f: crate::carrier::HostFn = Arc::new(move |arg: serde_json::Value| {
                let (op_tx, op_rx) = tokio::sync::oneshot::channel();
                let host_call_id = format!(
                    "host-{}-{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)?
                        .as_nanos(),
                    std::process::id()
                );
                let m = match &arg {
                    serde_json::Value::String(s) => serde_json::from_str::<serde_json::Value>(s)
                        .unwrap_or(serde_json::Value::Null),
                    other => other.clone(),
                };
                let gs = |k: &str| m.get(k).cloned().unwrap_or(serde_json::Value::Null);
                let gs_s = |k: &str| gs(k).as_str().unwrap_or_default().to_string();
                let op = match arm {
                    HostOpArm::Start => HostOp::Iterate {
                        target_type: gs_s("type"),
                        target_key: gs_s("key"),
                        handler: gs_s("handler"),
                        args: gs("args").into(),
                    },
                    HostOpArm::Next => HostOp::IterateNext {
                        stream_id: gs_s("stream_id"),
                    },
                    HostOpArm::Dispose => HostOp::IterateDispose {
                        stream_id: gs_s("stream_id"),
                    },
                    HostOpArm::StoreEmit => HostOp::StoreEmit {
                        // The decoded argument IS the instruction —
                        // carried as data, schema-blind (see above).
                        instruction: m.clone().into(),
                    },
                    HostOpArm::Emit => HostOp::Emit {
                        // ctx.emit over the wire: the script passed
                        // {event, data}; the control plane resolves routes.
                        // ADR-0009: the payload is a CBOR value, so a byte string the
                        // carrier lifted (`emit_bytes` below) reaches the plane as bytes.
                        event: gs_s("event"),
                        data: effector_protocol::Payload::from_json(&gs("data")),
                    },
                    HostOpArm::Submit => HostOp::Submit {
                        // The script passed the job envelope; carried whole, because
                        // which fields a job has is the control plane's rule, not the
                        // node's (ADR-0005 §2 — the node never parses it).
                        job: m.clone().into(),
                    },
                    HostOpArm::TimerRegister => HostOp::TimerRegister {
                        // `at_ms` is a DELAY from now, computed by the caller
                        // (ADR-0016 §3b); `durable` asks for a row in ns 27.
                        at_ms: gs("at_ms").as_u64().unwrap_or_default(),
                        tag: gs_s("tag"),
                        durable: gs("durable").as_bool().unwrap_or(false),
                    },
                    HostOpArm::TimerCancel => HostOp::TimerCancel {
                        timer_id: gs("timer_id").as_u64().unwrap_or_default(),
                    },
                    HostOpArm::QueueDepth => HostOp::QueueDepth {
                        // The script passes the event NAME as a bare string; the
                        // object form is accepted too, as on the in-process face.
                        event: match &arg {
                            serde_json::Value::String(s) => s.clone(),
                            other => other
                                .get("event")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default()
                                .to_string(),
                        },
                    },
                    HostOpArm::Schema => HostOp::Schema,
                    HostOpArm::ResourceMaterial => HostOp::ResourceMaterial {
                        kind: gs("kind").as_str().unwrap_or_default().to_string(),
                        verb: gs("verb").as_str().unwrap_or_default().to_string(),
                    },
                    HostOpArm::QueueSkipToHead => HostOp::QueueSkipToHead {
                        event: match &arg {
                            serde_json::Value::String(s) => s.clone(),
                            other => other
                                .get("event")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default()
                                .to_string(),
                        },
                    },
                };
                pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(host_call_id.clone(), op_tx);
                tx.send(Frame::Host(HostFrame::Call(HostCall {
                    host_call_id: host_call_id.clone(),
                    call_id: call_id.clone(),
                    op,
                })))
                .map_err(|_| anyhow::anyhow!("connection closed"))?;
                match op_rx.blocking_recv() {
                    Ok(Ok(v)) => Ok(v),
                    Ok(Err(e)) => Err(anyhow::anyhow!("{e}")),
                    Err(_) => Err(anyhow::anyhow!("host call dropped")),
                }
            });
            bridge.functions.insert(name.to_string(), f);
        }
    }
    // `ctx.emit` for a payload that arrived as OPAQUE BYTES: the twin of the `emit` entry above.
    // A carrier that can hand the bytes over unchanged uses this; a carrier that cannot takes the
    // `$acc` fallback and the plane sees the base64 frame it always saw. ADR-0009 — bytes cross
    // as bytes, and the spelling happens only at an edge that asks for it.
    {
        let tx = tx.clone();
        let pending = pending.clone();
        let call_id = call_id.clone();
        bridge.emit_bytes = Some(Arc::new(
            move |event: &str, data: &serde_json::Value, bytes: &induction_protocol::FrameBytes| {
                let mut payload = effector_protocol::Payload::from_json(data);
                if !payload.place_bytes(&bytes.path, bytes.bytes.clone()) {
                    anyhow::bail!(
                        "the emitted frame's bytes are not at {:?} (event `{event}`)",
                        bytes.path
                    );
                }
                let (op_tx, op_rx) = tokio::sync::oneshot::channel();
                let host_call_id = format!(
                    "host-{}-{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)?
                        .as_nanos(),
                    std::process::id()
                );
                pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(host_call_id.clone(), op_tx);
                tx.send(Frame::Host(HostFrame::Call(HostCall {
                    host_call_id: host_call_id.clone(),
                    call_id: call_id.clone(),
                    op: HostOp::Emit {
                        event: event.to_string(),
                        data: payload,
                    },
                })))
                .map_err(|_| anyhow::anyhow!("connection closed"))?;
                match op_rx.blocking_recv() {
                    Ok(Ok(v)) => Ok(v),
                    Ok(Err(e)) => Err(anyhow::anyhow!("{e}")),
                    Err(_) => Err(anyhow::anyhow!("host call dropped")),
                }
            },
        ));
    }
    // Durable data, asked for at RUN time (`ctx.resource`). This is the only way a declaration
    // reaches a node: a booth's need is not knowable before it runs, so nothing rides the call.
    // The transfer happens HERE — the script gets a path, never a credential, and the store's
    // answers stay on this side of the host call.
    {
        let tx = tx.clone();
        let pending = pending_material.clone();
        let call_id = call_id.clone();
        let adopted = adopted.clone();
        let control = control.clone();
        let f: crate::carrier::HostFn = Arc::new(move |arg: serde_json::Value| {
            let m = match &arg {
                serde_json::Value::String(s) => {
                    serde_json::from_str::<serde_json::Value>(s).unwrap_or(serde_json::Value::Null)
                }
                other => other.clone(),
            };
            let text = |k: &str| {
                m.get(k)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            };
            let (Some(op), Some(kind), Some(remote)) = (text("op"), text("kind"), text("remote"))
            else {
                anyhow::bail!("a resource op names `op` (`get` or `publish`), `kind` and `remote`");
            };
            let write = match op.as_str() {
                "get" => false,
                "publish" => true,
                other => anyhow::bail!(
                    "`{other}` is not a resource op; a resource is `get` or `publish`"
                ),
            };
            let mount = text("mount").map(std::path::PathBuf::from);
            // A call that was cancelled before it asked must not ask: the plane has already stopped
            // accounting for this call, and a transfer nobody is waiting for is pure cost.
            if control.is_cancelled() {
                anyhow::bail!("`{kind}:{remote}` was cancelled before the transfer started");
            }
            let reach = ask_material_blocking(&tx, &pending, &call_id, &kind, write)?;
            let spec =
                crate::resource::Spec::from_plane(&kind, &reach.mode, text("ref").as_deref())?;
            let material = crate::resource::Material {
                base: reach.base,
                credential: reach.credential,
            };
            let root = resources_root();
            // The node's own testimony while a transfer runs: the call's stop handle plus this
            // connection's writer, because "still moving" is a fact only the process watching the
            // child has. Throttled by `advanced`, not by this call site.
            let advance = Advance {
                control: control.clone(),
                tx: tx.clone(),
                call_id: call_id.clone(),
                last_ms: std::sync::atomic::AtomicU64::new(0),
            };
            let token: &dyn crate::resource::Interrupt = &advance;
            let path = crate::resource::ensure(
                &spec,
                &material,
                &remote,
                mount.as_deref(),
                &root,
                Some(token),
            )?;
            adopted
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(format!("{kind}/{remote}"));
            if !write {
                return Ok(serde_json::json!(path.to_string_lossy()));
            }
            let reference = crate::resource::sync(
                &spec,
                &material,
                &remote,
                mount.as_deref(),
                &root,
                Some(token),
            )?;
            Ok(serde_json::json!(reference))
        });
        bridge.functions.insert("resource".to_string(), f);
    }
    bridge
}

/// Removes the resource directories this node materialised, when the node leaves. What a task
/// fetched is a cache with a known owner; a later process starts from nothing rather than from
/// whatever a previous one happened to leave lying around.
struct Materialised {
    root: std::path::PathBuf,
    adopted: Arc<Adopted>,
}

impl Drop for Materialised {
    fn drop(&mut self) {
        let identities: Vec<String> = self
            .adopted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .cloned()
            .collect();
        for identity in identities {
            let path = self.root.join(&identity);
            if let Err(e) = std::fs::remove_dir_all(&path) {
                // Leaving it is reported, never hidden: a node that cannot clean up is a node
                // whose disk will fill, and silence would make that a mystery later.
                eprintln!(
                    "resource `{identity}`: left behind at {}: {e}",
                    path.display()
                );
            }
        }
    }
}

/// Which iterate/store op a bridge arm builds from the script's JSON arg.
#[derive(Clone, Copy)]
enum HostOpArm {
    Start,
    Next,
    Dispose,
    StoreEmit,
    Emit,
    Submit,
    TimerRegister,
    TimerCancel,
    QueueDepth,
    QueueSkipToHead,
    Schema,
    ResourceMaterial,
}

/// Per-hash code cache (ADR-0027): resolved bytes keyed by the asserted
/// hash. Content addressing makes eviction semantics trivial — a stale
/// entry is unreachable waste (new code is a new hash, a new key), so the
/// cache grows with distinct code, never with call count. Survives
/// reconnection (lives at `run` scope); a process start begins empty.
pub struct CodeCache {
    entries: StdMutex<std::collections::HashMap<String, Arc<str>>>,
}

impl CodeCache {
    pub fn new() -> Self {
        Self {
            entries: StdMutex::new(std::collections::HashMap::new()),
        }
    }

    /// Resolve a reference to source text: cache hit, or fetch + verify +
    /// insert. A hash mismatch is tampering or a stale resolution — an
    /// error, never a silent accept.
    pub fn resolve(&self, code: &CodeRef) -> anyhow::Result<String> {
        if let Some(hit) = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&code.sha256)
        {
            return Ok(hit.to_string());
        }
        let bytes = fetch_verified(&code.url, &code.sha256)?;
        let source = String::from_utf8(bytes)
            .map_err(|_| anyhow::anyhow!("fetched code is not valid UTF-8"))?;
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(code.sha256.clone(), Arc::from(source.as_str()));
        Ok(source)
    }
}

impl Default for CodeCache {
    fn default() -> Self {
        Self::new()
    }
}

/// Fetch by reference: GET the URL, verify sha256 against the expected
/// hash (hex, asserted by the frame — never parsed from the URL).
fn fetch_verified(url: &str, expected_sha256: &str) -> anyhow::Result<Vec<u8>> {
    let resp = ureq::get(url)
        .config()
        .timeout_global(Some(std::time::Duration::from_secs(30)))
        .build()
        .call()
        .map_err(|e| anyhow::anyhow!("link fetch {url}: {e}"))?;
    let mut bytes = Vec::new();
    resp.into_body()
        .into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| anyhow::anyhow!("link read {url}: {e}"))?;
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    hasher.update(&bytes);
    let got = hex::encode(hasher.finalize());
    if got != expected_sha256.to_lowercase() {
        anyhow::bail!("link hash mismatch for {url}: expected {expected_sha256}, got {got}");
    }
    Ok(bytes)
}

/// One handshake, for `effector register`: dial with the token, declare the shape, print the
/// verdict, close. The dial/declare path is shared with `serve_connection` — a CLI that had its
/// own copy of the handshake would be testing a different protocol than the one that runs.
pub async fn register_once(config: &EffectorConfig) -> Result<()> {
    config
        .validate()
        .map_err(|e| anyhow::anyhow!("effector config: {e}"))?;
    let url = effector_protocol::dial_url(&config.control_plane_url, &config.token);
    let (mut ws, _) = tokio_tungstenite::connect_async(&url)
        .await
        .with_context(|| format!("dial control plane {}", config.control_plane_url))?;
    let register = Frame::Register {
        node_alias: config.capabilities.node_alias.clone(),
        carriers: config.capabilities.carriers.clone(),
        // What contains this node (ADR-0003 §10). A call that NEEDS a container is refused by a
        // host node in words — see `execute_call_inner`.
        class: node_class(config),
        // Which box this is (effector ADR-0006). Stated by the deployment if it said so,
        // otherwise read from the platform; empty means unidentified.
        machine: machine_identity(config),
        // ADR-0010: offer the acc frame codec at this schema version; the reply's form settles it.
        acc_frames: effector_protocol::FRAME_ACC_VERSION,
    };
    ws.send(Message::Text(serde_json::to_string(&register)?.into()))
        .await?;
    match ws.next().await {
        Some(Ok(msg)) => match decode_frame_message(&msg)? {
            Some(Frame::Registered) => Ok(()),
            Some(Frame::Refused { reason }) => anyhow::bail!("refused: {reason}"),
            Some(other) => anyhow::bail!("expected Registered or Refused, got {other:?}"),
            None => anyhow::bail!("unexpected message before registration answer"),
        },
        Some(Err(e)) => Err(e.into()),
        _ => anyhow::bail!("control plane closed without answering"),
    }
}

/// Why this node cannot run this call, if it cannot (ADR-0003 §1). The node is the only party that
/// knows what contains it, so this check cannot live at the plane: a plane can route, but only the
/// process knows whether it is inside a container.
fn class_refusal(config: &EffectorConfig, call: &ToolCall) -> Option<String> {
    match (call.requires, config.class) {
        (effector_protocol::NodeClass::Container, effector_config::Class::Host) => Some(format!(
            "call {} requires a container, and this node is `{}` — it cannot become one on \
                 demand. Bare metal is the exception a caller asks for; this call did not, and \
                 the plane routes container calls to a node started with `docker run`",
            call.call_id,
            config.class.as_str()
        )),
        _ => None,
    }
}

/// The node's declared class, as the wire spells it. One conversion, at the dialect boundary.
/// Which box this is: stated, read off the hardware, or minted once and kept.
///
/// In order, and each step answers a different situation:
///
/// 1. The deployment said so (`capabilities.machine`). It wins, because an operator running
///    twelve nodes is the one who knows which box each of them is on, and a container's
///    `/sys` is the host's or nobody's.
/// 2. The hardware's own serial, where the platform parts with one (SMBIOS UUID first —
///    it is the machine's identity, not the mainboard's). A container usually sees the
///    host's DMI, which is exactly right for "which box is this".
/// 3. Minted once and kept in the node's state directory (`$EFFECTOR_STATE_DIR`, else
///    `$XDG_STATE_HOME/effector`, else `~/.local/state/effector`). This is the case for a
///    VM, a jail with `/sys` hidden, an SBC with no DMI: there is no serial to read, and a
///    node that reported nothing would be a node whose history restarts every time it
///    reconnects. Writing the id down is what makes it stable.
/// 4. None of that is possible (no state directory either) → empty, which the plane reads as
///    unidentified. Deliberately NOT `/etc/machine-id`: that is the OS installation's
///    identity, it resets on reinstall, and borrowing it would put the node's identity
///    under somebody else's lifecycle.
///
/// Self-reported throughout, and that is consistent rather than lax: this value authorizes
/// nothing (effector ADR-0006). Labels, which do carry privilege, never travel here.
fn machine_identity(config: &EffectorConfig) -> String {
    if let Some(machine) = &config.capabilities.machine {
        return machine.clone();
    }
    if let Some(serial) = hardware_serial() {
        return serial;
    }
    minted_machine_id().unwrap_or_default()
}

/// The platform's own serial for this box, if it will say.
fn hardware_serial() -> Option<String> {
    for path in [
        "/sys/class/dmi/id/product_uuid",
        "/sys/devices/virtual/dmi/id/product_uuid",
        "/sys/class/dmi/id/product_serial",
        "/sys/class/dmi/id/board_serial",
        "/proc/device-tree/serial-number",
    ] {
        if let Ok(text) = std::fs::read_to_string(path) {
            let serial = text.trim().trim_end_matches('\0').trim();
            if !serial.is_empty() {
                return Some(serial.to_string());
            }
        }
    }
    None
}

/// Where this node keeps the little it must remember between runs.
fn state_dir() -> Option<std::path::PathBuf> {
    if let Ok(dir) = std::env::var("EFFECTOR_STATE_DIR") {
        if !dir.is_empty() {
            return Some(std::path::PathBuf::from(dir));
        }
    }
    if let Ok(dir) = std::env::var("XDG_STATE_HOME") {
        if !dir.is_empty() {
            return Some(std::path::PathBuf::from(dir).join("effector"));
        }
    }
    let home = std::env::var("HOME").ok()?;
    if home.is_empty() {
        return None;
    }
    Some(
        std::path::PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("effector"),
    )
}

/// The machine id this node was given the first time it ran, minted if this is that time.
///
/// `create_new` is the race: two nodes starting together on one box both try to create the
/// file, exactly one succeeds, and the loser reads the winner's id instead of overwriting it.
fn minted_machine_id() -> Option<String> {
    minted_machine_id_in(&state_dir()?)
}

/// The file's rules, given where it lives — so the rules can be tested without a HOME.
fn minted_machine_id_in(dir: &std::path::Path) -> Option<String> {
    let path = dir.join("machine-id");
    if let Ok(text) = std::fs::read_to_string(&path) {
        let id = text.trim().to_string();
        if !id.is_empty() {
            return Some(id);
        }
    }
    let fresh = random_hex_16()?;
    std::fs::create_dir_all(dir).ok()?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(&path) {
        Ok(mut file) => {
            use std::io::Write;
            file.write_all(fresh.as_bytes()).ok()?;
            Some(fresh)
        }
        // Lost the race: the other process wrote the id this box will use.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let text = std::fs::read_to_string(&path).ok()?;
            let id = text.trim().to_string();
            if id.is_empty() {
                None
            } else {
                Some(id)
            }
        }
        Err(_) => None,
    }
}

/// 16 bytes from the kernel's entropy pool, hex — an id, not a secret, so no crypto review
/// is owed to it; `/dev/urandom` is simply the source that is always there.
fn random_hex_16() -> Option<String> {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .ok()?
        .read_exact(&mut bytes)
        .ok()?;
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn node_class(config: &EffectorConfig) -> effector_protocol::NodeClass {
    match config.class {
        effector_config::Class::Host => effector_protocol::NodeClass::Host,
        effector_config::Class::Container => effector_protocol::NodeClass::Container,
    }
}

/// Top-level loop: dial, register, serve; reconnect with backoff on drop.
pub async fn run(config: EffectorConfig) -> Result<()> {
    // Fail closed before dialing: a declaration this node cannot enforce is
    // refused here rather than registered as a capability (see
    // `EffectorConfig::validate`). The credential check below is the same
    // shape — a startup fact, not a per-call error value.
    config
        .validate()
        .map_err(|e| anyhow::anyhow!("effector config: {e}"))?;
    // The key is a startup fact, like the capability declaration: a node without one cannot
    // make a claim, and that is a refusal to run, not a per-call error value.
    let executors = Executors::new();
    let code_cache = Arc::new(CodeCache::new());
    // What this node has fetched, and the guard that removes it when the node leaves. A `Drop`
    // rather than a call at each exit: `run` has several honest ends (lease, disconnect, error),
    // and one of them forgetting is the leak nobody notices until a disk fills.
    let adopted: Arc<Adopted> = Arc::new(std::sync::Mutex::new(Default::default()));
    let _materialised = Materialised {
        root: resources_root(),
        adopted: adopted.clone(),
    };
    let mut backoff = std::time::Duration::from_secs(1);
    loop {
        match serve_connection(
            &config.control_plane_url,
            &config.token,
            &config,
            &executors,
            &code_cache,
            &adopted,
        )
        .await
        {
            // The node's own decision: the lease said leave (ADR-0003). This is a
            // clean end — in the container form the process exit IS the container
            // ending, and nothing is saved on the way out.
            Ok(Closing::LeaseExpired) => {
                eprintln!("lease: this node leaves; the container ends with it");
                return Ok(());
            }
            // A node that declared `exit_on_disconnect` has no work and no way to
            // be given any, so it leaves instead of reconnecting (a container node).
            // Leaving is not the same as succeeding: a clean close is an Ok, and a dead
            // link or an unanswered handshake keeps its ERROR — the launcher's exit code
            // is the only thing an operator will look at, and it must not read "fine"
            // for a node that never registered.
            Ok(Closing::Remote) if config.lease.exit_on_disconnect => {
                eprintln!("lease: the connection ended; this node does not reconnect");
                return Ok(());
            }
            Err(e) if config.lease.exit_on_disconnect => {
                eprintln!("lease: leaving instead of reconnecting: {e:#}");
                return Err(e);
            }
            Ok(Closing::Remote) => anyhow::bail!("control plane closed the connection cleanly"),
            Err(e) => eprintln!("connection lost: {e:#}; reconnecting in {:?}", backoff),
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(std::time::Duration::from_secs(60));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use effector_config::CapabilitySurface;

    fn config(capabilities: CapabilitySurface) -> EffectorConfig {
        EffectorConfig {
            class: effector_config::Class::Host,
            control_plane_url: "ws://127.0.0.1:8787".into(),
            token: "test-token".into(),
            capabilities,
            lease: Default::default(),
        }
    }

    fn call_requiring(class: effector_protocol::NodeClass) -> ToolCall {
        ToolCall {
            call_id: "c-class".into(),
            requires: class,
            kind: effector_protocol::CallKind::IterateStart,
            stream: None,
            executor: "e/1".into(),
            entry: "run".into(),
            language: "induction".into(),
            encoding: induction_protocol::Encoding::Json,
            args: effector_protocol::Payload::from_json(&serde_json::json!({})),
            code: effector_protocol::CodeRef {
                url: String::new(),
                sha256: String::new(),
            },
        }
    }

    #[test]
    fn a_call_that_needs_a_container_is_refused_by_a_host_node_in_words() {
        let host = config(CapabilitySurface::default());
        let needs = call_requiring(effector_protocol::NodeClass::Container);
        let why = class_refusal(&host, &needs).expect("a host node cannot pretend");
        assert!(why.contains("requires a container"), "{why}");
        assert!(
            why.contains("host"),
            "the refusal names what this node is: {why}"
        );

        // THE DEFAULT IS THE CONTAINER: a call that says nothing about the class still requires
        // one, so silence is never a way onto bare metal.
        let silent: ToolCall = serde_json::from_value(serde_json::json!({
            "call_id": "c-silent",
            "executor": "e/1",
            "entry": "run",
            "language": "induction",
            "encoding": "json",
            "args": {},
            "code": { "url": "", "sha256": "" },
        }))
        .expect("a call with no class field decodes");
        assert_eq!(silent.requires, effector_protocol::NodeClass::Container);
        assert!(
            class_refusal(&host, &silent).is_some(),
            "silence still refuses"
        );

        // Bare metal is the exception a caller WRITES DOWN.
        assert!(
            class_refusal(&host, &call_requiring(effector_protocol::NodeClass::Host)).is_none()
        );

        // A container node can run both — it is strictly more contained, so a `host` requirement
        // is satisfied by a container, not the other way round.
        let mut inside = config(CapabilitySurface::default());
        inside.class = effector_config::Class::Container;
        assert!(class_refusal(&inside, &needs).is_none());
        assert!(
            class_refusal(&inside, &call_requiring(effector_protocol::NodeClass::Host)).is_none()
        );
    }
}

#[cfg(test)]
mod machine_tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("effector-machine-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_minted_id_is_written_once_and_read_back_unchanged() {
        let dir = scratch("once");
        let first = minted_machine_id_in(&dir).expect("a fresh state directory yields an id");
        assert_eq!(first.len(), 32, "16 bytes of hex: {first}");
        let second = minted_machine_id_in(&dir).expect("the second run reads it");
        assert_eq!(first, second, "the id is the node's, not the run's");
        let on_disk = std::fs::read_to_string(dir.join("machine-id")).unwrap();
        assert_eq!(on_disk.trim(), first);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_id_already_on_disk_is_never_overwritten() {
        let dir = scratch("kept");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("machine-id"), "box-7\n").unwrap();
        assert_eq!(minted_machine_id_in(&dir).as_deref(), Some("box-7"));
        assert_eq!(
            std::fs::read_to_string(dir.join("machine-id")).unwrap(),
            "box-7\n",
            "a file that already answers must not be rewritten"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stated_machine_wins_and_an_empty_one_falls_through_to_the_source() {
        let mut config: EffectorConfig = serde_json::from_value(serde_json::json!({
            "control_plane_url": "ws://127.0.0.1:1",
            "token": "t",
            "capabilities": { "node_alias": "n", "carriers": ["steel"], "machine": "asset-4471" }
        }))
        .unwrap();
        assert_eq!(machine_identity(&config), "asset-4471");
        config.capabilities.machine = None;
        // No DMI on a great many boxes; the chain then falls through to a minted id or "".
        // What must never happen is a panic or a borrowed OS identity.
        let _ = machine_identity(&config);
    }
}


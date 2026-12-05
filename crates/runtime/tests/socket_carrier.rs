//! A booth this host did not start, reached over a socket (ADR-0004 C2).
//!
//! The pipe carrier's whole lifetime story is "the child is ours": `Child` to kill, EOF to
//! notice. A connected booth has neither — so this test pins the two facts that make the shape
//! usable at all: the carrier can speak the SAME induction frames over a stream, and it must not
//! claim to own a process it did not start (the relay and the guest here are the test's, and the
//! carrier's teardown leaves them alone).
//!
//! The relay is standing in for the thing that will own the booth in real deployments — a
//! resident guest serving this socket. It is deliberately dumb: bytes both ways, no protocol.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result,
    clippy::panic_in_result_fn
)]

use effector_runtime::carrier::exec::{Endpoint, InductionExecutor};
use effector_runtime::carrier::executor::{Executor, Executors};
use effector_runtime::carrier::HostBridge;
use serde_json::json;
use std::io::{BufReader, Read, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn bin(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../target/debug/examples/{name}"));
    assert!(
        path.exists(),
        "{name} missing — build it: cargo build -p effector-runtime --examples"
    );
    path.to_str().unwrap().to_string()
}

fn pump(mut from: impl Read, mut to: impl Write) {
    let mut buf = [0u8; 8192];
    loop {
        match from.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if to.write_all(&buf[..n]).is_err() {
                    break;
                }
                let _ = to.flush();
            }
        }
    }
}

#[test]
fn a_booth_across_a_socket_speaks_the_same_frames() {
    let sock = PathBuf::from(format!("/tmp/eff-sock-{}.s", std::process::id()));
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock).expect("bind");

    // The thing this host does NOT own: a guest process plus whatever serves its socket. In a
    // real deployment that is a resident booth; here it is a relay the test keeps.
    let mut child = Command::new(bin("induction_loop"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn the guest");
    let mut to_guest = child.stdin.take().expect("stdin");
    let from_guest = child.stdout.take().expect("stdout");
    // The listener is served from its own thread: `accept` blocks, and the carrier only connects
    // once the call below runs — serving it here would wait forever on the thing we are waiting to
    // start. (That is the shape a resident booth has too: it is listening before anyone dials.)
    std::thread::spawn(move || {
        let (conn, _) = listener.accept().expect("a connection");
        let up = conn.try_clone().expect("clone");
        let down = conn.try_clone().expect("clone");
        std::thread::spawn(move || pump(BufReader::new(from_guest), up));
        pump(BufReader::new(down), &mut to_guest);
    });

    let s = Executors::new();
    let bridge = HostBridge::default();
    let out = s
        .with_executor(
            "box/sock",
            "induction-socket",
            sock.to_str().unwrap(),
            Some(&bridge),
            |sess| sess.call("echo", &json!({ "say": "across the socket" })),
        )
        .expect("the socket carrier answers");
    assert_eq!(
        out["echoed"]["say"], "across the socket",
        "the same frames, a different transport: {out}"
    );

    // Teardown must leave a guest it never started alone. If the carrier killed the relay or
    // the child here, the socket would be gone and this would fail — the point of `child: None`.
    drop(s);
    assert!(sock.exists(), "the carrier does not own the booth's lifetime");
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_file(&sock);
}
/// A connected booth is held by a LEASE, not by a descriptor (ADR-0004 C2). Two facts make the
/// shape usable, and they are each other's premise: an idle connection is RELEASED (so a
/// resident booth can reap what it kept for this client), and the next call DIALS AGAIN (an
/// expiry nobody follows with a dial is a carrier that works once).
///
/// The relay here plays the resident booth: it accepts in a loop and starts a fresh guest per
/// connection, which is what lets it tell the test *when* each connection ended.
#[test]
fn a_lease_releases_an_idle_connection_and_the_next_call_dials_again() {
    let sock = PathBuf::from(format!("/tmp/eff-lease-{}.s", std::process::id()));
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock).expect("bind");

    let dials = Arc::new(AtomicUsize::new(0));
    let closed = Arc::new(AtomicUsize::new(0));
    {
        let (dials, closed) = (dials.clone(), closed.clone());
        std::thread::spawn(move || loop {
            let Ok((conn, _)) = listener.accept() else {
                return;
            };
            dials.fetch_add(1, Ordering::SeqCst);
            let mut child = Command::new(bin("induction_loop"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn the guest");
            let mut to_guest = child.stdin.take().expect("stdin");
            let from_guest = child.stdout.take().expect("stdout");
            let up = conn.try_clone().expect("clone");
            let down = conn.try_clone().expect("clone");
            let closed = closed.clone();
            std::thread::spawn(move || pump(BufReader::new(from_guest), up));
            // This end returns when the PEER closes, which is exactly what the lease does.
            pump(BufReader::new(down), &mut to_guest);
            closed.fetch_add(1, Ordering::SeqCst);
            let _ = child.kill();
            let _ = child.wait();
        });
    }

    let lease = Duration::from_millis(200);
    let bridge = HostBridge::default();
    let mut exec = InductionExecutor::open(
        Endpoint::Connect {
            path: &sock,
            lease: Some(lease),
            deadline: None,
        },
        Some(&bridge),
        induction_protocol::Encoding::Json,
    )
    .expect("dial the booth");

    let out = exec
        .call("echo", &json!({ "say": "before the lease" }))
        .expect("the socket carrier answers");
    assert_eq!(out["echoed"]["say"], "before the lease");
    assert_eq!(dials.load(Ordering::SeqCst), 1, "one connection so far");

    // Nothing calls: the connection must go away on its own, before anything tries to use it
    // again. (If the release only happened on the next call, the booth would keep the state
    // for a client that is already gone.)
    let deadline = Instant::now() + lease * 10;
    while closed.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        closed.load(Ordering::SeqCst),
        1,
        "the idle connection was released by the lease"
    );

    let out = exec
        .call("echo", &json!({ "say": "after the lease" }))
        .expect("the next call dials again");
    assert_eq!(out["echoed"]["say"], "after the lease");
    assert_eq!(
        dials.load(Ordering::SeqCst),
        2,
        "the expired lease was followed by a dial"
    );

    drop(exec);
    assert!(sock.exists(), "the carrier does not own the booth's lifetime");
    let _ = std::fs::remove_file(&sock);
}

/// The resident booth (ADR-0004 C2's other end): a process that outlives the connections it
/// serves, holding nothing across them.
///
/// The lease and this shape are one mechanism seen from two sides. The carrier releases an idle
/// connection; the booth's per-connection state dies with it; the next call dials and gets a
/// guest that starts from nothing. `bump` answering 1 twice is that chain, end to end — a
/// process-wide counter would answer 2 the second time and look perfectly healthy while
/// leaking one user's state into another's connection.
#[test]
fn a_resident_booth_serves_a_second_connection_with_fresh_state() {
    let sock = PathBuf::from(format!("/tmp/eff-resident-{}.s", std::process::id()));
    let _ = std::fs::remove_file(&sock);
    let mut booth = Command::new(bin("resident_booth"))
        .arg(&sock)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start the resident booth");

    let deadline = Instant::now() + Duration::from_secs(10);
    while !sock.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(sock.exists(), "the resident booth bound its socket");

    let lease = Duration::from_millis(200);
    let bridge = HostBridge::default();
    let mut exec = InductionExecutor::open(
        Endpoint::Connect {
            path: &sock,
            lease: Some(lease),
            deadline: None,
        },
        Some(&bridge),
        induction_protocol::Encoding::Json,
    )
    .expect("dial the resident booth");

    let first = exec.call("bump", &json!({})).expect("first connection");
    assert_eq!(first["calls"], 1, "a fresh guest starts at one");

    // Idle past the lease: the carrier releases, the booth's connection thread ends, and the
    // guest that held this counter is gone. The NEXT call is a new connection — the booth is
    // still up, which is what "resident" buys.
    std::thread::sleep(lease * 4);

    let second = exec.call("bump", &json!({})).expect("second connection");
    assert_eq!(
        second["calls"], 1,
        "state is per connection: the released connection took its guest with it"
    );

    let echoed = exec.call("echo", &json!({ "say": "still serving" })).unwrap();
    assert_eq!(echoed["echo"]["say"], "still serving");

    drop(exec);
    let _ = booth.kill();
    let _ = booth.wait();
    let _ = std::fs::remove_file(&sock);
}

/// The lease measures ownership BETWEEN calls. A call that never gets its answer is a different
/// question, and the answer is the caller's patience: a deadline, set by whoever knows how long
/// it will wait. Unset is the default and the honest one — a turn can think for minutes, and
/// silence during a call is not a fault.
///
/// What a fired deadline must do is leave the carrier usable. Outstaying it means the answer
/// will land on a pair that is out of step, so the connection is shut and marked expired: the
/// next call dials a fresh booth rather than reading someone else's reply.
#[test]
fn a_call_that_outstays_its_deadline_is_refused_and_the_next_one_dials_again() {
    let sock = PathBuf::from(format!("/tmp/eff-deadline-{}.s", std::process::id()));
    let _ = std::fs::remove_file(&sock);
    let mut booth = Command::new(bin("resident_booth"))
        .arg(&sock)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start the resident booth");

    let deadline = Instant::now() + Duration::from_secs(10);
    while !sock.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(sock.exists(), "the resident booth bound its socket");

    let bridge = HostBridge::default();
    let mut exec = InductionExecutor::open(
        Endpoint::Connect {
            path: &sock,
            lease: None,
            deadline: Some(Duration::from_millis(200)),
        },
        Some(&bridge),
        induction_protocol::Encoding::Json,
    )
    .expect("dial the resident booth");

    let late = exec.call("slow", &json!({ "ms": 1500 }));
    let err = late.expect_err("a call that outstays its deadline is refused");
    let said = format!("{err:#}");
    assert!(
        said.contains("outstayed its deadline"),
        "the refusal names the deadline: {said}"
    );

    // The booth was never at fault — it was thinking. The carrier dials again and works.
    let echoed = exec
        .call("echo", &json!({ "say": "after the deadline" }))
        .expect("the next call dials again");
    assert_eq!(echoed["echo"]["say"], "after the deadline");

    drop(exec);
    let _ = booth.kill();
    let _ = booth.wait();
    let _ = std::fs::remove_file(&sock);
}

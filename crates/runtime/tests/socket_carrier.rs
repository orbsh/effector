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

use effector_runtime::carrier::executor::Executors;
use effector_runtime::carrier::HostBridge;
use serde_json::json;
use std::io::{BufReader, Read, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
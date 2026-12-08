//! A resident booth: one process, one unix socket, one GUEST PER CONNECTION.
//!
//! This is the other end of the carrier's socket shape (ADR-0004 C2). The two sides keep
//! different halves of the deal, and each half is useless without the other:
//!
//! - the CARRIER releases an idle connection, because it promised not to hold a resident
//!   booth's per-connection state longer than its lease;
//! - the BOOTH keeps nothing across connections, because the isolation unit is the connection
//!   (ADR-0004's "one connection per user"), not the process.
//!
//! Nothing here takes a listener from the framework: accepting is this process's business, and
//! handing a guest a stream is all the guest crate offers (`Guest::serve_stream`).
//!
//! Handlers:
//! - `echo` — returns its args, so a carrier can prove it reached THIS booth;
//! - `bump` — a counter held by the guest, and therefore per connection: it answers 1 on every
//!   fresh connection. That is the fact a shared process counter would destroy, and the fact
//!   the test reads.
//!
//! Usage: `resident_booth <socket path>`; it unlinks a stale socket first (a resident booth
//! that cannot restart after a crash is a resident booth nobody deploys).

use induction_guest::{Ctx, Guest};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// One connection's guest. Built per accepted connection on purpose — see the module note.
fn guest() -> Guest {
    let calls = Arc::new(AtomicU64::new(0));
    Guest::new()
        .named("resident")
        .on("echo", |_ctx: &mut Ctx, args: Value| {
            Ok(json!({ "echo": args }))
        })
        .on("bump", move |_ctx: &mut Ctx, _args: Value| {
            Ok(json!({ "calls": calls.fetch_add(1, Ordering::SeqCst) + 1 }))
        })
        // A booth that is slow ON PURPOSE: the carrier's deadline is the caller's patience,
        // and the only way to see it fire is a peer that would answer — late.
        .on("slow", |_ctx: &mut Ctx, args: Value| {
            let ms = args.get("ms").and_then(Value::as_u64).unwrap_or(0);
            std::thread::sleep(std::time::Duration::from_millis(ms));
            Ok(json!({ "slept": ms }))
        })
}

fn main() -> anyhow::Result<()> {
    let Some(path) = std::env::args().nth(1) else {
        anyhow::bail!("usage: resident_booth <socket path>");
    };
    let _ = std::fs::remove_file(&path);
    let listener = std::os::unix::net::UnixListener::bind(&path)?;
    // The test waits for the socket to exist rather than for a line on stdout: the file IS the
    // readiness signal, and printing would need a flushed pipe to be one.
    for conn in listener.incoming() {
        let conn = conn?;
        std::thread::spawn(move || {
            // A connection's failure is that connection's: the booth stays up for the next
            // client, which is the whole reason to be resident.
            if let Err(e) = guest().serve_stream(conn) {
                eprintln!("resident booth: connection ended: {e}");
            }
        });
    }
    Ok(())
}
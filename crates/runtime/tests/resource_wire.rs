//! `ctx.resource` at the NODE (effector ADR-0003 §1 + aura ADR-0049): the plane MINTS, the node
//! MOVES.
//!
//! The fixture's `resource_round_trip` sends one typed host frame and forwards the answer — it
//! never parses the instruction (the schema-blind rule). Here the bridge plays the plane: it
//! answers `resource.material` with a base and a mode, and the carrier must then do the transfer
//! ITSELF against its own root, because the script runs on this machine and a path beside the
//! plane would be useless to it.
//!
//! This is the half that no other test covers: the in-process face (aura's `resource_induction`)
//! moves bytes because the venue IS the node, and the contract test only locks the frame shape.
//! A fake here would hide exactly the failure worth finding — a carrier that forwards the ask to
//! the plane and hands back a path that exists on some other machine.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result,
    clippy::panic_in_result_fn
)]

use effector_runtime::carrier::executor::Executors;
use effector_runtime::carrier::{HostBridge, HostFn};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn bin(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../target/debug/examples/{name}"));
    assert!(
        path.exists(),
        "{name} missing — build it: cargo build -p effector-runtime --examples"
    );
    path.to_str().unwrap().to_string()
}

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(["-c", "user.email=a@b", "-c", "user.name=t"])
        .args(args)
        .current_dir(dir)
        .env("NO_PROXY", "*")
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A bare repository the node can clone from, standing in for the plane's store slice.
fn a_repository(dir: &Path) -> PathBuf {
    let bare = dir.join("base").join("alice").join("git").join("mine");
    std::fs::create_dir_all(&bare).expect("a dir");
    git(&bare, &["init", "--bare", "-q", "."]);

    let work = dir.join("work");
    std::fs::create_dir_all(&work).expect("a dir");
    git(&work, &["init", "-q", "-b", "main", "."]);
    std::fs::write(work.join("readme.txt"), "moved at the node\n").expect("a file");
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "one"]);
    git(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&work, &["push", "-q", "origin", "main"]);
    bare
}

#[test]
fn the_node_moves_the_bytes_the_plane_minted() {
    let dir = std::env::temp_dir().join(format!("eff-res-wire-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let bare = a_repository(&dir);
    let root = dir.join("root");
    std::env::set_var("EFFECTOR_RESOURCES_ROOT", &root);

    // The plane's answer, exactly as the gateway sends it: a slice, a mode, and (here) no
    // credential — a local bare repository needs none.
    // `<base>/<remote>` is what the transfer builds, so the base is the KIND's directory —
    // exactly what the gateway mints (`<grant base>/<tenant>/<kind>`).
    let base = bare.parent().unwrap().to_path_buf();
    let bridge = {
        let mut b = HostBridge::default();
        let base = base.display().to_string();
        b.functions.insert(
            "resource.material".into(),
            Arc::new(move |arg: Value| {
                assert_eq!(arg["kind"], "git", "the plane is asked for a mechanism");
                assert_eq!(arg["verb"], "get", "the direction is a NAME, not a boolean");
                Ok(json!({ "base": base, "credential": Value::Null, "mode": "ro" }))
            }) as HostFn,
        );
        b
    };

    let s = Executors::new();
    let argv = bin("induction_loop");
    let out = s
        .with_executor("box/res", "induction", &argv, Some(&bridge), |sess| {
            sess.call(
                "resource_round_trip",
                &json!({ "op": { "op": "get", "kind": "git", "remote": "mine" } }),
            )
        })
        .unwrap();

    let path = out
        .as_str()
        .unwrap_or_else(|| panic!("the guest is told a path, not a material: {out}"));
    let landed = PathBuf::from(path);
    assert!(
        landed.starts_with(&root),
        "the bytes land under the NODE's root ({root:?}), not the plane's: {landed:?}"
    );
    let body = std::fs::read_to_string(landed.join("readme.txt")).expect("the file is here");
    assert_eq!(body, "moved at the node\n");
}
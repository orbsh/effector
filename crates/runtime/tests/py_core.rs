// The subject is the python carrier: without the feature it does not exist, and a workspace-wide
// `cargo test` (default features = steel) must not fail to COMPILE because of it.
#![cfg(feature = "python")]

//! ADR-0061 §2: the core is a language library, not carrier semantics — a script with signals,
//! a page and a handler loads through the same carrier seam as any other script.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use effector_runtime::carrier::python::introspect;
use serde_json::json;

const SCRIPT: &str = r#"
count = signal(0)
count.at("counter.count", lambda v: {"type": "text", "text": str(v)})
step = computed(lambda: count.value // 10)
effect(lambda: step.value)

@page("/chat")
def chat(where):
    return [set("chat.title", {"type": "text", "text": "hi"})]

@on("ui:click", key="device")
def clicked(args):
    count.value += 1
"#;

#[test]
fn a_script_with_signals_loads_and_declares_its_own_receives() {
    let schema = introspect(SCRIPT, Some(&json!({"ui": "ui:"}))).unwrap();
    let receives = schema["receives"].as_object().unwrap();
    assert_eq!(
        receives.len(),
        2,
        "the door and the click, and nothing the core invented: {schema}"
    );
    assert_eq!(receives["ui:location"]["transient"], json!(true));
    assert_eq!(receives["ui:click"]["key"], json!("device"));
}
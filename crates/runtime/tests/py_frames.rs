// The subject is the python carrier: without the feature it does not exist, and a workspace-wide
// `cargo test` (default features = steel) must not fail to COMPILE because of it.
#![cfg(feature = "python")]

//! ADR-0061 §4 (the lowering's first slice): a page's answer is the renderer's action list, and
//! the adapter builds those operations from the booth's own vocabulary — bare slots, no prefix.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use effector_runtime::carrier::python::introspect;
use serde_json::json;

const SCRIPT: &str = r#"
def interface_schema(args=None):
    return {"frames": [
        create({"type": "text"}),
        set("counter.count", {"type": "text", "text": "1"}),
        append("rows", {"id": "a"}, position=1),
        remove("rows", "a"),
        move("rows", "a", -1),
        patch("", "/x", 1, op="append"),
        tmpl("row", {"type": "text", "text": "$n"}, params=["n"]),
        empty(),
    ]}
"#;

#[test]
fn the_eight_operations_are_the_renderers_own() {
    let schema = introspect(SCRIPT, Some(&json!({"ui": "ui:"}))).unwrap();
    let frames = schema["frames"].as_array().unwrap();
    let action = |i: usize| frames[i]["action"].as_str().unwrap().to_string();
    assert_eq!(
        frames.iter().map(|_| ()).count(),
        8,
        "every constructor is a frame: {schema}"
    );
    assert_eq!(action(0), "create");
    assert_eq!(frames[0]["slot"], "", "create addresses the root");
    assert_eq!(frames[1]["slot"], "counter.count", "a slot is the booth's");
    assert_eq!(frames[2]["position"], 1, "a non-zero position rides the wire");
    assert!(frames[3].get("position").is_none(), "remove has no position");
    assert_eq!(frames[4]["position"], -1);
    assert_eq!(action(5), "patch");
    assert_eq!(frames[5]["path"], "/x");
    assert_eq!(frames[5]["op"], "append");
    assert_eq!(frames[6]["params"], json!(["n"]));
    assert_eq!(action(7), "empty");
}

const BAD: &str = r#"
def interface_schema(args=None):
    return {"frames": [set("", {"type": "text"})]}
"#;

#[test]
fn a_slot_name_is_required_where_it_is_a_slot() {
    let err = introspect(BAD, Some(&json!({"ui": "ui:"})))
        .expect_err("an empty slot is refused at build time");
    let text = format!("{err:#}");
    assert!(text.contains("slot name"), "the error names the field: {text}");
}
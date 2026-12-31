// The subject is the python carrier: without the feature it does not exist.
#![cfg(feature = "python")]

//! ADR-0061 §4: a page draws with the renderer's own node shapes. The builders are the courtesy
//! layer over the wire — one tagged tree, absent keys for absent fields — and the channel maps
//! take `slot=` / `dest=` maps directly, so a page never writes the raw maps by hand.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use effector_runtime::carrier::python::introspect;
use serde_json::json;

const SCRIPT: &str = r#"
def interface_schema(args=None):
    return {"nodes": [
        text("hi"),
        text(slot={"value": {"name": "list.n"}}),
        text("5", format="$"),
        button("Go", oneshot=True),
        image("u.png", desc="a picture", thumb=True),
        input(slot={"value": {"name": "draft"}}, kind="text", multiline=True),
        frame(text("a"), horizontal=True, dest={"value": "list.echo"}),
        tiles(slot={"value": {"name": "list.items"}}, window={"size": 3}),
        entry(text("row"), horizontal=True),
        panel(text("inside"), place="right", state="closed"),
    ]}
"#;

fn schema() -> serde_json::Value {
    introspect(SCRIPT, Some(&json!({"ui": "ui:"}))).unwrap()
}

#[test]
fn a_text_is_a_value_and_an_address() {
    let s = schema();
    let nodes = s["nodes"].as_array().unwrap();
    assert_eq!(nodes[0], json!({"type": "text", "slot": {"value": {"default": "hi"}}}));
    assert_eq!(nodes[1], json!({"type": "text", "slot": {"value": {"name": "list.n"}}}));
    assert_eq!(
        nodes[2],
        json!({"type": "text", "attrs": {"format": "$"}, "slot": {"value": {"default": "5"}}}),
        "a format rides attrs, never the value"
    );
}

#[test]
fn a_control_reads_a_value_and_a_frame_carries_its_children() {
    let s = schema();
    let nodes = s["nodes"].as_array().unwrap();
    assert_eq!(
        nodes[3],
        json!({"type": "button", "attrs": {"oneshot": true}, "slot": {"value": {"default": "Go"}}})
    );
    assert_eq!(
        nodes[4],
        json!({
            "type": "image",
            "attrs": {"desc": "a picture", "thumb": true},
            "slot": {"value": {"default": "u.png"}}
        }),
        "a `thumb=False` default is a value, not an absent field"
    );
    assert_eq!(
        nodes[5],
        json!({"type": "input", "slot": {"value": {"name": "draft"}}, "kind": "text", "multiline": true}),
        "an empty attrs block is absent, not an empty object"
    );
    assert_eq!(
        nodes[6],
        json!({
            "type": "frame",
            "attrs": {"horizontal": true},
            "dest": {"value": {"name": "list.echo"}},
            "children": [{"type": "text", "slot": {"value": {"default": "a"}}}]
        }),
        "a frame's children are the tree, and its sink names a destination"
    );
    assert_eq!(
        nodes[7],
        json!({"type": "tiles", "attrs": {"window": {"size": 3}}, "slot": {"value": {"name": "list.items"}}})
    );
    assert_eq!(
        nodes[8],
        json!({"type": "entry", "attrs": {"horizontal": true}, "children": [{"type": "text", "slot": {"value": {"default": "row"}}}]})
    );
    assert_eq!(
        nodes[9],
        json!({
            "type": "panel",
            "attrs": {"place": "right", "state": "closed"},
            "children": [{"type": "text", "slot": {"value": {"default": "inside"}}}]
        })
    );
}

#[test]
fn a_container_refuses_a_bare_constant() {
    let err = introspect(
        r#"
def interface_schema(args=None):
    return {"nodes": [frame(slot={"value": 3})]}
"#,
        Some(&json!({"ui": "ui:"})),
    )
    .expect_err("a container reads a slot, not a literal");
    let text = format!("{err:#}");
    assert!(text.contains("slot="), "the error names the keyword: {text}");
}

#[test]
fn a_bare_string_is_refused_where_an_address_is_written() {
    let err = introspect(
        r#"
def interface_schema(args=None):
    return {"nodes": [text(slot={"value": "list.n"})]}
"#,
        Some(&json!({"ui": "ui:"})),
    )
    .expect_err("a bare string cannot say slot-or-literal");
    let text = format!("{err:#}");
    assert!(text.contains("refuses a bare string"), "the message says why: {text}");
    assert!(text.contains("{\"name\":"), "and shows the spelling: {text}");
}
const VARIANT_SCRIPT: &str = r#"
def interface_schema(args=None):
    return {"nodes": [text("hi", variant="muted"), frame(text("a"), variant="card")]}
"#;

#[test]
fn a_variant_is_a_name_the_venue_maps() {
    // The page names the intent; the venue's table owns the class string (ADR-0061 §4). Nothing
    // here spells a class, and the class lands where the wire's attrs put it.
    let schema = introspect(
        VARIANT_SCRIPT,
        Some(&json!({
            "ui": "ui:",
            "tokens": {"text": {"muted": "muted"}, "frame": {"card": "is-card"}}
        })),
    )
    .unwrap();
    let nodes = schema["nodes"].as_array().unwrap();
    assert_eq!(
        nodes[0],
        json!({"type": "text", "attrs": {"class": ["muted"]}, "slot": {"value": {"default": "hi"}}})
    );
    assert_eq!(
        nodes[1]["attrs"],
        json!({"class": ["is-card"]}),
        "a frame's variant reaches the same lane: {nodes:?}"
    );
    assert_eq!(nodes[1]["type"], "frame");
}

#[test]
fn an_unknown_variant_names_the_set_it_was_not_in() {
    // A venue with a table but no variants for this type: the error says which type declared none.
    let err = introspect(
        VARIANT_SCRIPT,
        Some(&json!({"ui": "ui:", "tokens": {"text": {"muted": "muted"}}})),
    )
    .expect_err("frame declared no variants");
    let text = format!("{err:#}");
    assert!(text.contains("not a variant"), "the message says what failed: {text}");
    assert!(text.contains("none declared"), "and that the type declared none: {text}");

    // A type with names: the error lists them, so a typo is fixable from the message alone.
    let err = introspect(
        r#"
def interface_schema(args=None):
    return {"nodes": [text("hi", variant="loud")]}
"#,
        Some(&json!({"ui": "ui:", "tokens": {"text": {"muted": "muted", "danger": "danger"}}})),
    )
    .expect_err("loud is not a text variant");
    let text = format!("{err:#}");
    assert!(text.contains("danger, muted"), "the set is listed in order: {text}");
}

#[test]
fn a_session_with_no_table_has_no_variants() {
    // No `tokens` fact at all is not an error by itself — only naming a variant is, and then the
    // message says the venue declared none rather than inventing a class.
    let err = introspect(VARIANT_SCRIPT, Some(&json!({"ui": "ui:"})))
        .expect_err("a venue with no table has no variants");
    let text = format!("{err:#}");
    assert!(text.contains("none declared"), "the venue's silence is the answer: {text}");
}

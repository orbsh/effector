// The subject is the python carrier: without the feature it does not exist.
#![cfg(feature = "python")]

//! ADR-0059 §4: a page is routing and layout; an ISLAND is the MVVM scope. Each instance owns a
//! slot prefix derived from the page path and its key, so one component can be mounted twice on a
//! page without the two sharing a slot.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use effector_runtime::carrier::python::introspect;
use serde_json::json;

const SCRIPT: &str = r#"
@island
def card(scope, props):
    return frame(text(props["title"], slot={"value": {"name": scope / "count"}}))

@island
def outer(scope, props):
    return frame(mount(inner, key="in", props=props), slot={"value": {"name": scope / "body"}})

@island
def inner(scope, props):
    return text(props["title"], slot={"value": {"name": scope / "count"}})

@page("/list")
def listing(where):
    return [create(frame(mount(card, key="row-1", props={"title": "one"}),
                         mount(card, key="row-2", props={"title": "two"})))]

@page("/nested")
def nested(where):
    return [create(mount(outer, key="o", props={"title": "deep"}))]
"#;

fn schema() -> serde_json::Value {
    introspect(SCRIPT, Some(&json!({"ui": "ui:"}))).unwrap()
}

#[test]
fn two_instances_of_one_component_get_their_own_prefix() {
    // The page's tree is built at draw time, so the naming is proved by DRAWING: a page's answer
    // comes back through the schema's `frames` hook instead of a rendered socket.
    let s = schema();
    assert_eq!(s["claims"].as_array().unwrap().len(), 2, "two pages, two claims: {s}");
}

const DRAW: &str = r#"
@island
def card(scope, props):
    return text(props["title"], slot={"value": {"name": scope / "count"}})

@page("/list")
def listing(where):
    return [create(frame(mount(card, key="row-1", props={"title": "one"}),
                         mount(card, key="row-2", props={"title": "two"})))]

def interface_schema(args=None):
    return {"drawn": listing({"path": "/list"})}
"#;

#[test]
fn one_component_mounted_twice_owns_two_prefixes() {
    let s = introspect(DRAW, Some(&json!({"ui": "ui:"}))).unwrap();
    let tree = &s["drawn"][0]["data"];
    let kids = tree["children"].as_array().expect("two children");
    assert_eq!(kids.len(), 2);
    assert_eq!(
        kids[0]["slot"]["value"]["name"], "__islands__.list.row-1.count",
        "the prefix is the page path and the key: {s}"
    );
    assert_eq!(kids[1]["slot"]["value"]["name"], "__islands__.list.row-2.count");
}

const NESTED: &str = r#"
@island
def inner(scope, props):
    return text("x", slot={"value": {"name": scope / "count"}})

@island
def outer(scope, props):
    return frame(mount(inner, key="in"))

@page("/deep")
def deep(where):
    return [create(mount(outer, key="o"))]

def interface_schema(args=None):
    return {"drawn": deep({"path": "/deep"})}
"#;

#[test]
fn a_nested_island_hangs_off_its_parent_prefix() {
    let s = introspect(NESTED, Some(&json!({"ui": "ui:"}))).unwrap();
    let slot = &s["drawn"][0]["data"]["children"][0]["slot"]["value"]["name"];
    assert_eq!(slot, "__islands__.deep.o.in.count", "parent, then child: {s}");
}

const BAD: &str = r#"
@island
def card(scope, props):
    return text("x")

@page("/list")
def listing(where):
    return [create(mount(card, key=""))]

def interface_schema(args=None):
    return {"drawn": listing({"path": "/list"})}
"#;

#[test]
fn an_instance_without_a_key_is_refused() {
    let err = introspect(BAD, Some(&json!({"ui": "ui:"}))).expect_err("a key is the identity");
    let text = format!("{err:#}");
    assert!(text.contains("non-empty string"), "the error names the rail: {text}");
}

const NOT_AN_ISLAND: &str = r#"
def card(scope, props):
    return text("x")

@page("/list")
def listing(where):
    return [create(mount(card, key="row-1"))]

def interface_schema(args=None):
    return {"drawn": listing({"path": "/list"})}
"#;

#[test]
fn mount_needs_a_declared_island() {
    let err = introspect(NOT_AN_ISLAND, Some(&json!({"ui": "ui:"})))
        .expect_err("@island is the marker");
    let text = format!("{err:#}");
    assert!(text.contains("@island"), "the error says what to declare: {text}");
}


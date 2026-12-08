// The subject is the python carrier: without the feature it does not exist, and a workspace-wide
// `cargo test` (default features = steel) must not fail to COMPILE because of it.
#![cfg(feature = "python")]

//! ADR-0061 §2: a booth names its screens with bare paths; the adapter turns the venue's
//! declared namespace into the one receive every location is routed by.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use effector_runtime::carrier::python::introspect;
use serde_json::json;

const SCRIPT: &str = r#"
@page("/chat")
def chat(where):
    return where

@page("/")
def home(where):
    return where
"#;

#[test]
fn a_page_mounts_one_transient_address_in_the_venues_namespace() {
    let schema = introspect(SCRIPT, Some(&json!({"ui": "ui:"}))).unwrap();
    let door = &schema["receives"]["ui:location"];
    assert_eq!(door["transient"], json!(true), "the address is transient: {schema}");
    assert_eq!(door["key"], json!("device"), "the address is per device: {schema}");
    // The landing address rides with the page door: `@on` is legal at activation only, and a
    // landing is registered at draw time.
    let wild = schema["wildcard_receives"].as_array().expect("an array");
    let land = wild
        .iter()
        .find(|e| e["pattern"] == "ui:land.*")
        .expect("the landing address is declared");
    assert_eq!(land["transient"], json!(true), "a landing is now-or-never: {schema}");
    assert_eq!(land["key"], json!("device"), "a landing belongs to one screen: {schema}");
    // The paths this booth serves ride its declaration (ADR-0060): the venue's 404 and duplicate
    // answers are derived from here, never from a second table.
    assert_eq!(
        schema["claims"],
        json!([{"path": "/chat", "auth": false}, {"path": "/", "auth": false}]),
        "the page table is the claim: {schema}"
    );
}

const DUP: &str = r#"
@page("/chat")
def a(where):
    return None

@page("/chat")
def b(where):
    return None
"#;

#[test]
fn two_pages_on_one_path_refuse_to_load() {
    let err = introspect(DUP, Some(&json!({"ui": "ui:"})))
        .expect_err("one path has one owner");
    let text = format!("{err:#}");
    assert!(text.contains("already drawn"), "the error names the collision: {text}");
}

#[test]
fn the_booths_own_names_do_not_carry_the_prefix() {
    // The table is the booth's; the prefix is applied once, by the door. Nothing the booth's
    // paths name reaches the schema as a receive.
    let schema = introspect(SCRIPT, Some(&json!({"ui": "ui:"}))).unwrap();
    let receives = schema["receives"].as_object().unwrap();
    assert_eq!(receives.len(), 1, "only the door is an exact receive: {schema}");
    let wild = schema["wildcard_receives"].as_array().expect("an array");
    assert_eq!(wild.len(), 1, "only the landing address is a wildcard: {schema}");
}

#[test]
fn a_page_without_a_declared_namespace_refuses_to_load() {
    let err = introspect(SCRIPT, None).expect_err("a page with no namespace must not guess one");
    let text = format!("{err:#}");
    assert!(text.contains("ui namespace"), "the error must name the missing fact: {text}");
}
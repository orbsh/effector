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
}

#[test]
fn the_booths_own_names_do_not_carry_the_prefix() {
    // The table is the booth's; the prefix is applied once, by the door. Nothing else from the
    // booth's paths reaches the schema.
    let schema = introspect(SCRIPT, Some(&json!({"ui": "ui:"}))).unwrap();
    let receives = schema["receives"].as_object().unwrap();
    assert_eq!(receives.len(), 1, "only the door is a receive: {schema}");
}

#[test]
fn a_page_without_a_declared_namespace_refuses_to_load() {
    let err = introspect(SCRIPT, None).expect_err("a page with no namespace must not guess one");
    let text = format!("{err:#}");
    assert!(text.contains("ui namespace"), "the error must name the missing fact: {text}");
}
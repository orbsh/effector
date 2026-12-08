//! ADR-0061 §3: the venue's facts reach the booth's language. The session reads them at load —
//! the booth-side SDK builds the names it must speak from them — and introspection loads the
//! same module, so the same fact must be there too. Absent is `None`, never a guessed default.

// The subject is the python carrier: without the feature it does not exist, and a workspace-wide
// `cargo test` (default features = steel) must not fail to COMPILE because of it.
#![cfg(feature = "python")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use effector_runtime::carrier::python::introspect;
use serde_json::json;

const SRC: &str = r#"
def interface_schema(args=None):
    return {"venue": venue}
"#;

#[test]
fn the_session_reads_the_venues_facts() {
    let facts = json!({"ui": "ui:"});
    let schema = introspect(SRC, Some(&facts)).unwrap();
    assert_eq!(schema["venue"]["ui"], "ui:");
}

#[test]
fn no_facts_stays_none_instead_of_guessing() {
    let schema = introspect(SRC, None).unwrap();
    assert!(schema["venue"].is_null());
}
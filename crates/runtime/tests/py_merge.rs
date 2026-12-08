// The subject is the python carrier: without the feature it does not exist, and a workspace-wide
// `cargo test` (default features = steel) must not fail to COMPILE because of it.
#![cfg(feature = "python")]

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result,
    clippy::panic_in_result_fn
)]
use effector_runtime::carrier::python::introspect;

#[test]
fn py_schema_merges_decorators_and_explicit() {
    // The decisive case: decorators contribute receives, the explicit
    // declaration contributes lifecycle — the merged schema has BOTH.
    let src = r##"
@on("add_to_cart", key="user_id")
def add(args):
    return {}

def interface_schema(args=None):
    return {"lifecycle": {"idle_ttl": "5m"}}
"##;
    let schema = introspect(src, None).unwrap();
    println!("MERGED: {schema}");
    assert_eq!(schema["receives"]["add_to_cart"]["key"], "user_id");
    assert_eq!(schema["lifecycle"]["idle_ttl"], "5m");
}

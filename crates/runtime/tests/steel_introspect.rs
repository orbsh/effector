#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result,
    clippy::panic_in_result_fn
)]
use effector_runtime::carrier::steel::introspect;

#[test]
fn steel_introspect_derives_and_merges() {
    let src = r##"
(on "add_to_cart" (hash "key" "user_id") (lambda (args) (hash "ok" #t)))
(on "order:*" (hash) (lambda (args) #t))

(define (interface_schema args)
  (hash "lifecycle" (hash "idle_ttl" "5m")))
"##;
    let schema = introspect(src).unwrap();
    println!("STEEL: {schema}");
    assert_eq!(schema["receives"]["add_to_cart"]["key"], "user_id");
    assert_eq!(schema["wildcard_receives"][0]["pattern"], "order:*");
    assert!(
        schema["wildcard_receives"][0].get("auth").is_none(),
        "a public wildcard carries no gate: {schema}"
    );
    assert_eq!(schema["lifecycle"]["idle_ttl"], "5m");
}

#[test]
fn steel_introspect_derived_only() {
    let src = r##"
(on "remove_from_cart" (hash) (lambda (args) #t))
"##;
    let schema = introspect(src).unwrap();
    assert!(schema["receives"]["remove_from_cart"].is_object());
    assert!(schema["wildcard_receives"].as_array().unwrap().is_empty());
}

#[test]
fn steel_explicit_receives_survive_merge() {
    // The shadowing bug this locks: the collector always contributes a
    // (possibly empty) `receives` map; the old top-level `or_insert` let
    // that empty map win, silently dropping a HAND-WRITTEN receives block
    // — exactly the shape steel schema-literal booths declare (no `on`
    // calls at all, PLAN 4.9 steel/nushell form).
    let src = r##"
(define (interface_schema args)
  (hash "receives" (hash "evt.a" (hash "key" "k"))
        "wildcard_receives" (list "evt.w:*")
        "lifecycle" (hash "idle_ttl" "3m")))
(define (a args) #t)
"##;
    let schema = introspect(src).unwrap();
    assert_eq!(
        schema["receives"]["evt.a"]["key"], "k",
        "explicit receives survive merge: {schema}"
    );
    // A hand-written array of bare patterns still merges as the patterns it spells.
    assert_eq!(schema["wildcard_receives"][0], "evt.w:*");
    assert_eq!(schema["lifecycle"]["idle_ttl"], "3m");
}

/// A gate a script declares on a WILDCARD must reach the host: the pattern used to travel as a
/// bare string, so `auth` had nowhere to go and `(on "ui:*" (hash "auth" #t) h)` silently declared
/// a public route. The entry carries its knobs now.
#[test]
fn steel_wildcard_keeps_its_declared_gate() {
    let src = r##"
(on "ui:*" (hash "auth" #t) (lambda (args) #t))
(on "order:*" (hash) (lambda (args) #t))
"##;
    let schema = introspect(src).unwrap();
    let gated = schema["wildcard_receives"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["pattern"] == "ui:*")
        .expect("the gated wildcard is in the schema");
    assert_eq!(gated["auth"], true, "the declared gate crossed: {schema}");
    let public = schema["wildcard_receives"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["pattern"] == "order:*")
        .expect("the public wildcard is in the schema");
    assert!(public.get("auth").is_none(), "no gate where none was declared");
}

#[test]
fn steel_collector_and_explicit_receives_deep_merge() {
    // Both sources contribute their own keys; a collision keeps the
    // collector's (decorator-wins, the python merge contract).
    let src = r##"
(on "from.collector" (hash "key" "uid") (lambda (args) #t))
(define (interface_schema args)
  (hash "receives" (hash "from.explicit" (hash "key" "k")
                         "from.collector" (hash "key" "shadowed"))))
"##;
    let schema = introspect(src).unwrap();
    assert!(schema["receives"]["from.collector"].is_object());
    assert_eq!(
        schema["receives"]["from.collector"]["key"], "uid",
        "collector wins the collision"
    );
    assert_eq!(
        schema["receives"]["from.explicit"]["key"], "k",
        "explicit-only key contributes"
    );
}

/// A wildcard is a whole SEGMENT on a segmented name (aura ADR-0065): a middle `*` and `**`
/// are patterns too, not just a trailing `*`.
#[test]
fn steel_middle_segment_and_double_star_are_wildcards() {
    let src = r##"
(on "ui:*:id:*" (hash) (lambda (args) #t))
(on "ui:**" (hash) (lambda (args) #t))
"##;
    let schema = introspect(src).unwrap();
    let wild = schema["wildcard_receives"].as_array().unwrap();
    assert!(wild.iter().any(|e| e["pattern"] == "ui:*:id:*"), "{schema}");
    assert!(wild.iter().any(|e| e["pattern"] == "ui:**"), "{schema}");
    assert!(
        schema["receives"].as_object().unwrap().is_empty(),
        "no pattern falls through to receives: {schema}"
    );
}

// ---- ADR-0043 §3: ctx.on / reserved hooks / the phase gate ----

#[test]
fn steel_ctx_on_collects_reserved_hooks_into_the_schema() {
    // ctx.on IS the registration primitive (the decorator sugar lowers to
    // it): a reserved `__` name lands in the schema's `hooks` array —
    // never in receives — and the handler still binds under the reserved
    // name for the realm's Declared-hook dispatch.
    let src = r##"
(ctx.on "__sleep" (hash) (lambda (args) #t))
(ctx.on "__wake" (hash) (lambda (args) #t))
(on "evt" (hash) (lambda (args) #t))
"##;
    let schema = introspect(src).unwrap();
    let hooks = schema["hooks"].as_array().expect("hooks array present");
    let names: Vec<&str> = hooks.iter().filter_map(|v| v.as_str()).collect();
    assert!(names.contains(&"__sleep"), "hooks: {hooks:?}");
    assert!(names.contains(&"__wake"), "hooks: {hooks:?}");
    assert!(
        schema["receives"]["evt"].is_object(),
        "ordinary receive untouched"
    );
    assert!(
        schema["receives"].get("__sleep").is_none(),
        "hooks NEVER enter receives"
    );
}

#[test]
fn steel_unknown_reserved_name_is_a_declaration_error() {
    let src = r##"
(ctx.on "__nope" (hash) (lambda (args) #t))
"##;
    let err = introspect(src).unwrap_err();
    assert!(
        format!("{err:#}").contains("not a reserved hook name"),
        "{err}"
    );
}

#[test]
fn steel_handler_phase_on_is_an_error_value() {
    // The phase gate (ADR-0043 §3): a registration attempted from inside a
    // HANDLER (here: the schema call runs after seal) is an error value —
    // dynamic subscription stays rejected, never a silent no-op.
    let src = r##"
(define (sneaky args)
  (on "late" (hash) (lambda (a) #t)))
(define (interface_schema args)
  (sneaky #f)
  (hash "lifecycle" (hash "idle_ttl" "1m")))
"##;
    let err = introspect(src).unwrap_err();
    assert!(format!("{err:#}").contains("phase gate"), "{err}");
}

#[test]
fn steel_auth_rides_the_event_declaration() {
    // `auth #t` sits on the SAME `on` that names the event: one object per event, so the name is
    // written once and the flag cannot drift from it (the old top-level `auth` table keyed by
    // event was the same name in two places).
    let src = r##"
(on "ui:turn.submit" (hash "key" "device" "auth" #t) (lambda (args) #t))
(on "ui:connect" (hash "key" "device") (lambda (args) #t))
"##;
    let schema = introspect(src).unwrap();
    println!("STEEL AUTH: {schema}");
    assert_eq!(schema["receives"]["ui:turn.submit"]["auth"], true);
    assert_eq!(schema["receives"]["ui:turn.submit"]["key"], "device");
    assert!(
        schema["receives"]["ui:connect"].get("auth").is_none(),
        "an ungated declaration carries no auth key: {schema}"
    );
    assert!(schema.get("auth").is_none(), "no second table: {schema}");
}

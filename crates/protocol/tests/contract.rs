#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result,
    clippy::panic_in_result_fn
)]
use effector_protocol::{CodeRef, ToolCall};
use induction_protocol::Encoding;

#[test]
fn roundtrip_call_carries_a_code_reference() {
    let call = ToolCall {
        call_id: "c1".into(),
        // No class requirement: this call runs wherever it is dispatched.
        requires: effector_protocol::NodeClass::Host,
        kind: effector_protocol::CallKind::IterateStart,
        stream: None,
        executor: "notes/7".into(),
        entry: "read_file".into(),
        language: "induction".into(),
        encoding: Encoding::Json,
        args: effector_protocol::Payload::from_json(&serde_json::json!({ "path": "~/notes.md" })),
        code: CodeRef {
            url: "http://code.local/ab12".into(),
            sha256: "ab12".into(),
        },
    };
    let s = serde_json::to_string(&call).unwrap();
    let back: ToolCall = serde_json::from_str(&s).unwrap();
    assert_eq!(back.call_id, "c1");
    assert_eq!(
        back.executor, "notes/7",
        "residency identity survives the wire"
    );
    assert_eq!(back.entry, "read_file", "entry name survives the wire");
    assert_eq!(back.language, "induction");
    assert_eq!(back.code.sha256, "ab12", "the frame asserts the hash");
    assert_eq!(back.code.url, "http://code.local/ab12");
}

#[test]
fn code_ref_has_no_version_field() {
    // ADR-0027: the content hash IS the version identity — the retired
    // Link arm's `version` string must not resurface in the wire shape.
    let p = CodeRef {
        url: "https://cdn.example/abc".into(),
        sha256: "abc".into(),
    };
    let s = serde_json::to_string(&p).unwrap();
    assert!(!s.contains("version"), "no version token: {s}");
    assert!(s.contains("\"url\"") && s.contains("\"sha256\""));
}

#[test]
fn store_emit_carries_the_instruction_as_data() {
    // Phase 4.14 gate 1 (ADR-0026 §3 over the wire): the okm Collection
    // instruction rides inside `op: "store_emit"` with its payload under
    // `instruction` — the field must NOT be `op` (the discriminator
    // collides). The effector never parses the instruction; this test is
    // the shape lock the type system deliberately does not carry.
    let op = effector_protocol::HostOp::StoreEmit {
        instruction: effector_protocol::Payload::from_json(&serde_json::json!({
            "collection": "counters", "op": "get_document", "key": {"id": 1}
        })),
    };
    let s = serde_json::to_string(&op).unwrap();
    assert!(
        s.starts_with(r#"{"op":"store_emit","instruction":"#),
        "wire shape: {s}"
    );
    let back: effector_protocol::HostOp = serde_json::from_str(&s).unwrap();
    match back {
        effector_protocol::HostOp::StoreEmit { instruction } => {
            let instruction = instruction.to_json().unwrap();
            assert_eq!(instruction["collection"], "counters");
            assert_eq!(
                instruction["op"], "get_document",
                "the instruction's own op token survives"
            );
        }
        other => panic!("wrong variant: {other:?}"),
    }
}

#[test]
fn a_timer_ask_is_a_delay_and_a_tier() {
    // ADR-0016 §3b over the wire: `at_ms` is a DELAY from now — the caller computes
    // it, a timestamp would make the wire's meaning depend on two clocks agreeing —
    // and `durable` picks the tier (a row in ns 27 outlives the node's process).
    let op = effector_protocol::HostOp::TimerRegister {
        at_ms: 50,
        tag: "sweep".into(),
        durable: true,
    };
    let s = serde_json::to_string(&op).unwrap();
    assert!(s.starts_with(r#"{"op":"timer_register""#), "wire shape: {s}");
    let back: effector_protocol::HostOp = serde_json::from_str(&s).unwrap();
    match back {
        effector_protocol::HostOp::TimerRegister {
            at_ms,
            tag,
            durable,
        } => assert_eq!((at_ms, tag.as_str(), durable), (50, "sweep", true)),
        other => panic!("wrong variant: {other:?}"),
    }

    // Cancel carries the id alone: it is idempotent by contract, so the wire has no
    // "not found" arm to answer with.
    let cancel = effector_protocol::HostOp::TimerCancel { timer_id: 7 };
    let s = serde_json::to_string(&cancel).unwrap();
    assert_eq!(s, r#"{"op":"timer_cancel","timer_id":7}"#);
    let back: effector_protocol::HostOp = serde_json::from_str(&s).unwrap();
    assert!(
        matches!(back, effector_protocol::HostOp::TimerCancel { timer_id: 7 }),
        "cancel round-trips by id alone"
    );
}

#[test]
fn a_queue_valve_names_one_event_and_nothing_else() {
    // The valve is scoped by the frame's INSTANCE (ADR-0038 §1), so the op carries the
    // event name alone — a caller cannot address another instance's backlog over the
    // wire, and a route binding someone else answers "no route", not a depth of zero.
    let depth = effector_protocol::HostOp::QueueDepth {
        event: "cart_updated".into(),
    };
    assert_eq!(
        serde_json::to_string(&depth).unwrap(),
        r#"{"op":"queue_depth","event":"cart_updated"}"#
    );
    let skip = effector_protocol::HostOp::QueueSkipToHead {
        event: "cart_updated".into(),
    };
    assert_eq!(
        serde_json::to_string(&skip).unwrap(),
        r#"{"op":"queue_skip_to_head","event":"cart_updated"}"#
    );
}

#[test]
fn a_schema_ask_names_no_argument() {
    // The frame names the INSTANCE and the instance names the TYPE (ADR-0027), so the
    // op carries nothing: an argument would be a second way to say which schema, and a
    // second way is how the two faces drift apart.
    assert_eq!(
        serde_json::to_string(&effector_protocol::HostOp::Schema).unwrap(),
        r#"{"op":"schema"}"#
    );
}

#[test]
fn a_dispatch_carries_the_envelope_whole() {
    // aura ADR-0056: the job's shape is the control plane's rule, so the node carries
    // the envelope as data and the wire says nothing about what is inside it. The
    // submitting booth in that payload is the door's to overwrite (it is the caller's
    // claim, and the caller does not name whose state the results become).
    let job = serde_json::json!({ "id": "j1", "booth": "someone/else", "ops": [] });
    let op = effector_protocol::HostOp::Dispatch {
        job: job.clone().into(),
    };
    let serialized = serde_json::to_string(&op).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&serialized).unwrap(),
        serde_json::json!({"op": "dispatch", "job": {"id": "j1", "booth": "someone/else", "ops": []}})
    );
    let back: effector_protocol::HostOp = serde_json::from_str(&serialized).unwrap();
    assert!(
        matches!(&back, effector_protocol::HostOp::Dispatch { job: j } if j.to_json().unwrap() == job)
    );
}

#[test]
fn a_resource_ask_carries_the_kind_and_the_direction() {
    // The plane mints, the node moves (ADR-0003 §1). The wire carries the KIND and whether
    // this ask writes; the ref, the mount and the remote name stay on the node's side,
    // because they describe ITS disk and it already holds them.
    let op = effector_protocol::HostOp::ResourceMaterial {
        kind: "object".into(),
        verb: "publish".into(),
    };
    assert_eq!(
        serde_json::to_string(&op).unwrap(),
        r#"{"op":"resource_material","kind":"object","verb":"publish"}"#
    );
    let back: effector_protocol::HostOp =
        serde_json::from_str(r#"{"op":"resource_material","kind":"git","verb":"get"}"#).unwrap();
    assert!(
        matches!(back, effector_protocol::HostOp::ResourceMaterial { ref kind, ref verb } if kind == "git" && verb == "get")
    );
    // The direction has a NAME and one home: the plane and the node both parse it here, so
    // "not a get" can never be read as "publish".
    assert!(effector_protocol::resource::Verb::parse("publish").unwrap().writes());
    assert!(!effector_protocol::resource::Verb::parse("get").unwrap().writes());
    assert!(effector_protocol::resource::Verb::parse("write").is_err());
}

#[test]
fn capability_surface_carries_only_what_it_can_enforce() {
    // The surface answers "which carriers does this node carry, under which alias". The jail's
    // fs/network declarations left with the jail (effector ADR-0003 §1), so a default surface is
    // empty in both of its fields and claims nothing else.
    let c = effector_config::CapabilitySurface::default();
    assert!(c.carriers.is_empty());
    assert!(c.node_alias.is_empty());
}

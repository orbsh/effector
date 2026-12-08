//! The score carrier's contract (ADR-0007): a graph runs, a step the language
//! does not own is answered by the host bridge, and the two ways a run can fail
//! to produce an answer are refused by name rather than answered with `null`.
//!
//! Panicking on a failed `expect` IS the report in a test, so the workspace's
//! no-unwrap rule is waived here and nowhere else.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::Arc;

use effector_runtime::carrier::executor::{Executor, StreamOp};
use effector_runtime::carrier::{HostBridge, HostFn};
use effector_runtime::carrier::score::ScoreExecutor;
use serde_json::{Value, json};

fn bridge(functions: Vec<(&str, HostFn)>) -> HostBridge {
    HostBridge {
        functions: functions
            .into_iter()
            .map(|(name, f)| (name.to_string(), f))
            .collect::<BTreeMap<_, _>>(),
        storage: None,
        emit_bytes: None,
        venue: None,
    }
}

/// A generic function: the object it was handed, so a test can assert exactly
/// what crossed the seam.
fn echo_answer(answer: Value) -> HostFn {
    Arc::new(move |_arg: Value| Ok(answer.clone()))
}

#[test]
fn a_step_the_language_lacks_is_answered_by_the_bridge() {
    // `recall` is not score's: the graph names it, the bridge answers it, and the
    // answer goes on as a value (`len` then reads it like any other).
    let host = bridge(vec![(
        "recall",
        echo_answer(json!(["a", "b", "c"])),
    )]);
    let mut exec = ScoreExecutor::new(Some(&host)).expect("carrier");
    exec.load(
        r#"hits = recall(query: "the budget")
n = len(x: hits)
out = id(v: n)
"#,
    )
    .expect("load");

    let answer = exec.call("", &Value::Null).expect("run");
    assert_eq!(answer, json!(3), "the bridge's list, counted by the graph");
}

#[test]
fn the_ports_cross_the_seam_as_one_object() {
    // Every ctx function takes one object, so the node's ports are packed as
    // exactly that — the shape aura's `ctx.invoke` already expects.
    let seen: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    let f: HostFn = Arc::new(move |arg: Value| {
        log.lock().unwrap().push(arg);
        Ok(json!(true))
    });
    let host = bridge(vec![("invoke", f)]);
    let mut exec = ScoreExecutor::new(Some(&host)).expect("carrier");
    exec.load(
        r#"ok = invoke(type: "booth", key: "counter", handler: "bump")
out = id(v: ok)
"#,
    )
    .expect("load");
    exec.call("", &Value::Null).expect("run");

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "one fire, one call");
    assert_eq!(
        seen[0],
        json!({"type": "booth", "key": "counter", "handler": "bump"})
    );
}

#[test]
fn a_name_the_bridge_does_not_have_fails_at_the_firing_and_names_the_node() {
    let host = bridge(vec![]);
    let mut exec = ScoreExecutor::new(Some(&host)).expect("carrier");
    // Load is not the judge of existence: the graph is a deployed artifact and
    // the table belongs to the realm (score ADR-0001 §3).
    exec.load("x = recall(query: 1)\nout = id(v: x)\n")
        .expect("load reads the name without judging it");

    let e = exec.call("", &Value::Null).expect_err("nothing answers `recall`");
    let e = format!("{e}");
    assert!(e.contains("nothing is bound under `recall`"), "{e}");
    assert!(e.contains("`x`"), "the node is named: {e}");
}

#[test]
fn an_answer_the_graph_never_produced_is_refused_by_name() {
    // The default answer node is `out`; asking for one the program does not have
    // is a refusal that names it. Answering `null` would tell the caller the
    // program ran and produced nothing, which is a different (and untrue) story.
    let host = bridge(vec![("recall", echo_answer(json!(1)))]);
    let mut exec = ScoreExecutor::new(Some(&host)).expect("carrier");
    exec.load("n = lit(value: 1)\nout = id(v: n)\n")
        .expect("load");

    let e = exec.call("execute", &Value::Null);
    match e {
        Ok(v) => panic!("a missing answer node answered {v}"),
        Err(e) => assert!(
            format!("{e}").contains("the graph's answer `execute` never fired"),
            "{e}"
        ),
    }
}

#[test]
fn the_language_alone_runs_a_program_with_no_bridge() {
    // No host at all is not an error: a purely local program is a score program
    // like any other, and `std` is the whole table.
    let mut exec = ScoreExecutor::new(None).expect("carrier");
    exec.load("xs = range(n: 4)\nout = sum(xs: xs)\n").expect("load");
    assert_eq!(exec.call("", &Value::Null).expect("run"), json!(6));
}
fn start(stream_id: &str, handler: &str) -> StreamOp {
    StreamOp::Start {
        stream_id: stream_id.to_string(),
        handler: handler.to_string(),
        args: Value::Null,
    }
}

fn next(stream_id: &str, handler: &str) -> StreamOp {
    StreamOp::Next {
        stream_id: stream_id.to_string(),
        handler: handler.to_string(),
        args: Value::Null,
    }
}

fn dispose(stream_id: &str, handler: &str) -> StreamOp {
    StreamOp::Dispose {
        stream_id: stream_id.to_string(),
        handler: handler.to_string(),
        args: Value::Null,
    }
}

#[test]
fn a_yield_leaves_the_run_as_an_item_and_the_answer_ends_the_stream() {
    // `yield` is a tee: the value goes on down the graph AND leaves the run (score
    // ADR-0016). On the unified seam (ADR-0036) a value that left is an item, and
    // the run's own answer is the terminal value.
    let mut exec = ScoreExecutor::new(None).expect("carrier");
    exec.load(
        r#"x = lit(value: 7)
y = yield(v: x)
out = id(v: y)
"#,
    )
    .expect("load");

    let first = exec.iterate(start("s1", "")).expect("start hands out the yield");
    assert_eq!(
        first,
        json!({"done": false, "item": 7}),
        "the yield is an item, not the answer"
    );

    let last = exec.iterate(next("s1", "")).expect("next closes the stream");
    assert_eq!(last, json!({"done": true, "value": 7}), "the answer ends it");
}

#[test]
fn a_graph_that_yields_nothing_answers_once_in_its_start() {
    // The shape every non-generator carrier has (ADR-0036 §2): one value, in the
    // Start. `Next` refuses rather than inventing a second pull.
    let mut exec = ScoreExecutor::new(None).expect("carrier");
    exec.load("xs = range(n: 4)\nout = sum(xs: xs)\n")
        .expect("load");

    let only = exec.iterate(start("s2", "")).expect("start");
    assert_eq!(only, json!({"done": true, "value": 6}));

    let e = exec.iterate(next("s2", "")).expect_err("there is nothing to pull");
    assert!(
        format!("{e}").contains("answered once, in its Start"),
        "{e}"
    );
}

#[test]
fn abandoning_a_stream_is_not_a_failure() {
    // Disposing a stream that still owes items succeeds and forgets it: tearing
    // down reports what happened, and nothing was lost outside this carrier.
    let mut exec = ScoreExecutor::new(None).expect("carrier");
    exec.load(
        r#"x = lit(value: 1)
y = yield(v: x)
out = id(v: y)
"#,
    )
    .expect("load");

    exec.iterate(start("s3", "")).expect("start");
    let gone = exec.iterate(dispose("s3", "")).expect("dispose");
    assert_eq!(gone, json!({"done": true}));

    let e = exec.iterate(next("s3", "")).expect_err("the stream is gone");
    assert!(
        format!("{e}").contains("answered once, in its Start"),
        "{e}"
    );
}

/// A host step that cannot answer yet is a PARK, and the run leaves as a journal:
/// this carrier keeps nothing between calls, so the state has to travel. The
/// second call carries the same journal back with the answer in it, and the step
/// is not asked again — an answer IS the firing (score ADR-0016 §2).
#[test]
fn a_host_that_needs_a_person_parks_and_the_journal_carries_the_run_out() {
    let host = bridge(vec![(
        "ask",
        echo_answer(json!({ "$park": { "key": "who?" } })),
    )]);
    let mut exec = ScoreExecutor::new(Some(&host)).expect("carrier");
    exec.load("a = ask(q: \"who?\")\n").expect("load");

    let parked = exec.call("a", &Value::Null).expect("a park is a value, not an error");
    let token = parked["parked"]["tokens"][0].as_u64().expect("a token");
    let journal = parked["parked"]["journal"]
        .as_str()
        .expect("the run left as a journal")
        .to_string();
    assert!(journal.len() > 20, "a journal, not an empty string: {journal}");

    let out = exec
        .call(
            "a",
            &json!({ "resume": { "journal": journal, "answers": { token.to_string(): 42 } } }),
        )
        .expect("resume");
    assert_eq!(out, json!(42), "the answer landed on the parked step");
}

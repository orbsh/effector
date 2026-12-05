# 0007 — `score` joins the executor keys: a table over the bridge

> **Languages:** [English](0007-a-carrier-gets-a-table.md) (primary) · [中文](0007-a-carrier-gets-a-table.zh-CN.md)

**Status:** Accepted (2026-12-02). Depends on score's `docs/adr/0001-a-name-is-a-method.md` and `docs/adr/0016-*.md` (both landed). Consumed by aura ADR-0055 and gravity ADR-0019.
**Date:** 2026-12-02

## Context

`spawn_executor(language, source, host, encoding)` (`crates/runtime/src/carrier/executor.rs`) is the one place a language name becomes a carrier. Its keys were `steel`, `python`, `induction`, `induction-socket`, `exec`. The embedded ones run the code row's text in-process and take host functions as `HostBridge { functions: BTreeMap<String, HostFn>, storage, emit_bytes }`.

`HostFn` is synchronous — `Fn(Value) -> Result<Value>` — and that is not an accident: the carriers run their program on a blocking thread, so a host function may block on the realm's call model (aura's `ctx.invoke` does exactly that).

score's side of the seam is a stack of method tables: a program names steps it does not implement, the stack is asked in order, and the first layer claiming the name answers (`MethodTable::invoke`). The language keeps no table of names — and, since score ADR-0001, no existence question either.

## Decision

**RULING — the carrier is a method table over the bridge. `score` is one more executor key; each `HostBridge` function becomes one answer, and effector interprets no name and keeps no list of its own.**

### 1. The key

```rust
"score" => Box::new(super::score::ScoreExecutor::new(host)?),
```

`score-core` is a git dependency pinned by `Cargo.lock` — the house rule for a published library: no path dependency, because CI would have to grow a clone step and a path edge pins no rev.

### 2. The table

```rust
let mut methods = score_core::Methods::std();
if let Some(bridge) = host {
    methods = methods.layer(Bridge { functions: bridge.functions.clone() });
}
```

The bridge is the top layer, over `std`. That order is the whole composition rule: a program's `len` is the language's, and everything else goes to the host — a caller that wants to shadow `len` builds a different stack, which is aura's business (ADR-0055), not the node's.

### 3. `load` and `call`

`Executor::load(source)` parses and validates **once**: `score_lang::parse(source)` (the front end is its own crate since 2026-12-04), then `validate_with(&mut graph, &self.methods)`. The validator types each node by the interface of the layer that will answer it — so a declared shape is checked and an undeclared one claims nothing. Existence is not asked, at load or anywhere else: the program is a deployed artifact and the table belongs to the realm, so the firing is the test. score's `needs(g)` is available here and is *not* consulted: what a program asks for is the deployer's business (aura ADR-0055).

`Executor::call(handler, args)` runs the graph:

- `args` is a JSON object; it seeds the program's declared `input` through `exec::input_seed`, which refuses a name the program does not declare. A program with no `input` and a non-null `args` is refused with the fact, not silently dropped.
- `handler` names the node whose value is the answer; the default when the code row leaves `entry` empty is `"out"`. An answer the run never produced is refused by name — "the graph's answer `execute` never fired" — never answered with `null`.
- The run is `exec::run_from_methods(&graph, false, &seed, 0, &self.methods)`: one call, one value, no state kept between calls but the parsed graph.

### 4. The translation, and its whole extent

```rust
impl score_core::MethodTable for Bridge {
    fn signatures(&self) -> Vec<Interface> {
        // One interface per registered function — the names are known, the shapes
        // are not (a ctx function takes one object and says nothing about it).
        // The `*` entry is last in this layer: a name nobody registered is then
        // answered by the bridge's sentence rather than by score's.
        names.map(|n| Interface::new(n, vec![], Ty::Any)).chain([Interface::new("*", vec![], Ty::Any)])
    }

    fn invoke(&self, name: &str, ports: &BTreeMap<&str, Value>) -> Result<Value, String> {
        let f = self.functions.get(name)
            .ok_or_else(|| format!("nothing is bound under `{name}`"))?;
        // One argument, as every ctx function takes: the node's ports as an object.
        let arg = ports.iter().map(|(k, v)| (k, to_json(v))).collect::<Object>();
        f(arg).map_err(|e| format!("`{name}`: {e}")).and_then(|v| from_json(v))
    }
}
```

That is the entire carrier. It does not know which names are "tools", which are "context", or what any of them mean; it looks the string up, and a name the bridge has not registered is an error naming the name. A program that writes `ok = invoke(type: "booth", key: "counter", handler: "bump")` hands over exactly `{"type": "booth", "key": "counter", "handler": "bump"}` — the object aura's `ctx.invoke` already takes. The value crosses as score's own value face (scalars, lists, records, variants), flattened by `to_json`/`from_json` at this edge, the same flattening steel's `json_to_steel`/`steel_to_json` pair does on its side.

`Send` is asserted once, the way the steel carrier does it: score's table is a stack of `dyn MethodTable`, so the type is Send-free at the type level even though every layer this carrier registers is `Send` (the bridge over `Arc` host functions, and `std`). That is the carrier's contract, not a runtime risk.

### 5. Async: the bridge blocks, and a parked run is refused by its token

`HostFn` is synchronous, so a host that answers asynchronously blocks one thread of the carrier's pool. That is correct: it is what `ctx.invoke` already does, and short calls are cheap.

score's suspend point is IN (ADR-0016, 2026-12-04): a table may answer `Answer::Pending`, the run records a `Park` with an engine-minted token, and `Instance::answer(token, value)` continues it. This carrier keeps nothing between calls — a run is a value — so a parked run is not continued in place: it leaves as a journal (`From(snapshot)`) and comes back with the answers (§ A step that waits leaves as a journal). The refusal this used to be is gone: nothing is refused, and nothing is lost.

## Consequences

- **One more embedded carrier, no new protocol.** No frame or wire changes: a score program travels as a code row like any other language.
- **The node stays dumb about meaning.** effector's job is `(language, source, bridge)`. Whether `recall` is a memory read, a tool, or a booth call is decided where the bridge was built, i.e. in aura.
- **A missing name is discovered at the firing, not at load.** That is the intended trade: the program is loaded once and may never walk the path that carries the name; the deployer who wants it caught early has the program's `needs` list and the realm's addresses, which the node does not have.
- **The stream is the run's yields, and nothing else.** A graph finishes in one firing pass, so `iterate` has every item in hand at `Start`: one item per `yield` (score ADR-0016's tee), in the order they left, then the answer as the terminal value. A graph that yielded nothing answers once, in its `Start`, and `Next` refuses — the same shape every non-generator carrier has (ADR-0036 §2). Nothing is suspended, so `Dispose` only forgets.

## Alternatives considered

- **A `score` arm that spawns `score-cli` as a subprocess.** Rejected: the CLI has no bridge, so every bound step would be refused by construction, and the point is that they are answered. It also costs a process per booth for an interpreter that is a Rust library.
- **Teaching score the bridge vocabulary** (`ctx.invoke`, `ctx.emit` as language words). Rejected in score's ADR-0001: the language would learn one host's names.
- **Passing the bridge per call rather than at spawn.** Rejected: the bridge is the node's context, not the call's argument; a per-call bridge would make one program mean two things on two calls, and the journal would not say which.

## Landed

- `crates/runtime/src/carrier/score.rs` — the carrier and the bridge layer.
- The `"score"` arm in `spawn_executor`, and the `score-core` git dependency.
- `crates/runtime/tests/score_carrier.rs`, eight cases: a step the language lacks answered from the bridge; the ports crossing as one object (the `ctx.invoke` shape); a name the bridge does not have refused at the firing, naming the node; an answer the run never produced refused by name; a program with no bridge running on `std` alone; a `yield` leaving the run as a stream item and the answer ending it; a graph that yielded nothing answering once in its `Start`; abandoning a live stream succeeding and forgetting it.
- 2026-12-04: the seam's `MethodTable::invoke` returns `Answer`, so the bridge wraps each host value as `Answer::Value` — one call, one value.
- 2026-12-04: and the one exception is a park. A host function answering `{"$park": …}` makes the carrier hand the whole run out as a journal and take it back with the answers; the parked test drives that round trip.

## A step that waits leaves as a journal

`MethodTable::invoke` can answer `Answer::Pending`, and one bridge shape says so:
a host function returning `{"$park": {"key": "…"}}` is read as a wait (the key is the
host's own name for it), never as a value. Everything else stays "one call, one value".

A carrier keeps nothing between calls, so a parked run cannot be answered in place. It
leaves instead — as a journal, which is score's own portable form for a run that is not
at its start (`From(snapshot)`, the same record `score compact` writes):

```
{"parked": {"tokens": [1], "journal": "<base64>"}}
{"resume": {"journal": "<base64>", "answers": {"1": 42}}}
```

The second call replays that journal, appends the answers as records (an answer IS the
firing, score ADR-0016 §2), and drives from there — calling the host again would only
park it again. The journal's header must name this graph, so a state from another
program is refused by name. Nothing of the run stays in the process: whoever holds the
journal may keep it for as long as the person takes, which is what the venue needs
(aura ADR-0051's temporary realm dies with its job; the journal is what outlives it).

## Tests

```
cargo test -p effector-runtime --test score_carrier
cargo test
```

## Related records

- score `docs/adr/0001-a-name-is-a-method.md` — the seam this carrier feeds.
- aura `docs/adr/0055-the-table-is-the-hosts.md` — who fills the bridge and what the names address.
- gravity `docs/adr/0019-gravity-submits-a-job.md` — who writes these programs.
- ADR-0004 (carriers and the box each one lives in): `score` is an in-process box, like `steel`.
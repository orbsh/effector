# 0007 — `score` joins the executor keys: the bridge, looked up by name

> **Languages:** [English](0007-a-carrier-gets-a-table.md) (primary) · [中文](0007-a-carrier-gets-a-table.zh-CN.md)

**Status:** Proposed (2026-12-02). Depends on score's `docs/adr/0001-a-name-is-a-method.md` (landed, except the suspend point). Consumed by aura ADR-0055 and gravity ADR-0019.
**Date:** 2026-12-02

## Context

`spawn_executor(language, source, host, encoding)` (`crates/runtime/src/carrier/executor.rs:647`) is the one place a language name becomes a carrier. Its keys today are `steel`, `python`, `induction`, `induction-socket`, `exec`. Two are embedded: the executor is a library, the code row's text is compiled at spawn, and host functions arrive as `HostBridge { functions: BTreeMap<String, HostFn>, storage, emit_bytes }`.

`HostFn` is synchronous — `Fn(Value) -> Result<Value>` — and that is not an accident: the carriers run their program on a blocking thread, so a host function may block on the realm's call model (aura's `ctx.invoke` does exactly that). Steel already turns the bridge into callable names: `register_host` (`carrier/steel.rs:122`) registers every `(name, f)` as the builtin `ctx.<name>`.

score now has the same seam from the other side: `exec::Host::call(op, ports) -> Result<Value, String>`, and `run_with_host(g, trace, inputs, &dyn Host)`. A score program names steps it does not implement; whoever runs it answers them. score keeps no table of names and no notion of an interface: it sends the name and the ports, and believes what comes back.

## Decision

**RULING — the carrier is the bridge, looked up by name. `score` is one more executor key; each `HostBridge` function becomes one answer, and effector interprets no name and keeps no list of its own.**

### 1. The key

```rust
"score" => Box::new(super::score::ScoreExecutor::new(host)?),
```

`score-core` is a git dependency pinned by `Cargo.lock` — the house rule for a published library: no path dependency, because CI would have to grow a clone step and a path edge pins no rev.

### 2. `load` and `call`

`Executor::load(source)` parses and validates **once**: `parse_with(source, Unbound::Allow)`, then `validate_with(&g, &|_| true)`. The carrier is not the layer that decides which names exist — the program is a deployed artifact and the table belongs to the realm — so it vouches for every name and lets the firing be the test. score's `needs(g)` is available here and is *not* consulted: what a program asks for is the deployer's business (aura ADR-0055), not the node's.

`Executor::call(handler, args)` runs the graph:

- `args` is a JSON object; it seeds the program's declared `input` (`{"x": …}` → `x`). A program with no `input` and a non-null `args` is refused with the fact, not silently dropped.
- `handler` names the node whose value is the answer (mounts already write `entry: "execute"`; a score program uses a node name, and the carrier's default when the code row leaves it empty is `"out"`). The answer is `run.values[(handler, out_port)]`; a node that never fired is refused by name — "the graph's answer `execute` never fired" — never answered with `null`.
- The run is `run_from_host(&g, trace = false, &seed, 0, Some(&bridge))`.

### 3. The translation, and its whole extent

```rust
impl score_core::exec::Host for Bridge {
    fn call(&self, op: &str, ports: &BTreeMap<&str, Value>) -> Result<Value, String> {
        let f = self.functions.get(op).ok_or_else(|| format!("nothing is bound under `{op}`"))?;
        // One argument, as every ctx function takes: the `args` port when the
        // program wrote one, otherwise an empty object.
        let arg = ports.get("args").map(to_json).unwrap_or(serde_json::json!({}));
        f(arg).map_err(|e| e.to_string()).map(|v| from_json(v))
    }
}
```

That is the entire carrier. It does not know which names are "tools", which are "context", or what any of them mean; it looks the string up, and a name the bridge has not registered is an error naming the name. The value crosses as score's own value face (scalars, lists, records, variants), flattened by `to_json`/`from_json` at this edge — the same flattening steel's `json_to_steel`/`steel_to_json` pair does on its side.

### 4. Async: the carrier blocks today, suspends later

`HostFn` is synchronous, so a host that answers asynchronously blocks one thread of the carrier's pool (`spawn_blocking`). That is correct today: it is what `ctx.invoke` already does, and short calls are cheap.

score's next step is `Answer::{Value, Pending}` — the run stops with a token, and `resume_value(run, token, value)` continues it. When that lands, this carrier maps `Pending` onto the executor seam's existing envelope mode (a response that says "not yet"), and the realm answers later. The carrier's code changes by one match arm; nothing about the bridge does.

## Consequences

- **One more embedded carrier, no new protocol.** No frame or wire changes: a score program travels as a code row like any other language.
- **The node stays dumb about meaning.** effector's job is `(language, source, bridge)`. Whether `recall` is a memory read, a tool, or a booth call is decided where the bridge was built, i.e. in aura.
- **A missing name is discovered at the firing, not at load.** That is the intended trade: the program is loaded once and may never walk the path that carries the name; the deployer who wants it caught early has the program's `needs` list and the realm's addresses, which the node does not have.
- **No streaming.** `call` returns one value; a score program has no generator, so the response is an envelope with a single `data`.

## Alternatives considered

- **A `score` arm that spawns `score-cli` as a subprocess.** Rejected: the CLI has no bridge, so every bound step would be refused by construction, and the point is that they are answered. It also costs a process per booth for an interpreter that is a Rust library.
- **Teaching score the bridge vocabulary** (`ctx.invoke`, `ctx.emit` as language words). Rejected in score's ADR-0001: the language would learn one host's names.
- **Passing the bridge per call rather than at spawn.** Rejected: the bridge is the node's context, not the call's argument; a per-call bridge would make one program mean two things on two calls, and the journal would not say which.

## Landed / not yet

- **Landed:** score's seam (`Host`, `needs`, `Interface`, `Value::from_json`), the key list above, `HostBridge`'s shape.
- **To build:** `crates/runtime/src/carrier/score.rs` (≈200 lines), the `"score"` arm, a `score-core` git dependency, and `crates/runtime/tests/score_carrier.rs` with three cases: a bound step answered from the bridge; a missing name refused at the firing (naming the node); an answer node that never fires refused by name.

## Tests

```
cargo test -p effector-runtime --test score_carrier
cargo test -p effector-protocol
```

## Related records

- score `docs/adr/0001-a-name-is-a-method.md` — the seam this carrier feeds.
- aura `docs/adr/0055-the-table-is-the-hosts.md` — who fills the bridge and what the names address.
- gravity `docs/adr/0019-schematic-becomes-score.md` — who writes these programs.
- ADR-0004 (carriers and the box each one lives in): `score` is an in-process box, like `steel`.

## Errata (2026-12-02) — the seam is a stack of method tables

score's exit is not one host function table but `Methods::invoke(name, ports)`: the run hands the name to a stack of `MethodTable` layers, and the first layer that claims the name answers — `std` is simply the bottom layer, and a layer whose interface is `*` answers what nothing else does. Nothing in the rulings above changes: a carrier still looks a name up and believes the answer. Two consequences are worth writing down.

- The carrier is handed the whole stack, not one table. How it was composed — which environment loaded which layers, and what the deny list removed — is the host's business; the node neither composes nor inspects it.
- No existence question remains anywhere. score's parser accepts any name, its validator checks none, and a name no layer claims fails at the firing in the table's words ("no method `x` in this table"), placed with the node and its line by the run's driver.

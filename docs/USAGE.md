# Effector — control-plane integration guide

> **Languages:** [English](USAGE.md) (primary) · [中文](USAGE.zh-CN.md)

Everything a control plane must implement to drive a Effector: how the connection is
established, which frames are exchanged, and which obligations come with each of
them. The authoritative sources are the frame types in `crates/protocol` and the
wrapper behaviour in `crates/runtime/src/remote.rs`; a working control-plane end is
Aura's effector gateway (`aura/crates/engine/src/effectors.rs`), and the acceptance tests
under `crates/runtime/tests/` are fake control planes driving the frames one by one.

## 1. Roles

The Effector is a **client**: it dials out, registers, then serves what arrives. It
opens no port and initiates nothing of its own — the only URL it ever fetches is a
call's declared `code.url`.

The Effector is also **skill-blind**: it never sees a skill, an operation name, or an
LLM prompt. What arrives is `executor` (the name of the execution unit), `entry` (the entry
point inside the code), `language` (which runtime), `args`, and `code` (the
executable). Resolving a skill into that set is control-plane work — and none of
the fields carries capability semantics: the Effector derives nothing from `executor`
or `entry` beyond an identity and an entry-point name.

The Effector owns runtimes, executors, and whatever contains them (its `class`). The control plane owns identity, scheduling, deadlines, ctx scope, and
policy (whether an operation is AI-generated live or pre-audited).

### 1.1 The hops: which protocol runs where

This document describes ONE hop. The effector sits between two, and each hop
has its own ABI:

- **Outer hop — control plane ↔ effector**: the frames in `crates/protocol`,
  over a WS, one JSON-text message per frame (§2–§8 below). The control plane's
  own client-facing protocols terminate AT the control plane — aura's realm
  events, and prism's client event protocol (`signup` / `login` / `logout`,
  echo events, `turn.*`). They never cross this hop: what arrives here is a
  `call`, never an event. In particular the effector never sees an account, a
  device, or a login: identity is control-plane payload and reaches a script
  only as part of `args`.
- **Inner hop — effector ↔ resident extension process**: **Induction**
  (`~/world/induction`, `crates/induction-{protocol,host,guest}`) — the host
  names an executable, spawns it, handshakes, delivers typed frames over stdio,
  and serves the `ctx.*` arms the child invokes back; the child dies with the
  host. Its only site in this workspace's effector-side code is the process
  carriers: `crates/runtime/src/carrier/exec.rs` (plus the executor registry that
  owns the children). The bare `exec` one-shot carrier is deliberately NOT
  Induction — it has no protocol at all.
- Which hop a booth rides is the control plane's decision: `language` names the
  carrier, and for a process carrier the spawn spec IS the executable. A control
  plane that embeds the carriers in its own process (aura's realm does) drops the
  outer hop for that booth; the inner one is unchanged — which is exactly why it
  hangs on an ABI of its own rather than on this connection's vocabulary.

Two protocols at two hops, then — not one protocol in two layers. They are
joined end to end by the control plane, and neither side of one has to know the
other's shapes.

## 2. Connection and startup

Order of operations at effector startup:

1. Read the config file — `argv[1]`, default `effector.json`.
2. Take the token: `--token-stdin` (one line, what a launcher uses), else `--token`, else the
   config's `token` field. An empty token is a **startup failure**: the process never dials.
   Why stdin and not argv or env: `/proc/<pid>/cmdline` is readable by every process of the same
   uid on the host, and the node's environment is inherited by the guest it spawns.
3. Dial `control_plane_url` and register. Then reconnect forever on drops (§6).

```json
{
  "control_plane_url": "ws://127.0.0.1:8787",
  "class": "host",
  "token": "…minted by the control plane (POST /admin/nodes)…",
  "capabilities": {
    "node_alias": "home-pc",
    "carriers": ["steel", "python", "induction"]
  }
}
```

- `control_plane_url` — WebSocket only. There is no degraded fallback by design
  (long-polling was rejected; a WS-only egress is the contract).
- `class` — **what contains this node**, and the only containment decision the node makes
  (ADR-0003 §1). `host` (default): a process on somebody's machine, running with that machine's
  authority. `container`: the node IS the container's root process, started by
  `deploy/node-container.nu` (`docker run --rm --init -i …`), and its filesystem is the boundary.
  The claim is checked against the marker the runtime leaves (`/.dockerenv`, `/.containerenv`) at
  load: a host process that says `container` is refused, because a claim nothing enforces is a lie
  the config removes from the file only.
- `token` — the node's authority (ADR-0003). The control plane mints it for the
  alias and keeps only its digest; the node attaches it to the mount URL as
  `?token=…`, and the connection that results authorizes every call afterwards.
  It never expires on a clock — revoking means minting a new one. An empty token is a startup
  failure.
- `capabilities.node_alias` — **the alias must be set.** The default is the empty
  string, and a effector registered as `""` cannot be addressed by name (the failure
  shows up on the control-plane side as "effector not connected").
- The jail's fields (`sandbox`, `fs_scope`, `deny_read`, `cwd`, `network`) are **gone**
  (2026-11-17). They were the per-call bubblewrap policy, and the per-call jail was retired with
  ADR-0003 §1: what contains the process is the `class`, decided by the launcher that started it.
  A config that still carries them is refused by the unknown-field rule rather than silently
  ignored — an operator who writes `fs_scope` believes they have a boundary, and the honest answer
  is that the file no longer offers one. What replaces the containment question is on the CALL side:
  a `ToolCall` that says nothing requires a **container**, and a host node refuses it by name
  ("`call … requires a container, and this node is host`"); `requires: "host"` is the exception a
  caller asks for explicitly.
- Where delivered code runs: the `steel` and `python` carriers execute **inside this process** (they
  are this node's own VM), and `exec`/`induction` spawn a child that inherits the node's authority.
  In a container node all of them are inside the container, which is the point of running the node
  as PID 1.
- `lease` — when this node leaves (ADR-0003). Defaults to never: a node on a host
  reconnects and stays. A node that IS a container sets `idle_secs = 15` (the grace;
  it doubles per call served and caps at `max_idle_secs`, default 300) and
  `exit_on_disconnect = true`, so the process leaving IS the container ending —
  nothing is saved on the way out, because durable data crossed the boundary by then.
- There is no `command_exec` field: running a delivered script IS this node's job,
  and the jail admits `exec` by construction, so "may execute" was never a
  capability distinct from existing. It was retired rather than wired (ADR-0001's
  Update).
- The rule behind the remaining refusal (ADR-0001): a declared field is a
  published capability, so it must name its **enforcement point** — a claim this
  node cannot honor fails the startup instead of being registered as a lie.

Connection shape: one WS message carries exactly one frame, as JSON text tagged by
`"type"`. The effector's reader and writer are separate tasks, so the connection is
**full-duplex** — frames flow in both directions while a call executes (§4.2
depends on this). Non-text WS messages are ignored.

## 3. Handshake

There is no challenge and no signature. The node dials
`ws://…/effector/<alias>?token=…`; the plane validates the token BEFORE serving the
socket, hashes it, and (in `required` posture) asks its registry whether that digest
is approved for the alias. The first frame the node then sends is a declaration of
shape; the plane answers `registered`.

```json
{ "type": "register", "node_alias": "home-pc",
  "carriers": ["steel", "python", "induction"] }
```

```json
{ "type": "registered" }
```

- `node_alias` keys the connection on the control-plane side. A reconnection is a
  re-registration: the control plane must replace the previous connection for that
  alias (the old one is already dead).
- `credential` is validated here and mapped to the user's namespace. The capability
  list is what the control plane writes into that user's namespace registry.

## 4. Frames

| Direction | `type` | Purpose |
|---|---|---|
| effector → CP | `register` | presence + capability handshake (§3) |
| CP → effector | `registered` | handshake accepted |
| CP → effector | `call` | one operation |
| effector → CP | `result` | that operation's answer |
| effector → CP | `host` (`kind: "call"`) | a `ctx.*` host call the running script made |
| CP → effector | `host` (`kind: "result"`) | the answer to that host call |

### 4.1 `call` / `result`

`executor` is the caller's opaque **name for one execution unit**: the Effector
keys its executor by it (`effector/<node_alias>/<executor>`), so calls sharing an
`executor` share runtime state (VM / module globals) and calls with different
values never do. It must be stable across calls — an upstream booth's `type/key`
is the natural value. The per-call `call_id` cannot serve here: it is unique per
call, so an executor keyed by it would cold-start every time.

`entry` names the entry point inside the delivered code. It is **not** a lookup
key: the Effector keeps no registry and resolves nothing against its value. A name
the code does not bind is an error value, never a magic redirect (one
execution shape per language, the dispatch-table ruling: languages with a
runtime name lookup ride it — python/steel dict/getattr, wasm export table;
languages without one hand-write a `main` + match on literal names).

`kind`/`stream` carry the unified envelope's verbs (ADR-0036): every dispatch
call is a stream op — `kind: "iterate_start"` (the default) with a minted
`stream`, and an invoke is the stream whose first reply is terminal. The
result's `Ok` payload is therefore an envelope (`{done: true, value: <ret>}`
for a plain handler, whose bare return the carrier wrapped).

`language` must be a carrier this node actually carries; an unknown or unbuilt
language is an error value in `result`, not a dropped call.

```json
{
  "type": "call",
  "call_id": "rp-7",
  "kind": "iterate_start",
  "stream": "stream-12",
  "executor": "notes/7",
  "entry": "read_file",
  "language": "python",
  "args": { "path": "/tmp/x" },
  "code": { "url": "https://cdn.example/ab12…", "sha256": "ab12…" }
}
```

```json
{
  "type": "call",
  "call_id": "rp-8",
  "kind": "iterate_start",
  "stream": "stream-13",
  "executor": "heavy/1",
  "entry": "main",
  "language": "induction",
  "args": {},
  "code": { "url": "https://cdn.example/3f9c…", "sha256": "3f9c…" }
}
```

(The `wasmtime` carrier retired with PLAN 4.21 — compiled languages ride `induction`
native children; the same reference shape delivers the content-addressed binary.)

`code` is one shape: a content-addressed **reference**; bytes never ride the
control frame (ADR-0027 — the frame carries the reference, the data path carries
the bytes):

- `url` — assembled by the control plane from a deployment-declared prefix plus
  the hash. The serving endpoint exposes content ONLY under its own `/{hash}`
  path, so the URL is self-verifying by construction.
- `sha256` — **asserted by this frame**, never parsed from the URL: a CDN may
  rewrite the path, and verification derived from a transport detail stands on
  the wrong side.

On receipt the Effector resolves the reference: a per-hash cache hit, else it
GETs `url` (30s timeout), verifies the bytes against `sha256` **before**
execution, and treats a mismatch — or non-UTF-8 bytes — as an error value, never
a silent accept. Resolved source is cached by hash for the process's life
(survives reconnects; a process start begins empty): content addressing makes
eviction trivial — new code is a new hash, a new key — so the cache grows with
distinct code, never with call count, and holds nothing that would need
recovering.

```json
{ "type": "result", "call_id": "rp-7", "outcome": { "Ok": { "done": true, "value": { "ok": true } } } }
{ "type": "result", "call_id": "rp-7", "outcome": { "Err": "unknown language 'koto'" } }
```

Every `call` gets exactly one `result`, success or failure. The success
payload is the unified envelope (ADR-0036 §1): a plain handler answers
`{done: true, value}` — the carrier wrapped its bare return; a stream that
started non-terminal answers `{done: false, item, stream_id}` on the Start
round. Results are message-sized by discipline: large artifacts never travel
the control plane — the operation handles them on the Effector side.

### 4.2 `host` — the ctx bridge

A running script can call back into the control plane. **This is how a delivered
script persists anything durable**: the control plane's store is the durable truth
and the effector keeps nothing between calls (its executor is a discardable
hot cache). State externalization is the architecture's founding shape, not an
escape hatch — and it is the reason the effector holds no storage and no data-plane
credentials of its own.

The mapping from script function to wire op:

| script fn | `op.op` | payload |
|---|---|---|
| `ctx.invoke` | `invoke` | `target_type`, `target_key`, `handler`, `args` |
| `ctx.iterate.start` | `iterate` | `target_type`, `target_key`, `handler`, `args` |
| `ctx.iterate.next` | `iterate_next` | `stream_id` |
| `ctx.iterate.dispose` | `iterate_dispose` | `stream_id` |
| `ctx.store` | `store_emit` | `instruction` — one okm Collection instruction, carried as data (`{"collection": …, "op": …, …}` as the script wrote it; the control plane executes it against the type's own storage plan) |
| `ctx.resource` | — (local) | `{op: "get"\|"publish", kind, remote, mount?}` — the NODE asks the plane for one transfer's material and moves the bytes itself, so no host op rides the wire. The script receives a locator: a path for `get`, the reference the store minted for `publish`. The credential the transfer spent never crosses into the guest |
| `ctx.emit` | `emit` | `event`, `data` — the control plane resolves routes in its realm; fire-and-forget on the business plane, still request/response at the frame layer (the answer is Null) |
| `ctx.dispatch` | `dispatch` | `job` — the envelope exactly as the script assembled it, carried as data (which fields a job has is the control plane's rule, not the node's). The submitting `booth` in it is overwritten from the routed instance: a caller does not name whose state the results become (aura ADR-0056 §1). Answers the `JobOutcome`; a realm minted for a job has no door and refuses |

**Remote-plane scope (ADR-0043 sync note)**: the wire carries every arm in the table
above. `stop.poll` / `stop.clear` (stage one of a stop, aura ADR-0047) ride the
induction frame rather than this table, because they are answered by the process that
supervises the activation. A name that is in neither place is unbound — steel: load
failure, python: AttributeError — never a silent no-op.

```json
{
  "type": "host", "kind": "call", "host_call_id": "h-1", "call_id": "rp-7",
  "op": { "op": "store_emit", "instruction": {
      "collection": "counters", "doc": {"visits": 1}, "key": {"id": 1},
      "op": "put_document" } }
}
```

```json
{
  "type": "host", "kind": "result", "host_call_id": "h-1",
  "outcome": { "Ok": { "ok": true } }
}
```

- `call_id` is the **enclosing** `call`'s id — that is how the control plane
  resolves the ctx scope (which booth instance's fields are being read/written).
  The Effector never needs to know its own instance key.
- `host_call_id` is minted by the Effector, unique per host call. The response must
  echo it; a response with an unknown id is silently dropped.
- **The script's host call blocks until the reply arrives.** There is no deadline
  on this side: an unanswered `host` call wedges that script call until the
  connection drops. Answer every `host` call.
- Host calls arrive **while** the enclosing `call` is still running — a
  half-duplex "read a call, answer it, read the next" server cannot carry this.
- `ctx.store` is persistence over the wire: the effector never parses the
  instruction (the schema lives with the type registration on the control
  plane); a type with no declared storage answers an error string.

## 5. Obligations checklist

1. Answer `register` with `registered` before sending anything else.
2. Send only frames in the table above, with every field present. The effector's
   reader **tears the connection down** on an unrecognized frame or one that does
   not parse (missing or mistyped field), then reconnects — treat both as protocol
   errors, not as forward compatibility.
3. Mint a unique `call_id` per request and correlate replies yourself.
4. Answer every `host` call - the script is blocked on it.
5. Own call deadlines. The effector has none for calls; results are only delivered on
   the live connection, so an in-flight call dies with it and the control plane's
   timeout is the only thing that ends it.
6. Treat a reconnection as a re-registration: replace the alias's connection, and
   expect to re-drive any state the effector does not hold (it holds nothing between
   calls).

## 6. Reconnect and lifecycle

- On any drop the effector reconnects with exponential backoff: 1s, 2s, 4s … capped at
  60s. **The backoff never resets** — not even after an hour of healthy running, so
  a long-lived connection that later drops reconnects at the current (up to 60s)
  delay.
- A **clean** close by the control plane does not reconnect: the effector treats it as
  fatal (`control plane closed the connection cleanly`) and exits the process. Use
  it only when you want that effector gone from that machine.
- Executor state is process memory; it survives reconnects but not an
  eviction or a process exit. Durable truth lives in the control plane's store.

## 7. Transcript

A complete exchange, one frame per line, as it appears on the wire (pretty-printed
above; single-line here for the flow):

```
effector → CP   {"type":"register","node_alias":"home-pc","credential":"tok-abc","carriers":["steel","python"]}
CP → effector   {"type":"registered"}
CP → effector   {"type":"call","call_id":"rp-7","kind":"iterate_start","stream":"stream-9","executor":"counter/k1","entry":"counter","language":"steel","args":{"n":4},"code":{"url":"http://cp.local/code/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}}
effector → CP   {"type":"host","kind":"call","host_call_id":"h-1","call_id":"rp-7","op":{"op":"store_emit","instruction":{"collection":"counters","doc":{"visits":1},"key":{"id":1},"op":"put_document"}}}
CP → effector   {"type":"host","kind":"result","host_call_id":"h-1","outcome":{"Ok":{"ok":true}}}
effector → CP   {"type":"result","call_id":"rp-7","outcome":{"Ok":{"done":true,"value":{"n":4}}}}
```

(`code` is the reference form — here with a placeholder hash: the effector fetches
that URL, verifies the asserted sha256 against the bytes, and runs the steel
source `(define (counter args) (hash "n" 4))` it resolves. The assembly is
illustrative — a script that emits one storage instruction and then returns is
just one of the shapes a call can take.)

## 8. Failure semantics

| Input | Effector behaviour |
|---|---|
| unknown `language` / carrier not built | `result` with an `Err` outcome |
| `code.url` hash mismatch, fetch timeout (30s), non-UTF-8 code | `result` with an `Err` outcome |
| unrecognized frame type, or a frame that does not parse | connection torn down, then reconnect |
| non-text WS message | ignored |
| `credential_env` variable missing at startup | process exits before dialing |
| `host` result with an unknown `host_call_id` | dropped (the caller already gave up) |

## 9. Evolution

New frame types and fields append to this document as sections; a change to an
existing frame's meaning belongs in `docs/PLAN.md` with the phase that lands it, and
in the protocol crate's doc comments, which are the machine-checked half of this
contract.
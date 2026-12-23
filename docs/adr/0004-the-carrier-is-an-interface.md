# 0004 — The carrier is an interface: pipes, sockets and a resident booth

> **Languages:** [English](0004-the-carrier-is-an-interface.md) (primary) · [中文](0004-the-carrier-is-an-interface.zh-CN.md)

**Status:** Proposed (2026-11-19). Nothing in this record is implemented; it is the shape the execution model should take before more is built on the current one.
**Date:** 2026-11-19

## Context

A booth is identified by `Body`: `Rust` (a handler compiled into the host), `Remote` (the same, on another node), `Script` (a guest process). `Script` is executed by effector's carrier, which today means exactly one thing: spawn a child process and talk to it over its stdin and stdout, framed by induction.

That single choice has been load-bearing in ways nobody wrote down. The guest learns when to stop because its parent closes stdin — so the process lifetime IS the pipe lifetime. A booth therefore cannot outlive a turn, cannot serve two users, and cannot be started any other way. Every deployment question ("how do I run gravity for everyone?") reduces to "change the carrier", and the carrier has no seam to change at.

Two costs are now concrete rather than hypothetical. First, **the model has no place for a resident booth**: gravity serving every user of an installation would need one process multiplexing turns, which the current lifetime rule forbade outright. Second, **the payload type was a `serde_json::Value` at every hop** (`HostFn`, `Realm::emit`, `aura_booth::Handler`), so a CBOR byte string could not cross and had to be re-spelled as base64 — measured at 4568 B of CBOR becoming 6168 B at that seam, which is no better than compact JSON (6182 B). Both were addressed here and in ADR-0009.

## The shape as it stands

```mermaid
flowchart TB
  subgraph CLIENT["client (browser · wasm renderer)"]
    B["page · renderer"]
  end

  subgraph PRISM["prism — the UI plane"]
    WS["WS endpoint (text JSON frames)"]
    SHELL["shell.yaml frame + island projection"]
    DEC["ui::decode_content"]
  end

  subgraph AURA["aura — dispatch (same process as prism)"]
    DISP["Handler = Fn(&Ctx, Value)"]
    RUST["Body::Rust booth (in process)"]
    REMOTE["Body::Remote booth (another node)"]
    MQ["an event is an MQ row"]
  end

  subgraph EFF["effector — the executing carrier"]
    CARRIER["carrier::exec spawns a child"]
    BRIDGE["HostFn(Value) carries frames back"]
  end

  subgraph BOOTH["gravity booth — one process per turn"]
    G["induction-guest loop: stdin / stdout"]
    T["turn.rs: json! builds accrete frames"]
  end

  B -- "WebSocket · JSON text" --> WS
  WS --> SHELL --> DEC
  DEC --> DISP
  DISP --> RUST
  DISP --> REMOTE
  DISP --> MQ
  DISP -- "a turn: spawn + pipe" --> CARRIER
  CARRIER -- "CBOR envelope (content still JSON text)" --> G
  G --> T
  T -- "accrete frame (JSON string)" --> G
  G -- "emitted frame" --> BRIDGE
  BRIDGE -- "Value (guest-shaped edge, ADR-0009)" --> DEC
  BRIDGE --> DISP

  classDef seam fill:#3a2020,stroke:#c05050,color:#f0d0d0
  class BRIDGE,DEC seam
```

Three properties of that picture are the ones this record is about, and none of them is a bug in any single crate:

1. **Lifetime is an accident of the pipe.** EOF-on-stdin is what ends a guest, so "one process per turn" is not a policy, it is the only possible behaviour.
2. **The carrier is a hard-coded decision, not an interface.** `exec` is the only implementation, so every deployment shape has to be expressed as "spawn a child".
3. **The payload type erases to `Value` at the realm seam.** Binary dies there, and so does every type the producer knew.

## Decision (proposed)

**RULING — the carrier becomes an interface with four implementations, and lifetime belongs to the carrier rather than to the pipe.**

1. **One trait, four carriers.** `in-process` (handler), `pipe` (a child, today's `exec`), `unix socket`, `tcp` (later QUIC). The booth supplies frames; the carrier supplies transport, and nothing above it knows which one is in use.

2. **Lifetime is the carrier's rule, stated per carrier.** `pipe` ends with EOF (the parent's close is the signal, as today). `socket` ends with a lease that must be renewed, so a resident booth can serve many turns and many users while still being reapable when its host stops answering. Neither rule is written into the guest's loop; the guest learns "stop" from a frame, not from a closed descriptor.

3. **A resident booth serves many users; isolation is per user, not per process.** Each user gets its own connection (or its own stream), so a slow consumer stalls only itself. This is what makes the shared process safe: the reasons to isolate are connection-level, and connections are already separate.

4. **The protocol carries no drop policy.** Frames are delivered reliably and in order; there is no coalescing, no priority, no per-op "droppable" rule, and no queue state machine. The one bound that stays is geometric: a single frame is capped in size, because an unbounded frame would head-of-line-block its own connection for as long as it takes to transmit. Producers decide how often to emit; the transport does not second-guess them.

5. **The payload type is part of the interface, and it is settled** (ADR-0009): every hop the plane owns carries `Payload` over `ciborium::Value` — `Realm::emit`, `mq::append`, `ToolCall.args` — so a CBOR string crosses without being re-spelled. The four edges that still take a `serde_json::Value` (`Handler`, `HostFn`, `aura_booth::Handler`) are a DECISION, not a debt: their consumer is the guest's own JSON-shaped language, so converting one would move the spelling a frame later and delete nothing.

## The shape proposed

```mermaid
flowchart TB
  subgraph CLIENT["client"]
    B["page · renderer<br/>subprotocol accrete-json | accrete-cbor<br/>or ?codec="]
  end

  subgraph PRISM["prism — UI plane and the translation point between legs"]
    WS["WS endpoint<br/>negotiated per connection"]
    SHELL["shell.yaml frame + island projection"]
    DEC["decode_content<br/>decode per leg · transcode at the edge"]
    PIN["PRISM_CODECS pins a deployment to one codec"]
  end

  subgraph AURA["aura — dispatch (untouched by this record)"]
    DISP["Handler = Fn(&Ctx, Value)<br/>guest-shaped edge: decided, ADR-0009"]
    RUST["Body::Rust booth (in process)"]
  end

  subgraph EFF["effector — the carrier interface"]
    CAR["Carrier trait: in-process | pipe | unix socket | tcp<br/>lifetime: EOF exit · lease residency"]
    EXEC["exec carrier: spawn a child, frame over pipes"]
    SVC["resident carrier: one process, many turns"]
  end

  subgraph BOOTH["booth — one codebase, two shapes"]
    G1["one-shot guest: a process per turn"]
    G2["resident guest: one process, many users"]
    T["frames built from accrete types<br/>vocabulary locked at compile time"]
  end

  B -- "WebSocket · one codec per connection" --> WS
  WS --> SHELL --> DEC
  DEC --> DISP
  DISP --> RUST
  DEC -- "per the booth's declared encoding" --> CAR
  CAR --> EXEC --> G1
  CAR --> SVC --> G2
  G1 --> T
  G2 --> T
  G1 -- "bytes or JSON, whichever it declared" --> DEC
  G2 -- "bytes or JSON" --> DEC

  subgraph ISO["isolation, not scheduling"]
    I1["one connection (stream) per user"]
    I2["frame size capped, 16–32 KB"]
    I3["reliable and ordered; the producer decides the rate"]
  end

  classDef fresh fill:#1d3326,stroke:#4a9e6a,color:#d8f0e0
  classDef seam fill:#3a2020,stroke:#c05050,color:#f0d0d0
  class WS,DEC,CAR,SVC,T fresh
  class DISP seam
```

The difference that matters is not the number of boxes. It is that **the arrow labelled "a turn: spawn + pipe" becomes an arrow to a trait**, and everything that used to be a consequence of the pipe — one process per turn, no sharing, no other transport — stops being a consequence of anything.

## Consequences

- **A booth's deployment is chosen, not implied.** The same gravity build runs as a per-turn child (as today) or as a resident service; the booth code does not change, because it never owned its lifetime to begin with.
- **The guest's stop signal must become a frame.** Today it is a closed descriptor. Under a lease carrier there is no descriptor to close, so the protocol needs a "stop" it can carry — cheap, but it is a protocol change and must be made before any resident carrier exists, not after.
- **Per-user connections become the isolation mechanism, so nothing else may assume a shared stream.** A design that queues all users onto one connection cannot be fixed later by scheduling; it has to not happen.
- **The `Value` seam became a measured decision, not a debt** (4568 B of CBOR arriving as 6168 B of base64-in-JSON at the realm seam). ADR-0009 replaced the plane's own hops with `Payload` and kept the four guest-facing edges on purpose — a python dict or a steel value IS JSON-shaped, so the spelling stops where the guest begins. The number still stands as the reason those hops changed; it is no longer a cost paid on every hop.
- **Resident booths make state a design question.** A per-turn process may keep anything in memory because it dies; a resident one may not, so a booth that wants to serve many users must say which state is per-turn, which is per-user, and which is shared — and that is a booth-level decision this record cannot make for it.

## Errata (2026-12-01)

Two things moved under this record, and one of them clears a prerequisite the Consequences section set:

- **The guest's stop is a FRAME now.** This record required that change "before any resident carrier exists, not after": `Frame::Interrupt` / `Frame::Interrupted` landed 2026-11-09 (`exec_carrier::an_interrupt_releases_the_wait_and_reaches_the_guest`). Nothing below depends on a closed descriptor any more.
- **Residency exists inside one process.** `carrier::executor::Executor` / `SharedExecutor` hold a loaded booth across calls and multiplex several calls, each with its own bridge. So "the model has no place for a resident booth" is now true of the TRANSPORT only: a booth still cannot be reached by anything except a child this host spawned. The seam this record asks for is therefore narrower than it reads at the top — transport, not residency.
- **The payload seam was untouched on that date.** §5 stood, and so did its number; ADR-0009 closed it on 2026-12-08 (errata below).

The remaining work divides along the decision's own lines, and the split is not arbitrary: **C1 — a transport seam** (pipe as one implementation, so a socket can be another), **C2 — a socket carrier plus the lease lifetime** that makes sharing safe (it is one implementation of C1), **C3 — the payload type** (the widest change: `HostFn`, `Realm::emit`, `Handler`, `aura_booth::Handler`; independent of C1 and C2, and last on purpose).

## Errata (2026-12-05) — the transport is an axis, not a key

C1's substance landed: a carrier is (framing, transport), and the transport is no longer folded into the language match.

- `Carrier` names the framing (`induction`, `exec`, `score`, `python`, `steel`); `Transport` names where its frames travel (`Spawn` — a child this host starts; `Socket` — a booth somebody else accepted on). `resolve(key)` says which pair a mount's language string names, and `open(carrier, transport, …)` is the one dispatch: the same arm set as before, with `induction-socket` no longer carrying an arm of its own. Adding a transport is now one arm, not a second dispatch path.
- A transport a carrier cannot use is a declaration error, and the sentence names the carrier: `exec` is one call and no channel, so a socket would carry nothing; an embedded carrier's frames never leave this process, so a socket transport means nothing there. `open` is separate from `spawn_executor` so that these sentences are reachable by a test rather than by a key nobody can currently write (`carrier::executor::transport_tests`).
- What C1 still does not fix, and does not claim to: the deployment's vocabulary. A mount still says `induction-socket` in its language FIELD, because that string belongs to the mount's declaration (prism, aura) — this crate's part was to stop a transport from being a second dispatch path.

## Errata (2026-12-04) — the lease exists

C2's second half landed, and it landed without touching the protocol: the lease is this side's promise, so renewing it needed no frame.

- **The connection is released by itself.** `Endpoint::Connect { path, lease }` carries the lifetime at the seam, and a reaper thread shuts the socket once `lease` has passed with no call in flight (`carrier::exec::Shared::expire`). The booth's own end of that promise is the EOF it already knows how to see; nothing new goes on the wire.
- **The next call dials again.** Expiry without a re-dial is a carrier that works once, so a call that meets an expired lease connects afresh (`redial_if_expired`) and carries the armed bridge with it. Only an EXPIRED lease re-dials: a channel that died of a protocol fault stays dead, because retrying a broken guest turns a fault into a slow call.
- **Renewal is the work itself.** `exchange` enters/leaves the in-flight count, the answer wait renews every tick, and the reader renews on every frame — so a long call or a long stream pull is never mistaken for silence, and a booth that is merely quiet between turns is released on time.
- **The knob.** The `induction-socket` language key reads `EFFECTOR_LEASE_MS` (default 60000; `0` holds the connection until the carrier is dropped). A caller that wants a different lifetime passes it to `Endpoint::Connect` directly.

The booth's end of the same mechanism is in, and it is a small example rather than a service: `crates/runtime/examples/resident_booth.rs` accepts on a socket and hands each connection its OWN guest (`induction_guest::Guest::serve_stream`) — one guest per connection is what makes the carrier's release mean something, because the state goes with it. `socket_carrier::a_resident_booth_serves_a_second_connection_with_fresh_state` is the witness: `bump` answers 1, the lease releases the idle connection, and `bump` answers 1 again on the new one. A process-wide counter would answer 2 and look healthy while leaking one client's state into the next.

The peer that goes quiet DURING a call is the caller's question, not the lease's, and it is answered by a deadline: `Endpoint::Connect` also carries `deadline` (`EFFECTOR_CALL_DEADLINE_MS` behind the language key; unset waits as long as the caller does). The two measure different things and are deliberately not one number — the lease is ownership BETWEEN calls and holds while work is in flight, precisely because a turn can think for minutes and silence during a call is not a fault; the deadline is how long one caller said it would wait. A fired deadline shuts the socket, marks the connection expired, and the next call dials again, because an answer that outlived its caller would land on a pair that is out of step (`socket_carrier::a_call_that_outstays_its_deadline_is_refused_and_the_next_one_dials_again`).

## Errata (2026-12-08) — C3 closed, and what is left of this record

The payload type landed as [ADR-0009](0009-the-payload-is-cbor.md) (Accepted 2026-12-07): `effector_protocol::Payload` over `ciborium::Value`, transparent, with `from_json`/`to_json`/`encode`/`decode` and a named refusal for a byte string, a non-text key or a tag. The plane's own hops carry it — aura's `Realm::emit` and `mq::append` take a `Payload`, `ToolCall.args` is one — so §5's seam is closed where it existed, and the four remaining `serde_json::Value` edges are decided rather than owed.

Witnesses: `payload::tests::a_relayed_payload_keeps_its_bytes` (encode → decode → encode is byte-identical) and aura's `mq_okm::a_byte_payload_is_stored_as_bytes` (the stored row's `blob` is a byte variant; only the display door spells it).

What is left of this record is one vocabulary item, deferred on purpose: a deployment still names the transport inside its language field (`induction-socket`), because no mount declares a socket transport yet — the attempt to un-fold it is recorded under C1's errata above.

## Errata (2026-12-23) — the control link's frames are acc

The WebSocket between the control plane and an effector node no longer carries JSON text frames only: [ADR-0010](0010-the-control-link-frames-are-acc.md) makes the frames acc documents on binary WebSocket messages, settled per connection at the handshake (JSON text remains the fallback and both readers accept either form). The «shape as it stands» diagram above keeps JSON text as the state this record was written against; the «shape proposed» diagram's «one codec per connection» is now literal for this link as well.

## Related records

ADR-0002 (a booth is a body), ADR-0003 (the environment model), gravity's ADR-0013 (encoding is a transport axis — per-leg negotiation), gravity's ADR-0007 (model configuration), induction's frame protocol.
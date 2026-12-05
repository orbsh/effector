# PLAN

The decisions live in `docs/adr/`, the design in the wiki (`stateless-agent-architecture.md`), the operator-facing facts in `README.md` and `USAGE.md`. This file is the index: what is sequenced, what is done, what is left, and where the reason is written.

**Iron rule — effector never depends on Aura crates.** The one coupling is the frame protocol (`effector-protocol`); any service that speaks the frames can drive a node.

## Milestone A — Runtime

- [x] 0 — Workspace skeleton: `crates/{runtime,protocol,config}`, the task contract — 2026-09 — isolation model superseded by [ADR-0003](adr/0003-environment-model.md)
- [x] 1 — Carriers: `steel`, `python`, `induction`, `exec` — 2026-09, roster corrected 2026-11-09 — `crates/runtime/Cargo.toml`

## Milestone B — Effector

- [x] 3 — Outbound registration: a node dials the plane, holds the connection, tasks ride down it — 2026-09-16 — [ADR-0002](adr/0002-signed-register.md); its signed handshake was replaced by a dial token, [ADR-0003](adr/0003-environment-model.md) §3
- [x] 4 — Operation dispatch: a node receives a `CodeRef`, never a skill — 2026-11-09 — ADR-0027 (aura)
  - [x] the host-op table covers the whole ctx surface (2026-12-04): `dispatch` joins `emit`, `invoke`, the iterate verbs, store, timers, queues, resources and schema — the job envelope travels as DATA (its shape is the control plane's rule) and the submitting `booth` is the door's to overwrite (aura ADR-0056). The induction carrier already answered the arm (`carrier/exec.rs::dispatch`), so only the wire was missing
  - [x] the score front end is its own crate (2026-12-04): `score-lang` parses (`score_lang::parse`) and `score-core` keeps the graph, the tables and the run, so the carrier's `load` follows both and `validate_with` takes `&mut Graph`
  - [x] the run's yields are the stream (2026-12-04): score's `yield` is a tee — the value flows on and leaves the run — so `iterate` hands out one item per `yield` and ends with the answer, while a graph that yielded nothing still answers once in its `Start`. A run that PARKED (`run.suspended`, score ADR-0016) leaves the call as a journal — `{"parked": {tokens, journal}}` out, `{"resume": {journal, answers}}` back — because this carrier keeps nothing between calls and the journal is score's own portable form for a run that is not at its start (ADR-0007, "A step that waits leaves as a journal"); nothing is refused and nothing is lost
- [x] 4.5 — Host-side storage — WITHDRAWN 2026-09-20 — ADR-0010 (okm)
- [ ] 5 — Scope constraints: the `Host` class's coarse grant — [ADR-0003](adr/0003-environment-model.md) §1 — not blocking
- [ ] 6 — Data-path discipline: the plane carries instructions and result summaries, artifacts stay on the node — [ADR-0003](adr/0003-environment-model.md) §8, gravity ADR-0012 — not blocking
  - 2026-12-01: the durable-data half is landed for `resource` — the plane mints material (`{base, credential, mode}`), the node spends it and moves the bytes itself, and no artifact transits the plane (`ResourceMaterial` + `resource_wire`). Still open: the payload-type seam itself, which is ADR-0004's `Value`-at-every-hop cost
- [ ] 7 — Environment backends — [ADR-0003](adr/0003-environment-model.md)
  - [x] 1 — the type is `Environment` (`Host`, `Jailed`) — 2026-11-16
  - [x] 2 — the idle lease — 2026-11-16
  - [x] 3 — the dial token replaces the signed register — 2026-11-16
  - [x] 4 — the launcher (`effector-launch`, `docker run --rm --init`) — 2026-11-16
  - [x] 5 — the resource contract, all three kinds (`git`, `object`, `archive`) — 2026-11-17, `archive` 2026-11-18
  - [ ] the container backend — until it exists the `disposable` domain has no backend — blocking for a turn's freshly written code
  - [ ] a Kubernetes `Job` backend — later, same contract

## Carrier interface — the split (ADR-0004)

The record's own decisions cut into three pieces, and only the first two are one line of work:

- [x] C1 — **A transport seam.** Today the carrier's transport is hard-coded to "spawn a child, frame over its pipes"; the `Executor` trait selects a LANGUAGE, not a transport. Make transport the thing a carrier provides (`pipe` as the one implementation), so a second one can exist without a second dispatch path. Prerequisite already met: the guest's stop is a frame (`Frame::Interrupt`), not a closed descriptor. IN (2026-12-05): `Carrier` (the framing) and `Transport` (where the frames travel) are separate values in the carrier table, `resolve(key)` maps a mount's language string to the pair, and `open(carrier, transport, …)` is the one dispatch — `induction-socket` is no longer a second arm, and a transport a carrier cannot use is refused with the carrier's name (`exec` has no channel; an embedded carrier's frames never leave the process). Witness: `carrier::executor::transport_tests`. What this does NOT change: the deployment still names the transport in the language FIELD (`induction-socket`), because that string is the mount declaration's (prism, aura) to reshape.
  - 2026-12-01, first step: the seam is NAMED and the one implementation routed through it — `exec::Endpoint` (`Spawn` as its only variant) and `InductionExecutor::open(Endpoint, host, encoding)`; every spawn in `spawn_executor` now goes through it. This is a refactor with no behaviour change (25 carrier tests, unchanged). Still open: moving transport OUT of the language string (a booth is `induction` frames over `pipe` or `socket`, not three language names).
  - 2026-12-01, second step: `Endpoint::Connect` exists and is reachable as language key `induction-socket` (`source` is the socket path). The carrier owns no process on this path (`child: None`), so teardown leaves the booth alone; the codec is one function (`encode_into`) for both transports; `read_loop` is generic over its reader. Witnessed by `crates/runtime/tests/socket_carrier.rs` — a real guest behind a relay serving a unix socket, answering the same `echo` frame, and the socket still alive after the carrier is dropped.
- [x] C2 — **A socket carrier + the lease lifetime.** The socket half is IN (2026-12-01: `Endpoint::Connect`, `induction-socket`, `socket_carrier.rs`) and the LEASE landed 2026-12-04: `Endpoint::Connect { path, lease }`, an idle connection is released by itself (`Shared::expire`), the next call dials again (`redial_if_expired`), and renewal is the work itself — `exchange` counts a call in flight, the answer wait renews per tick, the reader renews per frame. `EFFECTOR_LEASE_MS` (default 60000, `0` = hold forever) is the knob behind the language key. Witnessed by `socket_carrier::a_lease_releases_an_idle_connection_and_the_next_call_dials_again`. The booth's end landed the same day: `examples/resident_booth.rs` accepts on a socket and hands each connection its own guest (`Guest::serve_stream`), witnessed by `socket_carrier::a_resident_booth_serves_a_second_connection_with_fresh_state` (`bump` answers 1, the lease releases, `bump` answers 1 again). A peer that goes quiet DURING a call is the caller's patience, not the lease's, and `Endpoint::Connect { deadline }` (env `EFFECTOR_CALL_DEADLINE_MS`, unset = wait as long as the caller does) is that answer: the deadline shuts the socket, marks the connection expired, and the next call dials again — witnessed by `socket_carrier::a_call_that_outstays_its_deadline_is_refused_and_the_next_one_dials_again`.
- [ ] C3 — **The payload type.** `Value` at every hop is the measured seam (4568 B of CBOR arriving as 6168 B). Touches `HostFn`, `Realm::emit`, `Handler`, `aura_booth::Handler`; independent of C1 and C2, and deliberately last — deferring it does not make it smaller.

## Open items

- [ ] **The carrier as an interface** — [ADR-0004](adr/0004-the-carrier-is-an-interface.md), Proposed 2026-11-19, and nothing in it is implemented: a resident booth (one process serving turns) instead of a process per turn, a socket carrier beside pipes, and a payload type that is not `serde_json::Value` at every hop (the measured seam: 4568 B of CBOR re-spelled as 6168 B, no better than compact JSON). Residency inside one process already exists (`Executor`/`SharedExecutor` multiplex calls); what the record still owes is TRANSPORT, so it is planned as C1/C2/C3 below rather than as one block.

- [x] The host-op face over the wire — 2026-12-01. `TimerRegister` / `TimerCancel` (`timer.register` / `timer.cancel`; `at_ms` is a delay, `durable` picks the tier, cancel is idempotent), `QueueDepth` / `QueueSkipToHead` (`queue.depth` / `queue.skip_to_head`; the event name alone — the frame's instance scopes the valve, and a route binding someone else answers "no route", never zero), `Schema` (`schema`; no argument — the frame names the instance, the instance names the type), and `ResourceMaterial` (`resource.material`; the PLANE mints `{base, credential, mode}` and the exec carrier runs `resource::ensure` against ITS OWN root, so a remote booth gets a path beside the machine it actually runs on, never a credential). `crates/protocol/tests/contract.rs` locks all five shapes, including the resource ask's `verb` (`get` | `publish` — a named direction, not a boolean that both sides have to remember). And the node half is witnessed: `crates/runtime/tests/resource_wire.rs` drives the fixture's `resource_round_trip` with a bridge that plays the plane (it answers `resource.material`), and asserts the carrier clones into ITS OWN `EFFECTOR_RESOURCES_ROOT` and the guest is told that path — the failure a fake would hide is a carrier that hands back a path from another machine. The plane is faked at the bridge (no aura gateway over a socket); that seam is covered on the aura side by `host_wire_resource`.
- [x] A stop reaches a node, and the node says whether it could act — 2026-11-09 — `Frame::Interrupt` / `Frame::Interrupted`, gate `exec_carrier::an_interrupt_releases_the_wait_and_reaches_the_guest`
- [x] `command_exec` retired — 2026-11-09 — [ADR-0001](adr/0001-sandbox-declaration.md) Update
- [x] The jail's fail-closed half — 2026-11-17 — the jail retired with the class boundary, `edf4bf2`, [ADR-0003](adr/0003-environment-model.md) §1

## Deferred

- Aura-embedded form (Wasmtime-heavy isolation) — until the remote node is stable; it changes nothing in the task contract
- Skill packaging and install lifecycle — skills are emergent in the graph, not installed artifacts; revisit only if spec fetch becomes a measurable cold-start cost
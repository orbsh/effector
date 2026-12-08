# 0008 — A parked dispatch is a value (rejected: a job's realm has no door)

> **Languages:** [English](0008-a-parked-dispatch-is-a-value.md) (primary) · [中文](0008-a-parked-dispatch-is-a-value.zh-CN.md)

**Status:** Rejected (2026-12-07, the same day it was accepted). The premise it rests on is false: a
node cannot dispatch at all. Kept as a record of why the obvious way to give a node a wait is
closed, so the next attempt starts from the reason instead of repeating it.
**Date:** 2026-12-07

## What was decided, and what killed it

The decision was to let `dispatch` answer `$park`, so a program on a node that hands work to another
run could suspend and be resumed with that run's answer. It reads well and it is wrong, because of
what a node actually is:

- **`ctx.dispatch` is refused on a node.** `Door::run` mints an EPHEMERAL realm for the job
  (`crates/realm/src/dispatch.rs`, `create_ephemeral`), and a realm created directly on the realm
  set has no door — only realms the engine makes reachable by NAME get one (`install_door`,
  `crates/engine/src/lib.rs:200-215`). Both faces say so by name: the script face
  (`crates/realm/src/ctx.rs:253`) and the wire arm (`crates/engine/src/host_wire.rs:144`) answer
  "this realm was minted for a job and cannot dispatch".
- **That refusal is the nesting bound.** A node's work runs at depth one; letting it dispatch would
  let a job submit jobs without a stated limit, and the bound is what stops that.
- So the wire arm this decision would have added to `crates/runtime/src/remote.rs` (the shared
  closure every host op answers through) could never fire: for it to fire, a node would have to
  have a `dispatch` op at all.

## What is actually true about parking today

- The score carrier suspends correctly when a host function answers `{"$park": …}`
  (`crates/runtime/src/carrier/score.rs:63-72`), and a suspended run leaves as
  `{"parked": {tokens, journal}}` and comes back with `{"resume": {journal, answers}}`
  (`tests/score_carrier.rs:222`).
- No op on a node produces that shape, and none can: the node's table is the wire's
  (`iterate.*`, `store`, `emit`, `call`, `dispatch`, `resource`), every one of them answers or
  fails, and `dispatch`, per above, refuses outright.
- Waiting therefore belongs to the BOOTH: gravity's plan host parks a run on a `request`, the turn
  suspends, the page answers, and the run continues. That path is witnessed end to end
  (`scripts/smoke-venue.sh`, the third turn) and needs nothing from a node.

## Consequences

- **A node does not wait.** "A job is one question and one answer" is kept, and the wait lives one
  layer up, where a person can actually be asked.
- **ADR-0019's "a real node driven twice" is struck, not deferred.** It described a park inside a
  node's run, and there is no such park to witness. What that ADR still owes is what it can
  witness: the booth half, which is now witnessed.
- **If a node ever needs to wait**, the door it lacks is the decision to make first — a job's realm
  gaining a door is a change to the nesting bound, and it belongs in an ADR of its own, not in a
  host op's return shape.
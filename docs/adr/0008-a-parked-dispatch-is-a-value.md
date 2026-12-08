# 0008 — A dispatched job that parks comes back parked, not as an error

> **Languages:** [English](0008-a-parked-dispatch-is-a-value.md) (primary) · [中文](0008-a-parked-dispatch-is-a-value.zh-CN.md)

**Status:** Accepted (2026-12-07). Depends on score ADR-0016 (a run that waits leaves as a journal) and effector ADR-0007 (the carrier's `$park`), and it is what gravity ADR-0019's "a real node driven twice" was waiting for.
**Date:** 2026-12-07

## Context

A code row whose language is `score` runs on a node through the score carrier, and the node's host table is the wire's: `iterate.start/next/dispose`, `store`, `emit`, `call`, `dispatch`, `resource`. The carrier already knows how to suspend: a host function that cannot answer says `{"$park": {"key": …}}`, the bridge turns it into `Answer::Pending`, and the run leaves the call as `{"parked": {"tokens": […], "journal": …}}` — with `{"resume": {"journal": …, "answers": …}}` bringing it back (`carrier/score.rs`, `tests/score_carrier.rs`).

Nothing on the node ever produces that shape. `dispatch` answers the `JobOutcome` or an error string, and every other op is one question and one answer. So a program that hands work to a realm and the realm's own run stops on a person has exactly one way out today: the node reports failure, and a state that exists (a suspended run with a journal) is thrown away at the seam.

The tempting shortcut — make the whole job fail — is wrong in a specific way: the caller cannot tell "this never happened" from "this happened and is waiting", and the second is the one a skill needs, because the person's answer resumes the SAME run, not a new one.

## Decision

**`dispatch` may answer `$park`, and the parked answer names the run that is waiting.**

The state already crosses the door intact, and that is what makes this small: a booth hands a
suspended run back as a VALUE — `ctx.dispatch` runs the job and returns the outcome as JSON, and
the door (`aura`'s `HostOp::Dispatch` arm) has no idea what parking is. So the parked state
arrives in the dispatched op's own slot, beside every other answer:

```json
{ "result": "done", "value": { "parked": { "tokens": [7], "journal": "<base64>", "origin": "<the run's id>" } } }
```

- **`token`/`journal` are the INNER run's** — score's own portable form, minted where the program parked, not a fact the node keeps. The node holds nothing between calls, and that is unchanged: the journal is the whole state.
- The node's `dispatch` host function returns `{"$park": {"key": "<origin>/<token>"}}`, so the OUTER program suspends at its own step with the engine's token, and the outer journal carries the wait. One run parks inside another, and each journal is its own.
- **Resume goes inside out.** The caller answers the inner run first (`dispatch`'s target, resumed with its own journal), and the value it answers with is the outer step's value; only then does the outer run resume. The outer resume therefore needs no knowledge of the inner journal — it needs the inner run's value, which the caller already has in hand by the time it resumes anything.

Everything else keeps the rule it had: `store`, `emit`, `call` and `resource` answer or fail. `dispatch` is the only op that can wait, because it is the only one whose answer belongs to another run.

## Consequences

- **A round's outcome is per op, and one of them may be a wait.** The round is ONE job with N ops (`gravity crates/booth/src/job.rs`), and the fold has already resolved every activation's input — so a caller that receives `parked` on op *i* and `done` on the others holds the others' values across jobs while op *i* waits. That is the cost of this decision and it is paid by the caller, not by the node: the node answered everything it could.
- **The chain is visible.** A parked outer run cannot be resumed until the inner run is answered, and the parked value says which run that is (`origin`/`token`) — so a caller never has to guess which of several waits an answer belongs to.
- **ONE WAIT PER DISPATCH.** A dispatched job is N ops like any other, so more than one of them
  can park — and one `$park` names one key. A job that parks on more than one step is answered as
  an ERROR (`one dispatch carries one wait, and this job parked on N steps`), not as a partial
  park: a caller that cannot say which wait an answer belongs to would have to invent the mapping,
  and nothing needs it yet. The rule lifts when a caller does.
- **A failed inner run is still a failure value**, not a wait: `dispatch` answers `{"ok": false, "reason": …}`-shaped errors as before, and the fold's edges decide. Only "the work is suspended" is a park.
- **What this does not do:** it does not keep a node resident, and it does not make `call` or `store` wait. A program that needs a person still needs the person through the booth's own `request`; this ADR only stops the node from destroying a wait it was handed.

## Open

- The witness: a score program on a real node that parks through `dispatch` and is driven twice. The node's arm is in (`crates/runtime/src/remote.rs`, `parked_key`), and what it still needs is a caller that resumes inside out (gravity) plus the smoke leg that drives it.
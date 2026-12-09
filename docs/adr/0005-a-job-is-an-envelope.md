# 0005 — A job is an envelope, not a second plan

> **Languages:** [English](0005-a-job-is-an-envelope.md) (primary) · [中文](0005-a-job-is-an-envelope.zh-CN.md)

**Status:** Proposed (2026-11-19). Step one of the delivery task: the types and the vocabulary. No behaviour changes under this record.
**Date:** 2026-11-19

## Context

A booth can answer the turn it was given and nothing else. It cannot start work: there is no way for it to say "run these steps", so everything a booth needs executed has to be either compiled into the host (`Body::Rust`) or pre-placed as a fixed node in the dispatch layer. That is where gravity's skill execution lives today, and it is the complexity this record is about.

The knowledge of *how* to run something is also in the wrong layer. `Body::Script { language, source, encoding }` is a spawn spec, it lives in aura's dispatch types, and it is the reason a deployment question ("where does gravity run?") has no answer that does not involve editing dispatch.

Meanwhile the platform's vocabulary already has three words that must not be confused:

| word | what it is | where it lives |
|---|---|---|
| `Plan` | a definition: a graph of steps, kinds, edges | `score` (a plan is a graph) |
| `Run` | the log of one plan's execution, append-only | `score` (a run is an append log) |
| turn | one request-and-answer of a booth | aura / gravity |

A fourth word is needed for the thing this record is about, and it is not "plan": the plan already means the definition, and a booth submitting the *same* plan twice is a different act from defining it once.

## Decision

**RULING — the unit a booth hands to the platform is a JOB. A job is an envelope around a set of calls: it names what to run, what it may touch, and whose state the result becomes. It names no graph language — a caller that wants a graph calls a booth whose body is one.**

```rust
struct Job {
    id: JobId,              // the idempotency key: a replayed submission runs once
    booth: InstanceKey,     // whose state the results become
    scope: Scope,           // Turn | Shared
    ops: Vec<Op>,           // the calls, in order: order IS the dependency
    resources: Vec<ResourceReq>,
    placement: Placement,   // Any | Labels([...])
}

struct Op {
    call: ToolCall,         // executor / entry / language / code: the existing call
    needs: Need,            // ctx services this op is given
    on_error: OnError,      // Fail | Skip | Retry(n) | Never
}

struct ResourceReq {
    name: String,           // how ops refer to it
    kind: ResourceKind,     // Git { url, rev } | S3 { bucket, prefix } | Store { ns }
    mode: Mode,             // Read | Write
}
```

1. **A job carries calls, and nothing that knows a language.** The calls are `ToolCall`s — the shape the platform has always dispatched — and their ORDER is the dependency, so the envelope needs no edge list. What decides whether one call runs Python, a child process or a graph interpreter is the type it addresses (ADR-0002/0004), which is the node's business and not the envelope's. A graph enters through the same door as any other program: as a booth's body, called by an op. (The record originally carried a second variant, `JobSource::Plan { plan_hash, run }`, on the argument that a job should reference a definition rather than restate it. It was withdrawn 2026-12-01 — see the errata — because a variant that names a graph language puts that language in the envelope, and because advancing a run is a long-lived thing while a job's realm is one-shot.)

2. **The job does not decide where or for how long.** Node choice is the realm's (by declared capability, labels and locality); lifetime is the node's `LeaseConfig` (`idle_secs`, `max_idle_secs`, `exit_on_disconnect`); the codec is per leg. A job states `scope` (Turn or Shared) because scope is a fact about the work, and `Turn` is what makes one-shot execution expressible without special-casing it.

2a. **There is no user in the envelope.** `Scope` has no `User` variant and no field names a user. aura has no notion of one, and a job that carried one would force it to acquire one. Who the work is FOR is booth business: it travels inside an op's `args`, where the booth's own code reads it, and the platform never learns it. The same reason makes user identity the wrong basis for placement — see 2b.

2b. **Placement is a label, and a label is the control plane's word.** `Placement::Labels(["u101:laptop"])` asks for a node carrying that label; the node itself cannot claim it. Effector's `Register` frame says what a node IS (alias, carriers, class) and not who it is — identity arrived with the dial, in the token the control plane validated. So labels are minted by prism from the grant and attached to the connection; a node that could name its own labels could name someone else's.

3. **Resources are declared, not created ad hoc.** A job says "the repository at this rev, read-only"; the realm grants, the node materialises. Anything an op touches that is not in `resources` is a defect in the job, not a capability of the executor.

4. **`OnError::Never` exists for a reason.** Retry policy belongs to the job, not to the executor's intuition, and a step with a side effect (a push, a write) must be able to say "do not run this twice". A default of retry-on-failure would be a footgun aimed at exactly the steps that matter most.

5. **A job's frames say which job and which op they belong to.** A booth is already emitting frames for its own turn; frames coming back from a job are a second stream through the same channel, and without ids the booth cannot tell what it is looking at.

6. **Attachments carry what the job needs but does not mean.** `Job::attachments` is a list of `{name, media, bytes}`: a generic slot, opaque to this crate. The reason it exists is concrete — a job that runs types defined at submission time (a skill taken out of a store, a graph's nodes) cannot name them in `ops` alone, and a remote submission has nowhere else to put the definitions. The reason it is shaped this way rather than as a typed field is that a field would make the envelope learn the vocabulary of whoever filled it (a body, a storage schema); an attachment makes it learn only "something travels with this job", and the meaning stays on the side that filled it.

   Three rules keep the slot from becoming an untyped side channel across a boundary that only frames are supposed to cross. The DISPATCHER fills it: a booth cannot hand a realm definitions that were not part of its own submission. The RECEIVER caps the total and refuses what is over. And an unrecognised `name` or `media` is a REFUSAL, never a silent skip — a definition that failed to arrive must not leave a job looking healthy.

## Consequences

- **The realm holds job rows.** A job is data before it is work: it can be inspected, retried, and replayed, which the spawn-spec-in-dispatch arrangement could never be. The row is `(id, attempt, state)` plus the job document — the same shape as the run table k10r already keeps.
- **A booth gains exactly one new verb.** `ctx.dispatch(job)` — the name it settled on (aura ADR-0056; this record left it open) — submits and returns a stream handle; the results arrive over the iterate surface induction-guest already has (`IterateStart`/`Next`/`Dispose`), so no new streaming concept is introduced.
- **`Body::Script`'s spawn spec moves out of dispatch.** This record does not perform that move; it states that a job is where `language`, `entry` and `code` belong, so the move has a destination.
- **A graph language is a carrier, not a dependency of this type.** A graph reaches the platform the way every other program does — as a booth's body, declared by the type the op addresses — so no variant of this envelope has to learn what a graph is.
- **An attachment is bytes, not text.** On CBOR it is a byte string (one header, not one integer per byte); on JSON it is a number array (the only spelling JSON has). A leg that changes codec mid-flight still lands, because the reader accepts either form.
- **Compiled-in `Body::Rust` becomes a choice with a cost.** A body that ships as a job can change without recompiling the platform; a body compiled in cannot. This record does not forbid the compiled form — it makes it the exception rather than the only way to run something.

## Nesting is allowed, and it is the point

A job may submit another job: that is how gravity runs a skill whose steps are themselves booth
calls without embedding a dispatch layer of its own. Three limits keep it a tree rather than a
storm:

- **Depth is capped** (the number is the realm's policy, not the envelope's). A nested job that
  would exceed it is refused as an error value, not silently dropped.
- **A child's scope may not exceed its parent's.** `Turn` may not give birth to `Shared`: scope
  narrows downward, so a discarded parent cannot leave a durable child behind.
- **Every frame names its path.** `(job, op)` is already required for a job's results; a nested
  job's frames carry the chain, so a booth can tell "my step 3 said this" from "a grandchild said
  this".

## The verb

The act is a DISPATCH: a booth dispatches a job. The noun is a job, because a "task" in this
installation already means the user's work item (a vertex with a sheet, k10r ADR-0021) and a second
meaning for that word would be exactly the collision this vocabulary exists to avoid. A dispatch
carries a job; the job is not a task.

Still open: the exact spelling on the ctx surface (`ctx.dispatch(job)`), and whether a booth may
dispatch from outside a turn at all.

## Errata (2026-12-01) — the graph language is `score`

`schematic` is retired as the owner of plan and run; `score` is its successor and the language the platform targets — graph-first, with the graph as the artifact and text as one source that generates it. The envelope's shape is what moves with it — see the first bullet, where the reference variant is withdrawn rather than carried. What matters to the next reader:

- **`JobSource::Plan` is withdrawn, not deferred.** On paper it was language-neutral — a hash and a run id — but it exists only so that a job's work list can be produced by a graph language, so the envelope would have learned that such a language exists and that the platform defers to it. The second reason is a lifetime mismatch: a run is long-lived (it has a journal and can be resumed), while a job's realm is one-shot and dies at the end, so "advance run 7" inside that scope would tie the long thing's advancement to the short thing's lifetime.
- **Where a graph goes instead**: a booth whose body is a score program, called by an op like any other; its operations resolve as calls (`ctx.invoke {type, key, handler}`) and its progress leaves as frames. The `plan` carrier arm this record anticipated is that booth, and it needs no envelope variant to exist.

gravity still calls `schematic` today; that is gravity's ledger, and this record no longer treats the library as the owner of the vocabulary.

## Related records

ADR-0002 (a booth is a body), ADR-0003 (the environment model — lease and container form), ADR-0004 (the carrier is an interface), gravity ADR-0011 (composition is a graph — `Plan`/`Run`), gravity ADR-0013 (encoding is a transport axis).
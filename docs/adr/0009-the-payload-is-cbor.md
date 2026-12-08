# 0009 — The payload is CBOR; JSON is a view a guest asks for

> **Languages:** [English](0009-the-payload-is-cbor.md) (primary) · [中文](0009-the-payload-is-cbor.zh-CN.md)

**Status:** Accepted (2026-12-07). This is ADR-0004's **C3**, the last of its three pieces; C1 (the
transport seam) and C2 (the socket carrier and the lease) are in.
**Date:** 2026-12-07

## Context

The wire already speaks CBOR: aura's realms frame in it (aura ADR-0031), induction's guest link
declares its codec (`INDUCTION_ENCODING` = `json` | `cbor`, absent or unknown → `json`), and a job's
attachments are bytes whose CBOR form is a byte string and whose JSON form is a number array
(ADR-0005). Nothing in the transport needs a new format.

What is JSON is everything BETWEEN the frames. A payload that arrives as CBOR is decoded into
`serde_json::Value` (37 sites across 9 files), travels as that, and is spelled again on the way out.
The measured cost of that spelling: **4568 B of CBOR arriving as 6168 B** — denser than the compact
JSON it becomes, and worse than doing nothing. A hop that relays a payload it never reads pays that
cost for nothing.

`okm` ADR-0018 already rejected swapping text for CBOR *in the store*, as "optimizing the wrong
container", and deferred binary fidelity in the booth API to "a separate decision". This is that
decision, and it is scoped to the hops — the store keeps its own answer.

## Decision

1. **A payload on a hop is a CBOR value, not JSON.** The type that crosses `HostOp`, a handler's
   arguments, a handler's answer and a job's op arguments is `ciborium::Value`. A frame that is
   relayed is **re-encoded, not re-spelled**: decode to a value, encode from that value, and the
   bytes stay the same size — map order included, which is why the value type must preserve
   insertion order rather than sort keys.

2. **JSON exists at edges, never in the middle.** Two of them: a **guest boundary** that asks for it
   — a carrier converts the payload into its language's value, and for a guest whose link declares
   `json` (induction's default) that conversion is where JSON is spelled (`steel` has no CBOR of its
   own and takes JSON; python and nu do the same today) — and a **client boundary**, where CBOR is
   the default and `?format=json` is the debugging view. Both are the carrier's or the transport's
   edge, once, and neither is a switch threaded through the hops. The table in *The rule, by seam*
   is the whole of it.

3. **A script sees JSON because its language reads JSON, not because the platform chose JSON.** An
   LLM writes a script in a language whose literals are its own; handing that language a CBOR
   value would mean teaching every language a second reader. The platform's currency and the
   script's currency are different things, and this record separates them by LOCATION (the carrier's
   edge) rather than by a flag threaded through the hops.

4. **Not okm's field-dictionary format.** It is keyed by a declared schema — a document's fields
   have ids because the collection declared them (okm ADR-0012). A payload declares nothing: its
   keys are whatever the sender wrote this second. Carrying a dictionary with every payload to save
   bytes would spend more than it saves, and it would make a dynamic value depend on okm's storage
   vocabulary. CBOR is the general answer; that is the whole reason it wins here.

## Consequences

- **The seam's number becomes a measurement, not a complaint.** The same frame is measured after
  the change and the two numbers are recorded here; a relay that grows again is a bug, not a budget.
- **Four signatures change, in two repositories.** `HostFn`, `Handler` and `aura_booth::Handler` in
  effector; `Realm::emit` in aura. The work is sequenced: the type first (this crate), the wire
  second (aura), the carriers last (each converts at its own edge).
- **A log line is for a person, so logs keep JSON.** What is stored where a store speaks text also
  keeps its own spelling — this record decides hops, and only hops.
- **CBOR is richer than JSON in two ways that need an answer, not a shrug:** a byte string, and a
  key that is not a string. A payload carrying either reaches a JSON guest as an error naming the
  path it could not spell, never as a silent lossy conversion.
- **A JSON-only guest is a first-class case, not a fallback.** The table that maps a mount's
  language to (carrier, transport) gains the codec it speaks, because "which spelling does this
  edge need" is a property of the edge, and it is already declared on the induction link.

## Landed (2026-12-07)

- **The type.** `effector_protocol::Payload` (`crates/protocol/src/payload.rs`) wraps
  `ciborium::Value`, is `#[serde(transparent)]`, and carries the three edges an adopter needs:
  `from_json` (a guest's answer), `to_json` (an edge that speaks JSON, or a log) and
  `encode`/`decode` (a frame). Map order is preserved, which is what makes a relay byte-stable.
- **A payload that cannot be spelled is refused by name and by path.** A byte string, a non-text key,
  a tag and an out-of-range integer each answer with the JSON path that could not be spelled
  (`at code: a byte string has no JSON spelling`), so the lossy direction of the old seam is gone
  rather than merely unused.
- **A job's op arguments are the first adopter.** `ToolCall.args` is a `Payload`; the node spells it
  once, at the carrier's edge (`crates/runtime/src/remote.rs`), and the refusal rides the same
  `anyhow` path a bad op already took. The witness is `payload::tests::a_relayed_payload_keeps_its_bytes`
  — a payload encoded, decoded and encoded again is byte-identical, and its JSON spelling is larger
  (525 B → 533 B on the test's text payload; the 4568 → 6168 pair stays the published measurement of
  the seam this closes, and it is dominated by byte strings, which now cannot be spelled at all).
- **The plane's emit path takes payloads (same day).** `Realm::emit` accepts `impl Into<Payload>`
  (so an in-process booth's JSON still works, converted once at the call), the MQ row is written
  from a `Payload` (`mq::append`), and a byte string lands as `Variant::Bytes` rather than base64 —
  the store now sees bytes. `HostOp::Emit.data` is a `Payload`, and the node registers
  `emit_bytes`: a carrier that can hand over the frame's opaque bytes does, and `Payload::place_bytes`
  puts them where they belong. A carrier that cannot falls back to the `$cbor` spelling, which is
  a display decision made at the edge that could not take bytes.
- **The default codec is now CBOR.** `ToolCall.encoding` still declares per call, and `json` is
  obeyed, but an ABSENT declaration means CBOR — a JSON frame cannot carry a byte string at all, and
  "internal dynamic payloads are CBOR" has to be the default or the byte path is unreachable in
  practice.
- **Witnessed at rest (same day, aura's side):** ordering is cheap to claim and easy to lose, so
  the claim that survived the seam is measured where it ends — `mq_okm::a_byte_payload_is_stored_as_bytes`
  appends a payload whose `blob` is not valid UTF-8 and reads the row back through the STORE's door
  (`mq::row_layout`, okm's own vocabulary) rather than the display door: it is `Variant::Bytes`, not
  base64 text and not an array of numbers. The same test then reads the row as a reader does and
  asserts the spelling appears only there.
- **The gates are green again:** `cargo test --workspace` and `cargo clippy --workspace --all-targets
  -- -D warnings` both pass. They had been red for reasons unrelated to this ADR — five python-only
  test files that do not compile without the `python` feature (now gated with `#![cfg(feature = "python")]`),
  `expect_used` inside test modules (narrowed per module, with the reason written down), an unused
  `venue` parameter that only the python arm reads, and a no-op `str::replace` in a `job.rs` test.
- **Why not postcard for the STATIC envelopes (measured, same day).** postcard is the obvious
  smaller thing for a fixed struct, and it is roughly half of CBOR on our envelopes — measured on
  the real types, decoding a representative JSON document and re-serializing it (a throwaway crate
  in scratch, not in the repo):

  | frame | json | cbor | postcard |
  |---|---|---|---|
  | `ToolCall` (ids, language, code ref, small payload) | 364 B | 306 B | 192 B (−47% vs json) |
  | `Job` (1 op) | 538 B | 424 B | 217 B (−60% vs json) |

  It is still not worth taking. 170 B per frame is nothing beside the payload those frames carry,
  and postcard is not self-describing: with no field names, a reordered or removed field does not
  fail — it decodes as something else. These envelopes change weekly; CBOR's tags and map keys make
  a skew visible, and the same value type is already the payload's currency, so one encoder serves
  both halves. A postcard win belongs to a hot, frozen, high-volume shape, and no such shape exists
  yet. (The asymmetric version of this — postcard for the static half, CBOR bytes for the dynamic
  half, as two layers — costs a second codec and a version rule that buys 170 B. Not now.)
- **Not yet:** `Handler`, `HostFn`, `aura_booth::Handler` and the two built-in carriers (`steel`,
  `score`) still convert through `serde_json::Value` internally, and a transient delivery spells the
  payload for the handler it calls. Those edges are named in the code beside each conversion.

## The rule, by seam (2026-12-07)

Three formats, each with the place it belongs, and no format used outside its place:

| seam | format | why |
|---|---|---|
| internal, dynamic (a payload nobody has a schema for) | **CBOR** | self-describing, carries bytes, and a relay re-encodes without re-spelling |
| internal, static (frames both ends are the same Rust types) | **postcard is allowed** | field names are known to the encoder, so CBOR is writing them twice |
| a script boundary (effector hands a guest its arguments) | **JSON** | the guest's language reads JSON literals; a second reader in every language is the cost this avoids |
| client ↔ server (prism's wire) | **CBOR**, `?format=json` to ask for JSON | the default is the internal format; JSON is a debugging switch, not a second path |

**The static case, measured** (scratch crate, `ciborium` 0.2.2 / `postcard` 1, release): three
fixed-shape host ops (two `Emit`, one `Invoke` with ids, a handler name, a mode, a stream, a
deadline) cost **404 B as JSON, 340 B as CBOR, 180 B as postcard** — postcard is 53% of CBOR and 45%
of JSON. A dynamic payload (a run's document) costs **129 B as JSON, 100 B as CBOR**, and postcard
cannot carry it at all without inventing a schema, which is the same schema it is trying to avoid
sending. 4096 B of bytes cost **4099 B as CBOR, 5476 B as JSON** (+34% for base64).

What postcard costs: it is **not self-describing**, so a shape change on one end is a decode failure
or, worse, a silent misread. Taking it therefore requires two things this record states rather than
assumes — a version byte on every postcard frame, and the rule that a change to a static frame's
shape bumps the version and keeps the old reader for one release. Without those it is not an
optimization, it is a second way to break a deployment.

## Where the bytes actually die (2026-12-07)

The 4568 → 6168 pair is not "JSON is fat"; it is **base64**, and this record's own picture says so:
the CBOR envelope carries content still spelled as JSON text, and a byte payload is re-spelled
`{"$cbor": "<base64>"}`. Base64 is +34%.

Effector already has the byte-carrying path — `HostBridge::emit_bytes` (`HostFnBytes`) hands a
carrier's emit the frame's opaque bytes, and a host that does not register it takes the `$cbor`
fallback (`crates/runtime/src/carrier/exec.rs`, witnessed in `exec_carrier.rs`). **The plane side
registers nothing**: aura's wire face takes a `Value`, so the bytes are base64 by the time the event
reaches the realm, and the store — native, and able to hold bytes (okm ADR-0018) — never sees them.

By the table above that is the one place the current shape contradicts the rule: an internal hop
spelling bytes for a reader that did not ask. The fix is on the plane, not in a carrier: bytes cross
as bytes, and the spelling happens only at the edge that must — the JSON debugging view, or a page
whose wire is JSON text.

## Related records

- ADR-0004 — the carrier as an interface (C1, C2 in; C3 is this record).
- ADR-0005 — a job is an envelope (attachments are bytes, either codec).
- ADR-0007 — a carrier gets a table (where the codec joins carrier and transport).
- aura ADR-0031 — the realm's frame vocabulary is CBOR.
- okm ADR-0018 — storage values are native, and the container choice was deferred to this decision.
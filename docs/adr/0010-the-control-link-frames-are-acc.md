# 0010 — The control link's frames are acc documents

> **Languages:** [English](0010-the-control-link-frames-are-acc.md) (primary) · [中文](0010-the-control-link-frames-are-acc.zh-CN.md)

**Status:** Accepted (2026-12-23). Extends ADR-0009 to the frame layer: the payload was already CBOR, the envelope around it was still JSON text. §2 (the payload as a CBOR byte string inside the frame) is superseded by [ADR-0011](0011-the-payload-is-an-acc-value.md) (2026-12-23), which carries the payload inline as a variant value and bumps `FRAME_ACC_VERSION` to 2 (now 3 after the remaining frame value fields became `Payload`, see ADR-0011's follow-up; 4 since ADR-0012, the guest codec tag 1 means acc).
**Date:** 2026-12-23

## Context

The control plane ↔ node link is one WebSocket: `Frame` (in `effector-protocol`) travels as a JSON text message in both directions, and every hop on the link pays for that — field names repeated on every frame, numbers spelled as decimal text, and byte strings blown up into JSON number arrays before the payload inside is decoded as CBOR again. Both ends are Rust and both ends compile the same `effector-protocol` types, so the frame vocabulary is a schema already shared at compile time; the wire had no reason to be self-describing.

ADR-0009 settled the payload at the hops (`Payload` over `ciborium::Value`); it explicitly did not touch the envelope, and the envelope is the part that is still JSON text. acc is already the storage format under aura (okm) and has a declared-value layer for Rust types (`acc::Encode`/`Decode`, `acc_derive::AccWire`): fields positional, one presence bitmap for the optionals, no field names, vints for small integers — the same principle as the payload decision, applied where the schema is known.

## Decision

1. **The control link's frames are acc documents on binary WebSocket messages.** `Frame` and every type it reaches derive the acc declared layout (`AccWire`); one binary message is one acc frame (`VERSION` byte + value). A JSON text message remains the JSON encoding of the same `Frame` and is accepted in both directions at any time.

2. **The dynamic payload keeps CBOR; it rides as an acc bytes cell.** `Payload` encodes its CBOR wire bytes (`Payload::encode`) into one acc byte string and decodes them back (`Payload::decode`): ADR-0009's byte stability and map order are preserved, tags and byte strings survive, and the payload is never re-spelled. The frame's value fields (`HostOp` args, `instruction`, `job`, `HostResult`/`ToolResult` outcomes) are `Payload` (ADR-0011) and ride acc's variant layer; no frame field is a `serde_json::Value`.

3. **The codec is settled at the handshake, by version.** `Frame::Register` carries `acc_frames: u16` (default 0 = the node does not offer acc; the node sends `FRAME_ACC_VERSION`). The gateway replies `Registered` as an acc binary message iff the offered version equals its own `FRAME_ACC_VERSION`, and otherwise replies JSON text; the node follows the reply's form for its writer, while both readers decode text as JSON and binary as acc unconditionally. An old plane ignores the unknown field and answers JSON; an old node never offers acc. No flag is threaded through handlers and no configuration selects the wire.

4. **The schema is positional, so its identity is a constant.** acc's declared layout has no per-field tags and no skip-unknown-field rule: any change to the shape of `Frame` or its reachable types changes the bytes, so `FRAME_ACC_VERSION` is bumped with it. The acc `VERSION` byte inside the frame guards the format itself; a version mismatch in the handshake is not an error, it is the JSON fallback.

5. **What stays as it was.** Guest edges stay JSON at the carrier boundary (ADR-0009 §2); the induction/exec pipe frames stay the declared `json | cbor` codec (ADR-0037 §2); the acc codec is the control-plane ↔ node link, not a new universal frame format. Typed event payloads at rest and their routing are a separate decision with okm's schema lifecycle, not this record.

## Alternatives

- **CBOR binary frames (the payload codec on the envelope too).** The smallest change — `ciborium` is already a dependency — and the right answer for a link with an untyped peer. This link has none: both ends are Rust and share the types, so CBOR would keep a map key on every field and every variant name on every frame; acc's declared layout drops both, and the same codec already backs aura's storage. Not adopted.
- **acc variant layer for the whole frame.** Encodes the serde value model as acc's self-describing variant values: binary instead of JSON text, but no schema gain over CBOR (a map key per field) and a second spelling of the same data model. Rejected: the win here is the declaration, not the binary-ness.
- **No negotiation, always acc.** Rejected: the plane and the node ship from separate repositories pinned by two lockfiles; a rolling mismatch must degrade to JSON, not kill the connection. The handshake field is one optional field and costs nothing when absent.
- **Typed payload: map CBOR values into acc variant values instead of an opaque bytes cell.** Would drop one layer of encoding and could expose acc random access on the link, but it loses CBOR tags and the byte-identity witness of ADR-0009, and the receivers here decode payloads into CBOR anyway. Deferred until a consumer needs field-level reads on the frame itself.

## Consequences

- **The JSON path stays tested.** Both encodings are produced from the same Rust types, and the gateway answers whichever the node offered; tests pin both the JSON shape and the acc round trip of every `Frame` variant.
- **A frame shape change is a version bump.** Contributor rule: touching `Frame`, `HostFrame`, `HostOp`, `ToolCall`, `Job` or any reachable type bumps `FRAME_ACC_VERSION`; the JSON fallback still carries old/new pairs during a rolling window that way.
- **Two codecs, one vocabulary.** The wire vocabulary is unchanged (same frames, same fields); only the encoding of a message differs, and the message kind is the WebSocket text/binary kind.
- **Payload is wrapped, not unified.** `Payload` on this link is CBOR bytes inside an acc byte string; the double envelope is the honest cost of leaving ADR-0009's payload untouched while the frame changes.

## Landed (2026-12-23)

- `crates/protocol`: `AccWire` derives on the frame types, manual `acc::Encode`/`Decode` for the fields whose Rust types cannot derive (`ToolCall` inline `Encoding`, `ToolResult`/`HostResult` outcomes, `Attachment` bytes, `Payload` transparent CBOR bytes), `FRAME_ACC_VERSION`, `encode_frame_acc`/`decode_frame_acc`, and round-trip tests for every `Frame` variant.
- `crates/runtime` (`remote.rs`): the node offers `acc_frames` in `Register` and switches its writer to acc when the gateway answers `Registered` as a binary message; readers accept text or binary.
- aura `crates/engine/src/effectors.rs` and prism `crates/prism/src/effectors.rs`: both gateways accept the offer, reply `Registered` in acc when the offered version matches, and write acc frames on that connection.

# 0012 — The guest frame codec is acc (CBOR retired)

> **Languages:** [English](0012-the-guest-frame-codec-is-acc.md) (primary) · [中文](0012-the-guest-frame-codec-is-acc.zh-CN.md)

**Status:** Accepted (2026-12-25). Supersedes the "`json | cbor`" guest-codec sentence of ADR-0011 §1 and ADR-0009's binary codec choice; induction's side is induction ADR-0004.
**Date:** 2026-12-25

## Context

ADR-0037 §2 made the guest frame codec a per-booth declaration: JSON lines (nu rides it) or CBOR (one ciborium document per frame). ADR-0011 then moved the payload to `acc::Value` and left the guest frame codecs "unchanged" because they encode the guest's JSON-shaped value at the carrier edge.

Since then the binary format across the stack is acc: aura's rows, okm's documents, prism's client leg, fluxen's content and — at induction v0.3.0 — the induction link itself (`Encoding::Cbor` → `Encoding::Acc`, ciborium gone). Effector's carrier was the last place a second binary codec lived: `ciborium` in `effector-runtime`, `Encoding::Cbor` across the carrier/tests/fixtures.

## Decision

1. **The guest frame codec is `json` or `acc`.** The declaration type is induction's `Encoding { Json, Acc }`; the `cbor` spelling is accepted on parse/deserialize as `Acc` (persisted declarations from before the swap) and never emitted. `ToolCall.encoding` defaults to `Acc` (the absent-declaration meaning replaces "CBOR default").
2. **An acc link is one unframed acc variant value per frame.** The carrier's reader grows a byte buffer until a whole value decodes (`Error::Eof` = needs more bytes), lifts the byte cell through `induction_protocol::split_bytes`, and its writer emits `induction_protocol::encode_acc_value(frame)`; `encode_into` (shared by the pipe and a connected booth's socket) has the same two arms.
3. **`FRAME_ACC_VERSION` bumps 3 → 4.** Register's `acc_frames` version gate stays the handshake rule; version 4 records that `ToolCall.encoding` tag `1` means acc. Tag `0` stays json.
4. **ciborium leaves `effector-runtime`.** The fixtures (`induction_loop`, `one_shot`) and the carrier tests speak acc; `effector-protocol`'s attachment byte assertion checks the bytes sit raw in the acc envelope instead of asking ciborium for a byte string.
5. **The payload stays `acc::Value`, inline in the frame (ADR-0011).** This record changes only the guest frame codec; the control link's acc frames and the payload layout are untouched.

## Consequences

- No `ciborium` dependency anywhere in effector; one binary value format (acc) in the workspace and in the stack.
- A booth declaring `cbor` still connects (induction parses it as acc, effector's tag `1` is acc) — provided both sides are on the new build; an old peer fails at decode (`malformed acc frame`), never silently.
- `nu` / fifo carriers still assert `encoding == json` — nushell's stdlib has no acc codec, and the error message says acc.

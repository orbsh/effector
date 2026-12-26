# 0010 — 控制链路的帧是 acc 文档

> **Languages:** [English](0010-the-control-link-frames-are-acc.md) (primary) · [中文](0010-the-control-link-frames-are-acc.zh-CN.md)

**Status:** Accepted (2026-12-23)。把 ADR-0009 延伸到帧层：payload 已经是 CBOR，包着它的信封还是 JSON 文本。§2（payload 作为帧内 CBOR 字节串）被 [ADR-0011](0011-the-payload-is-an-acc-value.zh-CN.md)（2026-12-23）取代：payload 作为 variant 值内联，`FRAME_ACC_VERSION` 升到 2（帧内其余值字段改成 `Payload` 后升到 3，见 ADR-0011；ADR-0012 改为 4，guest codec 的 tag 1 指 acc）。
**Date:** 2026-12-23

## Context

控制面 ↔ 节点的链路是一条 WebSocket：`Frame`（`effector-protocol` 里）两个方向都走 JSON 文本消息，链路上每一帧都在为它付代价——字段名每帧重复、数字拼成十进制文本、payload 里的字节串先被放大成 JSON 数字数组再解回 CBOR。两端都是 Rust，两端编译的是同一份 `effector-protocol` 类型，所以帧词汇表本来就是一个编译期共享的 schema；线上没有理由再自描述。

ADR-0009 定了跳上的 payload（`Payload` 包 `ciborium::Value`）；它明确不碰信封，而信封正是还停在 JSON 文本的那半。acc 已经是 aura 底下（okm）的存储格式，并且有一条 Rust 类型的声明值层（`acc::Encode`/`Decode`、`acc_derive::AccWire`）：字段按位（positional），可选字段一个 presence bitmap，没有字段名，小整数走 vint——与 payload 决定同一个原则，落在 schema 已知的地方。

## Decision

1. **控制链路的帧是二进制 WebSocket 消息上的 acc 文档。** `Frame` 以及它能到达的全部类型都 derive acc 声明布局（`AccWire`）；一条二进制消息就是一个 acc 帧（`VERSION` 字节 + 值）。JSON 文本消息仍是同一个 `Frame` 的 JSON 编码，两个方向任何时候都接受。

2. **动态 payload 保持 CBOR；作为 acc 的 bytes 格搭乘。** `Payload` 把自己的 CBOR 线上字节（`Payload::encode`）编成一个 acc 字节串，解码回 `Payload::decode`：ADR-0009 的字节稳定性与 map 顺序保留，tag 与字节串都能活下来，payload 不被重拼。帧的值字段（`HostOp` 的 args、`instruction`、`job`、`HostResult`/`ToolResult` 的 outcome）都是 `Payload`（ADR-0011），走 acc 的 variant 层；帧内没有 `serde_json::Value` 字段。

3. **编码在握手时按版本定下来。** `Frame::Register` 带 `acc_frames: u16`（默认 0 = 节点不提供 acc；节点发 `FRAME_ACC_VERSION`）。网关当且仅当对方提供的版本等于自己的 `FRAME_ACC_VERSION` 时用 acc 二进制消息回 `Registered`，否则回 JSON 文本；节点的 writer 跟随答复的形态，而两侧的 reader 无条件按「文本=JSON、二进制=acc」解码。老控制面忽略未知字段、回 JSON；老节点从不提供 acc。没有开关穿过 handler，也没有配置项选线格式。

4. **schema 是按位的，所以它的身份是一个常量。** acc 的声明布局没有逐字段 tag，也没有跳过未知字段的规则：`Frame` 或它能到达的类型的形状一变，字节就变，所以 `FRAME_ACC_VERSION` 随它加一。帧内的 acc `VERSION` 字节守格式本身；握手时的版本不一致不是错误，而是回落到 JSON。

5. **保持原样的部分。** 访客边界仍在载体边上转成 JSON（ADR-0009 §2）；induction/exec 管道帧仍是声明的 `json | cbor` 编码（ADR-0037 §2）；acc 编码是控制面 ↔ 节点这条链路，不是新的通用帧格式。事件 payload 的落盘类型化与路由是涉及 okm schema 生命周期的另一个决定，不在这份里。

## Alternatives

- **CBOR 二进制帧（把 payload 的编码也用在信封上）。** 改动最小——`ciborium` 已是依赖——而且对端无类型的链路这是正确答案。这条链路没有那种对端：两端都是 Rust 且共享类型，CBOR 会让每个字段仍带 map key、每帧仍带变体名；acc 的声明布局两者都省掉，同一个编码还背着 aura 的存储。不采纳。
- **整个帧走 acc variant 层。** 把 serde 值模型编成 acc 的自描述 variant 值：二进制代替 JSON 文本，但没有超出 CBOR 的 schema 收益（每个字段一个 map key），而且是同一数据模型的第二套拼写。否决：这里的收益是声明，不是二进制本身。
- **不协商，永远用 acc。** 否决：控制面与节点从两个仓库发出、由两份 lockfile 钉住；滚动升级时版本不齐必须落回 JSON，而不是断连。握手的那个可选字段在缺省时零成本。
- **类型化 payload：把 CBOR 值映射进 acc variant 值而不是不透明 bytes 格。** 能少一层编码、并让链路上能做 acc 随机访问，但会丢掉 CBOR tag 与 ADR-0009 的字节一致见证，而这里的接收方本来就要把 payload 解成 CBOR。押后到有消费者需要对帧本身做字段读取时。

## Consequences

- **JSON 路径继续被测。** 两种编码出自同一份 Rust 类型，网关按节点提供的版本答复；测试同时锁住 JSON 形状和每个 `Frame` 变体的 acc 往返。
- **帧形状变化是一次版本加一。** 贡献规则：动到 `Frame`、`HostFrame`、`HostOp`、`ToolCall`、`Job` 或任何可达类型都要加 `FRAME_ACC_VERSION`；这样滚动窗口里新旧并存时 JSON 回落仍能承载。
- **两套编码，一套词汇。** 线上词汇不变（同样的帧、同样的字段），只是消息的编码不同，而消息种类就是 WebSocket 的文本/二进制种类。
- **payload 是包起来的，不是统一的。** 这条链路上 `Payload` 是 acc 字节串里的 CBOR 字节；这层双重包装是保留 ADR-0009 payload 不动、只换帧编码的诚实代价。

## Landed (2026-12-23)

- `crates/protocol`：帧类型加 `AccWire` derive，不能 derive 的字段手写 `acc::Encode`/`Decode`（`ToolCall` 内联的 `Encoding`、`ToolResult`/`HostResult` 的 outcome、`Attachment` 的 bytes、`Payload` 透明 CBOR 字节）、`FRAME_ACC_VERSION`、`encode_frame_acc`/`decode_frame_acc`，以及每个 `Frame` 变体的往返测试。
- `crates/runtime`（`remote.rs`）：节点在 `Register` 里提供 `acc_frames`，网关用二进制消息回 `Registered` 时 writer 切到 acc；reader 文本/二进制都接。
- aura `crates/engine/src/effectors.rs` 与 prism `crates/prism/src/effectors.rs`：两个网关都接住提供，版本一致时用 acc 回 `Registered`，之后该连接写 acc 帧。

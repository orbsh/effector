# 0012 —— guest 帧 codec 是 acc（退役 CBOR）

> **Languages:** [English](0012-the-guest-frame-codec-is-acc.md) (primary) · [中文](0012-the-guest-frame-codec-is-acc.zh-CN.md)

**状态：** 已接受（2026-12-25）。取代 ADR-0011 §1 中"`json | cbor`"的 guest codec 一句与 ADR-0009 的二进制 codec 选择；induction 侧见 induction ADR-0004。
**Date:** 2026-12-25

## Context

ADR-0037 §2 把 guest 帧 codec 定为按摊位的声明：JSON 行（nu 走它）或 CBOR（一帧一个 ciborium 文档）。随后 ADR-0011 把 payload 迁到 `acc::Value`，并说 guest 帧编码"不变"，因为它们在载体边界编的是 guest 的 JSON 形状值。

此后整个栈的二进制格式都是 acc：aura 的行、okm 的文档、prism 的客户端腿、fluxen 的内容，以及 induction v0.3.0 的 induction 链路本身（`Encoding::Cbor` → `Encoding::Acc`，ciborium 退场）。effector 的 carrier 是第二种二进制 codec 最后的落脚点：`effector-runtime` 里的 `ciborium`，carrier/tests/fixtures 里的 `Encoding::Cbor`。

## Decision

1. **guest 帧 codec 是 `json` 或 `acc`。** 声明类型就是 induction 的 `Encoding { Json, Acc }`；`cbor` 拼写在解析/反序列化时按 `Acc` 接受（切换前的持久化声明），永不写出。`ToolCall.encoding` 默认为 `Acc`（"缺省声明"的含义取代了"默认 CBOR"）。
2. **acc 链路是一帧一个无帧头的 acc variant 值。** carrier 的 reader 在字节缓冲上增长直到一个值解出来（`Error::Eof` = 还需字节），经 `induction_protocol::split_bytes` 抽出字节格；writer 写 `induction_protocol::encode_acc_value(frame)`；`encode_into`（管道与已连接摊位的 socket 共用）同样只有这两臂。
3. **`FRAME_ACC_VERSION` 从 3 升到 4。** Register 的 `acc_frames` 版本门仍是握手规则；版本 4 记录 `ToolCall.encoding` 的 tag `1` 现在指 acc。tag `0` 仍是 json。
4. **ciborium 离开 `effector-runtime`。** fixtures（`induction_loop`、`one_shot`）与 carrier 测试讲 acc；`effector-protocol` 的附件字节断言直接检查字节原样坐在 acc 信封里，不再向 ciborium 要字节串。
5. **payload 仍是帧内联的 `acc::Value`（ADR-0011）。** 本记录只改 guest 帧 codec；控制链路的 acc 帧与 payload 布局不动。

## Consequences

- effector 里不再有任何 `ciborium` 依赖；工作区与栈里只有一种二进制值格式（acc）。
- 声明 `cbor` 的摊位仍能连接（induction 按 acc 解析，effector 的 tag `1` 是 acc）——前提是两侧都用新构建；旧 peer 在解码处失败（`malformed acc frame`），不会静默成功。
- `nu` / fifo 载体仍断言 `encoding == json`——nushell 的 stdlib 没有 acc codec，报错文案也改说 acc。

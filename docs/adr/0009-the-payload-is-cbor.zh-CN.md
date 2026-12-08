# 0009 — payload 是 CBOR；JSON 是访客自己要的视图

> **Languages:** [English](0009-the-payload-is-cbor.md) (primary) · [中文](0009-the-payload-is-cbor.zh-CN.md)

**Status:** Accepted (2026-12-07)。这份就是 ADR-0004 的 **C3**，它的三块里的最后一块；C1（transport 接缝）与 C2（socket 载体与 lease）都已落地。
**Date:** 2026-12-07

## Context

线上本来就说 CBOR：aura 的 realm 用它成帧（aura ADR-0031），induction 的访客链路自己声明编码（`INDUCTION_ENCODING` = `json` | `cbor`，缺省或认不出都按 `json`），job 的 attachment 是字节——CBOR 里是一个字节串，JSON 里是一个数字数组（ADR-0005）。传输这一层不需要新的格式。

JSON 在的是**帧与帧之间的一切**。一个以 CBOR 到达的 payload 被解成 `serde_json::Value`（9 个文件、37 处），以它旅行，出去时再拼一遍。那次重拼量出来的代价是：**4568 B 的 CBOR 到出来成了 6168 B**——比它变成的紧凑 JSON 还大，什么都不做反而更好。一次读都不读、只是转发的跳，白付这笔钱。

`okm` ADR-0018 已经否决过**在存储里**把文本换成 CBOR，理由是把力气花错了容器，并把 booth API 的二进制保真度留给了"另一次决定"。这就是那次决定，而且只谈跳——存储保留自己的答案。

## Decision

1. **一次跳上的 payload 是 CBOR 值，不是 JSON。** 跨 `HostOp`、handler 的入参、handler 的答复、job 的 op 入参的那个类型是 `ciborium::Value`。被转发的帧是**重新编码，不是重新拼写**：解成值、再从值编码，字节数保持原样——连 map 的顺序一起，这也是值类型必须保插入序、不得按 key 排序的原因。

2. **JSON 只在边上，不在中间。** 两条边：一条是**要求它的访客边界**——载体把 payload 转换成那门语言的值，对声明 `json` 的访客（induction 的缺省）那次转换就是 JSON 被拼出来的地方（`steel` 自己没有 CBOR，拿 JSON；python 与 nu 今天也一样）；另一条是**客户端边界**，缺省 CBOR，`?format=json` 是调试视图。两条都在载体或传输的边上、只做一次，都不是穿过每一跳的开关。全部内容就是「规则，按接缝分」那张表。

3. **脚本看见 JSON，是因为它的语言读 JSON，不是因为平台选了 JSON。** LLM 写的脚本用的是那门语言的字面量；把 CBOR 值塞给这门语言，等于要求每种语言都多学一个读器。平台的货币与脚本的货币是两件事，本记录用**位置**（载体的边）而不是一个穿过每一跳的开关把它们分开。

4. **不采用 okm 的字段字典格式。** 它由声明过的 schema 决定——一个文档的字段有 id，是因为那个 collection 声明过（okm ADR-0012）。payload 什么都不声明：它的 key 就是发信人这一秒写下的东西。为了让每个 payload 都带一本字典去省字节，花掉的比省下的多，还会让一个动态值依赖 okm 的存储词汇。CBOR 是通用的答案，这正是这里它胜出的全部理由。

## Consequences

- **接缝上的那个数字从抱怨变成一个测量。** 同一帧在改动之后重新量，两个数字都记在这里；一次转发如果又变大，那是缺陷，不是预算。
- **四个签名要改，跨两个仓库。** effector 的 `HostFn`、`Handler`、`aura_booth::Handler`；aura 的 `Realm::emit`。顺序：先类型（本仓），再线上（aura），最后各载体（各自在自己的边上转换）。
- **日志是给人看的，所以日志保持 JSON。** 存储处说话是文本的，也保留它自己的拼写——本记录只决定跳，且只决定跳。
- **CBOR 比 JSON 富的两处必须给答案，不能含糊过去：**字节串，和非字符串的 key。payload 里带了这两样又到了 JSON 访客手里，要以一个点名"哪个路径拼不出来"的错误结束，绝不静默有损转换。
- **只有 JSON 的访客是一等情形，不是退路。** 把挂载的 language 映射到 (carrier, transport) 的那张表要增一列：这条边说哪种拼写——这是边的性质，而 induction 链路上本来就声明着它。

## Landed (2026-12-07)

- **类型。** `effector_protocol::Payload`（`crates/protocol/src/payload.rs`）包住 `ciborium::Value`，`#[serde(transparent)]`，带四个边：`from_json`（访客的答复）、`to_json`（说 JSON 的边，或一行日志）、`encode`/`decode`（帧）。map 保插入序——这正是转发能保持字节不变的原因。
- **拼不出来的 payload 按名字、按路径拒绝。** 字节串、非字符串的 key、tag、超出范围的整数，各自答出拼不出来的那个 JSON 路径（`at code: a byte string has no JSON spelling`），于是旧接缝那条有损方向不是"没人用"，而是不存在。
- **job 的 op 入参是第一个采用者。** `ToolCall.args` 现在是 `Payload`；节点在载体边上拼一次（`crates/runtime/src/remote.rs`），拒绝走的是坏 op 本来就走的那条 `anyhow` 路。见证是 `payload::tests::a_relayed_payload_keeps_its_bytes`——编码、解码、再编码之后字节逐字相同，而它的 JSON 拼写更大（测试里那段文本 payload 是 525 B → 533 B；4568 → 6168 这一对仍然是本记录所关闭的那个接缝的公开测量，它的主要成因是字节串，而字节串现在根本拼不出来）。
- **面（plane）的 emit 路改收 payload（同日）。** `Realm::emit` 接受 `impl Into<Payload>`（在进程内的 booth 传 JSON 照旧可用，在调用点转换一次），MQ 行由 `Payload` 写出（`mq::append`），字节串落成 `Variant::Bytes` 而不是 base64——存储现在真的见到字节。`HostOp::Emit.data` 是 `Payload`，节点注册了 `emit_bytes`：能交出帧字节的载体就交，`Payload::place_bytes` 把字节放回原处；交不出的载体走 `$cbor` 拼写，那是"这条边拿不了字节"时的显示决定。
- **缺省编码改成 CBOR。** `ToolCall.encoding` 仍然逐调用声明，`json` 照章办事，但**缺省**是 CBOR——JSON 帧根本装不下字节串，而"内部动态 payload 用 CBOR"必须是缺省，否则字节这条路在实践里不可达。
- **落盘处有了见证（同日，aura 侧）：** "保序"这种话容易说也容易丢，所以在它结束的地方量——`mq_okm::a_byte_payload_is_stored_as_bytes` 写一条 payload，其中 `blob` 不是合法 UTF-8，然后用**存储的门**（`mq::row_layout`，okm 自己的词汇）而不是显示的门读回来：是 `Variant::Bytes`，不是 base64 文本、也不是数字数组。同一个测试再用读者那扇门读一遍，断言拼写只出现在那里。
- **门重新绿了：** `cargo test --workspace` 与 `cargo clippy --workspace --all-targets -- -D warnings` 都过。这两个门此前红着，原因与本 ADR 无关——五个只在 `python` feature 下才成立的测试文件（现用 `#![cfg(feature = "python")]` 收口）、测试模块里的 `expect_used`（按模块收窄并写明理由）、一个只有 python 臂才读的 `venue` 参数、以及 `job.rs` 测试里一次自我替换的 `str::replace`。
- **静态信封为什么不用 postcard（同日实测）。** 对固定结构来说 postcard 显然是更小的那个，在我们的信封上大约是 CBOR 的一半——用**真类型**量的：解一份有代表性的 JSON 文档得到值，再用三种编码重序列化（临时 crate 在 scratch 里，没进仓库）：

  | 信封 | json | cbor | postcard |
  |---|---|---|---|
  | `ToolCall`（id、语言、code 引用、小 payload） | 364 B | 306 B | 192 B（比 json −47%） |
  | `Job`（单 op） | 538 B | 424 B | 217 B（比 json −60%） |

  仍然不值得。每帧省 170 B，相对它承载的 payload 可以忽略；而 postcard 不自描述——没有字段名，字段顺序一变或删掉一个，解码不会失败，只会解成别的东西。这些信封每周都在变，CBOR 的 tag 和 map key 让错位看得见，而且它与 payload 是同一个值类型，一个编码器服务两半。postcard 的收益属于"高频、冻结、高量"的形状，目前没有任何一条。至于"静态半用 postcard、动态半用 CBOR 字节"这种分层——多一个编解码器加一条版本规则，换 170 B，不划算。
- **还没做：** `Handler`、`HostFn`、`aura_booth::Handler` 与两个内建载体（`steel`、`score`）内部仍经 `serde_json::Value`；瞬态投递会为它调用的 handler 拼一次 payload。这些边在代码里每处转换旁边都点名了。

## 规则，按接缝分（2026-12-07）

三种格式，各有各的位置，没有一个越界使用：

| 接缝 | 格式 | 理由 |
|---|---|---|
| 内部、动态（没人有 schema 的 payload） | **CBOR** | 自描述、装得下字节，转发时重新编码而不重新拼写 |
| 内部、静态（两端是同一批 Rust 类型的帧） | **可以上 postcard** | 字段名编码端早就知道，CBOR 等于把它写了两遍 |
| 脚本边界（effector 把参数交给访客） | **JSON** | 访客那门语言读的是 JSON 字面量；让每种语言多学一个读器才是这里的代价 |
| 客户端 ↔ 服务器（prism 的线） | **CBOR**，`?format=json` 可要 JSON | 缺省就是内部格式；JSON 是调试开关，不是第二条路 |

**静态那一格是量出来的**（scratch 里的小程序，`ciborium` 0.2.2 / `postcard` 1，release）：三个定形的宿主 op（两个 `Emit`、一个 `Invoke`，带 id、handler 名、mode、stream、deadline）**JSON 404 B、CBOR 340 B、postcard 180 B**——postcard 是 CBOR 的 53%、JSON 的 45%。一个动态 payload（一次 run 的文档）**JSON 129 B、CBOR 100 B**，而 postcard 根本带不了它，除非把它想省的 schema 发明出来再一起发。4096 B 的字节：**CBOR 4099 B、JSON 5476 B**（base64 +34%）。

postcard 的代价：**不自描述**，一端改了形状，另一端就是解码失败，更糟的是静默读错。所以采用它要两件事，本记录把它们写下来而不是假设——每个 postcard 帧带一个**版本字节**，以及"静态帧的形状一改就升版本、旧读器保留一个发布周期"这条规则。没有这两条，它不是优化，是多了一种搞坏部署的方式。

## 字节到底死在哪（2026-12-07）

4568 → 6168 这一对不是"JSON 胖"，它**就是 base64**，本记录自己的图也这么画：CBOR 信封里装的内容仍拼成 JSON 文本，字节 payload 被重拼成 `{"$cbor": "<base64>"}`。base64 是 +34%。

effector 本来就有搬字节的路——`HostBridge::emit_bytes`（`HostFnBytes`）把载体 emit 的帧字节原样交出去，没注册它的宿主走 `$cbor` 回退（`crates/runtime/src/carrier/exec.rs`，`exec_carrier.rs` 有见证）。**面那一侧什么都没注册**：aura 的线上那一面收 `Value`，于是字节到 realm 之前已是 base64，而存储是原生的、放得下字节（okm ADR-0018）——它一次都没见到字节。

按上面的表，这是当前形状唯一违反规则的地方：一次内部跳，为一个没开口的读者把字节拼了。修法在面，不在载体：**字节以字节穿过**，拼写只发生在必须的那条边——JSON 调试视图，或者一条本身就是 JSON 文本的页面线。

## Related records

- ADR-0004 — 载体是一个接口（C1、C2 已进；C3 是本记录）。
- ADR-0005 — job 是一个信封（attachment 是字节，两种编码都收）。
- ADR-0007 — 载体有一张表（codec 与 carrier、transport 在这里合流）。
- aura ADR-0031 — realm 的帧词汇是 CBOR。
- okm ADR-0018 — 存储的值是原生的，容器的选择留给了本决定。
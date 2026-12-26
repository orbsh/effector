# 0011 — payload 是 acc 值，并且直接随帧走

> **语言：** [English](0011-the-payload-is-an-acc-value.md)（主） · [中文](0011-the-payload-is-an-acc-value.zh-CN.md)

**状态：** 已接受（2026-12-23）。取代 ADR-0009 的编码选择（值模型）与 ADR-0010 §2（payload 作为 CBOR 字节串）；ADR-0009 的规则——中继的 payload 重新编码而不是重新拼写，JSON 只存在于边界——不变。
**日期：** 2026-12-23

## 背景

ADR-0009 让过跳的值成为 CBOR 值（`ciborium::Value`）：CBOR 是当时线上已有的货币，ciborium 已是依赖，被度量的问题是帧之间的 JSON 重新拼写——不是 CBOR 值本身。随后 ADR-0010 把控制面链路的帧放上 acc 声明布局，但没动 payload，把它的 CBOR 字节包进一个 acc 字节串格。

之后存储侧搬了过来：aura 的行是 acc v10 文档（okm 的合并文档；开放半区就是 acc 的 variant 段），acc 是平面下唯一的格式。于是每个事件上汇合了三个值模型——`Payload` 里的 `ciborium::Value`、guest/辅助字段边界的 `serde_json::Value`、存储里的 okm `Variant` / `acc::Value`——每个接缝都做一次两两转换。

acc 的原生值（`acc::Value`：`Null`、`Bool`、`Int(i64)`、`Uint(u64)`、`Float(f64)`、`Str`、`Bytes`、`List`、保插入顺序的字符串键 `Map`）及其 variant 编解码覆盖了这个平面实际接受的数据模型：同样的标量、字节串保持原始字节、插入顺序保留、重复 map 键拒绝、map 键可按条目选词表 id 形态（有作用域时共用 okm 的字段名词表）。CBOR 有几样 acc 的 variant 层不带的东西——tag、非文本 map 键、超出 i64/u64 的整数、不定长项——而平面今天并不用它们：aura 的存储与 JSON 边界已经拒绝 tag、非文本键和越界整数，ciborium 在看到之前就把不定长项落成定长值。这四样逐一分析见下。

还有一个事实让值模型的对齐值得做：同一棵 `acc::Value` 树既能按开放的 variant 层（`Spec::Variant`）编码，也能按声明的 `Spec`（类型化格）编码。要强类型 payload 的摊位，把形状用 acc 的 JSON 描述符声明出来（`Spec::to_value` / `Spec::from_value`，`acc/docs/schema-descriptor.md`；外部交换走 JSON Schema 子集 `Spec::from_json_schema`，acc ADR-0004），就能校验/编码同一棵树——不需要第二门 schema 语言，也不需要在动态与类型化两个模型间转换。

## 裁决

**裁决 —— `Payload` 是 `acc::Value`，用 acc 的 variant 层编码（不带帧头）。过一个平面只有一个值模型，控制帧直接内联携带它，JSON 拼写留给边界。**

1. **`effector_protocol::Payload` 包 `acc::Value`。** 逐跳编码是 acc 的通用值层（一个不带帧头的 variant 值：类型半字节与载荷长度在头字节里；帧或存储自己拥有定帧）。`ciborium` 退出 `effector-protocol`；runtime 与 induction/exec 管道的 guest 帧编码（`json | cbor`）不变，因为那些编解码器在载体边界编的是 guest 的 JSON 形状值，从不直接编这棵树。`from_json` 保持今天的数字映射（放得进 i64 的数字成为 `Int`，否则 `Uint`），所以等价 payload 落出的行字节一致。serde 实现直接遍历 `acc::Value`（visitor，不经中间 `serde_json::Value` 树），JSON 文本与 acc 二进制两条边都不再建树。
2. **重新编码、不重新拼写（ADR-0009 §1）照旧。** 解码后再编码逐字节还原；map 插入顺序、有/无符号（`Int` 与 `Uint`）、字节串都保留；非有限浮点与重复 map 键在编码期拒绝。JSON 投影是严格的（ADR-0009 §2）：字节串、非有限浮点、非文本键没有 JSON 拼写，按名拒绝；展示拼写（`$bytes` 下 base64）只用于展示。
3. **控制帧把 payload 作为动态值内联携带。** `ToolCall.args`、`HostOp::Emit` 的 data 以及其他 payload 字段是 acc 帧文档里的 variant 值——不是字节串包装的编码——因此没有内层信封、没有内层版本字节，读者不解嵌套块就能遍历帧的 payload 字段。`FRAME_ACC_VERSION` 1 → 2；后来帧内其余值字段（`HostOp` 的 args/instruction/job、`HostResult`/`ToolResult` 的 outcome）也改为 `Payload`，帧内不再有 `serde_json::Value` 字段，版本升到 3（ADR-0012 之后是 4：guest codec 的 tag 1 指 acc）。握手规则不变（不匹配或旧对端回落到 JSON 文本）。
4. **JSON 文本帧把 payload 作为严格的 JSON 投影携带。** JSON 文本帧通过同一份严格 JSON 视图序列化 payload；带字节串的 payload 走不了 JSON 文本链路，按名拒绝（由 acc 链路携带）。这是滚动窗口的降级，不是有损拼写。
5. **acc 无需改动线上文法或接口。** 原生 variant 编解码已经通过 `acc::encode_value_with_spec` / `acc::decode_value_with_spec` 配 `Spec::Variant` 公开（不带帧头）；严格的 JSON 边界投影留在 `Payload` 的 `to_json` / `from_json`，边界拒绝规则本来就在那里——acc 自己的 JSON 交换带 `acc:` 约定，不是线上边界。acc 的线上文法不变。
6. **variant 层的类型集合原样不动。** 不引入 tag、非文本 map 键、超出 i64/u64 的整数、不定长形态。四条拒绝及理由是本记录的组成部分；类型半字节 10..15 留给将来的格式决定，不是用来把 CBOR 的惯例补进开放值的。

## variant 层不带的东西（以及为什么）

- **Tag（CBOR 主类型 6）。** tag 是给值套上的带编号语义标签（0 日期时间字符串、32 URI、55799 自描述 CBOR）；含义是约定，格式本身什么都不解释。acc 已经有语义该待的地方：声明的 schema 种类（`uuid4`/`uuid7`、`quant`、`offset`、`vocab`、`fixed_bytes`、struct），schema 随数据一起走；类型半字节 0 本来就是 schema 标记。动态值上一个无人解释的数字，每个消费者（okm `Variant`、JSON 边界、wasm/JS 绑定）都得原样保留，却没有解释器；aura 的存储与 JSON 路径也已经拒绝 tag。不引入：语义来自声明，领域约定可以在数据层用 map 或 bytes 自行包装。
- **非文本 map 键（CBOR 的 map 可拿任意数据项做键）。** acc 的 map 是记录：键就是字段名——内联 UTF-8 或当前 map-key 作用域里的 id，可按条目混用，解析后同名的重复键拒绝（`acc/docs/internals/wire-format.md` §4）。每个消费者都按名字取：struct 开放半区、okm 的动态半与其字段名词表、路由的 `get_str` 与字段探针、JSON 边界。任意键会把顺序与键相等语义带进一个本来没有这些语义的层，分叉 okm `Variant` 模型，还依然无法往返 JSON。非字符串键的关联写成键值对列表（类型化时 `list<struct{key, value}>`）；若真需要有序 map 原语，那是声明的 `Spec` 种类，不是开放值的形态。
- **超出 i64/u64 的整数。** CBOR 的宽整数也不是原语：是套在字节串上的 tag 2/3。acc variant 只有 `Uint(u64)` 与 `Int(i64)`；存储模型（okm `Variant`）同宽；JSON 的可互操作精度更低，guest 语言在 2^53 以上各有分歧。动态层里的无界整数几乎没人能忠实携带，也几乎没人需要拿它做算术。大数就是数据：`bytes`（大端二进制补码）或十进制 `str`，含义在声明或读它的代码里。真有算术负载，就加一个声明的 schema 种类并 bump 格式版本，绝不加 variant tag。
- **不定长项（附加信息 31；字节/文本串、array、map 由 break 字节终止）。** 它们是给不知道长度的生产者的流式线上形态；解出来的值一样，ciborium 的 `Value` 也不保留定长/不定长，所以今天的 CBOR payload 本来就把它们落成了定长。acc 按构造就是长度前缀：variant 头字节带载荷长度，容器带总载荷长度，这才让每个值都能只靠头字节跳过（acc 与 okm 的随机访问、部分字段读）并在读之前校验边界。不定长形态会给同一个值加第二种文法，失去 O(1) 跳过（头遍历必须找到 break），并破坏前置边界校验。要流的生产者用值之上的定帧——WebSocket 消息帧或 acc 批——而不是不终止的值。

## 后果

- `effector-protocol` 去掉 `ciborium`；`Payload` 是 `acc::Value`，编解码走 variant 层。aura 的 `value.rs` 把 payload 直接交给 okm 的 `Variant` 包装（okm 的 `Variant` 现在直接包 `acc::Value`，`payload_to_dyn` 只是一次 `from_acc` 克隆，不再逐臂重建）；等价 payload 落出的行字节不变，因为行的开放半区本来就是 acc 的 variant 段。
- acc 与 okm 都不 bump `VERSION`；只有 `FRAME_ACC_VERSION`（1 → 2，随后因其余值字段改型 2 → 3）和控制链路的 JSON 视图变化。
- ADR-0009 的原则保留；它的值类型被本记录取代。ADR-0010 §2 被决定 3 取代，§4 的 bump 规则已经覆盖 1 → 2。
- 动态/类型化的桥是一棵树：摊位用 acc JSON 描述符声明的 schema 能把 payload 编码成声明格，值模型同一。aura ADR-0063（payload 保持动态；没有事件 schema 注册表）不变。
- 随代码落地的见证：含 bytes 与混类型 map 的 variant 往返逐字节一致；带字节串的 payload 在 acc 编解码器的控制链路上存活、在 JSON 文本编解码器上按名拒绝；aura 的 MQ 行仍把 bytes 存为 `Variant::Bytes`；`FRAME_ACC_VERSION` 3 下 remote-effector 往返与二进制握手测试通过。

## 落地（2026-12-23）

- `effector-protocol`（`payload.rs`）：`Payload(acc::Value)`；通过 `acc::encode_value_with_spec` / `decode_value_with_spec` 配 `Spec::Variant` 编解码；严格 `to_json` / `from_json` 与展示拼写；serde `Serialize`/`Deserialize` 走严格 JSON 投影；`ciborium` 移到 dev-dependency。
- `effector-protocol`（`frame_acc.rs`）：payload 作为一个 variant 值内联写入（`TypedCell for acc::Value`），`FRAME_ACC_VERSION = 3`；每个帧变体往返通过，bytes 与顺序见证通过。帧内其余值字段（`HostOp` 的 args/instruction/job、`HostResult`/`ToolResult` 的 outcome）也改为 `Payload`，JSON 帧序列化与 acc 帧编解码看到同一份严格投影。
- aura（`crates/realm`）：`value.rs::payload_to_dyn` 把 payload 包成 okm 的 `Variant`（包装对 `acc::Value` 透明）；`events.rs` / `mq.rs` 构造并存放 acc 值；`mq_okm::a_byte_payload_is_stored_as_bytes` 保持通过；`aura-engine` 的 remote-effector 往返在 `FRAME_ACC_VERSION` 3 的 acc 编解码器上通过。
- okm 的 `Variant` 直接包 `acc::Value`，存储把 payload 交给 acc 时不再重建树；prism 与 gravity 的 lock 跟随 effector `d548c36` 与 aura `3bbe6ac`；workspace 测试通过。

## 相关记录

ADR-0009（跳上是值，边界才 JSON——编码被本记录取代）、ADR-0010（控制链路的帧是 acc——payload 条款被本记录取代）、aura ADR-0063（payload 保持动态）、acc ADR-0010（动态值可作字段或根）、acc ADR-0012（逐条目的 map 键形态）、acc `docs/internals/wire-format.md` §4 与 §6、acc `docs/schema-descriptor.md`、acc ADR-0004（JSON Schema 是交换格式）。

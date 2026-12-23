# 0004 — 载体是一个接口：管道、套接字与常驻摊位

> **语言：** [English](0004-the-carrier-is-an-interface.md)（主） · [中文](0004-the-carrier-is-an-interface.zh-CN.md)

**状态：** 提议（2026-11-19）。本记录中的一切尚未实现；它陈述的是执行模型在承担更多东西之前应当成为的形状。
**日期：** 2026-11-19

## 背景

摊位由 `Body` 标识：`Rust`（编译进宿主的处理器）、`Remote`（同一份东西，在另一个节点上）、`Script`（一个 guest 进程）。`Script` 由 effector 的载体执行，而"载体"今天只意味着一种东西：起一个子进程，用 induction 的帧与它的 stdin / stdout 对话。

这个选择在很多地方承重，却从没被写下来。guest 得知何时停止，是因为父进程关掉了 stdin —— 于是**进程的生命周期就是管道的生命周期**。因此摊位无法活得比一轮更久，无法服务两个用户，也无法用别的方式启动。所有部署问题（"怎么让 gravity 服务所有人"）都归约为"换掉载体"，而载体没有可供替换的接缝。

两个代价现在是具体的，而不是假设的。其一，**模型里没有常驻摊位的位置**：让 gravity 服务一个安装的全部用户，需要一个进程多路复用多轮，而当前的生命周期规则直接禁止此事。其二，**载荷类型当时在每一跳都是 `serde_json::Value`**（`HostFn`、`Realm::emit`、`aura_booth::Handler`），CBOR 字节串过不去，只能被重新拼成 base64 —— 实测 4568 B 的 CBOR 在那个接缝变成 6168 B，与紧凑 JSON（6182 B）相比没有优势。两个代价都已由本记录与 ADR-0009 处理。

## 现在的形状

```mermaid
flowchart TB
  subgraph CLIENT["客户端（浏览器 · wasm 渲染器）"]
    B["页面 · 渲染器"]
  end

  subgraph PRISM["prism —— UI 平面"]
    WS["WS 端点（文本 JSON 帧）"]
    SHELL["shell.yaml 外框 + islands 投影"]
    DEC["ui::decode_content"]
  end

  subgraph AURA["aura —— 分发（与 prism 同进程）"]
    DISP["Handler = Fn(&Ctx, Value)"]
    RUST["Body::Rust 摊位（进程内）"]
    REMOTE["Body::Remote 摊位（另一节点）"]
    MQ["一个事件就是一行 MQ"]
  end

  subgraph EFF["effector —— 执行载体"]
    CARRIER["carrier::exec 起子进程"]
    BRIDGE["HostFn(Value) 把帧背回来"]
  end

  subgraph BOOTH["gravity 摊位 —— 每轮一个进程"]
    G["induction-guest 循环：stdin / stdout"]
    T["turn.rs：json! 拼出 accrete 帧"]
  end

  B -- "WebSocket · JSON 文本" --> WS
  WS --> SHELL --> DEC
  DEC --> DISP
  DISP --> RUST
  DISP --> REMOTE
  DISP --> MQ
  DISP -- "一轮：spawn + 管道" --> CARRIER
  CARRIER -- "CBOR 信封（内容仍是 JSON 文本）" --> G
  G --> T
  T -- "accrete 帧（JSON 字符串）" --> G
  G -- "发出的帧" --> BRIDGE
  BRIDGE -- "Value（guest 形状的边界，ADR-0009）" --> DEC
  BRIDGE --> DISP

  classDef seam fill:#3a2020,stroke:#c05050,color:#f0d0d0
  class BRIDGE,DEC seam
```

这张图里有三条性质是本记录的主题，而它们都不是哪个 crate 的 bug：

1. **生命周期是管道的意外产物。** stdin 的 EOF 是 guest 结束的原因，所以"每轮一个进程"不是策略，而是唯一可能的行为。
2. **载体是一个写死的决定，不是一个接口。** `exec` 是唯一的实现，于是任何部署形态都必须被表述为"起一个子进程"。
3. **载荷类型在 realm 接缝处擦除成 `Value`。** 二进制死在那里，生产方知道的所有类型也一并死掉。

## 决定（提议）

**裁断 —— 载体成为一个有四种实现的接口，生命周期属于载体而非管道。**

1. **一个 trait，四种载体。** `in-process`（处理器）、`pipe`（子进程，即今天的 `exec`）、`unix socket`、`tcp`（以后是 QUIC）。摊位提供帧，载体提供传输，其上没有任何一层需要知道用的是哪一种。

2. **生命周期是载体自己陈述的规则。** `pipe` 随 EOF 结束（父进程关闭就是信号，与今天一致）。`socket` 随租约结束，租约需要续期 —— 常驻摊位因此能服务多轮、多用户，同时在宿主不再应答时仍可被回收。这两条规则都不写进 guest 的循环：guest 从**帧**里学到"停"，而不是从关闭的描述符。

3. **常驻摊位服务多用户；隔离按用户，而不是按进程。** 每个用户一条自己的连接（或一条自己的流），所以慢消费者只堵住自己。这正是共享进程可以是安全的理由：需要隔离的原因在连接层，而连接本来就是分开的。

4. **协议不携带任何丢弃策略。** 帧可靠、按序送达；没有合并、没有优先级、没有"哪些操作可丢"的规则、没有队列状态机。唯一保留的是一条几何约束：单帧大小封顶 —— 因为无上界的帧会让它自己那条连接阻塞整整一个发送时长。发出频率由生产方决定，传输层不替它做判断。

5. **载荷类型属于接口的一部分，而且已经定案**（ADR-0009）：平面自己拥有的每一跳都携带 `Payload`（建立在 `ciborium::Value` 之上）——`Realm::emit`、`mq::append`、`ToolCall.args`——CBOR 字节串不再被重新拼写。仍然收 `serde_json::Value` 的那四处边界（`Handler`、`HostFn`、`aura_booth::Handler`）是**裁决**而不是欠账：它们的消费方本来就是 guest 那门 JSON 形状的语言，转过去只是把拼写往后挪一帧，什么也删不掉。

## 提议的形状

```mermaid
flowchart TB
  subgraph CLIENT["客户端"]
    B["页面 · 渲染器<br/>子协议 accrete-json | accrete-cbor<br/>或 ?codec="]
  end

  subgraph PRISM["prism —— UI 平面，也是两条腿之间的翻译点"]
    WS["WS 端点<br/>按连接协商"]
    SHELL["shell.yaml 外框 + islands 投影"]
    DEC["decode_content<br/>按腿解码 · 在边缘转码"]
    PIN["PRISM_CODECS 可把一个部署钉成单一编码"]
  end

  subgraph AURA["aura —— 分发（本记录不动）"]
    DISP["Handler = Fn(&Ctx, Value)<br/>guest 形状的边界：已裁决，ADR-0009"]
    RUST["Body::Rust 摊位（进程内）"]
  end

  subgraph EFF["effector —— 载体接口"]
    CAR["Carrier trait：in-process | pipe | unix socket | tcp<br/>生命周期：EOF 退出 · 租约常驻"]
    EXEC["exec 载体：起子进程，用管道传帧"]
    SVC["常驻载体：一个进程，多轮多用户"]
  end

  subgraph BOOTH["摊位 —— 同一份代码，两种形态"]
    G1["一次性 guest：每轮一个进程"]
    G2["常驻 guest：一个进程，多用户"]
    T["帧由 accrete 类型构造<br/>词表在编译期锁定"]
  end

  B -- "WebSocket · 每连接一个编码" --> WS
  WS --> SHELL --> DEC
  DEC --> DISP
  DISP --> RUST
  DEC -- "按摊位声明的编码" --> CAR
  CAR --> EXEC --> G1
  CAR --> SVC --> G2
  G1 --> T
  G2 --> T
  G1 -- "声明什么就发什么：字节或 JSON" --> DEC
  G2 -- "字节或 JSON" --> DEC

  subgraph ISO["隔离，而不是调度"]
    I1["每用户一条连接（或一条流）"]
    I2["单帧大小封顶，16–32 KB"]
    I3["可靠且有序；速率由生产方决定"]
  end

  classDef fresh fill:#1d3326,stroke:#4a9e6a,color:#d8f0e0
  classDef seam fill:#3a2020,stroke:#c05050,color:#f0d0d0
  class WS,DEC,CAR,SVC,T fresh
  class DISP seam
```

真正的差别不在于方块的数量，而在于**那条写着"一轮：spawn + 管道"的箭头变成了指向一个 trait 的箭头** —— 于是所有过去由管道派生的东西（每轮一进程、不可共享、没有别的传输方式）不再由任何东西派生。

## 后果

- **摊位的部署形态变成被选择的，而不是被暗示的。** 同一个 gravity 构建，既可作为每轮子进程运行（如今天），也可作为常驻服务运行；摊位代码不变，因为它本来就不拥有自己的生命周期。
- **guest 的停止信号必须变成一帧。** 今天是关闭的描述符。在租约载体下没有描述符可关，所以协议需要一个能携带的"停" —— 代价很小，但这是协议改动，必须在常驻载体出现之前完成，而不是之后。
- **每用户连接成为隔离机制，于是任何设计都不得假设共享一条流。** 把所有用户排到一条连接上的设计，无法靠后来的调度补救，只能不发生。
- **`Value` 接缝成了一个带数字的裁决，而不是欠账**（4568 B 的 CBOR 在 realm 接缝到达时是 6168 B 的 base64-in-JSON）。ADR-0009 把平面自己的每一跳换成了 `Payload`，并刻意保留了四处面向 guest 的边界 —— python dict 或 steel 值本来就是 JSON 形状，拼写就停在 guest 开始的地方。数字仍然成立：它是那几跳之所以改变的理由，而不再是每一跳都在付出的代价。
- **常驻摊位把状态变成一个设计问题。** 每轮一进程时可以把任何东西留在内存里，因为它会死；常驻则不能。所以想服务多用户的摊位必须说明：哪些状态按轮、哪些按用户、哪些共享 —— 这是摊位层面的决定，本记录无法替它做。

## 勘误（2026-12-01）

有两件事在本记录写下之后发生了移动，其中一件把「后果」小节设下的前置条件清掉了：

- **guest 的停止信号现在是「一帧」。** 本记录要求这项改动「必须在常驻载体出现之前完成，而不是之后」：`Frame::Interrupt` / `Frame::Interrupted` 已于 2026-11-09 落地（`exec_carrier::an_interrupt_releases_the_wait_and_reaches_the_guest`）。下文不再有任何东西依赖被关闭的描述符。
- **进程内的常驻已经存在。** `carrier::executor::Executor` / `SharedExecutor` 让一个已加载的摊位跨调用存活，并复用同一实例服务多个调用（各自的 bridge）。于是「模型里没有常驻摊位的位置」现在只对**传输**成立：摊位仍然只能被「本宿主 spawn 出来的子进程」触达。本记录要的那道缝因此比开头的措辞更窄 —— 是传输，不是常驻。
- **载荷接缝当时未动。** §5 与它那个数字当时都成立；ADR-0009 在 2026-12-08 关掉了它（见下方勘误）。

剩余工作按本记录自身的裁决线切开，切法不是随意的：**C1 —— 传输接缝**（管道作为其中一个实现，于是套接字可以是第二个）、**C2 —— 套接字载体 + 租约生命周期**（共享之所以安全的前提；它是 C1 的一个实现）、**C3 —— 载荷类型**（改动面最宽：`HostFn`、`Realm::emit`、`Handler`、`aura_booth::Handler`；与 C1/C2 无关，且刻意放在最后）。

## 勘误（2026-12-05）——传输是一根轴，不是一个键

C1 的实质部分落地了：载体是（分帧，传输）两件东西，传输不再折进语言匹配里。

- `Carrier` 说分帧（`induction`、`exec`、`score`、`python`、`steel`）；`Transport` 说帧走哪里（`Spawn`——本宿主启动的子进程；`Socket`——别人 accept、本宿主接入的摊位）。`resolve(key)` 说一个挂载的语言串指的是哪一对，`open(carrier, transport, …)` 是唯一的派发：臂集合与从前相同，只是 `induction-socket` 不再独占一条臂。加一种传输现在是加一条臂，而不是加第二条派发路径。
- 载体用不了的传输是声明错误，句子点名载体：`exec` 是一次调用、没有通道，套接字上没有任何帧可载；内嵌载体的帧从不离开本进程，套接字在这里没有意义。`open` 与 `spawn_executor` 分开，正是为了让这些句子能被测试触达，而不是挂在一个人写不出来的键上（`carrier::executor::transport_tests`）。
- C1 仍然不解决、也不声称解决的是部署词汇：挂载依旧在**语言字段**里写 `induction-socket`，因为那个字符串属于挂载的声明（prism、aura）——本 crate 这一份工作只是让传输不再成为第二条派发路径。

## 勘误（2026-12-04）—— 租约有了

C2 的后一半落地了，而且没有动协议：租约是本侧给的承诺，续租因此不需要任何一帧。

- **连接会自己释放。** `Endpoint::Connect { path, lease }` 把生命周期带进接缝，一个回收线程在 `lease` 到期且没有调用在飞时关掉套接字（`carrier::exec::Shared::expire`）。摊位那一端的承诺就是它本来就会看见的 EOF，线上没有新东西。
- **下一次调用重新拨号。** 只有过期没有重拨，等于一个只能用一次的载体，所以撞上过期租约的调用会重新连接（`redial_if_expired`），并把已装配的 bridge 一起带过去。只有**过期**才重拨：因协议故障死掉的通道保持死亡 —— 重试一个坏掉的 guest 只是把故障变成慢调用。
- **续租就是工作本身。** `exchange` 进出在飞计数，等答案的循环每个 tick 续租，读线程每收到一帧续租 —— 所以长调用与长拉流不会被误判为沉默，而只是两轮之间安静的摊位会准时被释放。
- **旋钮。** `induction-socket` 语言键读 `EFFECTOR_LEASE_MS`（默认 60000；`0` 表示一直持有到载体被丢弃）。想要别的生命周期的调用方直接把它传给 `Endpoint::Connect`。

同一机制的摊位那一端也进来了，而且是一个小例子而不是一个服务：`crates/runtime/examples/resident_booth.rs` 在套接字上 accept，并给**每条连接它自己的 guest**（`induction_guest::Guest::serve_stream`）—— 一连接一 guest 正是载体那次释放有意义的原因，因为状态跟着连接走。见证是 `socket_carrier::a_resident_booth_serves_a_second_connection_with_fresh_state`：`bump` 答 1，租约释放空闲连接，新连接上 `bump` 又答 1。进程级的计数器会答 2，看起来很健康，同时把一个客户端的状态漏进下一个。

**调用进行中**对端变哑是调用方的问题，不是租约的问题，答案是一个截止时间：`Endpoint::Connect` 还带 `deadline`（语言键后面是 `EFFECTOR_CALL_DEADLINE_MS`；不设就一直等到调用方不再等）。两者量的是不同的东西，也刻意不是同一个数字 —— 租约是**两次调用之间**的归属，且在飞行中成立，正因为一轮可以思考几分钟、调用中的沉默不是故障；截止时间是某个调用方说过它会等多久。截止时间触发时关掉套接字、把连接标成过期，下一次调用重新拨号，因为一个活得比它的调用方更久的答案会落在已经错位的配对上面（`socket_carrier::a_call_that_outstays_its_deadline_is_refused_and_the_next_one_dials_again`）。

## 勘误（2026-12-08）—— C3 关闭，以及本记录还剩什么

载荷类型作为 [ADR-0009](0009-the-payload-is-cbor.zh-CN.md) 落地（Accepted 2026-12-07）：`effector_protocol::Payload` 建立在 `ciborium::Value` 之上，透明，提供 `from_json`/`to_json`/`encode`/`decode`，对字节串、非文本键与 tag 有具名拒绝。平面自己拥有的跳都携带它 —— aura 的 `Realm::emit` 与 `mq::append` 收 `Payload`，`ToolCall.args` 也是 —— 所以 §5 的接缝在它存在的地方已经闭合，剩下四处 `serde_json::Value` 边界是裁决而非欠账。

见证：`payload::tests::a_relayed_payload_keeps_its_bytes`（编码 → 解码 → 编码逐字节相同）与 aura 的 `mq_okm::a_byte_payload_is_stored_as_bytes`（存储行的 `blob` 是字节变体，只有展示门才拼写它）。

本记录剩下的只有一处词汇问题，且是刻意推迟的：部署仍把传输写在语言字段里（`induction-socket`），因为目前没有任何 mount 声明套接字传输 —— 把它拆出去的尝试记在上面 C1 的勘误里。

## 勘误（2026-12-23）—— 控制链路的帧是 acc

控制面与 effector 节点之间的 WebSocket 不再只走 JSON 文本帧：[ADR-0010](0010-the-control-link-frames-are-acc.zh-CN.md) 让帧成为 acc 文档、走二进制 WebSocket 消息，在握手上按连接定下（JSON 文本仍是回落，两侧 reader 都接受两种形态）。上面「现在的形状」图保留 JSON 文本作为本记录写作时的状态；「提议的形状」图里的「每连接一个编码」对这条链路也已经是字面事实。

## 相关记录

effector ADR-0002（摊位是一个 body）、ADR-0003（环境模型）、gravity ADR-0013（编码是传输轴 —— 按腿协商）、gravity ADR-0007（模型配置）、induction 的帧协议。
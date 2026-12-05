# 0007 — `score` 加入执行器键：一张架在 bridge 上的表

> **语言：** [English](0007-a-carrier-gets-a-table.md)（主） · [中文](0007-a-carrier-gets-a-table.zh-CN.md)

**状态：** 已采纳（2026-12-02）。依赖 score 的 `docs/adr/0001-a-name-is-a-method.md` 与 `docs/adr/0016-*.md`（两者都已落地）。为 aura ADR-0055、gravity ADR-0019 所消费。
**日期：** 2026-12-02

## 背景

`spawn_executor(language, source, host, encoding)`（`crates/runtime/src/carrier/executor.rs`）是一个语言名变成载体的唯一位置。它的键原有 `steel`、`python`、`induction`、`induction-socket`、`exec`。内嵌的那几个在进程内跑代码行，宿主函数以 `HostBridge { functions: BTreeMap<String, HostFn>, storage, emit_bytes }` 交进来。

`HostFn` 是同步的 `Fn(Value) -> Result<Value>`，这不是巧合：载体在阻塞线程上跑程序，所以宿主函数可以阻塞在 realm 的调用模型上（aura 的 `ctx.invoke` 正是如此）。

score 那一侧的接缝是一叠方法表：程序写它不实现的步骤，表按顺序被问，第一个声称拥有该名字的层作答（`MethodTable::invoke`）。语言不持有名字清单 —— 而且自 score ADR-0001 起，也不再问"存不存在"。

## 裁决

**裁决 —— 载体是一张架在 bridge 上的方法表。`score` 只是多一个执行器键；`HostBridge` 的每个函数成为一次回答，effector 不解释任何名字，也不保留自己的清单。**

### 1. 键

```rust
"score" => Box::new(super::score::ScoreExecutor::new(host)?),
```

`score-core` 是 git 依赖，由 `Cargo.lock` 钉住 —— 对已发布的库的通用规则：不用 path 依赖，因为 CI 得为此长出一步 clone，而 path 边钉不住 rev。

### 2. 表

```rust
let mut methods = score_core::Methods::std();
if let Some(bridge) = host {
    methods = methods.layer(Bridge { functions: bridge.functions.clone() });
}
```

bridge 是 `std` 之上的一层。这个顺序就是全部的组装规则：程序里的 `len` 是语言的，其余交给宿主 —— 想覆盖 `len` 的调用方自己叠别的栈，那是 aura 的事（ADR-0055），不是节点的事。

### 3. `load` 与 `call`

`Executor::load(source)` 只解析与校验**一次**：`score_lang::parse(source)`（自 2026-12-04 前端是独立 crate），然后 `validate_with(&mut graph, &self.methods)`。校验按"将要回答它的那一层"声明的接口给每个节点定形状 —— 声明的会被检查，没声明的什么都不声称。存在性任何地方都不问：程序是部署产物，表属于 realm，所以发火才是检验。score 的 `needs(g)` 在这里**不**被消费：程序要什么是部署方的事（aura ADR-0055）。

`Executor::call(handler, args)` 跑图：

- `args` 是 JSON 对象，经 `exec::input_seed` 灌进程序声明的 `input`；程序没声明的名字被拒。没有 `input` 却给了非空 `args` 也是拒绝，不是静默丢弃。
- `handler` 是答案节点名；代码行没写 `entry` 时默认 `"out"`。run 没产出过的答案按名拒绝 —— "the graph's answer `execute` never fired" —— 绝不以 `null` 作答。
- run 是 `exec::run_from_methods(&graph, false, &seed, 0, &self.methods)`：一次调用一个值，调用之间除了解析好的图不留状态。

### 4. 翻译，以及它的全部范围

```rust
impl score_core::MethodTable for Bridge {
    fn signatures(&self) -> Vec<Interface> {
        // 每个已注册函数一个接口 —— 名字是知道的，形状不是（ctx 函数收一个
        // 对象，对对象本身什么也没说）。`*` 放在这一层的末尾：没人注册的名字
        // 因此由 bridge 的话回答，而不是 score 的。
        names.map(|n| Interface::new(n, vec![], Ty::Any)).chain([Interface::new("*", vec![], Ty::Any)])
    }

    fn invoke(&self, name: &str, ports: &BTreeMap<&str, Value>) -> Result<Value, String> {
        let f = self.functions.get(name)
            .ok_or_else(|| format!("nothing is bound under `{name}`"))?;
        // 一个参数，正如每个 ctx 函数所收：节点的端口作为对象。
        let arg = ports.iter().map(|(k, v)| (k, to_json(v))).collect::<Object>();
        f(arg).map_err(|e| format!("`{name}`: {e}")).and_then(|v| from_json(v))
    }
}
```

这就是整个载体。它不知道哪些名字是"工具"、哪些是"上下文"，也不知道它们任何一个是什么意思；它查字符串，bridge 里没有的名字就报出那个名字。写 `ok = invoke(type: "booth", key: "counter", handler: "bump")` 的程序交出的正是 `{"type": "booth", "key": "counter", "handler": "bump"}` —— aura 的 `ctx.invoke` 本来就要的那个对象。值以 score 自己的值面（标量、列表、记录、变体）穿过，在这条边上由 `to_json`/`from_json` 压平，与 steel 那侧 `json_to_steel`/`steel_to_json` 做的是同一件事。

`Send` 只断言一次，与 steel 载体同样的理由：score 的表是一叠 `dyn MethodTable`，所以类型层面不带 Send，尽管这个载体注册的每一层（`Arc` 宿主函数上的 bridge，以及 `std`）都是 `Send`。这是载体的契约，不是运行期风险。

### 5. 异步：今天阻塞，日后续跑

`HostFn` 是同步的，所以异步作答的宿主会占住载体线程池的一根线。今天这是对的：`ctx.invoke` 本来就这么做，短调用很便宜。

score 的挂起点已经落地（ADR-0016，2026-12-04）：表可以答 `Answer::Pending`，run 记下带引擎铸的 token 的 `Park`，`Instance::answer(token, value)` 继续它。这个载体不在两次调用之间留任何东西（run 是一个值），所以挂起的 run 不就地续跑：它以日志的形式出门（`From(snapshot)`），带着答案回来（见「会等的步以日志的形式出门」）。原先那种按 token 拒绝的写法已经没有了：不拒绝，也不丢。

## 后果

- **多一个内嵌载体，没有新协议。** 不走任何帧或线路改动：score 程序和别的语言一样以代码行传过来。
- **节点对含义保持无知。** effector 的工作是 `(language, source, bridge)`。`recall` 是记忆读取、是工具、还是 booth 调用，由 bridge 被造出来的地方决定，也就是 aura。
- **缺名字在发火时发现，不在装载时。** 这是有意的取舍：程序只装载一次，可能永远不走带着那个名字的那条路；想早发现的部署方手里有程序的 `needs` 清单和 realm 的地址，而节点没有。
- **流就是 run 交出去的值，没有别的。** 图在一次发火过程里跑完，所以 `iterate` 在 `Start` 时手上已有全部条目：每个 `yield` 一条（score ADR-0016 的三通），按离开的顺序，最后以答案作终值。一个什么都没 yield 的图在 `Start` 里一次作答，`Next` 拒绝 —— 与所有非生成器载体同一个形状（ADR-0036 §2）。没有任何东西被挂起，所以 `Dispose` 只是把它忘掉。

## 被否的替代

- **用 `score` 臂去起一个 `score-cli` 子进程。** 否：CLI 没有 bridge，每个绑定步都会按构造被拒，而这件事的意义正在于它们被回答。何况为一个 Rust 库语言，每个 booth 都要付一个进程。
- **教 score 认识 bridge 的词汇**（把 `ctx.invoke`、`ctx.emit` 做成语言词）。否于 score ADR-0001：语言会学会一个宿主的名字。
- **按调用传 bridge，而不是起摊位时传。** 否：bridge 是节点的上下文，不是调用的参数；按调用传会让同一个程序在两次调用里是两个意思，而 journal 说不出是哪一次。

## 已落地

- `crates/runtime/src/carrier/score.rs` —— 载体与 bridge 层。
- `spawn_executor` 里的 `"score"` 臂，以及 `score-core` 的 git 依赖。
- `crates/runtime/tests/score_carrier.rs`，八个用例：语言没有的步骤由 bridge 回答；端口作为一个对象穿过接缝（`ctx.invoke` 的形状）；bridge 没有的名字在发火时被拒并点出节点；run 从未产出的答案按名拒绝；没有 bridge 时程序在 `std` 上照跑；`yield` 以流条目离开 run 而答案结束它；什么都没 yield 的图在 `Start` 里一次作答；放弃一条活着的流成功并把它忘掉。
- 2026-12-04：接缝的 `MethodTable::invoke` 改返回 `Answer`，所以 bridge 把宿主值包成 `Answer::Value` —— 一次调用一个值。
- 2026-12-04：唯一的例外是挂起。宿主函数答 `{"$park": …}` 时，载体把整次 run 作为日志交出去、带着答案收回来；测试驱动了这一整个来回。

## 会等的步以日志的形式出门

`MethodTable::invoke` 可以答 `Answer::Pending`，bridge 只有一种形状表示它：宿主函数返回
`{"$park": {"key": "…"}}` 就是一次等待（key 是宿主自己的名字），不是值。其余的一切仍然是
「一次调用，一个值」。

载体不在两次调用之间留任何东西，所以一个挂起的 run 没法就地作答。它出门——以日志的形式，
而这正是 score 对「不在起点的 run」的便携形态（`From(snapshot)`，与 `score compact` 写的是
同一条记录）：

```
{"parked": {"tokens": [1], "journal": "<base64>"}}
{"resume": {"journal": "<base64>", "answers": {"1": 42}}}
```

第二次调用把那份日志重放、把答案作为记录追加（答案就是那次发火，score ADR-0016 §2），再从
那里往下跑——再叫一次宿主只会再挂一次。日志的头必须指名这张图，所以别的程序的状态被按名拒绝。
run 的任何东西都不留在进程里：拿着日志的人可以一直留着它，留到那个人答为止——场地要的正是
这一点（aura ADR-0051 的临时 realm 随 job 生灭，活过它的是这份日志）。

## 测试

```
cargo test -p effector-runtime --test score_carrier
cargo test
```

## 相关记录

- score `docs/adr/0001-a-name-is-a-method.md` —— 这个载体喂的接缝。
- aura `docs/adr/0055-the-table-is-the-hosts.md` —— 谁填 bridge、这些名字指向什么。
- gravity `docs/adr/0019-gravity-submits-a-job.md` —— 谁写这些程序。
- ADR-0004（载体和它们各自所在的盒子）：`score` 是进程内的盒子，与 `steel` 同类。
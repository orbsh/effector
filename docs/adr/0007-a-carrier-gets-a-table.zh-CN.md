# 0007 — `score` 加入执行器键：桥，按名字查

> **语言：** [English](0007-a-carrier-gets-a-table.md)（主）· [中文](0007-a-carrier-gets-a-table.zh-CN.md)

**状态**：提案（2026-12-02）。依赖 score 的 `docs/adr/0001-a-name-is-a-method.md`（已落地，挂起点除外）。被 aura ADR-0055 与 gravity ADR-0019 消费。
**日期**：2026-12-02

## 背景

`spawn_executor(language, source, host, encoding)`（`crates/runtime/src/carrier/executor.rs:647`）是语言名变成载体的唯一一处。今天的键是 `steel`、`python`、`induction`、`induction-socket`、`exec`。其中两个内嵌：执行器是一个库，代码行文本在 spawn 时编译，宿主函数以 `HostBridge { functions: BTreeMap<String, HostFn>, storage, emit_bytes }` 进来。

`HostFn` 是同步的——`Fn(Value) -> Result<Value>`——不是偶然：载体在自己的阻塞线程上跑程序，所以宿主函数可以阻塞在 realm 的调用模型上（aura 的 `ctx.invoke` 就是这么做的）。steel 已经把桥变成可调用的名字：`register_host`（`carrier/steel.rs:122`）把每个 `(name, f)` 注册成内建 `ctx.<name>`。

score 现在从另一边有了同样的接缝：`exec::Host::call(op, ports) -> Result<Value, String>`，以及 `run_with_host(g, trace, inputs, &dyn Host)`。一段 score 程序写它没有实现的步骤，谁跑它谁回答。score 不持有名字表，也没有接口这个概念：它送出名字与端口，回什么信什么。

## 裁决

**裁决 —— 载体就是那座桥，按名字查。`score` 是又一个执行器键；`HostBridge` 里的每个函数变成一条答案，effector 不解释任何名字，也不持有自己的清单。**

### 1. 键

```rust
"score" => Box::new(super::score::ScoreExecutor::new(host)?),
```

`score-core` 是 git 依赖，由 `Cargo.lock` 钉住——已发布库的家规：不用 path 依赖，因为 CI 得为此长出一步 clone，而 path 边钉不住 rev。

### 2. `load` 与 `call`

`Executor::load(source)` 解析并校验**一次**：`parse_with(source, Unbound::Allow)`，再 `validate_with(&g, &|_| true)`。载体不是决定"哪些名字存在"的那一层——程序是部署产物，表属于 realm——所以它对所有名字作保，让发火成为检验。score 的 `needs(g)` 在这里可用，并且**不被消费**：一个程序要什么，是部署方的事（aura ADR-0055），不是节点的事。

`Executor::call(handler, args)` 跑图：

- `args` 是 JSON 对象，喂给程序声明的 `input`（`{"x": …}` → `x`）。没有 `input` 却收到非空 `args` 是错误，按事实拒掉，不静默丢弃。
- `handler` 指名"哪个节点的值就是答案"（mount 已经写着 `entry: "execute"`；score 程序用节点名，代码行留空时载体的默认是 `"out"`）。答案是 `run.values[(handler, out_port)]`；从未发火的节点按名拒绝——"the graph's answer `execute` never fired"——绝不回 `null`。
- 运行是 `run_from_host(&g, trace = false, &seed, 0, Some(&bridge))`。

### 3. 翻译，以及它的全部范围

```rust
impl score_core::exec::Host for Bridge {
    fn call(&self, op: &str, ports: &BTreeMap<&str, Value>) -> Result<Value, String> {
        let f = self.functions.get(op).ok_or_else(|| format!("nothing is bound under `{op}`"))?;
        // 一个参数，和每个 ctx 函数的形状一样：程序写了 `args` 端口就用它，
        // 否则给一个空对象。
        let arg = ports.get("args").map(to_json).unwrap_or(serde_json::json!({}));
        f(arg).map_err(|e| e.to_string()).map(|v| from_json(v))
    }
}
```

这就是整个载体。它不知道哪些名字是"工具"、哪些是"上下文"，也不知道任何一个名字是什么意思；它只是把字符串查出来，而桥里没有注册的名字是一条点名该名字的错误。值按 score 自己的值面过界（标量、list、record、variant），在这一层由 `to_json`/`from_json` 压平——与 steel 的 `json_to_steel`/`steel_to_json` 在它那边做的是同一件事。

### 4. 异步：载体今天阻塞，以后挂起

`HostFn` 是同步的，所以一个异步作答的宿主会占住载体池里的一个线程（`spawn_blocking`）。今天这是对的：`ctx.invoke` 本来就这样，而短调用很便宜。

score 的下一步是 `Answer::{Value, Pending}`——run 带一个 token 停下，`resume_value(run, token, value)` 继续。落地时这个载体把 `Pending` 映射到执行器接缝已有的信封模式（一个"还没好"的应答），realm 稍后作答。载体只多一个 match 臂，桥一个字都不用改。

## 后果

- **多一个内嵌载体，没有新协议。** 帧与线都不变：score 程序作为一种语言的代码行旅行。
- **节点对语义保持无知。** effector 的工作是 `(language, source, bridge)`。`recall` 是读记忆、是工具、还是 booth 调用，由建桥的那一层决定，也就是 aura。
- **缺名字在发火时发现，不在装载时。** 这是有意的交换：程序只装载一次，可能永远不走带那个名字的路径；想早抓的部署方手里有程序的 `needs` 清单与 realm 的地址，而节点手里没有。
- **没有流。** `call` 返回一个值；score 程序没有生成器，应答是只含 `data` 的信封。

## 考虑过并否掉的

- **让 `score` 这支 spawn `score-cli` 子进程。** 否：CLI 没有桥，每个绑定步都会被构造性地拒绝，而这套东西的意义就是它们被回答；而且对一个本身就是 Rust 库的解释器，每个 booth 付一个进程不值得。
- **教 score 桥的词汇**（`ctx.invoke`、`ctx.emit` 当成语言的字）。在 score ADR-0001 否掉了：语言就学会了某一个宿主的名字。
- **每次调用传桥，而不是 spawn 时传。** 否：桥是节点的上下文，不是调用的参数；按调用传桥会让同一段程序在两次调用上意味不同，而 journal 说不出是哪一次。

## 已落地 / 未做

- **已落地**：score 的接缝（`Host`、`needs`、`Interface`、`Value::from_json`）、上面那个键的清单、`HostBridge` 的形状。
- **待做**：`crates/runtime/src/carrier/score.rs`（约 200 行）、`"score"` 这支、`score-core` 的 git 依赖、`crates/runtime/tests/score_carrier.rs` 三个用例：绑定步由桥回答；缺名字在发火时按名拒绝；答案节点从未发火时按名拒绝。

## 测试

```
cargo test -p effector-runtime --test score_carrier
cargo test -p effector-protocol
```

## 相关记录

- score `docs/adr/0001-a-name-is-a-method.md` —— 这个载体去喂的接缝。
- aura `docs/adr/0055-the-table-is-the-hosts.md` —— 谁填那座桥、那些名字指向什么。
- gravity `docs/adr/0019-schematic-becomes-score.md` —— 谁写这些程序。
- ADR-0004（载体与各自所在的盒子）：`score` 与 `steel` 同属进程内盒子。

## 勘误（2026-12-02）—— 接缝是一叠方法表

score 的出口不是一张宿主函数表，而是 `Methods::invoke(name, ports)`：run 把名字交给一叠 `MethodTable` 层，第一个声称拥有该名字的层作答——`std` 只是最底一层，而索引为 `*` 的那一层回答前面都没答的。上面所有裁决的实质不变：载体仍然查一个名字、相信那个答案。两条后果值得写下来。

- 载体拿到的是**整叠**，不是一张表。它是怎么叠起来的——哪个环境装了哪些层、黑名单去掉了什么——是宿主的事；节点既不组装也不检查。
- 任何地方都不再有"存在与否"这个问题。score 的解析接受任何名字，校验一个都不查，没有层声称的名字在发火时以表的话失败（"no method `x` in this table"），由 run 的驱动层补上节点与行号。

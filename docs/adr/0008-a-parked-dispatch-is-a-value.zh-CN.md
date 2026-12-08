# 0008 — 被派发的 job 停下了就以"停下"回来（否决：job 的 realm 没有门）

> **Languages:** [English](0008-a-parked-dispatch-is-a-value.md) (primary) · [中文](0008-a-parked-dispatch-is-a-value.zh-CN.md)

**Status:** Rejected (2026-12-07，与接受同一天)。它立足的前提是假的：节点根本不能 dispatch。留着这份记录是为了说清"给节点一个等待"这条最顺手的路为什么关着，让下一次尝试从原因出发，而不是把它重走一遍。
**Date:** 2026-12-07

## 曾决定什么，什么杀掉了它

决定是让 `dispatch` 可以答 `$park`，于是节点上"把活儿交给另一次 run"的程序可以挂起、并拿那次 run 的答案续跑。读起来很顺，但它是错的，原因在于节点到底是什么：

- **`ctx.dispatch` 在节点上被拒。** `Door::run` 为 job 铸一个**临时** realm（`crates/realm/src/dispatch.rs`，`create_ephemeral`），而直接在 realm set 上创建的 realm 没有门——只有引擎按**名字**打开的那些才有（`install_door`，`crates/engine/src/lib.rs:200-215`）。两个面都用原话说了：脚本面（`crates/realm/src/ctx.rs:253`）与线上臂（`crates/engine/src/host_wire.rs:144`）答的都是"this realm was minted for a job and cannot dispatch"。
- **那个拒绝就是嵌套的界。** 节点的工作在深度一上跑；允许它 dispatch 就等于允许 job 无上限地再生 job，而这条界正是为了挡住这个。
- 所以本决策要给 `crates/runtime/src/remote.rs`（所有线上算子共用的那个闭包）加的那条臂永远不会被走到：要走到它，节点得先有一个 `dispatch` 算子。

## 关于"挂起"今天真实的情况

- 宿主函数答 `{"$park": …}` 时，score 载体确实会挂起（`crates/runtime/src/carrier/score.rs:63-72`），挂起的 run 以 `{"parked": {tokens, journal}}` 出门、以 `{"resume": {journal, answers}}` 回来（`tests/score_carrier.rs:222`）。
- 节点上没有任何算子产出这个形状，也不可能有：节点的表就是线上那张（`iterate.*`、`store`、`emit`、`call`、`dispatch`、`resource`），每一个要么答要么错，而 `dispatch` 按上面那条直接拒绝。
- 于是"等待"属于 **booth**：gravity 的折叠宿主在一个 `request` 上停下这次 run，turn 挂起，页面作答，run 继续。这条路已经端到端见证过（`scripts/smoke-venue.sh` 的第三轮），不需要节点做任何事。

## Consequences

- **节点不等待。** "一个 job 一问一答"保持不变，等待落在上一层，也就是真正能问到人的那一层。
- **ADR-0019 的"真节点上跑两趟"划掉，而不是推迟。** 它描述的是节点 run 内部的挂起，而这种挂起不存在，没有东西可见证。那个 ADR 还欠的是它能见证的那半——booth 那一半，现在已经有见证。
- **如果哪天节点真的需要等待**，它缺的那扇门才是要先定的事——给 job 的 realm 装门是对嵌套界的改动，它该有自己的一份 ADR，而不是藏在某个宿主算子的返回形状里。
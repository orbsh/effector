# 0008 — 被派发的 job 停下了，就以"停下"回来，而不是以错误回来

> **Languages:** [English](0008-a-parked-dispatch-is-a-value.md) (primary) · [中文](0008-a-parked-dispatch-is-a-value.zh-CN.md)

**Status:** Accepted (2026-12-07)。依赖 score ADR-0016（一次等待的 run 以 journal 出门）与 effector ADR-0007（载体的 `$park`），也正是 gravity ADR-0019 里"真节点上跑两趟"这句话一直在等的东西。
**Date:** 2026-12-07

## Context

一个 `language = score` 的代码行，经 score 载体跑在节点上；节点注册的那张宿主表就是线上算子：`iterate.start/next/dispose`、`store`、`emit`、`call`、`dispatch`、`resource`。载体本来就会挂起：宿主函数答不出来时说 `{"$park": {"key": …}}`，桥把它变成 `Answer::Pending`，这次 run 以 `{"parked": {"tokens": […], "journal": …}}` 离开调用，再用 `{"resume": {"journal": …, "answers": …}}` 回来（`carrier/score.rs`、`tests/score_carrier.rs`）。

节点上没有任何东西产出这个形状。`dispatch` 只答 `JobOutcome` 或一句错误，其余算子都是一问一答。于是一个"把活儿交给某个 realm、而 realm 里那次 run 停在一个人身上"的程序，今天只有一条路：节点报失败，一个真实存在的状态（一次挂起的 run 和它的 journal）在接缝处被丢掉。

诱人的省事做法——让整个 job 失败——错在一处很具体的地方：调用方分不清"这件事从未发生"和"这件事发生了、正在等"，而后者才是 skill 需要的那一种，因为人的答复续的是**同一个** run，不是新开一个。

## Decision

**`dispatch` 可以答 `$park`，而且这个"停下"要指名是谁在等。**

这个状态本来就能完整穿过门，这也正是本决策小的原因：booth 把挂起的 run 当**值**交回来——`ctx.dispatch` 跑完 job 把 outcome 当 JSON 返回，门（aura 的 `HostOp::Dispatch` 臂）根本不知道"挂起"是什么。于是停下的状态就落在被派发的那一格 op 里，和别的答案并排：

```json
{ "result": "done", "value": { "parked": { "tokens": [7], "journal": "<base64>", "origin": "<the run's id>" } } }
```

- **`token`/`journal` 是内层 run 的**——score 自己的可携带形态，在程序停下的地方铸造，不是节点记住的事实。节点在两次调用之间不保留任何东西，这一点不变：journal 就是全部状态。
- 节点的 `dispatch` 宿主函数回 `{"$park": {"key": "<origin>/<token>"}}`，于是**外层**程序在自己那一步挂起，拿到的是引擎的 token，外层的 journal 带着这次等待。一次 run 停在另一次 run 里面，两份 journal 各是各的。
- **续跑由内向外。** 调用方先答内层那个 run（`dispatch` 的目标，用它自己的 journal 续），它给出的值就是外层那一步的值；到这里外层才续。所以外层续跑不需要知道内层的 journal——它需要的是内层 run 的值，而调用方在续任何东西之前已经拿到了。

其余部分保持原规则：`store`、`emit`、`call`、`resource` 要么答、要么错。`dispatch` 是唯一可以等的算子，因为它是唯一一个答案属于另一次 run 的算子。

## Consequences

- **一相的结果是按 op 论的，其中一格可能是一个等待。** 一相是**一个** job、N 个 op（`gravity crates/booth/src/job.rs`），而折叠早已解出每个激活的输入——所以收到"op *i* 是 parked、其余是 done"的调用方，要在跨 job 的这段时间里持有其余那些值，而 op *i* 还在等。这是本决策的代价，由调用方承担，不由节点承担：节点该答的都答了。
- **链条是可见的。** 外层的挂起 run 在内层 run 被答之前不能续，而挂起值说清了那个 run 是谁（`origin`/`token`）——所以调用方永远不必猜一次答复属于哪一个等待。
- **一次 dispatch 只有一个等待。** 派发的 job 和别的一样是 N 个 op，所以可能不止一格停下——而一个 `$park` 只指名一个 key。停下不止一步的 job 按**错误**答（`one dispatch carries one wait, and this job parked on N steps`），不是部分挂起：说不清一次答复属于哪个等待的调用方，只能自己发明这套对应关系，而目前没有任何调用方需要它。有需要了再放开。
- **内层失败仍然是失败值**，不是等待：`dispatch` 照旧答 `{"ok": false, "reason": …}` 这样的错误，由折叠的边决定怎么办。只有"工作被挂起"才算 park。
- **本决策不做的事：** 不让节点常驻，也不让 `call` 或 `store` 变成可以等。需要人的程序，人还是从 booth 自己的 `request` 进来；这条只做一件事——节点不再把它接到的等待毁掉。

## Open

- 见证：一个跑在真节点上的 score 程序，经 `dispatch` 停下并被驱动两趟。节点那条臂已经落地（`crates/runtime/src/remote.rs` 的 `parked_key`），还缺的是由内向外的续跑方（gravity）和驱动它的 smoke 腿。
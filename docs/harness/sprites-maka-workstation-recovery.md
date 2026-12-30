# 从 Fly Sprites 和 Apache Maka 看 Alan 如何恢复工作

用一个跨天任务检验 Alan。昨晚 Agent 修好代码、跑过测试、请求创建 PR。今天工作站回到了昨天的快照，手机还显示昨晚的对话，PR 请求没有回包。用户点「继续」时，Alan 能确认什么？

**先分开核实磁盘、执行历史和外部结果。** 快照能恢复文件，历史能说明当时做过什么，PR 是否建成要向原服务核对。三者可能处于不同时间点。Alan 已有相应的独立机制，最有价值的工作是让用户看得出这些差异，尤其在操作只完成了一半时。

本次核对基于 [Alan `6d99ed73d`](https://github.com/thinksmart-systems/alan/tree/6d99ed73dc5f027c31ab8a5b8faa2426b103c4c6)。仅磁盘实验在本机执行。其他结论来自文档、生产路径和测试源码。产品约定见 [历史恢复](../../openspec/specs/agent-runtime-ui-file-surfaces/spec.md#L84-L105)与 [Agent 恢复和重投](../../openspec/specs/agent-namespace-runtime/spec.md#L776-L824)。

## 两个项目各自解决什么问题

[原文《为什么 Agent 需要持久化运行环境》](https://gaocegege.com/Blog/genai/fly-sprites)把关注点从一次命令移到跨天使用的电脑。文件、依赖和服务配置值得保留，计算可以按需唤醒。Fly 的[生命周期](https://docs.fly.io/sprites/concepts/lifecycle)有三个容易混淆的状态。`suspended` 能续跑进程，`warm` 会结束进程并在唤醒时重启服务，`cold` 只保留文件系统。另一个操作是[从快照恢复或派生](https://docs.fly.io/sprites/concepts/checkpoints)，它保留文件与托管服务定义，进程重新启动。

[Apache Maka](https://incubator.apache.org/projects/maka.html) 是孵化中的本地优先 Agent 工作台。[早期提案](https://cwiki.apache.org/confluence/spaces/INCUBATOR/pages/446070971/Maka%2BProposal)描述 Node 和 Electron。下文按[主干 `f51cc04` 的架构](https://github.com/apache/maka/blob/f51cc04cd10defad3ab92ce19d41b3fe95ad3041/ARCHITECTURE.md#L21-L56)分析 Rust Host、SQLite 事件记录及 TSX/NSH 工作台，不能据此断言 [ASF 发布包](https://downloads.apache.org/incubator/maka/)含有全部能力。它把一次逻辑运行与各次尝试区分开，从记录重建待处理工作。Alan 可以借鉴这套核实方法，继续用 [Process、AgentFS 和 rollout](../../CONTEXT.md) 管理生命周期、交互和持久证据。

## 先验证磁盘切换

Fly 在 [SBD 复盘](https://fly.io/blog/sprites-block-device/)中记录了写回间隙。元数据已引用尚未上传的块，快照也可能引用同一缺块。反复执行写入、快照、休眠、唤醒、恢复并逐字节比较让问题得以复现。Alan 用本地私有卷，故障机制不同，同样值得检查两步操作之间的状态。

[CLI](../../crates/alan/src/cli/workstation.rs#L242-L259) 调用 [WorkstationVmManager](../../crates/os-host/src/workstation_vm/mod.rs#L584-L617)。离线锁避免并发写入。[回滚与重置](../../crates/os-host/src/workstation_vm/disk.rs#L261-L301)共用[目录切换](../../crates/os-host/src/workstation_vm/disk.rs#L466-L486)，先把活动盘移至 `staging/old-*`，再把准备好的目录移至 `disk/`，最后清理旧盘。第二次改名返回错误时有回退逻辑，进程中途退出时该逻辑不会运行。[重新启动](../../crates/os-host/src/workstation_vm/mod.rs#L410-L425)会在拿锁后调用 [ensure_provisioned](../../crates/os-host/src/workstation_vm/disk.rs#L142-L177)。

### 本地复核方法与观察

在 macOS arm64 上，用临时 Rust 工程复制上述 `disk.rs`，使用仓库依赖版本与 `cargo run --offline --quiet`。每组用独立临时目录、独占锁和 64 MiB 稀疏盘。写入 `personal/marker = v1`，建立快照，改为 `v2`，再调用 `rollback_to_snapshot`。快照后端为 APFS clonefile。没有操作用户的 Workstation。

| 条件 | 观察结果 | 对恢复的意义 |
| --- | --- | --- |
| 正常回滚 | 活动标记由 `v2` 回到 `v1` | 对照成立 |
| 在第一次改名成功后、第二次改名前让临时子进程 `exit(86)`。新进程拿锁并调用 `ensure_provisioned` | 初始化成功，但活动个人目录有 0 个文件。快照仍有 1 个，`old-*` 有 `v2`，`restore-*` 有 `v1` | 中断后缺盘走进首次初始化分支。两份标记仍在，未证实永久丢失 |
| 第二次改名成功，在清理旧目录前注入错误返回。释放锁后再次打开 | 回滚返回错误，活动盘已是 `v1`，旧盘仍有 `v2` | 新盘已生效和旧盘清理失败可以同时成立 |

只在临时副本注入退出和错误，未启动 VM，未模拟整机掉电。现有[随机内容回滚和只读目录清理测试](../../crates/os-host/src/workstation_vm/disk_tests.rs#L318-L410)可以作为正常对照。最高优先级是区分首次创建和未完成的切换。后者如无法确定完整版本，建议保留两份目录，暂停启动并告诉用户原因。另一个独立问题是切换已完成时仍需报告清理状态。由于回滚和重置共用实现，检查两条入口都很有价值。

可分别对照 [Local VM 验证清单](../../openspec/changes/add-local-vm-workstation-and-browser/tasks.md)和[模拟后端测试](../../crates/os-host/src/workstation_vm/tests.rs#L28-L95)。真实单机验收仍在清单中，代码存在和产品已完成验证是两个判断。

## 再验证用户点「继续」得到什么

**从哪条历史继续？** 桌面 [`/resume`](../../apps/alan-gui/src/canvas/composer.rs#L202) 打开历史页。[继续按钮](../../apps/alan-gui/src/desktop/namespace.rs#L729-L750)传入选中的 rollout ID，[启动函数](../../apps/alan-gui/src/desktop/namespace.rs#L310-L330)校验后却忽略 `_resume`，用 `LaunchMode::Fresh` [打开实例](../../apps/alan-gui/src/state/lifecycle.rs#L204-L210)，[请求](../../apps/alan-gui/src/client/actions.rs#L95-L132)不带来源 ID。这是静态调用链发现。用同一项目、标题相近的两条历史检验，只有直接来源匹配所选记录才可确认恢复。暂时只能新建时，入口应说清楚。可借鉴 [iOS 的来源校验](../../apps/alan-ios/src/history.rs#L282-L336)，但其操作会切换共享 Root，[来源字段仅限当前 Root](../../crates/service-manager/src/agent_runtime/history_discovery.rs#L882-L901)，不能用它悄悄替代独立实例的继续操作。

**产物仍在吗？** [工作站 Host](../../crates/os-host/src/workstation_vm/mod.rs#L493-L513) 使用独立的 `alan-state/`，而[快照](../../crates/os-host/src/workstation_vm/disk.rs#L201-L256)克隆 `disk/`。回滚文件不会同步回退那里的执行记录。可用「A 时刻快照 → B 时刻测试通过 → 恢复 A」检查展示，保留 B 的历史回执，对当前文件重新执行[独立 Goal 检查](../../scripts/harness/delivery.md#L39-L64)或对应测试。界面可写成「已恢复快照 A · 上次检查针对 B · 当前文件待验证」。

**外部动作生效了吗？** Maka 分别跟踪[业务结果](https://github.com/apache/maka/blob/f51cc04cd10defad3ab92ce19d41b3fe95ad3041/platform/event-log/src/applications/operations.rs#L1514-L1537)和[资源清理](https://github.com/apache/maka/blob/f51cc04cd10defad3ab92ce19d41b3fe95ad3041/platform/event-log/src/applications/operations.rs#L1692-L1708)，[结果未知时查原操作](https://github.com/apache/maka/blob/f51cc04cd10defad3ab92ce19d41b3fe95ad3041/plugins/agent/engine/src/reconcile.rs#L351-L429)。它的[故障注入测试](https://github.com/apache/maka/blob/f51cc04cd10defad3ab92ce19d41b3fe95ad3041/products/maka/cli/tests/journal_recovery.rs#L442-L521)让本地会话修改先提交，扣住回包，终止 Host，重启后查询两次原回执，确认没有新增提交。该用例无法保证第三方 API 只执行一次。

Alan 已有 [MCP 持久化回执](../../crates/service-manager/src/mcpfs/invoke.rs#L367-L411)、[未知结果去重测试](../../crates/service-manager/src/mcpfs/invoke/tests.rs#L63-L100)和[真实 Host 中断与恢复验证脚本](../../scripts/harness/joint_recovery.mjs)（以及 `crates/alan/tests/golden_j3_compaction_recovery_e2e.rs`）。最有价值的组合是对同一任务加入磁盘回滚和客户端重连。用模拟服务创建 PR，检验恢复后仍只有一条记录，读不到结果时保留「待核对」，不因本地文件倒退就重发。

## 另外四个可对照的产品场景

| 场景 | 外部做法 | Alan 的最小验证 |
| --- | --- | --- |
| 手机还有哪些事等我 | Maka 的[可靠计数](https://github.com/apache/maka/blob/f51cc04cd10defad3ab92ce19d41b3fe95ad3041/products/maka/mobile-core/app/state/inbox.ts#L94-L105)在同步异常时不给确定总数，[系统角标](https://github.com/apache/maka/blob/f51cc04cd10defad3ab92ce19d41b3fe95ad3041/products/maka/mobile-core/app/state/notifications.ts#L420-L429)跳过本次更新 | [桌面](../../apps/alan-gui/src/desktop/agents_monitor.rs#L363-L398)与 [iOS](../../apps/alan-ios/src/views.rs#L169-L199)对零请求的暂停项分组不同。分别试「仅暂停」「同一 Agent 有两项决定」「一台离线」，显示可操作的请求数和未同步范围 |
| 没变化时能安静吗 | Maka 的[调度判断](https://github.com/apache/maka/blob/f51cc04cd10defad3ab92ce19d41b3fe95ad3041/plugins/agent/scheduler/engine/src/plan.rs#L272-L346)比较触发状态或最近键。[四轮样本](https://github.com/apache/maka/blob/f51cc04cd10defad3ab92ce19d41b3fe95ad3041/products/eval/fixtures/discovery/scenario.json)特设无变化轮，[评分](https://github.com/apache/maka/blob/f51cc04cd10defad3ab92ce19d41b3fe95ad3041/products/eval/src/discovery.rs#L225-L280)用关键词识别漏报与重报，另记[耗时和用量](https://github.com/apache/maka/blob/f51cc04cd10defad3ab92ce19d41b3fe95ad3041/products/eval/src/discovery.rs#L668-L718) | 用[现有跨仓样例](../../openspec/changes/add-proactive-workstream-observation/design.md#L48-L70)离线回放 M3 修复，预期只提示当时受影响的 Slowpage 调用点，跳过 Cadio。同一事件再到时应保持安静。按受影响调用方和版本识别同一发现，分别统计漏报、重报、误报和模型调用。源不可读单列为覆盖不足。该提案[仅供评审](../../openspec/changes/add-proactive-workstream-observation/disposition.md) |
| 选中一段材料提问 | Maka 把 [PDF 页码和选文](https://github.com/apache/maka/blob/f51cc04cd10defad3ab92ce19d41b3fe95ad3041/products/maka/workbench/app/viewers/PdfSelectionAsk.tsx#L105-L149)及[表格范围](https://github.com/apache/maka/blob/f51cc04cd10defad3ab92ce19d41b3fe95ad3041/products/maka/workbench/app/stageFileQuote.ts#L162-L225)带入引用 | [Ask Alan](../../apps/alan-gui/src/desktop/namespace/floating_ask.rs#L895-L918)已有路径与行号。可用阅读器中的一页验证「引用能跳回、原文变更有提示、切换目标仍要校验访问范围」，例如在 Slowpage 选中一段原文，切回 Alan 提问 |
| 同时试两个修复方案 | Fly [派生环境](https://docs.fly.io/sprites/concepts/checkpoints)共享未改的存储，写入互相独立。但启用的自动化也会复制，标签还可能重新匹配授权。[Connectors](https://docs.fly.io/sprites/concepts/connectors)可让网关代持凭据 | Alan [Workstream fork](../../crates/agent-engine/src/runtime/project_workstreams/fork.rs#L1-L54)只引用经校验的只读结果。[整盘](../../crates/os-host/src/workstation_vm/disk.rs#L115-L135)含个人目录和浏览器配置。可对比干净工具链模板与现有[隔离改动、审阅合回](../../crates/os-host/src/workstation_vm/tests.rs#L568-L675)的耗时，核实无登录态、定时任务或旧权限被带入 |

## 什么时候值得试用托管工作站

先测[自托管 Linux 基线](../../deploy/cloud-workstation/README.md)的空闲时间、断线恢复时间、每日任务成本和人工干预次数。[现场验证项](../../openspec/changes/add-cloud-linux-workstation-host/tasks.md#L18-L25)仍未勾完。Fly 的[保活规则](https://docs.fly.io/sprites/concepts/lifecycle)说明打开的连接和执行会话可能阻止休眠。对 Alan 尤其要实测客户端长期附着时能否进入休眠，以及冷启动后由谁接收唤醒请求、重建连接和确认历史。只有实测收益明确，才值得把托管环境当成可选的执行位置。目前建议沿用现有存储和 Host，暂缓自建块存储或绑定特定云。

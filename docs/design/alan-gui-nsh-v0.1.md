# Alan.app v0.1：基于 nsh 的文件树工作台

**状态：非规范性设计与静态技术预览，未交付运行时集成。** 本文解释 [ADR-0064](../adr/0064-file-tree-native-alan-gui-direction.md) 的界面设计与接入风险；规范和交付计划仍归 OpenSpec。`apps/alan-gui/` 只用示例数据验证布局、交互与 nsh 构建，既不启动 Alan，也不代表 Qualification 已通过。它不是已退役的 Alan for macOS 终端宿主。

## 1. 所有权与生命周期

- **Alan 是唯一运行真相源。** `/proc/<pid>` 拥有 Process 生命周期；AgentFS 拥有 IO、requests、Actions 与 Machine 投影；rollout/checkpoint 拥有持久证据；Project Ledger 是只读索引与跨运行连续性线索，不是活 Process 或授权记录。GUI 仅持有可丢弃的视图、选择与读取偏移，不保存私有业务数据库，不读 System Store 的宿主机路径，不旁路到引擎、Service Manager 或内部事件订阅器。
- **所有运行状态走 `aP`。** 未来生产读写经 `AgentActorView::Client` 投影；本 App 写入范围限定在 `io/input`、`machine/ctl`、`requests/<id>/response`，由已有文件契约限定操作和格式；不直接写 tape、Ledger、grant、diff 或 `git` 工作树。没有等价的 JSON-RPC、HTTP 或语义控制套接字。此骨架没有接线，也没有任何写入口。
- **前台 App 按需托管、项目隔离。** 后续 Host 层用 `alan-os-host::EmbeddedAlan` 启动显式绑定项目，每项目独立 Root/namespace、显式 grants 和本地 `aP` Unix socket。无 ambient home/project 扫描、无全局 Root、无 `aland` 或退出后仍运行的 tray/cron。Host 负责实例，不让视图获得 owner 句柄。关窗只 detach，App 保持可重开；退出 App 停止新提交、走 Host 的 checkpoint/shutdown，报告超时或失败，不暗示数据已落盘。外部拥有的实例只 detach，不 shutdown。`--ephemeral` 入口使用独立无绑定实例、不恢复 grant、也不读写项目 Ledger。
- **普通终端仍是一等客户端。** 画布的 `alan attach…` 和 X-Ray 入口指向同一个当前 Focus；交付时采用现有 `alan attach --runtime-dir <dir> --agent <path>`（见 `crates/alan/src/cli/attach.rs`），不是 `--socket` 参数。显示已验证的实例/进程与可复制命令，可选显式交给用户指定的外部终端。参数来自 Host endpoint 和当前 Process Reference，不将投影文本拼进 shell；无 endpoint 或目标已失效则禁用。原型只展示样例命令，不执行、不启动终端。

## 2. 三个区域与一个命令面板

采用 Human Defines → Agent Executes → Human Owns。可逆工作默认安静运行；只把例外、提交边界和证据核验送到用户面前。状态文字与来源路径常显，颜色只作辅助。

| 区域/组件 | 映射与行为 |
| --- | --- |
| 左栏 · `Needs You` | 汇总**已附着**项目各 Process 的待处理 `requests/*`；按项目、请求范围与等待时间排列。区分 Action 审批、Host Mount、Yield、Tier-3 sync-back。点卡跳至同一项目与 Process，不启动别的工作流。离线项目标为未连接，不把未知计作零。 |
| 左栏 · `Inbox` / `Projects` | `Inbox` 展示 `inbox/*` 的 Stateful Cron 摘要、预算及自动暂停提醒，和待人决策队列分开；无写契约时只浏览，不伪造“标为已读”。`Projects` 从拥有者的项目绑定及只读 Ledger 投影展示 active/idle/unread，显式打开才启动；另有临时 scratchpad。 |
| 中央 · Root + Workstreams | Ledger 条带展示 `persistent` / `one_off`、Approval Posture 与 `task_budget`。Root 是 `/agent/root` 的唯一对话；`io/output` 与 `/mnt/route/log` 提供内联回执（隔离等级、状态、耗时、tokens）。点回执切换 Focus 到 `/agent/<pid>`，生命周期仍由 `/proc/<pid>` 判定；不是新聊天室。进度计划读各 Process 的 `machine/ui/plan`，读取 `machine/ui/{usage,budget}` 分开展示用量与上限。 |
| 中央 · HITE 审批与证据 | 卡上常显目标、请求类型、作用域、证据新鲜度和后果，展开才读取差异、`actions/<id>/output`、rollout/checkpoint 引用、执行命令及策略决定。Tier-3 CoW / `branchfs` 只显示拥有者提供的基线/差异；截断/回收明确标记。Sync-back/Merge、Reject & Steer 只有在 owner 提供对应契约且证据有效时才可用。不得模拟 `git merge`；Rollback/Checkpoint Fork 留后续。 |
| 右栏 · `alan9` X-Ray | 默认折叠，不主动拉取大文件。显示 `/agent/root` 与当前 AgentFS、`/proc`、`/mnt/route/log`、按需 tape 与 Action 证据；边界部分展示 `/mnt/grants` 与可见 mount/access、Execution Isolation、预算 caps 和已绑定的 `q` 包。LLM 列出 `/mnt/llm` 已发布角色（如 `default`）、可见的 account `quota` / `cooldown` 与 pool/driver 状态；未发布、未知、过期分别表示，不显示 credential，不能为了刷面板触发模型调用。`/mnt/mem` 仅作证据导航；搜索、提案审阅和回滚延后。 |
| 全局 · `⌘K` | 快捷键、可见入口、Esc 退出。目标为可筛选的类型化操作：跳转 Needs You / Inbox / Projects、定位 Root/Workstream、切 X-Ray、打开证据、准备外部 attach。键盘操作不能跳过审批；不是 shell、也不执行或解释任意文本。原型为固定命令列表，搜索与焦点恢复待验收。 |

Host Mount 拖放只将原生选择交给 Host 授权适配器，形成待确认候选；卡上确认项目、目标 Process/namespace path、只读/读写（默认只读）、一次性/项目绑定范围与权限后果。JSON/AgentFS 可见的请求与结果不携带原始宿主路径；显示 grant identity 和 namespace path，以 Host Mount Service 的 `approved`/grant 投影为准。取消、过期、撤销、Process 退出均不授予权限；拖放本身既不读目录也不挂载。

## 3. 为什么选本机 nsh 0.8.0 的 Rust 模板

| 调研输入 | 借鉴与取舍 |
| --- | --- |
| M3：`apps/m3-nsh/{Cargo.toml,nsh.json,src/{lib.rs,main.rs,app.rs,palette.rs,agent_bridge.rs,control_ipc.rs}}`；`docs/v0.6-proactive-alan.md`、`docs/agent-interface.md` | 借鉴 Rust root 注册、原生 `window()`、signal 驱动的汇总区与 `mod+k`、安静简报与签核前可查证据（M3 的 human judgment 签核/费曼门）。Manifest 已用 `nsh-{core,base,platform-macos}` 0.8.0，但源码/设计里仍有 0.7.0 文案，`nsh-ui-{agent,nsh}` 是独立 Git tag `v0.7.0`。不复制 SDK、控制 IPC、DuckDB、M3 scoped session 或 tray 后台调度；它们是垂直应用选择，不是 Alan 通用工作台的权威面。 |
| Slowpage：`crates/superreader-typeset/Cargo.toml`、`spikes/shell/{Cargo.toml,src/lib.rs,shell.test.tsx,shell.access.test.tsx}`、`docs/{nsh,tooling}.md` | 将可离线头测的 Rust 数据与原生 surface 分开：headless typeset gate、fixture 驱动的 shell 断言和独立的真实 macOS 验收。借用测试拆层，不复用其 NSH 0.4.0 API、AppKit/objc2 reader 桥接或文件访问策略。 |
| 本机 `nsh 0.8.0 (9a8afff)` | 本机 `init --template rust` 实际生成 `"rust": "."`、`"root": "App"`、Rust `#[component]` / `#[native_module]` 注册和 `AppSource::Rust(Root::of::<App>())`。本原型采用它们与 `signal`、`dynamic`、`on_key`，依赖精确固定 `=0.8.0`。模板的多平台和额外功能不引入：macOS 只用 `default-features = false` 的平台依赖，不开 `term`、updater 或 UI SDK。Cargo 离线解析连非当前平台依赖也会考虑；原模板首先在 `nsh-platform-linux` 卡住。 |

TSX 模板适合热重载 UI，但要用 QuickJS；mixed 模板把 Rust `nshm` 的组件、模块、类导给 TSX，还需维护导出边界与 TS 声明。这里的投影、交互和 Host 接口都以 Rust 表达，保留单一类型边界，不需要第二个运行时或 UI IPC。Rust 模板生成的示例 TSX 测试和 `tsconfig.json` 已移除：本机 `nsh check --help` 明确无 TS config 的 Rust root 只做 Cargo 检查，否则可尝试从 npm 下载 TypeScript。将来独立测试 harness 可使用 TSX 不等于生产依赖 QuickJS。

实际组件树（括号内为模块）：

```text
App (lib.rs) → window("main")
  Header · fixture/read-only 标记 · Commands · X-Ray toggle
  CommandPalette (palette.rs，默认收起)
  WorkspaceRow
    NavigationRail (navigation.rs，Section + counts)
    RootWorkstreamsCanvas (canvas.rs)
      选中分区卡片 · Focus/attach preview · 回执 · 计划 · Diff/Action 卡
    XRayInspector (inspector.rs，默认收起)
```

`main.rs` 是直接 AppKit launcher，与 nsh runner 挂同一注册根；`components.rs` 是共享样式；`projection.rs` 是不依赖 nsh 的一次性静态投影与来源；UI signals 只存导航、Focus、展开状态。静态条目来自 fixture，**并非**从本机 alan9 读取；展示路径是 namespace 引用，不可用作宿主文件路径。未来新增 `ap_client`（读/写与等待）、`projection` parser/reducer、`bridge`（worker ↔ UI）和 `host`（生命周期/授权/外部终端适配），不放进 `crates/`，运行时缺口另由拥有者在 OpenSpec 落实。

## 4. Rust core ↔ nsh 状态桥接（设计，不是新公共协议）

```text
alan9 owner files ←─ aP ─→ client worker → reducer → ProjectionFrame → nsh Signal
                                        ← UiIntent ← 用户交互
```

1. **身份与订阅。** 每个附着用 Host 返回的 boot identity 加已选 project binding，Process 用 `ProcessReference { boot_id, pid }`；不以 PID、Root 别名或 host path 作跨重启 identity。attach 时先打开可等待文件并保留游标，再读基线；`/proc/<pid>/wait` 通知退出，`/agent/<pid>/events`（与 owner 可用的 `requests/events`、`machine/ui/events`）给失效提示。收到提示重读相关文件，不把事件当业务快照；用偏移续读有限批次，避免轮询和首读丢窗口。缓冲溢出、流重置或重新附着时重取基线，不重放用户命令；仅主动刷新未提供通知的非关键证据。
2. **Core → UI。** 同进程类型消息 `ProjectionFrame { attachment_epoch, revision, scope, view }`；`scope` 指项目与可选 Process，`view` 为不可变的分区数据、`Ready/Stale/Unavailable` 和已验证的来源引用。引用带 boot/Process、namespace path 与可得的版本/offset，不能把本地 revision 当服务端事务版本。worker 负责有界读取/解码/归并和有界队列（背压时合并为最新完整投影）；UI 线程提交 signals，不阻塞在 aP。切焦或 detach 丢弃旧 epoch 帧并释放等待句柄；断链保留带 stale 标志的只读视图，重连后重建。禁止把原始 secrets 写到本地缓存或日志。
3. **UI → Core。** `UiIntent` 区分 UI 本地操作（`SelectSection`、`Focus`、`ToggleXRay`）与受控操作（`ReadEvidence`、`PrepareAttach`、`SubmitInput`、`RespondToRequest`）。后两种带目标 Process Reference；决策还包含 request ID、观察到的 pending 状态和可用的证据版本/摘要，并要求显式确认。worker 重新校验 boot、目标、权限及 owner 提供的前置条件，按文件契约向该路径写入一次；不支持可靠条件/竞争处理的操作不上线。使用 owner 的独占写入语义（适用时）；不在 GUI 增设租约或审批权。
4. **结果与竞争。** UI 区分 `Pending`、`Submitting`、`ResolvedByOwner`、`Rejected/Stale`、`OutcomeUnknown`，只在后端回读/事件证实后移除待处理卡。TUI 先答、mount 被撤销、差异基线变化或目标退出都需重新投影；无 ACK 时不重试响应、不伪造成功。Host Mount 原生适配只履行授权/选择边界；结果从 owner 文件回读，不走单独业务通道。

**已见接口与缺口。** `crates/agentfs/src/surface_state.rs`、`crates/llmfs/src/lib.rs` 和 `crates/alan/src/cli/attach.rs` 支持上面的已命名投影与 CLI 参数；`crates/os-host/src/embed/mod.rs` 有 `boot`、`root_transport`、`shutdown`，但这不证明 `root_transport` 对 GUI 已施加所需 Client 权限，也不证明 `EmbeddedAlan` 已自动为每实例导出 attach socket。接线前验证/复用附着运输层与权限，不能用 `open_session`、引擎或便利句柄绕过。Ledger/inbox 的 System Store 实现也不等于已有稳定的客户端 `aP` 路径；须由 owner 提供投影。缺这些契约（以及可验证的 diff/rollout、grant、配额暴露）就保持相应面板只读或不可用，绝不直接打开 backing 文件。

## 5. Phase 0–3 与验收门

| Phase | 成果与验证 |
| --- | --- |
| **0 · Qualification / 预研** | 依 ADR-0064 先完成终端 Qualification（至少 50 个真实日常任务）并 CLI/TUI dogfood M8。当前只提交无后端的 UI spike：独立 workspace、锁定依赖、离线 Cargo、Rust fixture 单测；不计入 Qualification。 |
| **1 · v0.1 Thin HITE Companion** | 经 owning OpenSpec 变更：先测 Client 文件投影/订阅和断线重建，再加 Multi-Root 生命周期 + attach；交付 Needs You / Inbox / Ledger、回执、计划、Diff/Action、Host Mount 卡。用无真实凭据的双项目 fixture 验证无串权、同一 live agent 的 GUI/TUI 可见性与并发审批；验证关窗不断、Quit 停 hosted 实例。不支持的写操作保持禁用。 |
| **2 · v0.2 alan9 能力** | 对应 ADR-0064 Phase 2：memfs 提案/回滚、Checkpoint 分支与 Fork、Quartermaster `q`/Connection 治理、轻量垂直 App federation；所有变更归 owner 文件契约。 |
| **3 · 独立上线门（本文拆分，不修改 ADR 序列）** | 原生 macOS 真窗口检查键盘/IME/焦点、可访问性与窄窗；回归撤销/重连/双客户端、长列表与证据限流；再验证打包、离线安装及 CLI 独立运行。未通过就不宣称已交付 `Alan.app` bundle。 |

本原型的 `cargo build` 和 `nsh check` 只证明代码构建/编译，不能代替原生 UI 验收。按 Slowpage 的分层思路，后续添加可重复的 headless 检查（导航顺序、X-Ray 默认折叠、禁止虚拟审批）与 macOS 交互冒烟（快捷键、终端交接、关窗/退出），产出边界清楚的验证记录。

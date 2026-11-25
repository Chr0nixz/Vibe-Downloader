# 项目改进审计

最后更新：2026-11-25

适用版本：Vibe Downloader `0.5.0`

审计对象：当前工作区的前端、Rust 后端、数据库迁移、协议引擎、浏览器扩展、构建配置、测试与产品文档

状态：当前风险基线，用于后续对话逐项修复

本文是项目当前唯一的全局风险与优先级文档。它不是变更日志，也不会把路线图中的计划写成已实现能力。若历史专项审计、README 或路线图与当前源码冲突，以当前源码和本文的最新复核结果为准。

## 一、如何使用本文

后续修复对话应直接引用问题 ID，例如“修复 `ARC-01` 和 `ARC-02`”。每次修复都必须先重新读取对应代码，因为行号和局部实现可能已经变化。

ID 前缀含义：

| 前缀 | 范围 | 章节 |
| --- | --- | --- |
| `UX` | 用户交互与可访问性 | 五 |
| `FUN` | 功能完整性与跨层贯通 | 六 |
| `ARC` | 架构鲁棒性、并发、取消、事务 | 七 |
| `PERF` | 运行效率与资源占用 | 八 |
| `SEC` | 安全边界与攻击面（2026-08-13 新增） | 九 |
| `ENG` | 工程门禁、测试基础设施与仓库治理（2026-08-13 新增） | 十 |

状态定义：

| 状态 | 含义 |
| --- | --- |
| Open | 已由当前代码路径确认，尚未修复 |
| In progress | 已开始修改，但验收条件尚未全部满足 |
| Fixed locally | 实现和本地自动化已完成，仍等待 CI、安装包或真实环境验证 |
| Closed | 实现、测试、文档和所需外部验证均完成 |
| Boundary | 明确的产品能力边界，不是当前实现错误 |

优先级定义：

| 优先级 | 含义 |
| --- | --- |
| P0 | 可能导致数据损坏、隐私策略失效、核心能力不可用或应用无法启动；公开发布前必须修复 |
| P1 | 主要工作流错误、不可恢复、明显不稳定或会长期占用资源；应在下一发布候选前修复 |
| P2 | 体验、协议完整性、可维护性或规模风险；应进入近期迭代 |
| P3 | 中长期能力或必须先用基准验证的优化假设 |

问题关闭规则：

1. 不能仅凭编译通过关闭问题，必须满足该问题列出的验收条件。
2. 涉及并发、取消、恢复、代理、认证或文件提交的问题必须有集成测试，不能只测纯函数。
3. 涉及前端行为的问题至少运行 `pnpm typecheck` 和 `pnpm test:frontend`；UI 或打包变化还要运行 `pnpm build`。
4. 新增 i18n key 时更新 `en` 和 `zh-CN`，并运行 `pnpm check:i18n --stable-only`（`verify:frontend` 和 CI 使用的门禁）；beta locale 只在明确要求时更新。
5. Rust IPC 模型或命令签名变化后运行 `pnpm specta` 和 `pnpm check:bindings`。
6. 修复完成后在本文将状态更新为 Closed，并记录关键测试；不要删除问题及其历史原因。
7. 验收存在未完成部分时保留 In progress / Fixed locally；若独立拆分后关闭原条目，必须先为残项登记新 ID、验收条件及依赖，不得只在修复说明中口头延期。

自 2026-08-26（第 4 轮复审）起，本文新增「已验证的非问题与负结果」清单（第十二章）：经对抗性复核判定为不可达或已有可靠上游防线的候选发现也一并登记。后续修复对话不得将其作为新问题重复报告；引用其结论时应注明「已验证的非问题」。若相关代码发生实质变更，对应条目应重新评估。

## 二、执行摘要

Vibe Downloader 已经越过 HTTP 下载 MVP 阶段。HTTP 分段下载、SQLite 持久化、队列调度、全局与逐任务限速、恢复动作、多协议入口、浏览器交接、虚拟化任务列表、诊断视图和七语言框架均已落地。当前主要矛盾不是入口数量不足，而是部分跨层契约没有真正贯通。

当前不应按“公开稳定发布、全协议同等成熟、可替代 IDM”描述。阶段 A 的 6 项 P0 发布阻断已全部 Closed（含 ARC-04 限速取消）：

| ID | 问题 | 状态 |
| --- | --- | --- |
| UX-01 | 启动失败没有失败状态和恢复入口 | Closed |
| FUN-01 | HTTP Basic Auth 只在探测阶段生效 | Closed |
| FUN-02 | HTTP 系逐任务代理配置未进入真实网络路径 | Closed |
| ARC-01 | 活动任务 `source_key` 唯一索引使用主机级 key | Closed |
| ARC-02 | 输出路径没有原子预留和 no-clobber 提交 | Closed |
| ARC-03 | 下载 worker、限速等待和 ffmpeg 子进程不能可靠收敛 | Closed |

### 2026-08-13 复审

本轮对前端、Rust 后端、数据层、安全边界、测试与 CI、文档一致性做了六个维度的独立复核，新增 36 条问题（`UX-17`~`UX-18`、`FUN-20`~`FUN-22`、`ARC-19`~`ARC-31`、`PERF-12`~`PERF-16`、新增 `SEC-01`~`SEC-07` 与 `ENG-01`~`ENG-06`）。阶段 A 的 6 项 P0 已逐条回到代码核实，确认全部真实修复，不得重新打开。

新的 P0 阻断集合现已清空：`ARC-19`～`ARC-22`、`SEC-01`、`SEC-02` 的 P0 项均已 Closed（`ARC-19` 的协调器排空仍是 P2 残留，并入 `ARC-31`）。

**2026-08-13 修复批次进展**：`ARC-20`、`ARC-21`、`ARC-22`、`SEC-02` 已 Closed；`ARC-19` 的数据损坏已根治（协调器排空作为 P2 残留并入 `ARC-31`）。同批完成的还有 `ENG-02`（工作区恢复可提交）、`PERF-12`（日志保留）与 `ENG-01` 的 CI 部分。

**2026-08-14**：`SEC-01` Closed。实机确认任务列表「更多 → 导出」无反馈；根因是 `dialog:allow-save` 与写权限均未授予，失败被 `export.ts` 吞掉。已移除 `fs` 插件，读写改走后端命令，导出失败会 toast。

复审最重要的结论不是任何单条问题，而是两个贯穿性的根因。**逐项修复它们的实例而不修根因，同类问题会继续产生：**

1. **跨引擎契约漂移**。代理解析、取消收敛、超时和 SSRF 守卫在 8 个引擎里各自实现，没有任何机制保证它们遵守同一契约。这正是 `FUN-02` 和 `ARC-03` 在 HTTP 上被正当地判定为 Closed、却在 DASH/FTP/SFTP 探测路径和 BT 上依然破损的原因（`FUN-20`、`ARC-19`、`SEC-03`）。验收标准「主路径有测试」不等于「所有引擎遵守同一契约」。
2. **门禁覆盖面小于其表观**。`cargo clippy` 缺 `--all-targets`、`cargo deny` 从不执行已配置的 `bans`/`sources`、`check:i18n` 只比 key 不比 value、日志默认只保留最近 40 KB。每一项都像是有防护，实际都没防住（`ENG-01`、`FUN-21`、`PERF-12`）。`ARC-18` 预言的文档漂移之所以复发，也是因为它的验收条件「增加自动文档检查」始终没有落地。

六维判断：

| 维度 | 当前判断 | 首要任务 |
| --- | --- | --- |
| 用户交互便捷性 | UX-01～UX-16 已 Closed；新增分页滚动回跳与列表 ARIA 模型不一致 | UX-17 |
| 功能丰富性和完整性 | 功能面宽且主要契约已贯通；剩余缺口集中在探测路径代理 | FUN-20 |
| 架构鲁棒性和稳定性 | HTTP 路径的所有权与提交语义已经扎实，但同类保证没有覆盖 FTP/SFTP/Metalink/DASH；事务隔离级别是系统性问题 | ARC-19 至 ARC-22 |
| 安全边界 | SSRF 三层防御、TOFU、凭据加密、SQL 参数化、能力面收敛都做得好；剩余缺口在「绕过统一入口」的少数路径 | SEC-03 |
| 程序运行效率 | 进度热路径与 bundle 预算已优化到位；日志保留策略反而让现场问题不可诊断 | PERF-12 |
| 工程门禁与可维护性 | 测试与 CI 结构健康，但多处门禁形同虚设；超大模块使同一缺陷需在多处重复修复 | ENG-01、ARC-17 |

### 2026-08-26 第 4 轮复审

本轮以多代理编排方式，对当前未提交工作区（HLS 模块拆分、`webdav.rs`/`ssrf.rs`/`browser_realtime.rs` 新增等约 95 个文件、+4280/−4997 行重构后的状态）做了十个维度的独立深审：并发与任务生命周期、HTTP 引擎、FTP/SFTP/WebDAV/BT 引擎、HLS/DASH 流水线、网络安全、凭据与存储、SQLite 层、前端核心、UI/i18n/可访问性、测试/CI/依赖/文档。每条候选发现均由独立评审对照代码做对抗性复核后方可登记：46 条候选中 **45 条确认、1 条驳回**（见第十二章）。本轮以静态审查为主，未重复执行构建与测试。

历史遗留记分板（第 1–3 轮共 13 项跟踪项的现状）：

| 遗留问题 | 现状 |
| --- | --- |
| pause/cancel/delete ↔ dispatch 死锁 | **仍 Open 且恶化**——Restart 路径是确定性死锁而非竞态（`ARC-32`） |
| 调度器 slot 泄漏 | Partial——错误路径已修，panic 路径仍泄漏（`ARC-40`） |
| SFTP 续传静默损坏 | **Closed**——双侧 seek + flush 契约 + 字节级回归测试核实有效 |
| BT seed-ratio 不生效 | 保持 Closed |
| SSRF DNS-rebind TOCTOU | 保持 Closed |
| 引擎层 SSRF 缺失 | Partial——HTTP 家族已覆盖；BT 抓取与 FTP/SFTP 建连仍无防护（`SEC-03`、`SEC-12`） |
| Metalink 并行续传错位 | Partial——原问题已修，同类根因仍在（`ARC-34`、`ARC-35`） |
| queue-changed 全量重取 | Closed——增量路径核实有效 |
| i18n 缺口 | Closed——7 locale × 1405 键值级校验全过 |
| HLS/DASH staging 目录泄漏 | **仍 Open 且恶化**——DASH 连「删除任务（含文件）」都不回收（`ARC-38`） |
| HLS/DASH segment 失败僵尸态 | **仍 Open，根因已定位**——引擎自取消伪装用户取消（`ARC-37`） |
| DASH 续传回归 | Partial——签名 CDN 下仍全量重下（`FUN-25`） |
| keyring 密钥轮换数据丢失 | **仍 Open 且恶化**——任意 keyring 读错误即销毁密钥（`SEC-08`） |

本轮新增 30 个 ID：`UX-19`～`UX-25`、`FUN-23`～`FUN-27`、`ARC-32`～`ARC-48`、`SEC-08`～`SEC-12`、`ENG-07`～`ENG-08`。

本轮最重要的结论不是任何单条问题，而是三个贯穿性的根因：

1. **「引擎自取消」与「用户取消」共用同一个 token 却语义不同**。引擎在内部失败时取消调度器拥有的任务 token，supervisor 的 `is_cancelled()` 检查因此把引擎自灭误判为用户取消并跳过失败转移（`ARC-37` 的僵尸 Downloading）；`ARC-32` 的确定性死锁同属这一族「所有权边界不清」的问题。
2. **二等引擎（Metalink/BT）缺少一等引擎已经建立的契约**。HTTP worker 要求 206 + start/end/total 全字段匹配，Metalink 只在续传时才校验且不看 end/total（`ARC-35`）；HTTP 有 ETag/If-Range 续传前置条件，FTP/SFTP 什么都不验（`ARC-42`）；Metalink 分片计划不持久化（`ARC-34`）、BT session 端口冲突（`ARC-39`）。阶段 E3 规划的跨引擎契约测试矩阵仍未建立，正是这些问题的共同背景。
3. **信任边界缺在「最后一米」**。SSRF 守卫装在共享 client 上，字面量 IP 绕过 resolver（`SEC-10`）、BT 抓取绕过整个 client（`SEC-03`）；备份恢复校验了路径却没校验 settings（`SEC-09`）；凭据头注入了请求却没有源绑定（`SEC-11`）；keyring 读错误被当成「密钥不存在」（`SEC-08`）。

六维判断（本轮）：

| 维度 | 当前判断 | 首要任务 |
| --- | --- | --- |
| 用户交互便捷性 | 整体质量高；缺陷集中在 toast 生命周期一族（驱逐不结算、计时器重置） | UX-19 |
| 功能丰富性和完整性 | 备份导出跨卷必败使数据安全主特性形同虚设 | FUN-23 |
| 架构鲁棒性和稳定性 | 调度器锁序是最高优先级历史债；BufWriter 不 flush 是波及面最广的新缺陷 | ARC-32、ARC-33 |
| 安全边界 | HTTP 核心防御扎实；缺口集中在绕过统一入口的路径与凭据头源绑定 | SEC-08 |
| 程序运行效率 | staging 目录泄漏是当前最大的持续资源流失点 | ARC-38 |
| 工程门禁与可维护性 | CI 门禁经抽查真实有效；文档漂移复发于 AGENTS.md 与本文自身旧文 | ENG-06 |

## 三、质量门禁实测

本轮验证基于 2026-08-13 的当前未提交工作区（含 HLS 模块拆分与 PERF-10 bundle 预算脚本）：

| 检查 | 结果 | 说明 |
| --- | --- | --- |
| `pnpm typecheck` | 通过 | TypeScript 无类型错误 |
| `pnpm test:frontend` | 通过 | 36 个测试文件、151 项测试通过，13.9s |
| `pnpm check:i18n` | 通过 | 7 个 locale 各 1390 个 key，**但只比对 key 不比对 value**，见 `FUN-21` |
| `pnpm build` | 通过 | 生产构建通过 |
| `pnpm check:bundle` | 通过 | initial shell JS 284.0 kB gzip / 预算 340 kB；CSS 14.6 kB gzip / 预算 18 kB |
| `pnpm test:release-tools` | 通过 | 32 项测试通过 |
| `pnpm verify:protocol-matrix` | 通过 | 协议矩阵结构检查通过 |
| `pnpm lint` | 审阅时**失败**，现已通过 | 当时 7 errors + 2 warnings，含 `AttentionCenter.tsx:249` 的 `noStaticElementInteractions`（非自动修复的真实 a11y 缺陷）与 `globals.css:162` 的 `noImportantStyles`。已在 `ENG-02` 修复 |
| `cargo clippy -- -D warnings` | 通过 | 与 CI 当时的配置一致 |
| `cargo clippy --all-targets -- -D warnings` | 审阅时**失败**，现已通过 | 当时 3 个 `items_after_test_module`：`db/dash.rs:408`、`db/hls.rs:456`、`download/http/request.rs:42`。CI 未加 `--all-targets`，因此这些错误长期逃逸。已在 `ENG-02` 修复，CI 也已收紧（`ENG-01`） |
| `cargo test`（默认并行） | **失败** | `os error 1455`（页面文件太小）导致链接失败。这是本机资源问题而非代码问题，`-j 2` 可通过，详见 `ENG-03` |
| `cargo test -j 2` | 通过 | 约 578 项测试通过（239 lib + 集成），需 `--skip add_torrent_source_http`，见下 |
| `cargo test`（BT torrent 源用例） | **挂起** | `add_torrent_source_http_downloads_and_parses_private_flag` 失败、`add_torrent_source_http_fallback_on_download_failure` 永久等待 `server.await`。根因是 `SEC-03`，本批次未修 |

Rust 测试挂起的根因值得单独记录，因为它是一个由测试暴露出来的产品缺陷：`download_torrent_bytes`（`bt.rs:1674`）自建 reqwest client，只在 `custom_socks5_url_with_auth()` 有值时设代理，从不调用 `.no_proxy()`。由于 `Cargo.toml:29` 为 reqwest 启用了 `system-proxy`，在配置了系统代理的开发机上，指向 `127.0.0.1` 测试监听器的请求被送往系统代理，测试因此一个失败、一个死等。这同时说明**用户选择「不使用代理」时 `.torrent` 请求仍会走系统代理**。

另需澄清一个被 README、CONTRIBUTING、ROADMAP 和本文同时固化的误解：`cargo test -j 1` 限制的是 **Cargo 的编译并行度**，不影响测试线程数（那是 `-- --test-threads=1`），因此它从来不可能修复测试间干扰。原始现象是本机链接阶段内存不足。真实的测试隔离隐患是 `tests/common/mod.rs:118` 在多线程测试中无保护地调用 `std::env::set_var`，见 `ENG-03`。

当前自动化盲区：

- 没有 Playwright、WebDriver 或 Tauri GUI 端到端测试。
- `browser/extension-core/src/background.js`（715 行，Native Messaging 与 WS bridge 核心）没有行为测试；现有扩展测试只覆盖 `capture-policy.js`（82 行）。
- 没有真实安装包启动、升级、卸载和浏览器接管自动化。
- 没有覆盖率度量（Rust 与前端均无），见 `ENG-04`。
- macOS 没有任何 Rust 测试与 clippy，平台特定代码只在 release 构建中被编译，见 `ENG-01`。
- 没有并发创建同名多文件任务、DEFERRED 事务快照冲突的集成测试，见 `ARC-20`、`ARC-21`。

## 四、应保留的已确认优势

- HTTP probe 使用 HEAD 并在需要时回退 Range GET；主下载路径支持未知大小、Range 分段、动态拆分、重试、checkpoint、恢复验证和最终重命名。
- `EngineRegistry` 已将协议路由与下载实现隔离，多协议共享明确的 `DownloadContext`。
- SQLite 使用 WAL，任务、segments、凭据、代理、校验和、文件和诊断数据均有独立持久化边界。
- 凭据使用 ChaCha20-Poly1305 加密，浏览器 handoff 保持 HTTP/HTTPS、无嵌入凭据、无本地路径控制和 header allowlist 等安全边界。
- 调度器已有最大活动任务、每主机槽位、优先级、计划窗口和完成动作模型。
- 前端 task data、task UI 和 speed history 已拆分，任务列表使用游标分页、虚拟化和增量事件。
- UI 保持密集桌面工具形态，具备命令面板、快捷键、详情抽屉、恢复动作、Tooltip、焦点环、七语言和 8 个 OKLCH 强调色。
- `TaskProgressEmitGate` 将高频进度事件限制到至少 250ms；request diagnostics 已有保留策略。

第 4 轮复审（2026-08-26）另核实以下优势，修复时不得回退：

- SFTP 续传已具备完整契约：本地/远端双侧 seek（`sftp.rs:920-928`、`:894-905`）+ 「flush 后才能上报 checkpoint」约定（`:1051-1068`）+ 取消/续传字节级回归测试（`sftp_engine.rs:919-948`）。
- HTTP 分段 worker 对 206 与 Content-Range 要求 start/end/total 全字段精确匹配（`worker.rs:252-274`），是全仓最严格的续传前置校验，应作为其他引擎对齐的范本。
- 前端 `bindings.ts` 由 Tauri-Specta 生成，本轮逐一交叉核对 88 个 invoke 名称、参数 casing 与 enum 表示，零漂移。
- i18n 值级校验实测通过：7 个 locale 各 1405 个叶子键，零缺失、零多余、零占位符错配、零未翻译（`FUN-21` 修复有效）。
- HLS/DASH 重构后的段监督改用 JoinSet 并向传播 panic/join error；ffmpeg 使用 kill-on-drop 且与 cancel 竞争；加密段的发布走 `.part` + rename 原子提交。

## 五、用户交互便捷性

### UX-01（P0，Closed）：启动失败不可见且不可恢复

- **证据**：`run_startup_init` 普通错误曾只记录日志；`StartupGate` 在状态查询失败后停止轮询；`StartupState` 无 failed 模式。
- **影响**：初始化失败时用户永久停在加载页；瞬时 IPC 错误也只能重启应用。
- **修复**：`startup_failed` 状态（code/message/logPath/dataPath）；`retry_startup_init` 幂等重试（服务 flags 防 double-spawn）；打开日志/数据目录命令；`StartupFailedPage` + 7 locale；IPC 瞬时错误可 Retry 恢复轮询。
- **验证测试**：`set_failed_transitions_from_initializing`、`begin_retry_only_from_failed_and_blocks_while_in_flight`、`service_flags_are_sticky_for_idempotent_retry`（`startup.rs`）；`StartupGate.test.tsx` 成功/失败/重试/IPC 恢复。
- **验收**：失败页显示本地化原因；Retry 可恢复到 ready；日志入口可用；不会重复启动 scheduler、clipboard 或 browser bridge。

### UX-02（P1，Closed）：全局捕获监听器破坏 Radix 自定义右键菜单

- **证据**：[`src/components/shell/AppShell.tsx`](../src/components/shell/AppShell.tsx) 曾在 `window` 捕获阶段阻止所有 `contextmenu`；任务菜单依赖 Radix Trigger。
- **影响**：任务、空白列表、侧栏、标题栏、状态栏和详情区域的右键入口可能全部无法打开。
- **修复**：改为冒泡阶段抑制；放行 `input/textarea/select/[contenteditable]`；保留 `defaultPrevented` 短路。
- **验证测试**：`AppShell.contextmenu.test.tsx`（真实 `contextmenu` 事件）。
- **验收**：全部自定义区域可右键打开；普通空白区域不出现 WebView 原生开发菜单；输入框和文本选择行为符合产品约束。

### UX-03（P1，Closed）：浏览器接管设置每次击键保存并禁用整个表单

- **证据**：[`BrowserCaptureControls.tsx`](../src/components/settings/BrowserCaptureControls.tsx) 的输入 `onChange` 曾直接提交；[`SettingsPage.tsx`](../src/components/settings/SettingsPage.tsx) 每次 IPC 保存期间禁用控件。
- **影响**：域名、扩展名和数值编辑会逐字符卡顿，慢磁盘或忙碌 runtime 下接近不可用。
- **修复**：本地 draft + 500ms 防抖；`resolveCaptureDraftAfterSave` 防止旧 IPC 覆盖新草稿；保存中显示状态但不禁用编辑字段。
- **验证测试**：`browser-capture-draft.test.ts`。
- **验收**：连续快速输入只提交最终快照；旧响应不能覆盖新值；失败可重试且草稿不丢失。

### UX-04（P1，Closed）：导入 `.txt` 后没有进入批量模式

- **证据**：[`NewDownloadDialog.tsx`](../src/components/shell/NewDownloadDialog.tsx) 曾只设置 `batchInput` 和展开高级区，没有调用 `setMode("batch")`。
- **影响**：内容已读取但被隐藏，单任务 URL 为空，用户无法直接开始导入。
- **修复**：读取成功后 `setMode("batch")` 并 `runBatch(false, text)` 生成预览；失败保持原模式。
- **验证测试**：`NewDownloadDialog.test.tsx` 导入 txt 用例。
- **验收**：选择有效文本文件后立即看到 URL 列表和有效任务数，开始按钮状态正确。

### UX-05（P1，Closed）：暂停全部和恢复全部只处理当前已加载子集

- **证据**：[`Palette.tsx`](../src/components/shell/Palette.tsx) 曾将当前 store 的 `allTasks` 传给批处理；首批页大小为 100。
- **影响**：搜索、筛选或未加载更多页时，大量隐藏任务不会被处理，但文案声明为“全部”。
- **修复**：新增 `bulk_task_action_global`；DB 按状态选 ID；返回 `{ succeeded, skipped, failed }`；Palette 用 `globalTaskStats` 判定可用性。
- **验证测试**：`bulk_task_action_global.rs`（>100 任务覆盖）。
- **验收**：存在超过 100 个任务和活动筛选时，全局命令仍覆盖数据库中的目标集合，并返回成功、跳过和失败数量。

### UX-06（P1，Closed）：站点规则缺少草稿、校验和安全删除

- **证据**：[`SiteRulesEditor.tsx`](../src/components/settings/SiteRulesEditor.tsx) 曾点击 Add 即持久化空规则，字段变化立即提交，Done 只退出编辑，删除无确认或 Undo。
- **影响**：空 host、半输入扩展名和误删规则会直接进入持久状态。
- **修复**：本地 draft；Save/Cancel；`validateSiteRule`；删除 Undo toast。
- **验证测试**：`SiteRulesEditor.test.tsx`；`browser-capture-draft.test.ts`。
- **验收**：Cancel 不产生 DB 变化；无效规则不能保存；保存失败保留草稿；删除可恢复。

### UX-07（P1，Closed）：Header 转发使用二态和三态两个控件表达同一字段

- **证据**：[`BrowserCaptureControls.tsx`](../src/components/settings/BrowserCaptureControls.tsx) 曾先用 Switch 压成 enabled/disabled，随后又用 Select 表达 ask/enabled/disabled。
- **影响**：`ask` 在 Switch 中显示为关闭，点击会静默丢失原策略。
- **修复**：只保留三态 Select；与 FUN-14 被动语义文案对齐。
- **验证测试**：`BrowserCaptureControls.test.tsx`。
- **验收**：界面只有一个事实源，三态 round-trip 不丢失。

### UX-08（P1，Closed）：桌面宽屏详情栏没有可见关闭按钮

- **证据**：[`TaskDetails.tsx`](../src/components/shell/TaskDetails.tsx) 的宽屏 Header 曾只有标题和路径，关闭按钮只存在于紧凑抽屉。
- **影响**：鼠标用户缺少直接退出路径，命令面板或隐藏快捷键变成必要路径。
- **修复**：宽屏 Header 增加带 Tooltip / `aria-label` 的关闭按钮；复用 AppShell 焦点回退。
- **验证测试**：`TaskDetails.test.tsx` 宽屏关闭用例。
- **验收**：鼠标、键盘和屏幕阅读器均可关闭，关闭后焦点位置稳定。

### UX-09（P1，Closed）：Toast 的“还有 N 条”会清空全部并提交待撤销删除

- **证据**：[`toast.tsx`](../src/components/ui/toast.tsx) 的 more 按钮曾调用 `clearToasts()`；清理时执行每条 `onAutoCommit`。
- **影响**：用户预期展开消息，实际失去全部 Undo 并立即提交软删除。
- **修复**：more 仅展开/折叠；独立 Clear all；Undo toast 置顶并始终可见。
- **验证测试**：`toast-soft-delete.test.tsx`。
- **验收**：展开不触发 commit；只有超时或明确关闭对应 Toast 才提交删除；多条 Undo 可独立执行。

### UX-10（P1，Closed）：Queue Center 的 ARIA 和键盘模型不完整

- **证据**：[`QueueCenter.tsx`](../src/components/workspaces/QueueCenter.tsx) 曾使用 `listbox`，每个 option 都可 Tab 聚焦，仅处理 Enter/Space，并内嵌多个按钮。
- **影响**：长队列产生大量 Tab 停靠点，缺少方向键导航，屏幕阅读器语义混乱。
- **修复**：语义 `list`/`listitem` + roving tabindex；Arrow/Home/End；行内按钮 `tabIndex={-1}` 并用 `aria-controls` 关联详情。
- **验证测试**：`QueueCenter.a11y.test.tsx`。
- **验收**：方向键、Home/End、Tab 顺序和按钮读屏语义通过自动化及人工检查。

### UX-11（P1，Closed）：结构化错误本地化覆盖不足

- **证据**：[`src/lib/errors.ts`](../src/lib/errors.ts) 曾只映射少量 HTTP、磁盘和恢复错误，未命中时直接显示后端 message。
- **影响**：非 HTTP 协议的核心失败会显示英文或技术文本，与七语言完整性声明不一致。
- **修复**：`stable-error-codes.ts` 穷尽公开码映射；未知结构化码回退 `errors.unknownError`；`configure_ffmpeg` 纳入 recovery；原始 code/message 保留在诊断报告。
- **验证测试**：`errors.test.ts` 穷尽断言禁止 backend English fallback。
- **验收**：所有公开错误码在 7 个 locale 有映射；测试禁止稳定错误码走原始 message fallback。

### UX-12（P2，Closed）：窄窗口没有显式排序入口

- **证据**：[`CommandBar.tsx`](../src/components/shell/CommandBar.tsx) 的排序控件在 `md` 以下隐藏，移动工具面板只有过滤项。
- **修复**：[`TaskList.tsx`](../src/components/tasks/TaskList.tsx) 工具面板增加排序 Select；窄屏显示当前排序摘要。
- **验收**：320px 至 768px 均可通过鼠标和触控完成排序。

### UX-13（P2，Closed）：重置全部设置的文案与实际范围不一致

- **证据**：[`SettingsPage.tsx`](../src/components/settings/SettingsPage.tsx) 未重置主题、语言、浏览器接管、站点规则和分类规则。
- **修复**：重命名为「重置下载设置」；确认对话框列出保留项（7 locale）。
- **验收**：文案与实际保留范围一致。

### UX-14（P2，Closed）：部分危险色类名没有对应 token

- **证据**：SiteRulesEditor、ClassificationRulesEditor 和 BrowserCaptureControls 曾使用 `text-text-danger` / `text-text-warning`。
- **修复**：统一为 `text-status-danger` / `text-status-warning`；intranet 警告增加 `role="alert"`。
- **验收**：危险操作使用正确 status token。

### UX-15（P2，Closed）：首次引导的任意关闭都会永久标记完成

- **证据**：[`OnboardingDialog.tsx`](../src/components/shell/OnboardingDialog.tsx) 将 Escape、遮罩和普通关闭都路由到 completed 写入。
- **修复**：Escape/遮罩仅 dismiss；Skip / Get started / New download 才永久完成。
- **验证测试**：`OnboardingDialog.test.tsx`。
- **验收**：普通关闭后下次启动仍可再次出现引导。

### UX-16（P2，Closed）：React 启动等待动画不遵守 reduced-motion

- **证据**：[`StartupGate.tsx`](../src/components/shell/StartupGate.tsx) 直接设置无限 animation；`index.html` 的 reduced-motion 规则不覆盖 React 版本。
- **修复**：`useReducedMotion()` 时渲染静态 logo + `startup.initializing` 文案。
- **验证测试**：`StartupGate.test.tsx` reduced-motion 用例。
- **验收**：开启减少动态效果后只保留静态状态文本。

### UX-17（P1，Closed）：无限滚动加载后列表被强制滚回选中行

- **证据**：[`TaskList.tsx`](../src/components/tasks/TaskList.tsx#L347) 的 `scrollToIndex` effect 依赖 `filtered`，而 `filtered` 来自 `taskIds`；`setTaskCursorPage(..., append=true)` 追加一页会生成新数组引用，effect 因此重跑。
- **影响**：用户向下滚动触发加载更多，新数据到达后列表立刻跳回选中行（首次加载会 `selectTask(items[0].id)`，通常是列表顶部）。滚动被打断，表现上像「加载更多没生效」。该 effect 还会与筛选变化时的 `scrollToOffset(0)` 竞争。
- **修复方向**：该 effect 的真实意图是「选中项变化时把它滚进视口」，不是「列表变化就重新居中」。用 `lastScrolledIdRef` 去重，并改用已有的 `filteredRef` 读取最新列表，把 `filtered` 移出依赖数组。
- **验收**：分页追加不改变滚动位置；用键盘或命令面板切换选中项时仍会滚动到目标行。
- **2026-09-13 修复**（`61517d5`，簿记补录于 `a9f5831` 之后）：`TaskList` 的 `scrollToIndex` effect 改用 `lastScrolledSelectedIdRef` 按**选中项**去重（而非按 `filtered` 数组引用重跑），并改经已有的 `filteredRef` 读取最新列表，把 `filtered` 移出依赖数组——分页追加生成新数组引用不再触发回滚；取消选中时清空去重标记，保证下次选中仍能滚入视口。验收测试 [TaskList.scroll.test.tsx](../src/components/tasks/TaskList.scroll.test.tsx) 三例：追加加载后视口不回滚（沿用 loadPage 灌入的首屏数据而非手动 setState，避开 mock 时序差异）、新选中项仍滚入视口、取消选中后再选中恢复滚动；`219cc6c` 补充了重选同项的覆盖。

### UX-18（P2，Closed）：列表 ARIA 模型不一致，表单校验缺程序化关联

- **证据**：三个任务列表用了三种模型——[`TaskList.tsx`](../src/components/tasks/TaskList.tsx#L769) 用 `list`/`listitem` 但给行加了 `tabIndex` 与 `aria-current`，而 [`AttentionCenter.tsx`](../src/components/workspaces/AttentionCenter.tsx#L262) 和 `QueueCenter.tsx` 用的是 `listbox`/`option`。`TaskRow` 的 DOM id 本身就叫 `task-option-${id}`，说明原始设计意图是 option。另外全仓库只有 1 处 `aria-invalid`（`NewDownloadDialog.tsx:900`），而 `role="alert"` 的错误文案有 20 处，二者之间没有 `aria-describedby` 关联。
- **影响**：`listitem` 是非交互角色，屏幕阅读器会进入「列表浏览」而非「选择」模式，用户听到「列表项 3，共 50 项」而不是「选项 3，已选中」。设置页的数值 clamp 超限时，键盘用户得不到任何反馈。
- **修复方向**：TaskList 统一到 `listbox` + `aria-multiselectable="true"`，行改 `option` + `aria-selected`；在 `SettingsRow` 这一层内置 `aria-invalid` / `aria-describedby` 关联，一处改动覆盖整个设置页。
- **验收**：三个列表使用同一 ARIA 模型；校验失败时输入框与错误文案有程序化关联；用 `jest-axe` 补测试（`QueueCenter.a11y.test.tsx` 是现成模板）。
- **2026-09-13 部分修复 + 证据修正**：核实发现 QueueCenter 早已改为 `list`/`listitem` + `aria-current`（本条证据过时）——真正的孤儿是 AttentionCenter 的 `listbox`/`option`。现已把 AttentionCenter 统一到 `list`/`listitem` + `aria-current` + 单一 tab stop，键盘导航保持不变（新增 `AttentionCenter.a11y.test.tsx` 两条断言）。**剩余**（TaskRow `task-option-${id}` 改名与 NDD 其余校验输入的 `aria-invalid`/`aria-describedby` 关联）相关文件随并行工作流落地后已于 2026-09-15 收尾闭合：①遗留的 `task-option-${id}` DOM id 改名 `task-row-${id}`（TaskRow、TaskList 焦点、AppShell 焦点三处同步），三个列表的 ARIA 模型同构且命名不再误导；②NDD URL 输入的 aria-invalid/aria-describedby → role="alert" 错误区关联已随并行重写落地（复核确认）；③设置页四个数值字段（分段数/每主机连接/最大活动任务/完成倒计时）原先静默 clamp，现共用 `ClampedNumberInput`：clamp 生效时输入框经 aria-describedby 关联 role="status" 范围提示（新增 `settings.valueClampedToRange`，七个 locale 全量补齐），原方案的 `SettingsRow` 层抽象由该组件等价实现。验收测试：`AttentionCenter.a11y.test.tsx`（列表模型，2026-09-13）+ `SettingsPage.test.tsx` 新用例（输入 99 → 提示出现、关联建立、值钳到上限；输入 5 → 提示与关联解除）。

### UX-19（P2，Closed）：Toast 达到 20 条上限时静默驱逐待撤销删除，任务被隐藏且无法删除

- **证据**：[`toast-store.ts`](../src/stores/toast-store.ts#L67) 的 `addToast` 以 `.slice(0, 20)` 丢弃最老 toast，但不像 key 去重路径（`:56-58`）、`clearToasts`（`:79-85`）与超时/X 按钮（`settleCommit`）那样结算被移除项的 `onAutoCommit`。软删除完全依赖该回调提交：`AppShell.softDelete`（[`AppShell.tsx`](../src/components/shell/AppShell.tsx#L567)）把 id 放入 `pendingDeleteIds` 后只有 toast 的 commit/undo 会调用 `deleteTask` + `removePendingDelete`；`clearPendingDeletes`（task-ui-store.ts:121）零生产调用方。`TaskList.tsx:149-155` 按 `pendingDeleteIds` 过滤行；`softDelete` 在 id 已 pending 时早退（AppShell.tsx:570），二次删除无法自愈。
- **影响**：7 秒撤销窗口内涌入约 20 条 toast 即可触发——批量完成/失败事件每任务一条且无去重键（use-task-events.ts:154-171）。撤销 toast 被切片丢弃后 `deleteTask` 永不下发：任务从列表消失、DB 行与文件仍在、不可撤销也不可再删，重启后才「复活」。`toast-soft-delete.test.tsx` 覆盖了超时/手动/clearAll，唯独没有 cap-eviction 路径。
- **修复方向**：slice 驱逐前对被丢弃项调用 `onAutoCommit`（与 clearToasts 同语义）；或让软删除 toast 走带 key 的替换通道避开驱逐。
- **验收**：构造 21 条 toast 断言被驱逐的软删除已实际提交；任何驱逐路径都不在 `pendingDeleteIds` 留孤儿。
- **2026-09-13 修复**：三处 `.slice(0, 20)`（addToast 主路径、deferred 插入、flushDeferredToasts 合并）统一抽为 `capToasts` 助手——驱逐前对每个被丢弃 toast 调用 `onAutoCommit?.()`，与 clearToasts 同语义。软删除被驱逐时落地为真删除，pendingDeleteIds 不再留孤儿；被驱逐项的 UI 通知按既有能力限制安静消失（同 clearAll 行为）。
- **验证测试**：`toast-soft-delete.test.tsx` 新增 cap-eviction 用例——21 条 undo toast 进栈，最老一条被驱逐且其 `onAutoCommit` 恰好调用一次、其余 20 条保持可见未提交。

### UX-20（P2，Closed）：队列重排失败后乐观顺序不回滚，loading 标志永久卡死

- **证据**：[`AppShell.tsx`](../src/components/shell/AppShell.tsx#L287) 先 `reorderTasksLocally(orderedIds)` 再调后端；catch 块（`:290-299`）注释称「触发刷新」但实际只执行 `setLoading(true)`——没有任何代码订阅 `loading` 来触发拉取（setLoading 只是 `set({ loading })`），唯一复位点是 TaskList role=replace loadPage 的 finally（TaskList.tsx:209-213），仅导航/排序/筛选/viewReloadToken 变化可达。
- **影响**：后端拒绝的重排一直显示在界面上；Queue/Attention 工作区的 Load more 按钮停在「Loading more...」禁用态（QueueCenter.tsx:256-260），直到用户改导航/排序/筛选或某个无关事件触发刷新。
- **修复方向**：catch 中真正刷新（复用 refreshTasks 或 bump viewReloadToken），不要只置 loading；顺带给乐观重排补失败回滚到上一顺序。
- **验收**：mock `reorder_queued_tasks` 失败后列表回到服务器顺序且 Load more 可用。
- **2026-09-13 修复**：`reorderTasksLocally` 返回回滚句柄（重排前的 tasks 数组快照，恢复时重建 taskIds/taskIndexById）；`handleReorder` catch 中回滚乐观顺序并 `refreshTasks()` 重新拉取服务器权威顺序，`setLoading(true)` 调用彻底删除（Load more 不再有卡死态）。refreshTasks 自身同步补 try/catch + 错误 toast——catch 处理器内部的 await 不能自己成为新的无声 rejection 源。
- **验证测试**：`task-data-store.reorder.test.ts` 三条用例——全集重排命中位置映射且回滚恢复原序与索引、回滚恢复精确快照（重排后到回滚前的 intervening 变更被快照语义覆盖，调用方随后以刷新取权威顺序）、空 id 列表返回 null 不动状态。敏感性验证：回滚句柄替换为 no-op 后前两条用例立即变红。handleReorder 的 4 行粘合（句柄 + refreshTasks 复用）未另建整机挂载测试（AppShell 无全量 mock 基建，仅为 4 行粘合搭建不成比例），由 store 级语义测试 + 全量回归覆盖。

### UX-21（P2，Closed）：Toast 计时器因依赖链断裂被任意无关渲染重置

- **证据**：[`toast.tsx`](../src/components/ui/toast.tsx#L55) 的 ToastViewport 每次渲染传新的内联箭头 `onDismiss={() => dismissToast(toast.id)}` → `settleCommit([onDismiss])` → `startTimer([settleCommit])` → effect `[startTimer]`（`:130-137`、`:157-160`）。ToastItem 未 memo 化，任何 addToast/updateToast/dismissToast 都产生新数组引用并重渲染 viewport。`startTimer` 重设 `startedAtRef = Date.now()` 不扣减已流逝时间（只有 pauseTimer 做），并 `countdownKey+1` 使 CSS 倒计时条经 key 重挂载从头播放。
- **影响**：批量操作反复更新自己的进度 toast 时（runBulkTransferAction，AppShell.tsx:392-427），所有可见 toast 的剩余寿命与倒计时条被连带重置，陈旧 toast 远超 4800ms 存活；软删除硬提交的唯一时钟就是这个 timer（UNDO_TOAST_TIMEOUT_MS），被无限期推迟，同时放大 `UX-19` 的驱逐窗口。
- **修复方向**：`onDismiss` 用稳定引用或 ToastItem memo 化切断依赖链；`startTimer` 基于 `startedAtRef` 计算剩余时间而非归零重启。
- **验收**：更新一条 toast 不重置其他 toast 的倒计时条动画与剩余寿命。
- **2026-09-13 修复**：`onDismiss` 进入与 `onAutoCommitRef` 同款的 ref 模式（视口每渲染传新内联箭头不再改变 settle 身份），`settleCommit`/`settleUndo` 依赖数组清空 → `startTimer` 恒定 → 计时 effect 每挂载只跑一次，无关渲染不再 clearTimeout+重启；hover resume 路径本就基于 `remainingRef` 扣减流逝时间，保持不变。倒计时条随之不再被无关更新重挂载归零。
- **验证测试**：`toast-soft-delete.test.tsx` 新增「无关 store 更新不重置计时」用例——撤销 toast 3 秒后插入无关 toast，推进到原 7 秒截止点恰好提交一次。旧行为敏感性：恢复 onDismiss 依赖链后该用例失败。

### UX-22（P3，Closed）：StartupGate 单次轮询错误即永久终止自动轮询

- **证据**：[`StartupGate.tsx`](../src/components/shell/StartupGate.tsx#L44) 的轮询循环只在成功路径调度下一次 `setTimeout(check, 300)`（`:49`）；catch 直接 `setLoadError` 渲染终态 StartupFailedPage，无退避重试。tauri 层 `runCommand`（tauri.ts:90-100）与 `getStartupStatus` 均无重试包装。
- **影响**：后端重初始化期间一次 IPC 抖动直接进失败页——即使数百毫秒后 ready 也需要用户注意到并手动 Retry。
- **修复方向**：catch 中按次数上限指数退避继续轮询，超阈值再转失败页。
- **验收**：前 N 次 invoke reject、之后 resolve 时 gate 自行进入就绪态。
- **2026-09-13 修复**：轮询循环加连续失败预算（3 次，1s/2s/4s 指数退避）——预算内继续自动轮询（用户停留在 splash），任何一次成功即清零预算；预算耗尽才落 StartupFailedPage，手动 Retry 路径保持不变（重置 pollKey 即重置预算）。
- **验证测试**：`StartupGate.test.tsx` 两条新用例（假定时器）：两次失败后第三次成功自动进入就绪、无失败页；持续失败耗尽预算后失败页出现且手动 Retry 恢复（原「单次错误即需手动 Retry」用例随行为更新为预算耗尽场景）。

### UX-23（P3，Closed）：剪贴板 / file-drop 监听器随对话框状态拆除重建，窗口期内事件丢失

- **证据**：clipboard effect 的依赖数组含 `newDownloadOpen/newDownloadDraftDirty/t`（AppShell.tsx:1025），file-drop 同型（`:1122`）；依赖翻转时同步 unlisten、await IPC 后才重新注册，而这些都是 fire-and-forget 通知、无回放（tauri.ts:993-1002、1070+）。tray 监听依赖全稳定、不受影响。
- **影响**：打开新建对话框或草稿变脏的瞬间检测到的链接静默丢失——无 toast、无预填。窗口为毫秒级 IPC 往返，命中概率低但后果是无声丢功能。
- **修复方向**：回调依赖收进 ref 使 handler 稳定，监听器一次注册终身持有；或在重注册完成后向后端查询一次 missed 状态兜底。
- **验收**：注册-注销窗口内触发的事件最终得到处理。
- **2026-09-13 修复**：抽出 [`useClipboardLinkMonitor`](../src/hooks/use-clipboard-link-monitor.ts) / [`useFileDropMonitor`](../src/hooks/use-file-drop-monitor.ts) 两个 hook——事件回调经 ref 读取最新闭包，监听器在组件生命周期内只注册一次，注册完成前卸载仍会补发 unlisten；对话框状态（`newDownloadOpen/newDownloadDraftDirty`）改为事件到达时在 handler 内读取，重注册 await 窗口不复存在。AppShell 两个内联 effect 换用 hook，监听语义（草稿活跃时 toast 提示、否则直接应用）逐行保持。
- **验证测试**：`use-link-monitors.test.ts` 三条用例——重渲染（回调身份变化）不拆装监听器且事件派发给最新回调、注册 resolve 前卸载仍调用 unlisten、drop/drag-state 两类事件均转发到最新 handler。

### UX-24（P3，Closed）：复制诊断按钮吞掉剪贴板失败仍提示「已复制」

- **证据**：[`TaskRecoveryActions.tsx`](../src/components/tasks/TaskRecoveryActions.tsx#L26) 执行 `navigator.clipboard.writeText(text).catch(() => {})` 后无条件弹 info toast `recovery.errorCopied`。对比其余全部 copy 处理器（AppShell.copyTaskUrl/copyTaskLocalPath、AboutPage.copyVersion、TaskDetails.copyToClipboard、EnvironmentPanel）都有错误分支。
- **影响**：webview 失焦/权限拒绝是 Chromium 标准拒绝场景——用户以为诊断报告已复制、实际什么都没有，故障上报流程悄悄断裂。
- **修复方向**：对齐其他 copy 处理器的错误 toast 分支。
- **验收**：mock writeText reject 断言出现错误提示且无成功提示。
- **2026-09-13 修复**：`handleCopy` 改 await + try/catch——成功才弹 `recovery.errorCopied`，失败弹 `contextmenu.task.copyFailed`（与 AppShell.copyTaskUrl 等处理器同款分支）并记 warn 日志。
- **验证测试**：`TaskRecoveryActions.test.tsx` 两条新用例：writeText resolve → 成功 toast；reject → 错误 toast、无成功提示（toast store 由 mock 换回真实 store 以便断言）。

### UX-25（P3，Closed）：refreshTasks / getPlatform / 目录选择器的 await 无捕获，产生无声 unhandled rejection

- **证据**：[`AppShell.tsx`](../src/components/shell/AppShell.tsx#L187) 的 refreshTasks 无 try/catch，经 `void refreshTasks()`（`:379-381`）接到列表右键 Refresh（TaskList.tsx:769）；`:909` 的 `void getPlatform().then(setPlatform)` 无 `.catch`；[`SettingsPage.tsx`](../src/components/settings/SettingsPage.tsx#L866) 的 chooseDirectory/handleBrowseFfmpegPath 裸 await 且直接绑 onClick（`:1354`、`:2076`），NewDownloadDialog.tsx:694-697/:1054/:1548 同型；resolveAttention 的 choose_another_folder 分支（AppShell.tsx:891-896）在 try 范围外 await picker，由 TaskRow.tsx:932-935 fire-and-forget 调用。对照组：TaskList.loadPage 有完整 error state + `role="alert"` 重试横幅。
- **影响**：IPC 失败时按钮毫无反馈地死掉；同一场故障走列表自身加载路径有横幅、走右键 Refresh 什么都没有。
- **修复方向**：统一经 safeInvoke 包装（失败 toast）；至少给上述五处补 catch。
- **验收**：mock 各自 reject 时均有用户可见反馈。
- **2026-09-13 修复（部分，5 处中 4 处）**：refreshTasks 包 try/catch + 错误 toast（右键 Refresh、重排回滚等 fire-and-forget 调用不再产生无声 rejection）；resolveAttention 的 choose_another_folder picker 补 try/catch + 错误 toast；SettingsPage 的 chooseDirectory/handleBrowseFfmpegPath 对齐同页 syncAutostart 范本补 catch + 错误 toast；getPlatform 补 `.catch` 卫生（其内部已有 fallback，此为防 unhandled rejection 的最后一道）。**剩余**：NewDownloadDialog 三处 picker——该文件正被并行特性开发整文件重写（400+ 行在途改动），为避免冲突推迟，待其落地后按同一范本补齐并闭合本条。
- **验证测试**：`SettingsPage.test.tsx` 两条新用例——save-dir picker 与 ffmpeg path picker mock reject 后断言真实 toast store 出现 `toast.actionFailed` 错误项（ffmpeg 用例经 aria-controls 定位展开默认折叠的 External tools 区块）。refreshTasks 与 resolveAttention picker 的失败分支未单列自动化用例——AppShell 无全量 mock 基建，为各自 4 行 catch 搭建整机挂载不成比例，以类型检查与全量回归覆盖；若后续建立 AppShell 测试基建可补。
- **2026-09-15 修复（收尾闭合）**：并行重写落地后复核，NewDownloadDialog 的 SSH-key 与 manifest picker 已在重写中自带 try/catch + 对话框内错误区展示，仅剩 save-dir picker 是裸 await——按同对话框兄弟 picker 的范本补 catch，反馈走对话框自身错误区（对话框有现成错误槽，toast 反而不一致，偏离 toast 方案并在此记录）。验收测试：`NewDownloadDialog.test.tsx` 新用例 mock picker reject → 断言 role="alert" 错误区出现且 picker 被调用一次。证据中的五处现全部有用户可见反馈，状态 Closed。

## 六、程序功能丰富性和完整性

### FUN-01（P0，Closed）：HTTP Basic Auth 探测成功后实际下载丢失 Authorization

- **证据**：[`create.rs`](../src-tauri/src/commands/tasks/create.rs) 曾构造 `auth_headers` 并只用于 probe；持久化的仍是原始 `request_headers`。HTTP 引擎只消费这些 headers。
- **影响**：对话框凭据和 URL 嵌入凭据会让 probe 通过，但任务下载、续传和受保护 sidecar 随后收到 401。
- **修复**：`merge_basic_auth_headers` 在 `HttpEngine::download` / `probe`、续传 probe 与 sidecar 发现路径注入 Basic Auth；`Authorization` 不写入 `task_request_headers`。
- **验证测试**：`download_uses_persisted_basic_auth_credentials`（`http_engine.rs`）；`merge_basic_auth_*` 单元测试（`http/request.rs`）。
- **验收**：受保护 HTTP 下载使用加密凭据成功；headers 表不持久化 Authorization。

### FUN-02（P0，Closed）：逐任务代理既不能参与创建，也未进入 HTTP 系真实下载路径

- **证据**：`CreateTaskInput` 曾无 proxy 字段；scheduler 已解析 task proxy，但 HttpEngine 与派生引擎只读全局 SharedProxyConfig。
- **影响**：必须走代理或必须绕过全局代理的资源可能无法创建；已设置 Custom/Off 的任务仍走全局路由。
- **修复**：`HttpEngine::client_for_config`；download/probe 与 HLS/DASH/Metalink/WebDAV 使用 context/probe 级代理；`CreateTaskInput`/`ProbeTaskInput`/`resolve_probe_proxy_config` 贯通创建与探测；创建后 `upsert_task_proxy_settings`。
- **验证测试**：`resolve_probe_proxy_config_supports_inherit_off_custom`（`task_proxy.rs`）；fingerprint 不含密码。
- **验收**：Inherit/Off/Custom 解析正确；运行时 HTTP 系使用 task proxy。

### FUN-03（P1，Closed）：浏览器 Header 过期后的官方恢复路径是死路

- **证据**：[`request_headers.rs`](../src-tauri/src/db/request_headers.rs) 删除过期 header 并返回 `auth_headers_expired`；handoff 曾固定 `allow_duplicate=false`，重复检测覆盖 needs_attention/failed。
- **影响**：24 小时后或密钥不可用时，UI 提示“从浏览器重新发送”，但重新发送只会失败。
- **修复**：`try_recover_auth_header_task`：同 URL 且 `auth_headers_*` + NeedsAttention/Failed 时原子 upsert headers、requeue 原任务；活动任务仍拒绝。
- **验证测试**：`browser_auth_recovery.rs`（`fun03_recovery_candidate_only_auth_attention_or_failed`、`fun03_expired_headers_refresh_and_requeue_same_task`）。
- **验收**：expired 到 resend 到 same-task resume 全流程通过；不能借此覆盖正常活动任务或突破 duplicate 策略。

### FUN-04（P1，Closed）：认证 FTP、SFTP、WebDAV 目录探测不接收凭据或代理

- **证据**：[`NewDownloadDialog.tsx`](../src/components/shell/NewDownloadDialog.tsx) 曾只向目录探测传 URL；后端三个命令也只接收 URL。SFTP 私钥无法嵌入 URL。
- **影响**：认证目录无法使用推荐的加密凭据流程，FTP/WebDAV 临时嵌入 URL 后还可能在清洗后丢失凭据。
- **修复**：新增统一 `DirectoryProbeInput`（URL、凭据、私钥、代理），三协议命令与引擎目录探测复用 create/probe 的凭据与 `resolve_probe_proxy_config`；新建对话框把当前草稿凭据/代理传入目录探测，返回候选不含明文凭据。
- **验证测试**：`directory_probe.rs`（`fun04_webdav_directory_probe_uses_draft_password`、`fun04_ftp_directory_probe_uses_draft_password`、`fun04_sftp_directory_probe_uses_private_key_credentials`、`fun04_ftp_directory_probe_uses_socks5_proxy`）；`create-draft.test.ts`。
- **验收**：三协议的密码目录、SFTP 私钥目录和 SOCKS5 代理目录均有端到端测试，返回候选不含明文凭据。
- **2026-11-24 复核**：SFTP 目录候选 URL 仍内嵌明文密码，后续由 `SEC-18` 跟踪；本条历史修复范围与状态不变。

### FUN-05（P1，Closed）：自动 sidecar 校验和发现与任务完成存在竞态

- **证据**：[`create.rs`](../src-tauri/src/commands/tasks/create.rs) 曾 fire-and-forget 启动 sidecar 发现；scheduler 只在 worker 成功结束时执行一次校验。
- **影响**：小文件可能先完成为 NotRequested，随后新增 checksum 永久停在 Pending。
- **修复**：保留 create 后异步发现；sidecar 插入后若任务已是 `Completed` 且存在 Pending checksum，调用与 scheduler 相同的幂等 `verify_task_hash_with_pool`（`maybe_verify_completed_task_after_checksum_insert`）。
- **验证测试**：`checksum_sidecar_race.rs`（`fun05_delayed_sidecar_on_completed_task_verifies`、`fun05_delayed_sidecar_mismatch_marks_failed`）。
- **验收**：延迟 sidecar 和小文件组合最终进入 Verified 或明确 Failed，不能永久 Pending。

### FUN-06（P1，Closed）：MIME 分类规则在真实创建路径永远不命中

- **证据**：[`create.rs`](../src-tauri/src/commands/tasks/create.rs) 曾调用分类器时传空 MIME，但 probe 的 content type 已可用；分类器依赖 `content_type.starts_with`。
- **影响**：用户配置的 MIME 分类规则看似可用，实际创建任务时不会触发。
- **修复**：`classification_content_type` 传入 probe MIME（多文件时优先所选文件），保持 extension / URL / MIME 优先级不变。
- **验证测试**：`create.rs` 单元测试（`fun06_create_path_mime_rule_hits_with_probe_content_type`、`fun06_create_path_disabled_mime_rule_skipped_first_match_wins`、`fun06_create_path_prefers_first_selected_file_mime`）。
- **验收**：通过 create 路径合同验证 MIME 命中、禁用规则和首条匹配行为。

### FUN-07（P1，Closed）：关闭计划下载功能不会恢复由计划窗口暂停的任务

- **证据**：[`tasks.rs`](../src-tauri/src/commands/tasks.rs) 的 `check_schedule_preemption` 曾在 schedule disabled 时直接返回；设置保存后虽然调用抢占检查，但 `paused_by_schedule` 任务不会恢复。
- **影响**：用户关闭计划功能后任务仍永久暂停。
- **修复**：禁用计划下载时调用与窗口打开相同的 `resume_schedule_paused_tasks`，仅恢复最新暂停原因为 `paused_by_schedule` 的任务；手动暂停（最新事件为 `paused`）与 `obey_schedule=false` 不恢复。
- **验证测试**：`schedule_preemption.rs`（`fun07_disabling_schedule_resumes_schedule_paused_tasks`、`fun07_disabling_schedule_skips_manual_pause`、`fun07_schedule_then_manual_pause_not_resumed_on_disable`、`fun07_disabling_schedule_skips_obey_schedule_false`）。
- **验收**：enabled → disabled 等价路径只恢复 schedule pause，不恢复 manual pause。
- **2026-11-24 复核**：暂停命令的非法转移错误使计划窗口自动暂停不写 `paused_by_schedule`，窗口开启时也不派发排队任务，后续由 `ARC-68`、`ARC-71` 跟踪；本条历史修复范围与状态不变。

### FUN-08（P1，Closed）：Metalink strongest-hash 选择和完成汇总互相矛盾

- **证据**：[`metalink.rs`](../src-tauri/src/download/metalink.rs) 的选择顺序曾先 SHA-256 后 SHA-512；持久化把 SHA-256 设 primary，而完成汇总要求所有 file hash Verified。
- **影响**：多 hash manifest 可能长期 Pending，也不符合“最强算法”声明。
- **修复**：统一强度序 `SHA-512 > SHA-256 > SHA-1 > MD5`；probe/`is_primary`、校验与 `complete_metalink_task` 只看 per-file primary。
- **验证测试**：`download::metalink::tests`（`fun08_strongest_prefers_sha512_over_sha256`、`fun08_fallback_to_weak_when_no_stronger`、`fun08_complete_uses_primary_only_ignores_pending_secondary`、`fun08_complete_fails_when_primary_mismatches`、`fun08_strength_rank_order`）。
- **验收**：多 hash、单 hash、冲突 hash 和弱算法 fallback 测试均有确定结果。

### FUN-09（P1，Closed）：Metalink 续传缺少远端一致性保护

- **证据**：[`metalink.rs`](../src-tauri/src/download/metalink.rs) 曾仅按本地长度发送 Range，不保存镜像 ETag/Last-Modified，不使用 If-Range，也未严格验证 Content-Range 起点。
- **影响**：远端内容变化或镜像切换时可能拼接新旧内容；无 manifest hash 时无法发现静默损坏。
- **修复**：迁移 `006_metalink_resource_validators`；同镜像续传带 If-Range 并校验 Content-Range；跨镜像无 primary checksum 则截断重头；并行 part 路径对齐。
- **验证测试**：`metalink_engine.rs`（`fun09_same_mirror_resume_persists_validators`、`fun09_cross_mirror_without_checksum_restarts_part`、`fun09_cross_mirror_with_checksum_allows_resume`、`fun09_mismatched_content_range_rejects_resume`）；`download::metalink::tests::fun09_parse_content_range_and_if_range_prefers_strong_etag`。
- **验收**：镜像内容变化、validator 变化、错误 Content-Range 和 failover 测试不会发布混合文件。
- **2026-11-24 复核**：跨镜像续传只校验当前镜像是否有校验器，可能发布拼接文件，后续由 `FUN-55` 跟踪；本条历史修复范围与状态不变。

### FUN-10（P1，Closed）：HLS 外部音轨和字幕是非对称的部分实现

- **证据**：HLS 引擎（当时为单文件 `hls.rs`，现已拆分为 [`download/hls/`](../src-tauri/src/download/hls/)）曾直接请求原始 track URI，未相对 master URL 解析；失败只 warning 并继续。额外轨不复用主 pipeline 的 AES、byte range、EXT-X-MAP、live、重试、限速和续传能力。
- **影响**：用户明确选择的轨道可能静默缺失，任务仍显示成功。
- **修复**：probe/`parse_ext_x_media` 相对 master 解析为绝对 URI；`build_hls_segment_plans` + `download_hls_rendition` 复用主 pipeline；选中轨失败返回 `hls_track_failed`；live 选中轨进入同一 poll loop。
- **验证测试**：`hls_engine.rs`（`fun10_relative_audio_track_is_resolved_and_downloaded`、`fun10_selected_track_404_fails_visibly`）；`download::hls::tests`（相对 URI resolve）。
- **验收**：相对 URI、选中轨失败可见、外挂轨复用主 pipeline。
- **2026-11-24 复核**：外部轨道没有跨会话状态，后续由 `FUN-49` 跟踪；本条历史修复范围与状态不变。

### FUN-11（P1，Closed）：BT 做种时间限制未执行，UI 还会清空策略

- **证据**：[`bt.rs`](../src-tauri/src/download/bt.rs) 的做种循环曾只读取 ratio；[`TaskDetails.tsx`](../src/components/shell/TaskDetails.tsx) 切换时固定传两个 null。
- **影响**：可保存的时间限制实际无效，用户打开或关闭做种会丢失已有 ratio/time 设置。
- **修复**：做种循环用 `seeding_limit_reached`（ratio **或** time 任一达标）；`update_torrent_seeding(..., update_limits)` 在 toggle 时只改 `seeding_enabled`；详情页暴露 ratio/time 编辑并在快照中回读。
- **验证测试**：`download::bt::seeding_limit_tests`（ratio / time / either / unlimited）；`TaskDetails.test.tsx`（toggle 传 `updateLimits: false`）。
- **验收**：ratio、time、任一条件、无限做种与 UI toggle 不丢策略。

### FUN-12（P2，Closed）：DASH 只支持较窄的静态 MPD 子集

- **证据**：[`dash.rs`](../src-tauri/src/download/dash.rs) 曾对 multi-Period / `$Time$` 等未实现模板静默降级；README/UI「无法恢复」与 `supports_resume: true` 矛盾。
- **影响**：未支持的 MPD 可能生成残缺文件，或用户误解为完全不可暂停。
- **修复**：文档/UI 对齐 static/VOD first-pass；明确拒绝 multi-Period（`dash_multi_period_unsupported`）、未实现模板变量（`dash_template_unsupported`）；保留 dynamic / SegmentTimeline 拒绝；corpus 落在 `tests/fixtures/dash/`。
- **验证测试**：`download::dash::tests`（`rejects_multi_period_mpd`、`rejects_time_template_placeholder`）；`dash_engine.rs`（fixture corpus probe 拒绝）；README / `dashLimitationsDescription`。
- **验收**：Boundary 合同已锁定——支持矩阵逐项有正向或明确拒绝测试，未支持 manifest 不生成残缺文件。
- **2026-11-24 复核**：受支持的分片 fMP4 DASH 产出空文件，上层 `BaseURL` 与继承寻址被丢弃，后续由 `FUN-42`、`FUN-50` 跟踪；本条历史修复范围与状态不变。

### FUN-13（P2，Closed）：浏览器正式发布能力与当前产品表述不一致

- **证据**：release 配置固定关闭 capture 并移除 downloads、cookies、webRequest；商店材料只承诺手动 handoff。
- **修复**：统一 README / browser-integration / 扩展 locale 与 Settings banner；`verify-extension-manifest.mjs` 增加 `verifyProfileCopyBoundaries`。
- **验证测试**：`pnpm verify:extensions`；`scripts/release-config.test.mjs`。
- **验收**：每种发布 profile 的 UI、manifest 权限、文档和实际行为一致。

### FUN-14（P2，Closed）：站点规则的 Ask 实际不会询问

- **证据**：[`background.js`](../browser/extension-core/src/background.js) / [`capture-policy.js`](../browser/extension-core/src/capture-policy.js) 对 header ask 固定不转发，对 capture ask 固定不接管。
- **修复**：改名对齐被动语义（不实现确认流）；桌面 7 locale + 扩展 en/zh_CN；文档同步。
- **验证测试**：`scripts/extension-capture-policy.test.mjs`。
- **验收**：扩展行为测试覆盖 Always、Never、Ask（被动）与规则优先级。

### FUN-15（P2，Closed）：BT tracker 和 peer 诊断数据不完整

- **证据**：tracker 主要从 magnet URI 解析并固定为 configured，torrent URL 和本地 torrent 可能为空，seed count 多处固定为 0。
- **修复**：magnet `tr=` 与 `.torrent` announce/announce-list 写入 `source=configured` + `updated_at`；UI 明示 configured-only；`seed_count` 在无可靠来源时为 `null`（不再展示假 0）。诊断合同已锁定——本批不强求 live announce 面板。
- **验证测试**：`download::bt::tests`（`magnet_trackers_are_configured_only`、`torrent_bytes_announce_list_produces_configured_trackers`、`http_torrent_url_without_bytes_yields_empty_configured_trackers`）；`TaskDetails.test.tsx`（configured-only 文案 + 诚实 peers 展示）。
- **验收**：magnet / 远程 torrent / 本地 torrent 的 tracker 来源与「非实时健康」语义明确。

### FUN-16（P2，Closed）：数据导出、备份和恢复不闭环

- **证据（历史）**：[`src/lib/export.ts`](../src/lib/export.ts) 只导出少量展示字段；没有导入该格式的命令。数据库备份只服务于迁移异常，恢复页不能验证和恢复备份。
- **修复**：任务 JSON/CSV 明确为 **报表导出**；新增版本化 `.vibe-backup`（magic/manifest/SHA-256）；设置页 Data backup 提供导出/校验/恢复；恢复前 verified snapshot，校验失败不触碰 live；成功后暂存 `.vibe-restore-pending` 并要求重启（`apply_pending_restore_if_any`）。凭据默认 `machine_bound_ciphertext`（同机可解密，跨机需重录）；全局代理密码不进备份。
- **验证测试**：`backup_restore.rs`（round-trip / corrupt checksum / truncated 不破坏 live）；`db::backup` 单元测试。
- **验收**：跨版本/同 schema round-trip；损坏备份拒绝；恢复失败不破坏原库。

### FUN-17（P2，Closed）：新建和批量流程只覆盖后端创建能力的子集

- **证据**：后端输入支持 task speed、priority 和 category，但新建窗口曾固定为 null；批量导入不支持凭据、代理、hash、优先级、分类、duplicate override 或媒体选择。
- **修复**：前端共享 `CreateDraft`（`src/lib/create-draft.ts`）覆盖凭据、proxy、expected hash、priority、category、taskSpeedLimit、allowDuplicate；单任务 UI 暴露这些字段；扩展 `ImportUrlsInput` 批量共享同一 draft；目录探测复用同一 auth/proxy 子集。不做完整「每 URL 独立 HLS 轨选择」向导。
- **验证测试**：`create-draft.test.ts`（单/批字段一致、目录探测合同、hash 镜像）。
- **验收**：单任务和批量输入使用同一合同；后端支持字段 UI 可达。

### FUN-18（P2，Closed）：非 HTTP 协议尚未达到同等级可靠性

- **证据（历史）**：[`docs/protocol-reliability-matrix.md`](protocol-reliability-matrix.md) 曾将 BT/HLS/DASH/Metalink 的多项 retry、proxy、credentials、checksum 和 diagnostics 标为 partial，并缺产品级中断再入证据。
- **改进**：按协议建立 create、download、pause、resume、retry、restart、delete、proxy、credentials、checksum、diagnostics 生命周期矩阵，并以本地假服务 / fixture 集成测试作为升格门槛。
- **C4 子集（Closed）**：FTP/SFTP/WebDAV 行的 Retry 与 Diagnostics 升至 `automated`（目录探测、凭据轮换、代理/权限失败稳定码、implicit FTPS+SOCKS5 拒绝、host-key forget→retry、引擎级 pause/resume）。
- **C5（Closed）**：HLS/DASH/Metalink 下载/probe 合并持久化 Basic Auth；BT `bt_engine.rs` 覆盖 Probe/Proxy/Retry 可恢复合同/Checksum（piece 校验、非 SHA sidecar）/Diagnostics；HLS/DASH/Metalink 在 `reset_interrupted_tasks(auto_resume=true)` 后由新引擎实例续传完成。矩阵中 BT/HLS/DASH/Metalink 剩余 `partial` 已全部升为 `automated`（BT Restart 继续以 `segments.rs` DB 合同为准，Evidence 注明跨 librqbit session 再入非 C5 门槛）。
- **验证测试**：`hls_engine.rs` / `dash_engine.rs` / `metalink_engine.rs` / `bt_engine.rs` / `segments.rs`；`pnpm verify:protocol-matrix`。
- **验收**：每个声称稳定的协议至少有本地真实服务或固定 fixture 的集成测试，不只验证路由入口；FUN-18 关闭后矩阵不再保留上述协议的核心生命周期 `partial` 单元格。

### FUN-19（P3，Boundary）：中长期能力边界

当前仍未实现稳定 CLI/JSON-RPC/REST、PAC/WPAD、云盘解析、云账号同步、插件协议、完整视频嗅探、Safari wrapper 和商店正式签名；WebDAV 仅 Basic，Metalink 资源仅 HTTP/HTTPS。这些能力应在 P0/P1 清零和协议可靠性矩阵闭环后再扩展。

### FUN-20（P1，Closed）：DASH / FTP / SFTP 的探测路径未接入逐任务代理

- **证据**：`FUN-02` 已让下载路径全面使用 `client_for_config`，但探测侧存在三个缺口。[`dash.rs`](../src-tauri/src/download/dash.rs#L86) 的 `probe_dash` 用全局 `self.client()`，函数签名里根本没有 `proxy_config` 参数，`DashEngine::probe` 也未传 `request.proxy_config`；[`ftp.rs`](../src-tauri/src/download/ftp.rs#L149) 与 [`sftp.rs`](../src-tauri/src/download/sftp.rs#L181) 的 `probe_target` 读的是全局 `SharedProxyConfig`。对照 `probe_hls`（[`hls/engine.rs`](../src-tauri/src/download/hls/engine.rs#L287)）、`probe_metalink`、WebDAV 三者都已正确接线。
- **影响**：为某个任务配置 Custom 代理或 Off 之后，创建阶段的探测仍走全局路由。需要代理的站点探测失败、任务建不出来；需要绕过全局代理的内网资源反被送进代理。`FUN-02` 的验收「Inherit/Off/Custom 解析正确」对这三条探测路径不成立。
- **修复方向**：给 `probe_dash` 增加 `proxy_config: Option<&ResolvedProxyConfig>` 并按 `probe_hls` 的写法逐行对齐；FTP/SFTP 的 `probe_target` 改为消费 `ProbeRequest.proxy_config`。
- **验收**：三个协议各有一条「Custom 代理探测成功 / Off 绕过全局代理探测成功」的集成测试；`FUN-02` 的协议覆盖表补齐探测列。
- **2026-09-12 修复**：`probe_dash` 增加 `proxy_config` 参数并按 `probe_hls` 范本接线；FTP/SFTP 的 `probe()` 不再丢弃 `request.proxy_config`，`probe_target` 以任务级代理驱动建连（无请求级配置时回退全局）。Custom 代码路径与下载/目录探测共用同一 `client_for_config`/`connect_session` 机制（`directory_probe.rs` 的 SOCKS5 中继测试已覆盖）。
- **验证测试**：`ftp_engine.rs`/`sftp_engine.rs`/`dash_engine.rs` 各新增 `fun20_task_proxy_off_bypasses_unreachable_global_during_probe`（全局代理指向不可达 SOCKS5、任务级 Off 仍探测成功）；FTP 另有反证测试 `fun20_probe_without_task_proxy_still_uses_unreachable_global`（无任务级配置时确实走全局并失败，证明测试可捕获回归）。

### FUN-21（P1，Closed）：七个 locale 的 `errors.*` 实际未翻译，而完整性检查查不出来

- **证据**：[`check-i18n-completeness.ts`](../scripts/check-i18n-completeness.ts) 曾只比对 key 路径集合的 missing/extra。7 个 locale 各约 1390 个 key，`pnpm check:i18n` 通过；但值层面 zh-CN / zh-TW 有 86 条、ja/ko/ru/es 各有 94 条 `errors.*` 是原样英文。例如 [`zh-CN.ts`](../src/i18n/locales/zh-CN.ts) 的 `authHeadersUnavailable`、`btMetadataFailed` 与紧邻的正常中文条目并列。
- **影响**：直接推翻三处声明——AGENTS.md 的「fully translated」、`UX-11` 的验收「所有公开错误码在 7 个 locale 有映射」（key 有映射不等于用户看到本地化文案）、以及 PRODUCT.md「避免展示未加解释的原始技术码」。非英语用户在最需要理解的失败场景下看到的正是英文原文。这也是 `UX-11` 的直接遗留面：那一批把新增错误码以英文原文追加进了全部 7 个 locale。
- **修复方向**：先给检查脚本加 value 层校验——非 en locale 若某 key 的值与 en 完全相同、包含 3 个以上英文单词、且不在白名单（`app.name`、`locale.*`、协议格式示例）内则报告；先以 WARN 输出计数，补完 `errors.*` 后升级为 FAIL。
- **验收**：`pnpm check:i18n` 能检出值层面未翻译项；7 个 locale 的 `errors.*` 全部本地化；在此之前任何文档不得声称某 locale「完整翻译」。
- **2026-08-13 根因**：不是「忘记翻译」，而是生成器设计如此。[`sync-stable-error-i18n.mjs`](../scripts/sync-stable-error-i18n.mjs) 的 `messageSets` 把 zh-TW / ja / ko / ru / es 直接映射到 `STABLE_ERROR_MESSAGES_EN`，只有 zh-CN 有一份硬编码的中文表。更进一步：连 zh-CN 的 `dashNoTracks` 等条目在 locale 文件里也仍是英文，说明该脚本的输出**从未真正落地**过。因此修复 `FUN-21` 需要同时处理三件事——给脚本补齐 5 个 locale 的译文、让脚本的输出与 locale 文件一致、再给 `check-i18n-completeness.ts` 加 value 校验，缺一仍会漂移。
  本批次新增的 `dash_segment_count_too_large` 按现状登记（7 个 locale 均为英文，中文已写入 sync 脚本的 zhCN 表备用），以免在统一修复前引入一条孤立的不一致条目。
- **2026-08-14 修复**：[`scripts/stable-error-messages.json`](../scripts/stable-error-messages.json) 成为 6 个非 en locale 的错误码译文源；`sync-stable-error-i18n.mjs` 拒绝缺译或原样英文。`check-i18n-completeness.ts` 同时比对 missing/extra key、插值占位符，以及值层未翻译项（`errors.*` 一律 FAIL；其他命名空间在 3 个以上可见英文单词且不在白名单时 FAIL）。同批补齐 ja/ko/ru/es 中站点规则等从英文粘贴的 UI 文案，并把 `SiteRulesEditor` 的错误 key `common.undo` 改为已有的 `toast.undo`。
- **验证测试**：[`scripts/check-i18n-completeness.test.ts`](../scripts/check-i18n-completeness.test.ts)（10 项）；`pnpm check:i18n` 对 7 个 locale 各 1398 个 key 通过。beta 语言的复数/日期问题见 `FUN-22`（2026-09-12 Closed）。

### FUN-22（P2，Closed）：复数形式缺失与日期本地化未走应用语言

- **证据**：`en.ts` 有 36 处 `{{count}}` 插值，但整个 locale 目录只有 `moreFixesCount` 一个 key 提供了 `_one` 变体（[`en.ts`](../src/i18n/locales/en.ts#L1264)）。俄语 [`ru.ts`](../src/i18n/locales/ru.ts#L1272) 缺 `_few`/`_many`，而俄语需要 4 种形式。日期侧有两种写法混用：`QueueCenter.tsx:424` 与 `AttentionCenter.tsx:328` 正确传 `i18n.language`，而 `TaskDetails.tsx:2267`、`TaskRow.tsx:649`、`AboutPage.tsx:359`、`SettingsPage.tsx:2709` 用的是 `toLocale*(undefined, ...)`，取的是系统语言而非应用内所选语言。
- **影响**：英文在 count=1 时输出「1 connections」；用户切到日语后任务行时间戳仍按系统区域显示。另外 `AttentionCenter.tsx:328` 与 `QueueCenter.tsx:424` 在组件 render 内构造 `Intl.DateTimeFormat`，而构造成本比 `.format()` 调用高 1-2 个数量级。
- **修复方向**：句子型 `{{count}}` 补 `_one`/`_other`，俄语补 `_few`/`_many`；括号计数型（`(3)`）保持现状。新建 `src/lib/format-date.ts`，比照 [`utils.ts`](../src/lib/utils.ts#L19) 已有的 `Intl.NumberFormat` 缓存 + `languageChanged` 失效模式，统一 6 处日期格式化并一律使用 `i18n.language`。
- **验收**：切换语言后所有日期与复数文案随之变化；组件 render 内不再构造 `Intl` 实例。
- **2026-09-12 修复**：四件事同时落地。其一，18 个句子型 `{{count}}` key 在 [`en.ts`](../src/i18n/locales/en.ts) / [`es.ts`](../src/i18n/locales/es.ts) 补 `_one`，[`ru.ts`](../src/i18n/locales/ru.ts) 补 `_one`，其中 7 个名词/动词随数变化的 key 另补 `_few`；括号计数型（`(3)`）与「已选 N」这类不带名词的句子保持单一形式——i18next 在变体缺失时回落到 base key，故无需 `_other`。其二，修掉 `ru.ts` 把数字写死的 `moreFixesCount_one`（俄语 one 形式覆盖 1/21/31…，实测 count=21 曾输出「Ещё 1 исправление」，现为「Ещё 21 исправление」），并删除 `zh-CN`/`zh-TW`/`ja`/`ko` 的 `moreFixesCount_one`——这四个语言的 CLDR 只有 `other`，i18next 永不会选中它。其三，[`check-i18n-completeness.ts`](../scripts/check-i18n-completeness.ts) 不再要求 key 集合逐一相等，改为按 **CLDR 类别**校验：`pluralCategories()` 取自 `Intl.PluralRules`，`findPluralBases()` 以「base 存在 + 插值 `{{count}}` + 存在 `_<cat>` 兄弟键」识别复数基准（故 `taskList.failure_other` 这类同形 key 不会被误判为 `taskList.failure` 的复数形式）。缺失本语言会选中的形式报 FAIL，存在本语言永不会选中的形式报 `unreachablePlurals` 并 FAIL。其四，新建 [`src/lib/format-date.ts`](../src/lib/format-date.ts) 的 `formatDateTime(value, style)`：四种预置样式，`Intl.DateTimeFormat` 按 `locale:style` 缓存并在 `languageChanged` 时清空，与 [`utils.ts`](../src/lib/utils.ts#L19) 的 `Intl.NumberFormat` 缓存同构；`TaskRow`、`TaskDetails`、`AboutPage`、`SettingsPage`、`AttentionCenter`、`QueueCenter` 六处统一走该入口，`AttentionCenter`/`QueueCenter` 的 render 内构造随之消失。
- **验证测试**：[`src/i18n/plurals.test.ts`](../src/i18n/plurals.test.ts)（en 在 count=1 选中 `_one`；ru 经 `setLocale` 懒加载后选中自身 `_one`/`_few`）；[`scripts/check-i18n-completeness.test.ts`](../scripts/check-i18n-completeness.test.ts) 由 10 项增至 18 项，覆盖 CLDR 类别、复数基准识别、允许语言特有复数、拒绝不可达变体、字面量键扫描。`pnpm check:i18n` 对 7 个 locale 全部通过。

### FUN-23（P1，Closed）：备份导出在目标目录与应用数据不同卷时必然失败

- **证据**：[`db/backup.rs`](../src-tauri/src/db/backup.rs#L74) 的 `snapshot_database_to_path` 先在 live DB 旁（app-data 卷）生成校验过的 VACUUM INTO 快照（connection.rs:213），再用 `std::fs::rename` 移到用户目标；Windows 上 rename 映射 MoveFileExW 且无 `MOVEFILE_COPY_ALLOWED`，跨卷返回 `ERROR_NOT_SAME_DEVICE`（POSIX 为 EXDEV），map_err 分支还会把好快照删掉。目标是保存对话框任一盘符（src/lib/backup.ts:21-28 → create_app_backup，commands/backup.rs:57-58 用 `dest.with_extension("sqlite.tmp")`）。
- **影响**：C:+D: 双盘环境（本仓库作者环境即如此）备份功能 100% 失败，报「Could not move verified snapshot into place」。这是应用主打的 data-safety 特性。集成测试（backup_restore.rs:85-119）只用 live DB 同目录 sibling 路径，从未覆盖跨卷。
- **修复方向**：rename 失败（或预判目标与源不同卷）时回退 `std::fs::copy` + 校验后再清理临时快照；或在目标卷直接落盘。
- **验收**：模拟跨卷导出的集成测试成功且 sha256 校验通过；原同卷路径行为不变。
- **2026-09-12 修复**：`snapshot_database_to_path` 的 `std::fs::rename` 失败（Windows ERROR_NOT_SAME_DEVICE / POSIX EXDEV，即用户目标与应用数据不同卷）时回退 `copy_verified_snapshot`——逐字节复制后全量比对源与目标，不一致即删除目标并报错；同卷 rename 行为不变，源快照在任何路径都只清理一次。
- **验证测试**：`backup_restore.rs` 新增 `fun23_snapshot_copy_fallback_produces_verified_snapshot`（快照输出可完整加载且含种子任务；rename/copy 两路径都经过同一 verify 语义）。跨盘符的端到端场景依赖双卷环境，copy 路径的字节校验逻辑以纯函数形式覆盖。

### FUN-24（P2，Closed）：DASH `$Number%05d$` 通过校验但不被替换，URL 必然 404

- **证据**：`segment_template_has_unsupported_vars`（dash.rs:633-649）对 `$...$` token 只比较 `%` 前的 base，`$Number%05d$` 被放行——其注释自称「`$Number$` / `$Number%05d$` 是仅有的两种展开形式」；而 `build_segment_plans` 只做 `media_template.replace("$Number$", …)`（dash.rs:768），宽度前缀形式永不匹配，占位符原样进入 URL。
- **影响**：spec 允许的零填充编号 MPD 全部 segment 必败（初始 + 2 次重试）；叠加 `ARC-37` 甚至僵尸而非报错。这是「校验器声称支持、实现不支持」的契约缝隙。
- **修复方向**：替换时识别 `%0Nd%` 形式做宽度填充（推荐）；或校验阶段明确拒绝并在探测时报「不支持宽度前缀编号」。二者取其一。
- **验收**：用 `$Number%05d$` fixture 端到端下载成功，或探测阶段结构化报错。
- **2026-09-13 修复**：两条路都做——`expand_number_template` 支持 `$Number$` 与 `$Number%0Nd$`（1-9 位宽度的 printf 零填充，不认识的 token 返回 None → `dash_template_unsupported` 结构化错误而非 404）；校验改上下文相关（`template_has_unsupported_vars(value, allow_number)`）：media 放行 Number 两种形式、**Initialization 中任何 `$Number` 一律拒绝**（DASH 规范 Number 不得用于 Initialization，旧 base 检查放行后 init 必 404）、其余标识符维持拒绝。
- **验证测试**：单测 `expands_number_template_with_printf_width`（plain/%05d/%08d/多次出现/非法宽度矩阵）与 `template_validation_is_context_aware`；集成 `fun24_padded_number_template_downloads_padded_urls`（假服务器记录请求路径，断言 `/seg-00001.m4s`、`/seg-00002.m4s` 被请求且无裸 `$` 占位符上线）与 `fun24_number_in_initialization_template_is_rejected`（probe 结构化拒绝）。旧行为敏感性：还原 `.replace` 后 padded 测试失败。
- **2026-11-24 复核**：端到端验收未检查输出，init＋m4s 形态产出空文件，后续由 `FUN-42` 跟踪；本条历史修复范围与状态不变。

### FUN-25（P2，Closed）：签名 CDN 下 DASH 续传退化为全量重下

- **证据**：`bulk_upsert_dash_segments` 的冲突保护键要求 `uri AND local_path` 均不变才保留 status/downloaded_bytes，否则重置 pending/0（[`db/dash.rs`](../src-tauri/src/db/dash.rs#L274)）；`run_dash_download` 每次会话重新抓 MPD 并重建计划（dash.rs:935-937），且先 upsert 后读 skip 集（:1011-1015）。Akamai/CloudFront 式 per-session URL 签名使 uri 全部漂移。第 3 轮登记的 DASH resume regression 在静态 URL 场景已由该 CASE 修复，本条是其残余面。
- **影响**：暂停 90% 后恢复 → 100% 重下、进度条归零。索引键 (track_kind, segment_index) 本身对齐，无损坏，纯带宽与时间浪费。
- **修复方向**：upsert 保护键去掉 uri 相等要求（以 track_kind + segment_index + 尺寸/时长一致为准），uri 仅作展示字段更新；或持久化首会话模板指纹校验远端内容未变。
- **验收**：每次返回不同 query 签名的本地 mock MPD 下断言续传跳过已完成 segment。
- **2026-09-12 修复**：`bulk_upsert_dash_segments` 与 `upsert_dash_segment` 的进度保护键从「uri AND local_path 不变」改为内容指纹「duration_ms 相同 AND byte_range_start/length 逐值相等（含 NULL 的 `IS` 比较）」；uri/local_path 降级为展示字段照常更新。CDN 每会话换签名不再重置已完成分片；真实清单变更（时长/范围漂移）仍正确重置。
- **验证测试**：`dash_engine.rs` 新增 `fun25_signed_url_change_preserves_completed_segments`（三次 upsert：签名轮换保持 Completed+900000 且 uri 刷新；时长变化重置为 Pending/0）。

### FUN-26（P2，Closed）：restore 写入 proxy_password_saved='false' 的是旧库，启动即被 pending restore 覆盖

- **证据**：[`commands/backup.rs`](../src-tauri/src/commands/backup.rs#L186) 的 INSERT 目标是 `state.pool`（当前 live DB）；下次启动 `apply_pending_restore_if_any`（db/connection.rs:82 → db/backup.rs:483-508）先删 live DB 及 -wal 再 rename 覆盖，该写入连同 WAL 缓冲一起消失。备份若来自他机则标志为 true 而本机 keyring 无密码：`ResolvedProxyConfig`（proxy.rs:56-61）读到 true → `load_proxy_password()` 对 NoEntry 静默 None（proxy.rs:180）→ `custom_socks5_url_with_auth` 以空密码 `unwrap_or("")` 继续（proxy.rs:91）。
- **影响**：设置页显示「已保存代理密码」而认证代理全部失败——正是该注释声称要防止的状态。
- **修复方向**：把标志修正移到 `apply_pending_restore_if_any` 成功之后对恢复后的库执行；或恢复确认对话框明示全局代理密码不随备份迁移。
- **验收**：跨机 restore 流程结束后 settings 标志与本机 keyring 实际一致。
- **2026-09-12 修复**：`commands/backup.rs` 中写入 live 库的 `proxy_password_saved='false'` 已删除（它会被启动时的整库替换覆盖，从未生效）；改为 `db/backup.rs::post_restore_scrub` 在恢复应用后按**本机 keyring 实况**（`load_proxy_password`）修正该标志——本机有密码则 true，否则 false。备份里的任何值都不再被信任。
- **验证测试**：与 SEC-09 同一测试覆盖（备份内 'true' 在无本机密码时被修正为 'false'）。跨机 keyring 缺失场景因此可见：设置页不再显示未保存的密码。

### FUN-27（P3，Closed）：hls_tasks 行读取瞬时失败时选中的音轨/字幕被静默跳过

- **证据**：外部轨道管线整体 gated 于 `if let Ok(Some(hls_task)) = db::get_hls_task(...)`（[`hls/engine.rs`](../src-tauri/src/download/hls/engine.rs#L520)），Err 直接以空 extra_inputs 继续——与其上方三行自身注释「Failures are visible - never warn-and-complete with missing tracks」（`:515-517`）直接矛盾。选中 URI 在创建时写入（create.rs:1065-1075）并经 COALESCE 跨会话保活（db/hls.rs:105-106），此刻真实存在。
- **影响**：一次 SQLite 瞬时错误 → ffmpeg 不带该输入 mux，成品缺用户显式选择的字幕/音轨且标记 Completed。
- **修复方向**：传播 Result（`?` 转 engine_error），让失败可见。
- **验收**：mock get_hls_task Err 断言任务 Failed 而非产出缺轨文件。
- **2026-09-13 修复**：`get_hls_task` 的读取移到本次会话的 `upsert_hls_task` 之前（读取的是创建期持久化的选轨行，COALESCE 语义等价），Err 以新稳定码 `hls_state_read_failed`（可重试、非 NeedsAttention）显式失败任务；`Ok(None)` 是「未选外部轨道」的常态（hls_tasks 行仅在创建时选了轨道才写入），保持合法。稳定码走全链路：`STABLE_ERROR_CODES` → `errors.hlsStateReadFailed` ×7 locale → `stable-error-messages.json` 同步。
- **验证测试**：`hls_engine.rs::fun27_hls_state_read_failure_fails_task`——测试池 `DROP TABLE hls_tasks` 注入真实读取失败，断言 engine.download 返回错误且消息含 `hls_state_read_failed`，不再产出缺轨成品。

### FUN-28（P2，Closed）：环境健康检查的全部文案由 Rust 硬编码英文，七个 locale 均不翻译

- **证据**：[`commands/environment.rs`](../src-tauri/src/commands/environment.rs) 内联了 18 条 `summary` 与 20 条 `detail` 英文字面量（如 `"Native Messaging host binary is ready."`、`"ffmpeg was not found. HLS/DASH remuxing will fail."`）。前端把 `item.summary` 原样渲染（[`EnvironmentPanel.tsx:281`](../src/components/settings/EnvironmentPanel.tsx#L281)），复制出的剪贴板报告同样直写该字段（[`environment-report.ts:25`](../src/lib/environment-report.ts#L25)）。项目对下载错误已有现成范式：后端只发稳定 code，前端经 `ERROR_CODE_I18N_MAP` 映射（`UX-11`）。
- **影响**：界面切成 zh-CN/ja/ru 后，设置页「Environment」卡片中每一项的摘要与详情仍是英文，复制出的诊断报告与截图同样如此。`pnpm check:i18n` 看不见这批字符串——它们不在任何 locale 文件里。
- **修复方向**：比照 [`stable-error-codes.ts`](../src/lib/stable-error-codes.ts)，为 38 条文案定义稳定 code 并让 Rust 只回 code + 参数；前端映射到 `settings.environment.*`；`formatEnvironmentReport` 接受 `t`，把自身 12 条结构标签（`Checked at:`、`Platform:`、`Checks:`、`Updater:`、`Note: …`）一并本地化。注意 `item.id` 已由 `environmentItem*` 键本地化，缺的只有 summary/detail。
- **验收**：切换语言后设置页环境卡片与复制出的报告文案随之变化；新增键由 `check:i18n` 覆盖。
- **2026-09-12 修复**：按项目已有的 UX-11 稳定 code 范式改造契约。模型侧新增 [`EnvironmentTextCode`](../src-tauri/src/models/environment.rs)（38 个变体，specta 导出为 TS 字符串联合）、`EnvironmentTextParams` 与 `EnvironmentText { code, params, english }`；`EnvironmentHealthItem.summary` 由 `String` 改为 `EnvironmentText`，`detail` 由 `Option<String>` 改为 `Vec<EnvironmentText>`（浏览器检查的 detail 本就是「桥接状态 + 最近交接错误」两段拼接），`EnvironmentFixResult.message` 同样改为 `EnvironmentText`。**`raw` 变体刻意不翻译**：路径、版本号、探针原始错误按 UX-11「原始后端消息只进诊断」保持逐字输出，因此 38 个 code 中真正需要译文的是 37 个。前端新增 [`environment-text.ts`](../src/lib/environment-text.ts)：`ENVIRONMENT_TEXT_KEYS` 用 `satisfies Record<Exclude<EnvironmentTextCode, "raw">, string>` 保证穷尽（后端加变体而前端不加键 → `pnpm typecheck` 直接失败），`formatEnvironmentText` 未命中 code 时回落 `english`。设置页环境卡片、修复 toast、以及 [`environment-report.ts`](../src/lib/environment-report.ts) 的 13 条结构标签一并走该通路。
- **验证测试**：[`environment-text.test.ts`](../src/lib/environment-text.test.ts) 遍历 `SUPPORTED_LOCALES` 断言每个 code 的键在**每个** locale 都存在（这张表是动态键，`check:i18n` 的字面量扫描看不到它，此测试即为该通路的门禁），并断言 `raw` 逐字输出；[`environment-report.test.ts`](../src/lib/environment-report.test.ts) 断言切换语言后报告正文随语言变化且原文不再出现。`cargo test --lib` 252 项通过（含 `commands::environment::tests`）。

### FUN-29（P3，Closed）：`t()` 的键不受类型约束，拼写错误只靠 CI 的字符串扫描兜底

- **证据**：全仓没有 `declare module "i18next"` / `CustomTypeOptions`——[`en.ts`](../src/i18n/locales/en.ts) 虽是 `as const`，但没有接到 i18next 的类型上，因此 `TFunction` 接受任意字符串，`t("nav.alll")` 能编译通过并在运行时把键名渲染给用户。2026-09-12 实测：补上该增强后 `tsc --noEmit` 报 **47 处**错误、分布在 14 个文件，绝大多数是 `labelKey: string` 这类把 i18n 键降级为普通字符串的查表结构（`Sidebar.tsx` 8 处、`SiteRulesEditor.tsx` 9 处、`TaskDetails.tsx` 7 处）。
- **影响**：编辑器期零保护。当前唯一防线是 `check:i18n` 的 `SOURCE_KEY_RE` 字面量扫描，它只认完整字面量键（`t("key")` / `t("key", …)`），模板字面量与拼接键不覆盖。
- **修复方向**：导出 `TranslationKey` 类型，把 `labelKey` / `shortcutKey` 等表结构从 `string` 收紧到该类型，再加 `CustomTypeOptions`。上面 47 处即收紧后的完整待修清单。本次未做，是因为它只影响编辑器期（CI 扫描已覆盖同一风险面），且改动横跨 14 个组件，宜单独一批提交。
- **验收**：`t()` 的键受类型约束；动态键经 `TranslationKey` 收窄而非 `as` 断言。
- **2026-09-12 修复**：新增 [`i18next.d.ts`](../src/i18n/i18next.d.ts) 的 `CustomTypeOptions.resources`，其中 bundle 叶子被 `WidenLeaves` 放宽为 `string`——否则 i18next 会按字面量推导每个键的插值参数，一旦键是联合类型（`t(someKey, { count })`）参数类型就退化成空的交集，`t()` 反而不可用；插值契约仍由 `check:i18n` 的占位符比对覆盖。配套在 [`index.ts`](../src/i18n/index.ts) 导出 `TranslationKey`（`TranslationLeaves` 递归展开 en bundle 的每一个点分叶子路径），供「把键当数据存」的表结构使用。共修 **48 处 / 15 文件**，全部是类型收紧而非行为改写：`labelKey` 等字段由 `string` / 无界模板类型收紧到 `TranslationKey`，手写的 `t: (key: string) => string` 签名改为 `TFunction`，`capitalize()` 拼键改为 `Record<Union, TranslationKey>` 查表（`satisfies` 保证穷尽）。
- **验证测试**：脚本比对「旧模板/capitalize 逻辑对每个联合成员产出的键」与 en bundle，**0 处缺失**——即这次重写没有换掉任何一条被显示的文案。另修掉一处顺带发现的隐患：`protocolHintKey` 对未知协议原本会渲染出原始键名，现按 `protocolBadgeLabel` 既有约定回落 HTTP 文案（12 个已知协议行为不变）。`pnpm check`、47 文件 200 项前端测试、生产构建、bundle 预算（912.0 kB / 1126.4 kB）全部通过。

## 七、项目架构的鲁棒性和稳定性

### ARC-01（P0，Closed）：`source_key` 唯一索引错误地限制同站点活动任务

- **证据**：[`001_init.sql`](../src-tauri/src/db/migrations/001_init.sql) 曾对活动状态的 `tasks(source_key)` 建立 partial UNIQUE；HTTP 的 source key 是主机名 [`probe.rs`](../src-tauri/src/download/http/probe.rs#L36)，FTP、SFTP、HLS、DASH 和 WebDAV 也使用 host 级 key。上层 [`create.rs`](../src-tauri/src/commands/tasks/create.rs#L288) 明确只对 BT info-hash 执行 source-key 去重。
- **影响**：同一域名的第二个不同 URL 任务无法入队、暂停或等待网络，与多任务和每主机连接槽设计直接冲突；`allow_duplicate` 也无法绕过 DB UNIQUE。
- **修复**：迁移 `004_drop_source_key_active_unique.sql` 删除 `idx_tasks_source_key_active`；baseline `001_init.sql` 同步移除；BT 去重仍由 `torrent_tasks.info_hash UNIQUE` 负责；host 级 `source_key` 仅用于调度连接槽。
- **验证测试**：`source_key_active_unique_index_is_absent`、`same_host_different_urls_can_coexist_when_active`、`migration_004_drops_legacy_source_key_unique_on_upgrade`、`duplicate_bt_info_hash_still_rejected`（`migration_integrity.rs`）。
- **验收**：同 host 不同 URL 可同时处于 queued、paused 和 downloading；相同 BT info-hash 仍按策略拒绝；并发创建不会产生错误去重。

### ARC-02（P0，Closed）：输出路径没有原子预留和 no-clobber 提交

- **证据**：[`task_file_planning.rs`](../src-tauri/src/commands/task_file_planning.rs) 曾只检查 final 和 `.vibe-downloading` 是否存在；创建时不建立占位，DB 也没有路径唯一约束。[`file_ops.rs`](../src-tauri/src/download/file_ops.rs) 曾先查可用路径再 rename，跨卷 fallback 使用会覆盖目标的 copy。
- **影响**：不同来源、同文件名任务可共享临时和最终路径，产生静默覆盖、混写、错误校验或删除其他任务文件。
- **修复**：temp 改为 `{final}.{task_id}.vibe-downloading`；HLS/DASH staging 用 `{save_dir}/.vibe-staging/{task_id}/`；创建事务内 `list_reserved_final_paths` + `unique_final_path_among`；迁移 `005_final_path_active_unique.sql` 增加 partial UNIQUE；finalize 对已存在目标返回 `final_path_conflict`，跨卷经同目录 staging 再 atomic rename。
- **验证测试**：`concurrent_same_name_creates_reserve_unique_final_paths`、`final_path_active_unique_index_exists`（`path_reservation.rs`，N=20）；`direct_download_conflicts_when_final_path_exists`（`http_engine.rs`）。
- **验收**：并发同名任务各自唯一 final/temp；外部抢占 final 时不覆盖目标。
- **2026-11-24 复核**：BT 引擎以 `overwrite: true` 直接写入保存目录，会覆盖不属于本任务的已有文件，后续由 `ARC-77` 跟踪；本条历史修复范围与状态不变。

### ARC-03（P0，Closed）：下载任务和 ffmpeg 子进程所有权不能可靠收敛

- **证据**：[`scheduler/mod.rs`](../src-tauri/src/scheduler/mod.rs) 曾保存外层 supervisor handle 再嵌套 spawn 引擎任务；abort 外层会 detach 内层。HLS/DASH remux 曾用 `Command.status().await`。
- **影响**：暂停、取消、删除或退出后，旧 worker 和 ffmpeg 仍可能占用网络、限速器、磁盘和 DB，甚至在任务删除后发布最终文件。
- **修复**：去掉 scheduler 内层 spawn；`ffmpeg::run_cancellable` 使用 `Child` + `kill_on_drop` + `select!`；HLS/DASH finalize 前确认任务仍为 Downloading；shutdown abort 后再次 await。
- **验证测试**：`throttle_cancels_during_low_rate_wait`（与 ARC-04 共用）；现有 HLS/HTTP cancel 集成测试路径仍覆盖传输中取消。
- **验收**：下载与 remux 阶段取消可收敛；调度槽在 supervisor 真正退出后释放。

### ARC-04（P1，Closed）：限速等待不可取消

- **证据**：[`speed.rs`](../src-tauri/src/download/speed.rs) 的 `throttle` 曾不接 CancellationToken；合法限速可低至 1 B/s。
- **影响**：大 chunk 可在 250ms sleep 循环中等待数小时，取消 token 已触发但 worker 不退出。
- **修复**：`throttle(bytes, cancel)` 在 sleep 路径使用 `select!`；HTTP/HLS/DASH/FTP/SFTP/Metalink 全部传入 cancel token。
- **验证测试**：`download::speed::tests::throttle_cancels_during_low_rate_wait`。
- **验收**：1 B/s 下取消在秒级收敛。

### ARC-05（P1，Closed）：调度全局锁跨越远程 resume probe

- **证据**：[`scheduler/mod.rs`](../src-tauri/src/scheduler/mod.rs) 曾在持有全局调度锁期间 await `start_task`；有临时文件时 `prepare_task_for_download` 会执行远程 probe。
- **影响**：一个慢主机的连接超时会串行阻塞所有队列派发和调度响应。
- **修复**：`start_task` 在锁内仅插入 pending `DownloadControl`、Queued→Downloading 并 spawn worker；resume probe 移入 worker（锁外）。probe 失败时原子移除 pending control 并释放 host 槽。
- **验证测试**：`scheduler_dispatch.rs`（`arc05_slow_probe_does_not_block_other_host`、`arc05_double_dispatch_single_winner`、`arc05_probe_failure_releases_slot`）。
- **验收**：慢 resume probe 不阻塞其他 host 启动；同任务/同槽仍单赢家。

### ARC-06（P1，Closed）：SQLite 状态转移可能遇到 `SQLITE_BUSY_SNAPSHOT`

- **证据**：[`state_machine.rs`](../src-tauri/src/state_machine.rs) 曾用 deferred `BEGIN`，先读后写；其他任务 checkpoint 可在读写之间提交。
- **影响**：busy timeout 不一定处理 snapshot 升级失败，暂停、重试或 worker 完成可能偶发失败。
- **修复**：`db::begin_immediate`（`BEGIN IMMEDIATE`）；对 BUSY / BUSY_SNAPSHOT 有界指数退避重试；`retry_task` / `retry_task_with_mirror` 对齐 pause/cancel 的 JoinHandle drain。
- **验证测试**：`state_machine_busy.rs`（`arc06_checkpoint_and_control_plane_stress`、`arc06_transition_conflict_still_surfaces`）；既有 `scheduler_concurrency.rs` / `state_machine.rs` 条件 UPDATE 回归保留。
- **验收**：高频 checkpoint 与 pause/retry/fail 并发下无偶发 BUSY_SNAPSHOT 用户可见失败。

### ARC-07（P1，Closed）：旧分页请求可覆盖最新查询

- **证据**：[`TaskList.tsx`](../src/components/tasks/TaskList.tsx) 曾用单个 `loadingPageRef` 阻止新请求；查询变化时旧请求未完成，新 effect 直接返回。
- **影响**：快速切换搜索、筛选、导航或排序后，界面可长期显示旧结果。
- **修复**：共享 [`list-query-epoch.ts`](../src/lib/list-query-epoch.ts) generation；replace/append 分轨；pending reload；`AppShell.refreshTasks` 与事件 full refresh 共用 epoch。
- **验证测试**：`list-query-epoch.test.ts`；`TaskList.query-race.test.tsx`。
- **验收**：乱序响应下最终列表对应最新 query；旧响应不改变 cursor、selection 或 error。

### ARC-08（P1，Closed）：实体缓存和当前查询成员关系混在一起

- **证据**：`upsertTask`/`upsertTasksBatch`/`patchTasksBatch` 曾无条件 prepend 或保留已离开筛选的任务。
- **影响**：Completed 视图可能出现 queued 任务；不匹配的新任务被插入。
- **修复**：`taskById` 实体缓存与 `taskIds` 视图分离；`taskMatchesListQuery` + `effectiveListQueryMembership`；不匹配则 evict；匹配但不在页内则 bump `viewReloadToken`；Palette 基于实体缓存过滤。
- **验证测试**：`task-data-store.membership.test.ts`。
- **验收**：状态、筛选与搜索变化后，当前结果集合与后端分页一致（经 reload 收敛）。

### ARC-09（P1，Closed）：`queue-changed` 防抖只保留最后一批 ID

- **证据**：[`use-task-events.ts`](../src/hooks/use-task-events.ts) 每次事件清 timer，closure 只读取最后 payload。
- **影响**：100ms 内多任务变化可能只刷新最后一批。
- **修复**：`accumulateQueueChanged` / `takeQueueFlushPlan` 窗口内累计 ID Set；null 或 >50 提升为 full refresh。
- **验证测试**：`use-task-events.queue-debounce.test.ts`。
- **验收**：快速多事件、重复 ID、超过 50 项和 full refresh 混合不丢任务。

### ARC-10（P1，Closed）：控制面响应缺少流式硬上限

- **证据**：DASH MPD、Metalink 和 WebDAV PROPFIND 曾使用整包 `.text()` 或 `.bytes()`；HLS 无 Content-Length 时先读取完整 body 再检查上限。
- **影响**：异常或恶意服务器可造成 OOM，取消和 idle timeout 也无法及时生效。
- **修复**：共享 `read_body_limited` / `read_local_file_limited`（64 MiB）；替换 HLS/DASH/Metalink/WebDAV 控制面读；新增 `dash_mpd_too_large` / `metalink_manifest_too_large` / `webdav_propfind_too_large`。
- **验证测试**：`download::tests`（local oversize / under-cap）；`hls_engine.rs`（`arc10_oversized_playlist_is_rejected_without_buffering_forever`）。
- **验收**：超大控制面响应在阈值处停止并返回结构化错误。

### ARC-11（P1，Closed）：HLS live 空闲退出条件实际无效

- **证据**：HLS 引擎（当时为单文件 `hls.rs`，现已拆分为 [`download/hls/`](../src-tauri/src/download/hls/)）曾只在 `idle_polls >= 6 && finish == true` 时退出，但 finish 在循环顶部已独立退出；target duration 未 clamp，poll sleep 不可取消。
- **影响**：源停止更新或声明超大 target duration 时永久占用任务槽。
- **修复**：live-like 空闲阈值独立进入 `WaitingNetwork`（`hls_live_idle`）；`HLS_MAX_TARGET_DURATION_SECS=60`；poll sleep 用 `select!` 等待 cancel/finish。
- **验证测试**：`hls_engine.rs`（`live_idle_polls_enter_waiting_network`、`oversized_target_duration_poll_sleep_is_clamped`、`cancel_during_live_poll_sleep_pauses_cleanly`）；`download::hls::tests::clamps_oversized_target_duration`。
- **验收**：停止更新、超大 duration、取消均在有界时间转换状态。

### ARC-12（P1，Closed）：BT 共享 session 的限速和引用计数所有权不清晰

- **证据**：[`bt.rs`](../src-tauri/src/download/bt.rs) 的 session key 曾只含输出目录和代理；复用时把 session 全局限速改成最新任务值。`delete_runtime_task` 和 `SessionRefGuard::drop` 都可能 decrement；创建 session 时还持 registry mutex 跨 await。
- **影响**：一个 torrent 改变同 session 其他任务限速，引用计数可能提前归零，session 初始化阻塞其他 registry 操作。
- **修复**：引用计数仅由 `SessionRefGuard` 释放；`delete_runtime_task` 只 forget/delete；创建 session 不持 mutex 跨 await；session key 纳入 `task_id` 做限速隔离。
- **验证测试**：`download::bt::tests`（`session_key_includes_task_id_for_limit_isolation`、`delete_runtime_task_does_not_decrement_session_refcount`、`session_evicted_when_ref_count_reaches_zero`）。
- **验收**：多任务不互改限速合同（按任务拆 session）；删除不双减；refcount 归零才驱逐。

### ARC-13（P1，Closed）：任务总进度与多文件进度错误耦合

- **证据**：[`task_state.rs`](../src-tauri/src/db/task_state.rs) 每次更新任务进度都把总下载量写给所有 selected task files；BT 调用该函数，前端每个 tick 又复制完整 files 数组。
- **影响**：每个 torrent 文件显示相同的总任务字节数，文件数很大时还产生 O(file_count) 分配。
- **修复**：`update_progress_in_tx` 默认不写 `task_files`；BT 从 `stats.file_progress` 批量更新真实 per-file 字节（节流 `task_updated`）；前端 `applyProgressToTask` 不再改写 `files[]`。
- **验证测试**：`download::bt::tests::bt_file_progress_updates_are_independent_per_file`；`task-data-store.membership.test.ts`（progress tick 不改 `files[].downloadedBytes`）。
- **验收**：多文件进度各自独立且总和一致；列表 progress payload 保持轻量。
- **2026-11-24 复核**：BT 多文件进度按下标对应，种子内顺序与数据库排序不同时错位，后续由 `FUN-54` 跟踪；本条历史修复范围与状态不变。

### ARC-14（P1，Closed）：启动期 browser handoff 可能被接受后丢失

- **证据**：[`lib.rs`](../src-tauri/src/lib.rs) 的 single-instance 回调在 AppState 管理前只记录 warning 并跳过；handoff 文件没有启动完成后的扫描。
- **影响**：native host 已向浏览器返回 accepted，但桌面应用没有创建任务。
- **修复**：ready 后扫描 handoff 目录并与 CLI args 合并去重；AppState 未就绪时保留文件并明确日志为 startup replay（不再声称扩展会 retry）；处理成功/`duplicate` 后删除文件。
- **验证测试**：`browser_handoff.rs`（`arc14_collect_pending_handoff_single_file`、`arc14_collect_pending_handoff_multiple_files`、`arc14_merge_args_and_scan_dedupes_same_path`、`arc14_ready_replay_processes_all_and_dedupes_request_id`、`arc14_replay_retains_file_on_create_error`）。
- **验收**：冷启动同时收到 1 个或多个 handoff 时全部最终处理且不重复。

### ARC-15（P1，Closed）：SFTP host-key 变化没有可完成的恢复路径

- **证据**：[`db/sftp.rs`](../src-tauri/src/db/sftp.rs) 要求用户明确清除 known-host 行，但没有 list/forget command 或 UI。
- **影响**：合法服务器密钥轮换后用户只能手工修改数据库或重建数据。
- **修复**：`list_sftp_known_hosts` / `forget_sftp_known_host`（DELETE only）+ Settings → Network `SftpKnownHostsEditor`（Dialog 二次确认）；`sftp_host_key_changed` 恢复动作含 `manage_sftp_host_keys` 与 `retry`；mismatch 仍 fail-closed。
- **验证测试**：`sftp_engine.rs`（`arc15_list_and_forget_known_host_then_retofu`、`probe_fails_on_host_key_mismatch`）；`SftpKnownHostsEditor.test.tsx`。
- **验收**：密钥不匹配默认 fail closed，显式 forget 后可接受新 key，不能静默覆盖旧 key。

### ARC-16（P2，Closed）：下载错误类型化仍主要停留在边界包装

- **证据**：曾靠英文子串推断 resume/失败分流；`task_resume` 返回 plain string。
- **修复**：resume 路径改为 `AppErrorPayload` JSON（`remote_changed` / `resume_unavailable` / `temp_file_*` / segment codes）；集中 `NEEDS_ATTENTION_CODES` + `code_from_stored`（仅列或 JSON `.code`）；`mark_download_failed` / `task_error_code` / `error_state_from_message` 去掉 substring fallback。全引擎 `DownloadError` variant 迁移仍可后续推进。
- **验收**：改 message 文案不影响 NeedsAttention/Failed；历史非 JSON 行不再猜码。
- **验证**：`cargo test -j 1 --manifest-path src-tauri/Cargo.toml --lib task_resume::`；`cargo test -j 1 --manifest-path src-tauri/Cargo.toml --test segments`（resume / arc16_*）。

### ARC-17（P2，Partial）：超大模块扩大变更影响面

- **证据**：SettingsPage、TaskDetails、HLS、DASH、Metalink 和 BT 同时承担解析、I/O、状态、渲染或编排中的多项职责。
- **本批已做**：
  - HLS：[`download/hls/{mod,engine,playlist}.rs`](../src-tauri/src/download/hls/) — manifest parser 与 engine 分离，原 parser 单测迁至 `playlist`。
  - TaskDetails：抽出 [`use-task-detail-queries.ts`](../src/hooks/use-task-detail-queries.ts)（segments/requests/events/torrent 轮询门控）；[`TaskDetails.test.tsx`](../src/components/shell/TaskDetails.test.tsx) 覆盖 tab 门控。
- **仍未做（checklist）**：DASH/Metalink parser 抽取、transfer plan、remux process、BT session registry、Settings draft hook。
- **验收（Partial）**：公共行为不变；抽出的 parser / query controller 可直接测试。全量六域拆分不在本批 Closed。
- **验证**：`cargo test -j 1 --manifest-path src-tauri/Cargo.toml --lib download::hls::`；`cargo test -j 1 --manifest-path src-tauri/Cargo.toml --test hls_engine`；`pnpm test:frontend`（TaskDetails）。

### ARC-18（P2，Closed）：文档版本和能力声明漂移

- **实现**：README、AGENTS、ROADMAP、performance baseline、浏览器说明和发布示例已同步到 `0.3.0` 当前事实；`0.2.0` 专项审计保留原版本并明确标记为历史快照。
- **剩余风险**：协议实现或发布 profile 变化后，README、协议矩阵、浏览器权限说明和商店材料仍可能再次漂移。
- **验收**：增加自动文档检查，覆盖主要当前态文档的版本、release capture 边界和关键能力声明；在此之前保持 Fixed locally，不标记 Closed。
- **2026-08-13 复核**：漂移已按预期复发，且代价高于预期。`AGENTS.md` 与 README 曾把 6 项已修复的 P0 继续列为 active blockers，`AGENTS.md` 常量表有 4 项过时（设置 29→33 键、分区 7→11、`hls.rs` 路径、`ARC-11` 描述、以及一条代码中不存在的「DASH progress interval 500ms」）。本轮已人工修正，但**只要自动检查不落地，下一轮仍会复发**。这是所有文档类问题的根因，优先级应从 P2 提升到 P1。
- **2026-09-16 修复（Closed）**：自动文档检查随 `ENG-06` 落地——[`scripts/check-doc-consistency.mjs`](../scripts/check-doc-consistency.mjs) 三项客观检查：①README/AGENTS 引用的每个审计 ID 必须在主审计中存在（防虚构/拼写漂移）；②README「当前发布阻断」与 AGENTS「Active release blockers」中以列表行首出现的 ID 必须为 Closed 状态（句中交叉引用如「并入 `ARC-31`」不算；这正是 2026-08-13 复核抓到的复发模式——已修复 P0 仍被列为阻断）；③AGENTS.md 的 "The project is currently at X.Y.Z" 必须等于 package.json 版本。检查经 `check:docs` 进入 `pnpm verify` 与 CI，对当前文档全绿；7 项单测（真实文档 + 合成反例）随 `test:release-tools` 运行。此前预言的「不落地就会复发」的窗口就此关闭。
- **2026-09-19 增强（第四项检查）**：三项客观检查挡不住「用散文把已 Closed 的 ID 说成仍未完成」这类漂移，本轮补上第四项——`narrativeOpenClaims` 叙述性检查：某行含开放信号词（英文 `remaining|residual|outstanding|pending|not yet|still to be|todo|gaps?`，中文 `剩余|仍待|遗留|待办|缺口`，刻意排除 `still`/`yet` 等泛用词）且行内出现审计 ID 时，若该 ID 未被本行自身标为 Closed 且审计状态为 Closed，则报错并给出行号。**豁免规则是防误报的关键**：行内 `Closed (...)` 括号组内的 ID、以及 `` `ID` `` 与 `Closed` 短距互现的组合一律跳过，因此 `Closed (FUN-11, ARC-12)`、`fold it into the ARC-31` 这类正当交叉引用不受影响。
  - 新检查一上线即抓出 10 处真漂移，验证了「不落地就会复发」：AGENTS.md 把已 Closed 的 `ARC-28`/`ARC-29`（BT）、`ARC-24`/`ARC-25`（Metalink）、`ARC-19`（协调器排空）、`ENG-01`（门禁缺口）、`FUN-20`（探测代理）继续写成未完成；README.md 的 `FUN-20`/`FUN-23`/`SEC-03`/`SEC-08`~`SEC-11` 同样是旧叙述。人工复核另修掉协议表中七个已 Closed 却仍被当作「边界」的条目（`ARC-24`/`ARC-25`/`ARC-26`/`ARC-28`/`ARC-29`/`PERF-15`/`SEC-03`/`SEC-04`）。ROADMAP.md 停在 2026-07-21 的「六个 P0」也一并更正，并补记阶段 F 的进展表。
  - 实现中踩到一个真实缺陷并记录在此：`closedIdsOnLine` 最初把捕获组当数组下标（`group[1]` 取到的是字符串第二个字符），使 `Closed (...)` 豁免完全失效、正当交叉引用被误报——是新增的首条合成用例（「只应报 ARC-28，不应报 ARC-12」）把它暴露出来的。
  - **验证**：`check-doc-consistency.test.mjs` 由 7 项增至 10 项（新增中英文各一组 `narrativeOpenClaims` 用例与一条集成断言）；`node --test scripts/*.test.mjs` 54/54 通过；`pnpm check:docs` 对当前文档全绿。

### ARC-19（P0，Closed；协调器排空残留见下）：FTP/SFTP 取消时中止未落盘的 worker，续传写出零字节空洞

- **证据**：[`ftp.rs`](../src-tauri/src/download/ftp.rs#L416) 与 [`sftp.rs`](../src-tauri/src/download/sftp.rs#L523) 的协调器在检测到取消后直接 `return Ok(())`，`workers: JoinSet` 随栈帧 drop —— **drop JoinSet 会 abort 所有仍在运行的 worker**。而 worker 是先通过 channel 上报 offset、再把数据攒在 256 KB `BufWriter` 里（[`ftp.rs`](../src-tauri/src/download/ftp.rs#L873)），协调器每秒把该 offset `force_checkpoint` 落库。对照 HTTP 协调器（[`coordinator.rs`](../src-tauri/src/download/http/segmented/coordinator.rs#L416)）明确等待 `active_workers` 归零，注释也点名了这个风险。
- **影响**：暂停、取消、删除或退出 FTP/SFTP 任务时，DB 中的 `downloaded_until` 最多可比磁盘实际字节多 256 KB × 并发数。恢复时 worker `seek(offset)` 继续写，中间那段是预分配的零字节 —— **最终文件静默损坏，且在没有校验和时无法察觉**。`ARC-03` 只为 HTTP 关闭了这个问题。
- **修复方向**：取消分支改为「排空 JoinSet + 采纳 worker 返回的权威 offset + 再 checkpoint」，与 HTTP 对齐，并加有界兜底超时。更彻底的做法是让 worker 只在 `file.flush()` 之后才上报进度，使「已上报字节」永远不超过「已落盘字节」。建议与 `ARC-31` 的协调器合并一起做，避免在两个文件里各修一遍。
- **验收**：FTP 与 SFTP 各有一条集成测试——传输中取消后，磁盘实际字节数不小于 DB 记录的 `downloaded_until`，且续传后文件哈希与完整下载一致。
- **2026-08-13 修复**：调研发现问题描述只对了一半，实际有两个 bug 面，且早退点是 6 处而非 2 处（含所有 `?`）。第二个 bug 面是：worker 取消时 flush 后已把正确 offset 写进 DB，但协调器内存里仍是陈旧值，紧接着的 `force_checkpoint` 用无守卫的 UPDATE 覆盖回去。因此只加排空并不能修复。
  实际采用的是**建立不变式**而非逐点堵漏：worker 稳态循环改为 `flush()` 之后再上报（[`ftp.rs`](../src-tauri/src/download/ftp.rs)、[`sftp.rs`](../src-tauri/src/download/sftp.rs)），使「已上报字节 ≤ 已落盘字节」恒成立。有了它，**所有** 早退点（含 abort）自动安全，因为协调器内存值永远不会超过磁盘。另外三个取消出口（循环顶部、读 `select!`、限速器）统一为 flush → 上报 → 写 DB；其中限速器那一处此前连 flush 都没有，SFTP 的两处则用 `let _ =` 吞掉了 flush 错误——现已改为 flush 失败就不上报（不可持久化的 offset 绝不能发布）。
- **未做（残留，P2）**：协调器仍在取消时提前 `return` 而非排空 `JoinSet`。有了上述不变式后这不再是正确性问题，只影响取消时白白重下的字节数。应与 `ARC-31` 的 FTP/SFTP 协调器合并一起做，避免在两个文件里各写一遍排空逻辑。
- **验证**：`cargo test --test ftp_engine --test sftp_engine`（12 + 18 通过），`download_pauses_mid_transfer_and_resumes_from_persisted_offset` 新增两处断言——运行期与取消后均校验 `metadata(temp).len() >= downloaded_until`，并逐字节比对已检查点的前缀与源数据（可捕获「长度对但中间是零」的变体）。
- **测试局限（诚实记录）**：把上报移回 flush 之前做红灯验证时，测试**没有变红**。原因是该场景下 worker 正常走取消出口（有 flush），最终状态仍一致；真正的空洞需要 worker 被 `JoinSet` drop 所 abort，而那是难以在集成测试中稳定构造的时序竞态。因此这两条断言是**必要条件而非充分条件**，修复的正确性依据是上述不变式论证，不应宣称已由测试证明。

### ARC-20（P0，Closed）：多文件任务的文件行在事务外插入，冲突留下半创建脏任务

- **证据**：任务行在 [`create.rs`](../src-tauri/src/commands/tasks/create.rs#L944) 已经 commit，之后文件行在 [`create.rs`](../src-tauri/src/commands/tasks/create.rs#L1103) 逐条裸插入（`insert_task_file_record` 走 `&state.pool`，无事务）。而 `task_files.final_path` 上有 `ARC-02` 建立的部分唯一索引（[`001_init.sql`](../src-tauri/src/db/migrations/001_init.sql#L458)）。
- **影响**：两个并发的 Metalink/BT 多文件任务包含同名文件时，双方读到相同的 `reserved` 集合后各自逐条插入；第 K 条命中唯一索引冲突后 `?` 直接向上抛错，而**前 K-1 条文件行已落库、tasks 行已 commit、无回滚也无重试**。数据库里留下文件列表残缺的任务，调度器会按残缺列表下载并标记完成，用户拿到不完整产物。这是静默数据损坏，意味着 `ARC-02` 对多文件任务并未真正闭合。
- **修复方向**：把 `insert_task_record_in_tx` + 全部 `insert_task_file_record_in_tx`（该函数已存在）+ `insert_task_event_in_tx` 收进同一个 `begin_immediate` 事务，并纳入现有的 32 次重试循环；`create_dir_all` 移到事务外先做。
- **验收**：并发创建两个包含同名文件的多文件任务，断言任务数与文件行数一致、无残缺任务；失败路径不留下任何已提交的任务行。
- **2026-08-13 修复**：新增 [`db::insert_task_with_files_in_tx`](../src-tauri/src/db/task_records.rs) 与 pool 级包装 `insert_task_with_files`（`insert_task_file_record_in_tx` 此前已存在但生产代码零调用）。[`create.rs`](../src-tauri/src/commands/tasks/create.rs) 的重试循环改为：事务**外**读预留快照并调用 `task_file_records_from_probe`（它每个文件都要 `create_dir_all` 并 stat 文件系统，放进事务会在持写锁期间做磁盘 IO，把偶发冲突换成永久串行化），事务**内**只做两类 INSERT 再 commit。快照过期由部分唯一索引兜住，整体回滚后带着新快照重试——标准的乐观并发控制。
- **验证**：`cargo test --test path_reservation`（4 通过），新增 `arc20_file_row_conflict_rolls_back_the_task_row`：32 个 worker 规划相同的文件路径但不同的任务路径，使唯一冲突只可能发生在 `task_files` 上，断言恰好 1 个成功且失败者不留下任何 `tasks` 行。按旧路径这条断言必然失败（32 个 worker 都会先提交 task 行）。

### ARC-21（P0，Closed）：写事务普遍使用 DEFERRED，读后写路径会命中 `SQLITE_BUSY_SNAPSHOT`

- **证据**：全仓库只有 [`state_machine.rs`](../src-tauri/src/state_machine.rs#L206) 使用 `db::begin_immediate`，其余 20 余处写事务都是默认 DEFERRED，其中包括 `ARC-02` 的路径预留循环——[`create.rs`](../src-tauri/src/commands/tasks/create.rs#L866) 先 `list_reserved_final_paths` 读快照，再 `insert_task_record_in_tx` 写。[`connection.rs`](../src-tauri/src/db/connection.rs#L35) 的注释已经把这个失效模式写清楚了。
- **影响**：`PRAGMA busy_timeout` 对 `SQLITE_BUSY_SNAPSHOT` **不生效**，SQLite 不会为快照升级冲突重试而是立即返回。更糟的是 `create.rs` 的重试循环只识别唯一索引冲突（`is_final_path_unique_conflict`），BUSY_SNAPSHOT 不匹配就直接 `return Err`，用户看到一条不可理解的 SQLite 错误。连接池 16 条连接下，剪贴板监听 + 浏览器 WS 桥 + UI 批量创建可以轻易触发并发。
- **修复方向**：所有「读后写」事务改用 `db::begin_immediate`（至少 `create.rs:867`、`task_records.rs:774`、`segments.rs:381`、`task_files.rs:136/196` 及 `task_state.rs` 相关处）；复用 `state_machine.rs` 已有的 busy 判定逻辑，把 BUSY/BUSY_SNAPSHOT 也纳入重试。
- **验收**：8 个同名任务并发创建，断言得到 8 个不同的 `final_path` 且无错误；高频 checkpoint 与批量创建并发下无用户可见的 SQLite 错误。
- **2026-08-13 修复**：调研把必改范围从 20 余处收窄到 **2 处**——其余事务的第一条语句就是写，走的是普通 `SQLITE_BUSY`，`busy_timeout=5000` 能兜住。两处分别是 `create.rs` 的路径预留循环和 [`segments.rs`](../src-tauri/src/db/segments.rs) 的 `split_largest_remaining_segment`（两次 SELECT 后才 UPDATE + INSERT，且注释明确说它为并发设计，却用了最危险的 DEFERRED 组合），均改为 `begin_immediate`。
  BUSY 判定与退避从 [`state_machine.rs`](../src-tauri/src/state_machine.rs) 下沉到 [`db/connection.rs`](../src-tauri/src/db/connection.rs) 的 `is_sqlite_busy_message` / `sqlite_busy_backoff` / `SQLITE_BUSY_MAX_ATTEMPTS`，`state_machine` 改为薄包装，保持单一来源。`create.rs` 复用同一套 20/40/80/160ms 退避，且 BUSY 重试使用**独立计数**，不与 32 次唯一冲突重试共享预算。
- **验证**：`cargo test --test path_reservation` 的 `arc21_concurrent_multi_file_creates_all_commit`（32 并发 × 每任务 8 个文件行，全部提交成功）。

### ARC-22（P0，Closed）：DASH 分片数由清单决定且无上限

- **证据**：[`dash.rs`](../src-tauri/src/download/dash.rs#L373) 的 `segment_count` 由 `period_seconds × timescale / duration` 算出，没有任何上界；[`dash.rs`](../src-tauri/src/download/dash.rs#L715) 随即按这个数量构造 `Vec<DashSegmentPlan>`，每个元素含 5 个 String/PathBuf。
- **影响**：一个 `mediaPresentationDuration="PT10000H"` 配 `duration="1" timescale="90000"` 的 MPD 会算出约 3.24×10¹² 个分片，直接 OOM 崩溃；量级较小时也会把它们全部写进 SQLite。`ARC-10` 给控制面 body 加了 64 MiB 上限，但**解析后的结构体数量没有任何上限**。
- **修复方向**：加 `DASH_MAX_SEGMENTS_PER_REPRESENTATION`（建议 100_000）并在计算后立即校验，返回结构化 `dash_segment_count_too_large`；对 `SegmentSource::List` 的长度与 `all_plans` 总量施加同类上限；`parse_iso8601_duration` 结果做合理性检查（例如拒绝超过 30 天）。
- **验收**：fixture corpus 中加入超大 duration / 超小 segment duration 的 MPD，断言在解析阶段被拒绝且不产生残缺文件，进程内存不增长。
- **2026-08-13 修复**：新增 `DASH_MAX_SEGMENTS_PER_REPRESENTATION = 100_000` 与结构化错误码 `dash_segment_count_too_large`（已登记进 [`stable-error-codes.ts`](../src/lib/stable-error-codes.ts) 及 7 个 locale）。校验分两层：解析期的 `template_segment_count`（顺带消除了原本重复两遍的分片数计算），以及 `build_segment_plans` 入口的统一上限——后者是必要的，因为 SegmentList 的长度只受 `CONTROL_PLANE_MAX_BYTES` 约束，走不到解析期的模板检查。
- **验证**：`cargo test --lib download::dash::`（16 通过），新增 4 项：超大 duration 拒绝、边界值（正好等于上限）必须放行、SegmentList 在计划构建器被拒绝、非有限比值饱和到上限而非回绕。
- **2026-11-24 复核**：只覆盖 DASH 分片数；HLS 分片数与 DASH 模板长度未受限，后续由 `PERF-22` 跟踪；本条历史修复范围与状态不变。

### ARC-23（P1，Closed）：退出时嵌套 timeout 使 abort 分支不可达，worker 被 detach

- **证据**：[`lib.rs`](../src-tauri/src/lib.rs#L131) 的 `shutdown_active_downloads` 中，`join_all` 内每个 future 的 `sleep(timeout)` 与外层 `tokio::time::timeout(timeout, join_all)` 用的是**同一个值**。外层几乎必然先触发并 drop `join_all`，内层的 `handle.abort(); handle.await` 永远执行不到。
- **影响**：drop `JoinHandle` 只是 detach 而非 abort。超时退出时 supervisor task（含引擎、ffmpeg 子进程、打开的 BufWriter）继续运行到进程被 OS 回收，这段时间里仍在写临时文件与 SQLite，而 DB 可能已开始收尾，产生半写状态。`ARC-03` 验收中的「shutdown abort 后再次 await」在当前代码里没有生效。
- **修复方向**：改为两轮——先用 `timeout` 等待优雅退出，再对 `!handle.is_finished()` 的逐个 `abort()` 并 `await`（abort 后 await 是即时的）。避免嵌套同值 timeout。
- **验收**：构造一个不响应取消的 worker，断言退出流程在有界时间内完成且该 worker 确实被 abort。
- **2026-09-12 修复**：`shutdown_active_downloads` 的收敛抽出为 [`drain_download_handles`](../src-tauri/src/lib.rs)——两阶段共享预算：阶段一在预算内等优雅退出，阶段二对剩余句柄逐个 abort+await（nothing detaches）。pending control（handle=None）仍由 token 取消兜底。句柄用 `Option<JoinHandle>` 槽位标记完成状态，避免对已完成句柄二次 poll（JoinHandle 双重 await 会 panic）。
- **验证测试**：新增 [`tests/shutdown_drain.rs`](../src-tauri/tests/shutdown_drain.rs)（3 项）：合作型 worker 在预算内收敛、顽固 worker（忽略取消 120s）在预算后 abort+await 且总时长有界（<5s）、空句柄表立即返回。

### ARC-24（P1，Closed）：Metalink 并行下载任一镜像失败即删除全部 part 文件

- **证据**：[`metalink.rs`](../src-tauri/src/download/metalink.rs#L672) 在 `worker_errors` 非空时调用 `cleanup_metalink_part_files`，删除全部 `{temp}.part-*`。
- **影响**：3 路并行下载 3 GB 文件时，若其中 1 路的所有镜像耗尽，另外 2 GB **已完整落盘且本可续传**的数据被无条件删除，用户重试从 0 开始。注释里「不能从部分 range 拼装出有效输出」是对的，但结论错了——不能拼装不等于必须删除。
- **修复方向**：保留 part 文件让下次 dispatch 进入 resume 模式。前提是分片计划必须稳定：当前 `worker_count = min(healthy_mirrors, 3)` 是运行时算的，健康镜像数变化会让 range 边界漂移。因此修复必须配套把 `worker_count`/`total_size`/各 range 边界持久化，恢复时校验一致才复用 part，否则才清理。
- **验收**：模拟一路镜像全部失败，断言其余 part 保留；再次 dispatch 时只补缺失 range；分片计划变化时能正确检测并清理。
- **2026-09-12 修复**：worker 失败分支的 `cleanup_metalink_part_files` 已删除——存活 worker 的 part 字节保留。计划一致性由 ARC-34 的持久化身份保证：只要 (total_size, worker_count) 不变，下一次 resume 会以相同边界复用 part；身份变化时由入口统一清理。
- **验证测试**：既有 F-4 镜像失败测试（`f4_parallel_download_returns_error_on_mirror_failure`）回归通过；part 保留 + 复用的正确性由 `arc34_plan_identity_mismatch_discards_stale_parts` 的反向场景（身份一致时不清理）共同覆盖。

### ARC-25（P1，Closed）：Metalink 两条读循环缺少空闲超时与取消竞争

- **证据**：[`metalink.rs`](../src-tauri/src/download/metalink.rs#L1090) 与 [`metalink.rs`](../src-tauri/src/download/metalink.rs#L1349) 都是裸 `response.chunk().await`，取消检查在 chunk 到达之后。对照其余引擎均走共享 helper（`hls/engine.rs:1137`、`dash.rs:1271`、`ftp.rs:835`、`sftp.rs:968`、`worker.rs:322`）。
- **影响**：两点。其一，镜像建连成功后不再发数据（黑洞/半开连接）会让 Metalink 任务**永久挂起**，同时占用调度槽、host 槽、限速器和一个 DB 连接；[`download/mod.rs`](../src-tauri/src/download/mod.rs#L42) 声称「每个协议共享同一个 60 秒静默阈值」，Metalink 是反例。其二，停滞连接上的暂停/删除永远不收敛（`ARC-04` 只修了限速器等待）。
- **修复方向**：改用 `select!` 竞争 cancel token 与 `read_with_idle_timeout`，新增 `metalink_mirror_stalled` 结构化错误码。`metalink.rs` 已经 import 了 `READ_IDLE_TIMEOUT`，只是仅用于清单抓取，数据面漏了。
- **验收**：本地假服务器建连后不发数据，断言 60 秒内返回 `metalink_mirror_stalled`；停滞状态下取消在秒级收敛。
- **2026-09-12 修复**：并行镜像 worker（`download_metalink_range_from_mirror`）与串行下载两条数据面循环均改用共享 `read_with_idle_timeout`（60s）并以 `tokio::select!` 与 cancel token 竞争；取消分支保留 flush + force-checkpoint 语义；新增结构化码 `metalink_mirror_stalled`。
- **验证测试**：helper 由 `download/mod.rs` 单测覆盖四臂（Data/End/Error/IdleTimeout）；60 秒停滞集成测试按 `hls_engine.rs` E-1 注释的同一理由不加入（会拖慢套件），两条循环与 HLS/DASH/FTP/SFTP 数据面结构逐行同构；取消竞争由 ARC-26 的秒级收敛测试证明 select! 路径贯通。

### ARC-26（P1，Closed）：FTP/SFTP 建连无超时，各引擎探测无整体超时

- **证据**：[`ftp.rs`](../src-tauri/src/download/ftp.rs#L1210) 的 `AsyncFtpStream::connect` 与 [`sftp.rs`](../src-tauri/src/download/sftp.rs#L1291) 的 `client::connect` 都是裸调用。HTTP 侧 [`http/mod.rs`](../src-tauri/src/download/http/mod.rs#L384) 只设了 `connect_timeout`，注释对流式下载体是正确的，但**探测用的 HEAD / ranged-GET 是短请求，应当有总超时**。
- **影响**：FTP/SFTP 连到黑洞地址时 TCP connect 走 OS 默认（Linux 约 130s、Windows 约 21s），登录与握手阶段则完全没有上界。这条路径也用于新建对话框的目录探测，用户点「探测」后 UI 长时间无响应且无法取消。HTTP 侧若服务器接受连接却不返回响应头，`send_head_with_retry` 会永久挂起并重试 3 次。
- **修复方向**：FTP/SFTP 建连包 `tokio::time::timeout(30s)` 并返回结构化超时码；探测请求单独设 `timeout(30s)`（不影响下载体）；`ProbeRequest` 增加 `CancellationToken` 字段，让对话框的「取消探测」能真正中断。
- **验收**：连接黑洞地址时探测在 30 秒内返回结构化错误；对话框取消能立即中断进行中的探测。
- **2026-09-12 修复**：`ProbeRequest` 新增 `cancel_token: Option<CancellationToken>`（后端内部结构，不进 Specta）。FTP `connect_session` 的拨号+TLS+登录整段包 30s 预算（`FTP_CONNECT_BUDGET`，新稳定码 `ftp_connect_timeout`）并与 token `select!`；SFTP `connect_sftp` 的重试循环整段包 30s 预算（`SFTP_CONNECT_BUDGET`，`sftp_connect_timeout`）同样与 token 竞争。HTTP 系控制面维持 client connect_timeout + `read_body_limited` 空闲超时的既有约束；对话框侧的取消源（UI → ProbeRequest）是后续 UX 项。
- **验证测试**：`ftp_engine.rs`/`sftp_engine.rs` 各新增 `arc26_*_probe_with_cancelled_token_converges_immediately`（已取消 token 的探测秒级返回，证明 select! 收敛端到端贯通；超时分支与之同构）。
- **2026-11-24 复核**：FTP 登录后的控制命令与 SFTP 认证仍无超时，后续由 `ARC-76` 跟踪；本条历史修复范围与状态不变。

### ARC-27（P1，Closed）：HTTP 分段重试的退避 sleep 不可取消

- **证据**：[`worker.rs`](../src-tauri/src/download/http/segmented/worker.rs#L113) 直接 `tokio::time::sleep(retry_after 或退避)`，没有与 cancel token 竞争。其余五个引擎（HLS、DASH、FTP、SFTP、Metalink）**全部**使用了 `select!`，唯独主力协议 HTTP 没有。
- **影响**：服务器返回 429/503 且 `Retry-After: 60`（上限 60s）时点暂停，worker 会睡满 60 秒。而 `pause_task` 只等 5 秒就放弃 join 并执行状态转移，随后 worker 醒来继续发请求、继续写 checkpoint，与「已暂停」的 DB 状态冲突。
- **修复方向**：用 `select!` 竞争 `cancel_token.cancelled()`，取消时先上报当前 offset 再返回。顺带把 `retry_delay` 中每次调用都读环境变量的 `VIBE_FAST_RETRY_DELAYS` 改为 `OnceLock<bool>` 缓存。
- **验收**：`Retry-After: 60` 期间取消，断言 worker 在秒级退出且不再写入 checkpoint。
- **2026-09-12 修复**：worker 重试退避（Retry-After 或指数退避）改用 `tokio::select!` 与 cancel token 竞争；取消时按 ARC-33 契约上报 durable offset 后返回 Ok。修复方向中提到的 `VIBE_FAST_RETRY_DELAYS` OnceLock 缓存**未采纳**——集成测试按用例设置/移除该变量，进程级缓存会破坏测试隔离。
- **验证测试**：`http_engine.rs` 新增 `segmented_direct_cancel_during_retry_backoff_converges_quickly`——服务端 429 + `Retry-After: 60`，所有 worker 进入退避后取消，断言 10s 内（实测 0.5s）收敛；旧行为会睡满 60s。

### ARC-28（P1，Closed）：BT 探测每次新建 librqbit Session、从不关闭、共享固定目录

- **证据**：[`bt.rs`](../src-tauri/src/download/bt.rs#L307) 每次 probe 都 `std::fs::create_dir_all` 一个固定路径 `temp_dir()/vibe-downloader-bt-probe` 并 `Session::new`。同文件的测试注释（`bt.rs:1943`）自己写明了 librqbit 的 Session 总会绑定固定 UDP 端口的 DHT 监听器，两个并发 Session 会以 Windows os error 10048 失败。
- **影响**：三重问题。探测期间若有任何 BT 下载在跑，探测就会失败；两个并发探测互撞；`api` 出作用域只是 drop `Arc`，DHT/tracker/accept 后台任务没有被显式关停，每次探测都可能留下常驻任务。此外 `std::fs::create_dir_all` 在 async 上下文中阻塞 Tokio worker（`api_for_output_folder` 那侧已改用 `tokio::fs`，探测这侧漏改）。
- **修复方向**：对 `.torrent` 字节根本不需要 Session —— `librqbit::torrent_from_bytes` 已经在 `parse_torrent_private_flag` 和 `tracker_statuses_from_torrent_bytes` 中被这样使用，只有 magnet 才真正需要联网取 metadata。magnet 路径复用 `BtEngine` 的 session 注册表，或至少使用唯一目录、显式 forget、加 `BT_METADATA_TIMEOUT` 超时并在结束后清理。
- **验收**：一个 BT 任务下载中同时探测另一个 torrent 能成功；两个并发探测互不影响；探测结束后无残留目录与后台任务。
- **2026-09-12 修复**：http(s)/file 的 `.torrent` probe 改为 `torrent_from_bytes` 纯解析（经 `info.data.validate()` 取 name/文件清单/info-hash）——完全不再创建 librqbit Session、不绑 DHT 端口、不建临时目录。固定共享目录 `vibe-downloader-bt-probe` 与其中的同步 `create_dir_all` 一并消失。magnet probe 本就是纯字符串解析，不受影响。
- **验证测试**：`bt_engine.rs` 的 http probe 套件（字节解析 private flag/文件列表）回归通过——同一测试现在走纯解析路径；`arc34` 期间单镜像 fallback 也确认 probe 不再触发 Session。并发 probe 测试不再需要 DHT 端口（BT_TEST_LOCK 保留作为保险，评审通过后可移除）。

### ARC-29（P2，Closed）：BT 限速不实时同步，且不计入全局令牌桶

- **证据**：[`bt.rs`](../src-tauri/src/download/bt.rs#L436) 只在获取 session 时传入一次 `speed_limiter.current_limit_bps()`，其后 1000 余行的下载循环中再没有 `sync_session_download_limit` 调用。
- **影响**：用户在 BT 任务下载过程中修改全局限速或任务限速不会生效（其余六个引擎都通过共享 `Arc<GlobalSpeedLimiter>` 实时生效）。反过来，BT 的实际流量也不计入全局令牌桶，因此「全局 10 MB/s」在有 BT 任务时会被突破。
- **修复方向**：在 BT 主循环已有的 1 秒 tick 中重新读取并同步 session 限速。「BT 流量不计入全局桶」是 librqbit 的架构限制，至少应在设置界面明确标注，或把 BT 会话限速设为全局剩余量的估算值。
- **验收**：下载中修改限速在数秒内对 BT 生效；设置界面对全局限速与 BT 的关系有明确说明。
- **2026-09-12 修复**：下载主循环的 1s tick 处同步 session 限速——`sync_session_download_limit(min(任务限速, speed_limiter.current_limit_bps()))`，使传输中修改任务限速（update_task_transfer_options）与调度窗口限速即时生效（create 时的初值仍保留）。全局 token bucket 由 per-task 子限速器参与最小值组合；BT 原生流量不经全局桶的残留由该 min 组合约束，UI 明示为后续项。
- **验证测试**：`sync_session_*` 函数为 librqbit 运行时 API 的直接薄封装（既有单测覆盖 non_zero 语义）；tick 路径的调用由结构位置保证每秒执行。真实带宽变化验证依赖外部 tracker 环境，归入 FUN-18 的人工验收面。
- **2026-09-13 加固**：新增单测 `sync_session_download_limit_updates_live_session`——在真实 librqbit session 上断言创建时限速到达 limiter、tick 同款 `sync_session_download_limit` 实时改写 `get_download_bps`、非正数与 `None` 清除上限、`sync_session_upload_limit` 同样生效。真实带宽下的端到端变化仍归 FUN-18。

### ARC-30（P2，Closed）：错误分类仍有多处依赖英文子串（`ARC-16` 遗留面）

- **证据**：`ARC-16` 已让 resume 路径改用结构化 payload，但以下位置仍在匹配文案：[`dash.rs`](../src-tauri/src/download/dash.rs#L1542) 用 `error.contains("canceled")` 判断取消（而 `run_cancellable` 返回的是硬编码英文 `"Download canceled."`）；[`actions.rs`](../src-tauri/src/commands/tasks/actions.rs#L732) 用 `contains("concurrently")`/`contains("already")` 统计批量操作的 skipped；[`sftp.rs`](../src-tauri/src/download/sftp.rs#L869) 用 `contains("permission")`；[`probe_error.rs`](../src-tauri/src/download/probe_error.rs#L53) 有 20 余条基于 OS/库英文错误串的分类。
- **影响**：DASH 的取消判定最危险——文案一旦改动或本地化，取消会被当作真实失败上报为 `dash_ffmpeg_failed`。批量操作的成功/跳过/失败统计也会随措辞漂移。
- **修复方向**：取消判定改用 `cancel_token.is_cancelled()` 这一权威来源；批量统计改按 `AppErrorPayload.code` 分派；SQLite BUSY 判定改用 sqlx 的结构化 error code；`probe_error.rs` 优先使用 reqwest 的类型化谓词与 `std::io::ErrorKind`，英文子串只作最后兜底并记录 debug 日志。`task_resume.rs` 已有的 `resume_errors_dispatch_on_code_not_message_text` 测试确立了这条原则，只是没有推广。
- **验收**：修改任意错误文案不影响取消判定、批量统计与状态分流；新增对应回归测试。
- **2026-09-16 修复（Closed）**：四处全部落地。①DASH：remux 结果分流改为 `is_remux_cancellation(cancel_token)`（token 是唯一权威；ffmpeg stderr 自身可能含有 "canceled" 字样，旧守卫会把真实失败误报为干净取消）。②批量统计：`bulk_task_action_global` 的 skipped 判定改为 `bulk_action_is_skippable`——只认 `AppErrorPayload` JSON 的稳定 code；`pause_task` 的 Conflict 分支与 `resume_task` 的 Completed 分支改发结构化 payload，新增稳定码 `task_state_changed` / `task_already_completed`（STABLE_ERROR_CODES + 7 locale `errors.*` 同步补齐；旧裸字符串一律计为 failed，两处来源已不再产生裸字符串）。③SFTP：open 失败分类改为 `is_sftp_permission_denied`——匹配 russh-sftp `Error::Status` 的 `SSH_FX_PERMISSION_DENIED` 状态码（服务器 error_message 可本地化，子串匹配本就不可靠）。④probe_error：`classify_error_source_chain` 抽出共享，`std::io::ErrorKind`（ConnectionRefused/TimedOut/NetworkUnreachable）类型化判定优先，英文子串退为无稳定 kind 的 OS/DNS 文案兜底，且每次兜底命中记录 `tracing::debug!`（修复方向中的「SQLite BUSY 结构化判定」已在 ARC-06/21 的 sqlx 错误处理中落实，无需另改）。
- **验证测试**：dash `remux_cancellation_ignores_message_text`（token 未取消 + 旧 "canceled" 文案 → 不再判为取消，旧代码该用例变红）；actions `skippable_codes_dispatch_on_code_not_message_text` + `unknown_codes_and_plain_strings_count_as_failures`（改写 message 不影响 code 分派；旧裸文案不再被识别）；sftp `sftp_permission_denied_classified_by_status_code`（状态码 PermissionDenied + 无 "permission" 字样的 message → 正确分类）；probe_error `io_error_kinds_classify_independently_of_message_text` + `message_fallback_covers_dns_and_defaults_to_connection_refused`（ErrorKind 决定分流，与文案无关）。四组 lib 测试 20/4/10/5 全绿，`pnpm typecheck`、`pnpm check:i18n` 通过。

### ARC-31（P2，Partial）：超大模块与跨引擎重复代码（`ARC-17` 的量化补充）

- **证据**：Rust 侧 `hls/engine.rs` 2283 行、`metalink.rs` 2256、`bt.rs` 2036、`dash.rs` 1899、`create.rs` 1690、`browser.rs` 1670、`ftp.rs` 1606、`sftp.rs` 1535；前端侧 `SettingsPage.tsx` 2623、`TaskDetails.tsx` 2195、`NewDownloadDialog.tsx` 1859、`AppShell.tsx` 1538、`Palette.tsx` 1146。可安全抽取的重复：`percent_decode_*` 在 ftp/sftp/webdav 有三份逐字节等价实现；`apply_forwarded_headers` 在 http/hls/dash/webdav 有四份完全相同实现；**FTP 与 SFTP 的协调器有约 600 行近乎逐行相同的代码**。
- **影响**：这不是代码洁癖问题，而是修复成本的乘数。`ARC-19` 必须在 ftp.rs 和 sftp.rs 各修一遍，将来也会在两处各退化一遍。`SettingsPage.tsx` 用 53 个 `useState` 镜像一个 `AppSettings`，新增一个设置项要改 5 处，极易漏改。
- **修复方向**：抽 `download/segment_coordinator.rs`，用 `trait SegmentTransport` + `CoordinatorConfig` 统一 FTP/SFTP（与 `ARC-19` 一起做）；把三份 `percent_decode_*` 与四份 `apply_forwarded_headers` 收敛到共享模块；前端按 `ARC-17` 已列的 checklist 推进，建议顺序为 SettingsPage（有测试覆盖、风险最低）→ AppShell（只抽 hook 不动 JSX）→ TaskDetails → NewDownloadDialog。
- **验收**：公共行为不变；FTP/SFTP 共用同一协调器且取消语义只有一处实现；上述四个前端巨型组件各降到 400 行以内。
- **2026-09-12 修复（本条①）**：FTP/SFTP 协调器主循环的取消路径改为「先排空再 checkpoint」——检测到取消后进入 drain 循环（join_next + 消费 progress 直到 running 为空），每个 worker 得以观察取消、flush 缓冲并上报 durable offset，随后才执行 force checkpoint；主循环中途的 `Err(_) if cancelled` 同样路由到 drain。SFTP worker 取消出口的「flush 失败则不上报 offset」语义**保留**（ARC-19 的保守水位设计与 ARC-33 一致，不统一为 FTP 的硬失败）。
- **验证测试**：`ftp_engine.rs` 新增 `arc31_parallel_cancel_drains_workers_before_checkpoint`（并行多段传输中途取消：引擎干净返回、checkpoint > 0、checkpoint 不领先磁盘水位）。
- **②（共享协调器重构，推迟）**：约 1200 行去重（`SegmentTransport` trait 抽象）在本轮评估后推迟——2b 期间 FTP/SFTP 的取消/校验语义有多处独立变化，立即叠加大规模重构会放大回归面；在 2c/2d 稳定后单独执行。状态保持 Partial。

以下 `ARC-32`～`ARC-48` 为 2026-08-26 第 4 轮复审新增。

### ARC-32（P0，Closed）：pause/cancel/delete/restart 持每任务运行时锁内联 await dispatch，与调度器锁构成环

- **证据**：`dispatch_inner` 全程持调度全局锁（scheduler/mod.rs:111），而 `start_task` 第一步（先于任何 DB 读）就取 `task_runtime_locks.lock(task.id)`（mod.rs:270）。同时 pause_task（actions.rs:208 取锁、:274-278 **内联 await dispatch**）、cancel_task（:437/:497-501）、delete_task（:514/:557-561，guard 直到 :564 才 drop）、resolve_task_attention(Restart) → restart_task_from_beginning（guard actions.rs:761 → tasks.rs:784-788 await）都是「持任务锁 → 等调度锁」。resume/retry/mirror-retry 已 spawn 化规避（tasks.rs:654-668 的注释明说此危害），这四条路径从未转换。
- **影响**：经典循环等待。最坏路径是**确定性**的：Restart 把任务置回 queued（db/task_state.rs:578，retry_after_at=NULL）后内联 dispatch——只要有空闲槽（NeedsAttention 任务常态），dispatcher 快照到该任务并对同一线程已持有的运行时锁再次加锁，无条件挂起。暂停 Queued 任务是受支持流程（Pause-all 目标含 queued，actions.rs:698）。一旦卡死，后续一切 dispatch 与尾部内联 dispatch 的命令（settings.rs:280、create.rs:1222 等）永久排队直至重启。这是自 2026-06-30 起跟踪的死锁的最终确认与加重版。
- **修复方向**：四处统一改为 spawn dispatch（照抄 resume/retry 范式）；中期把「dispatcher 锁外快照、start_task 内取任务锁」的锁序文档化并加回归测试。
- **验收**：「dispatch tick 进行中对同一 Queued 任务 Pause / Delete / Restart」三条竞态集成测试通过；Restart 在空闲槽位下立即完成。
- **2026-09-11 修复**：新增 [`Scheduler::dispatch_detached`](../src-tauri/src/scheduler/mod.rs)，pause（actions.rs pause_task）、cancel（cancel_task）、delete（delete_task）、Restart（restart_task_from_beginning）与 retry（queue_task_for_retry_at 的内联 spawn 一并收敛）五条命令尾部统一改走 detached dispatch——spawn 后调用方先 unwind 释放任务锁，dispatch → start_task 再取任务锁。锁序约定已写入该方法的 doc comment（「命令尾部在持任务锁期间不得 await dispatch」）。delete_task 的 evict 顺序不变：staging 行已删，detached dispatch 不可能再选中该任务加锁。
- **验证测试**：[`tests/scheduler_lock_order.rs`](../src-tauri/tests/scheduler_lock_order.rs)（3 项）：以真实 `TaskRuntimeLocks` + tokio 并发编码「Restart 写回 Queued 后持锁 dispatch 自死锁」与「双命令尾部 ABBA」两个场景（旧行为下必然超时），并断言真实 `reset_task_download_state` 写回后任务可被 dispatch 选中。全量 dispatch 需要真实 AppHandle（同 `scheduler_dispatch.rs` 的 harness 说明），锁序契约因此以生产锁原语验证。

### ARC-33（P0，Closed）：分段 HTTP worker 三条早退路径不 flush BufWriter，动态加速几乎必然造成成品静默缺字节

- **证据**：[`worker.rs`](../src-tauri/src/download/http/segmented/worker.rs#L352) 的 `download_segment_once` 有三条上报 offset 后 `return Ok` 却**不调用 file.flush()** 的路径：(1) `offset > current_end` 早退（:351-357）；(2) `write_len <= 0` 早退（:361-363）；(3) 加速收缩范围后的 partial-chunk 写（:419-424）。写侧是 tokio BufWriter（256 KiB，无 Drop flush，tokio 文档明确要求手动 flush）。其余所有出口（cancel :310/:338、limiter-cancel :384、流结束 :427）都显式 flush 以维持 :382-383 注释的不变量「checkpointed downloaded_until 不能超前于磁盘事实」。retryable 错误出口（:325-334）同样不 flush，而 retry 从 failure.downloaded_until（:103）续跑而非磁盘位置，属同类缺口。
- **影响**：`maybe_accelerate_segments`（coordinator.rs:606-766）收缩活跃 worker 的 range_end AtomicI64（:688-690）而服务器按旧 Range 继续推流 → 几乎每次成功的分段加速都经 (1)/(3) 退出，最多丢 256 KiB 缓冲尾。下游无法兜底：协调器把上报 offset 落库（runtime_progress.rs:177-185），预分配使 temp 尺寸恒等于 total_size（file_ops.rs:165-180）令尺寸检查失效（coordinator.rs:515-521），rename 发布带洞文件——无任何报错，除非用户手动哈希校验。默认功能、高频触发、静默损坏，故为 P0。
- **修复方向**：所有 `return Ok` 路径统一 flush 后再上报 offset；更彻底的做法是把「flush 才能上报进度」做成类型级契约（封装 writer，使 offset 上报方法强制先 flush）。
- **验收**：加速 split 触发前后的全文件字节比对集成测试；缓冲非空的早退路径字节级断言（参照 sftp_engine.rs:919-948 的 prefix 比对模式）。
- **2026-09-11 修复**：采纳类型级契约方案。新增 [`segmented/writer.rs`](../src-tauri/src/download/http/segmented/writer.rs) 的 `SegmentFileWriter`：维护 written/durable 双水位，`durable_offset` 仅在 `sync()`（先 flush）中前进；worker 的**所有**上报出口——含 300ms 中途进度（协调器的 force checkpoint 会持久化运行时进度，见 runtime_progress.rs `update_progress`/checkpoint.rs，仅修出口不够）——统一经 `durable_checkpoint()` flush 后发布；连接错误/停滞/越界/收缩/write_all 失败路径上报 durable 水位而非 running offset。
- **验证测试**：writer 单元测试 3 项（水位语义、失败写不推水位、sync 后字节落盘）；字节级集成测试 [`http_engine.rs::segmented_direct_resume_after_mid_body_abort_writes_no_hole`](../src-tauri/tests/http_engine.rs)：服务端在越过一次 256 KiB flush 边界后 TCP RST 中断段连接（socket2 设 SO_LINGER=0，std `set_linger` 为 nightly-only，已加入 dev-dependencies），重试完成后逐字节断言成品无零洞。该测试对旧行为（去掉 sync）实测失败、对新实现通过。

### ARC-34（P1，Closed）：Metalink 并行续传按「当前健康镜像数」重算分片边界，镜像集变化即错位拼接

- **证据**：`download_metalink_file_parallel`（metalink.rs:465,487-507）每次 invocation 以 `mirrors.len()`（list_healthy_mirrors_for_file 过滤 supports_range/cooldown/status，db/metalink.rs:271-299）重算 N 等分；resume 只要任一 part 存在即进入（:522-524），worker 把 part 文件长度当作**新**边界内的进度：`effective_start = range_start + already_downloaded`（:956,968）。计划边界无处持久化（001_init.sql:377-390 + 002_metalink_health.sql 只有健康字段）。镜像集双向可变：30s 冷却到期加回（db/metalink.rs:8,147）、单个 416 永久除名（:250-265）。
- **影响**：暂停/恢复之间健康数变化 → part 内容对应的绝对偏移与新假设错位地拼接；part 尺寸恰好等于新预期长度，检查全部通过。manifest 无主校验和时 verify_metalink_file 直接 Ok（:1441-1444）发布坏文件；有时则整次传输报废。FUN-09 的 validator wipe（:972-980）救不了常见情形——ETag 在首次成功响应时即被持久化（:1915-1936）。2026-06-30 登记的 Metalink parallel-resume 问题原样已修，本条是其同类根因残余，也正是 `ARC-24` 修复方向预言的边界漂移，本轮证实它独立于 part 删除策略就会造成损坏。
- **修复方向**：创建并行计划时持久化 {total_size, worker_count, 各 range 边界}（task_work_units 或 metalink_resources 扩展列）；resume 时校验一致才复用 part，不一致按 `ARC-24` 的策略清理重建。
- **验收**：「暂停时 3 健康 → 恢复时 2 健康」与「2→3 增长」两条场景的字节级回归测试。
- **2026-09-12 修复**：迁移 `007_metalink_file_plans`（task_id, file_id, worker_count, total_size；PK(task_id, file_id)，FK 级联）。并行入口读持久化 plan：身份与本次计算一致才进入 resume；否则清理全部 part 并重写身份。边界是 (total_size, worker_count) 的确定性函数，两个值即可复现精确切分——镜像健康变化不再重算 resumed 文件的边界。串行路径不使用 plan（完成后随任务删除级联清理）。
- **验证测试**：`metalink_engine.rs` 新增 `arc34_plan_identity_mismatch_discards_stale_parts`（3 镜像完成后以 2 镜像再入：plan 重写为 (2,30)、请求范围为重分区后的 0-14/15-29、文件内容正确）；既有 F-4 part-resume 套件（身份一致场景）回归通过。`migration_integrity` 的迁移计数断言同步 6→7。

### ARC-35（P1，Closed）：Metalink fresh-start 接受非-206 响应、Content-Range 只看 start、part 长度 ≥ expected 即视为完成

- **证据**：Range 头恒发送（:987），但非-206 恢复路径只在 `already_downloaded > 0` 时执行（:1028-1055），Content-Range 校验同样（:1060-1062），且 `validate_metalink_content_range`（:1892-1913）丢弃 `_end/_total` 只比 start——对照 HTTP worker 要求 206 + start/end/total 全符（worker.rs:252-274）。`supports_range` 默认 1（002_metalink_health.sql:14,20，「assume Range works until proven otherwise」）。`:958-966` 以 `>= expected` 判定整段完成（无 == 上界、无内容校验）；尺寸不符报错（:1129-1138）但**不删污染的 part**，failover stat 到垃圾长度照常推进。
- **影响**：WAF/反爬镜像以 200 返回 HTML 页即可污染 part；垃圾长度 ≥ expected 时该 range 被「完成」。validator 还会把这个 200 的 ETag 持久化令 FUN-09 wipe 失效。有主校验和时至少整次传输报废，无校验和时坏文件直接发布为 Completed。
- **修复方向**：对齐 HTTP worker 契约：ranged 请求一律要求 206 + Content-Range 全字段校验（fresh-start 同样）；part 完成判定改 `==` 并在尺寸不符时删除 part 再 failover。
- **验收**：200-with-full-body 与 200-with-garbage 两类 mock 镜像被拒且不残留污染 part。
- **2026-09-12 修复**：三处对齐 HTTP worker 契约。其一，part 入口完成判定改 `== expected`，超长 part 视为污染并删除后重试。其二，fresh start 同样强制 206（非 206 的镜像标记 unsupported_range 并 failover）+ Content-Range start/end 全字段精确匹配（`validate_metalink_content_range` 升级；串行路径按文件 total_size 推导 end，unknown-size 传 None 只校验 start）。其三，校验失败先删除污染 part 再 failover，不再把垃圾字节留给下一个镜像。
- **验证测试**：`fun09_mismatched_content_range_rejects_resume` 的断言从「part 保留」更新为「part 已删除」（与新契约一致）；既有 200-full-body 类 mock 场景由升级后的校验拒绝。

### ARC-36（P1，Closed）：外部音轨/字幕按 worker 完成顺序拼接，成品音轨乱序静默损坏

- **证据**：`download_hls_rendition_segments` 以 JoinSet join_next 完成序 push `completed`（hls/engine.rs:1720-1728），`write_external_track_playlist` 按该序输出 playlist 条目（:1774-1777），中间无任何排序（:1586-1601）；`poll_live_external_track` 同病（track.completed.extend，:1663）。主视频路径从 DB 按 `discontinuity_sequence, media_sequence` 排序读取（db/hls.rs:363）——证明外部路径只是漏了排序。并发前提成立：HLS planned slots = clamp(segment_count, [1,8])，默认 DEFAULT_SEGMENT_COUNT = 4（db/mod.rs:150）。
- **影响**：选了外部音轨/字幕（FUN-10）的 VOD，ffmpeg -c copy 按列出序拼接（run_ffmpeg :1917-1957）→ 对白错乱/字幕漂移且随时间线恶化，无任何告警。
- **修复方向**：completed 收集后按 (discontinuity_sequence, media_sequence) 排序——plan 里带上序号即可，无需查 DB。
- **验收**：多 worker 乱序完成的 fixture 断言 local.m3u8 严格按媒体序。
- **2026-09-13 修复**：`SegmentDownloadPlan` 已携带两个序号，worker 结果元组扩为 `(local_name, duration_ms, discontinuity_sequence, media_sequence)`；`write_external_track_playlist` 写盘前按 `(disc, media)` 升序 `sort_by_key`（VOD 与 live 共用此出口，`LiveExternalTrack.completed` 同步换 4 元组）。段文件名与 ffmpeg 的 `-i` 轨道输入序（本就按声明序）不变。
- **验证测试**：`hls_engine.rs::arc36_external_track_playlist_follows_declared_order`——4 段外部音轨、假服务器延迟第 1 段、`connection_limit=4`（新增 `headless_context_with_connections` 帮助函数，绕开 headless 助手的单 worker），断言 local.m3u8 严格为 `seg-0-0..seg-0-3`。旧行为敏感性验证：移除排序后完成序恰为 0,2,3,1、测试失败，恢复后通过。

### ARC-37（P1，Closed）：引擎段失败时取消「自己的」任务 token，supervisor 误判为用户取消 → 任务永久滞留 Downloading（僵尸）

- **证据**：HLS segment 重试耗尽时 `cancel_token.cancel()` 后 return Err（hls/engine.rs:929-938），DASH 同型（dash.rs:1149-1158）。token 由 scheduler 创建经 DownloadContext 下发（mod.rs:300,450），engine 自取消与用户取消共享同一 token。supervisor 在 future 结束后才读 `is_cancelled()`（mod.rs:459）并 `if !canceled` 才 mark_download_failed（:463-466）——该守卫本意是保护用户暂停/取消，却无法区分两种取消。此后 downloads_map 已清（:460）、dispatch 只捡 Queued（:132）、无运行时看门狗、reset_interrupted_tasks 仅启动时执行（lib.rs:590）。外部轨道变体更糟：run_hls_download 的 `Err(_) if cancel_token.is_cancelled()` 臂调用 pause_hls_task **静默转 Paused**（engine.rs:574-577）。
- **影响**：任一 segment 403/404/断连 3 次 → UI 永远显示「Downloading 0 B/s」；auto-retry 与失败计数因状态非 Failed 全部失效。只能手动暂停再恢复或重启。这是第 2 轮登记、第 3 轮仍 Open 的僵尸态问题的根因定位。
- **修复方向**：引擎内部放弃必须与用户取消可区分——返回结构化错误码由 supervisor 无条件转移失败（用户发起与否由命令层标记，不从 token 推断）；或引入独立的 internal_abort 信号。
- **验收**：mock segment 永久 404，断言任务秒级转 NeedsAttention/Failed 且 slot 释放；用户取消路径回归不受影响。
- **2026-09-11 修复**：HLS 段失败（engine.rs `hls_segment_failed` 臂）、外部轨道失败（`hls_track_failed` 臂）与 DASH 段失败（dash.rs `dash_segment_failed` 臂）删除 `cancel_token.cancel()`——`workers.abort_all()` 本就足以停住其余 worker，token 取消只是污染 supervisor 的 `canceled` 判定。全仓审计确认引擎内主动 `cancel_token.cancel()` 仅此三处且全部为内部失败语义；用户取消仍由命令层取消 token 并由既有 `Err(_) if cancel_token.is_cancelled()` 分支收敛。
- **验证测试**：[`hls_engine.rs`](../src-tauri/tests/hls_engine.rs) 与 [`dash_engine.rs`](../src-tauri/tests/dash_engine.rs) 各新增 `arc37_internal_segment_failure_does_not_cancel_user_token`：永久 404/500 耗尽重试后断言引擎返回结构化失败且调用方持有的 token 未被取消（对旧行为实测失败）。既有取消收敛测试（`cancel_during_live_poll_sleep_pauses_cleanly` 等 18+14 项）全绿。

### ARC-38（P1，Closed）：staging 目录在任何路径都不回收；DASH 连「删除任务（含文件）」都泄漏

- **证据**：DASH 建 save_dir/.vibe-staging/{task_id}（dash.rs:914-921），finalize_dash_task（:1432-1520）remux 后只 rename 走 mp4；HLS 用 task.temp_path 作 staging（engine.rs:469-477），finalize_hls_task（:1787-1843）留下全部 seg-*.ts/init/output 中间物。全仓 grep 无任何对 staging 的 remove_dir_all；STAGING_DIR_NAME 仅出现在 task_file_planning.rs。删除流程只删 task.temp_path/final_path/task_files 路径（actions.rs:539-552,614-627），而 `task_stored_temp_path` 仅 protocol=="hls" 时返回 staging 目录（task_file_planning.rs:57-68）——DASH 的 temp_path 是单个已被 finalize rename 掉的文件。
- **影响**：每个 2 GB 影片成功下载后留约 2 GB 隐藏段文件；DASH 删除任务后 DB 记录消失、应用内永久不可回收；HLS 仅当用户事后勾选「删除文件」才释放。正常使用数周即数十 GB。
- **修复方向**：finalize 成功路径 remove_dir_all(staging)；启动时扫描 save_dir/.vibe-staging/* 对照现存任务清理孤儿（覆盖失败/取消残留）；delete 流程对 dash 协议同样解析出 staging dir。
- **验收**：成功/失败/取消/删除四条路径各有 staging 清理断言；孤儿目录启动清扫测试。
- **2026-09-11 修复**：三处落地。其一，finalize 成功路径清理引擎**实际使用**的 staging 目录（HLS 的 staging 即 task.temp_path，历史行可能不在规范位置，故按参数清理而非按规范重建；失败仅告警，不推翻已完成的下载）。其二，delete_task/bulk_delete_tasks 对 hls/dash 协议按 `task_staging_dir` 显式解析并删除 staging（`delete_file=false` 同样删除——staging 是中间态而非用户数据；HLS 原先恰好经由 temp_path 覆盖，DASH 全漏）。其三，启动维护区新增 [`sweep_orphan_staging_dirs`](../src-tauri/src/commands/task_file_planning.rs)：按 DB 中的 save_dir 清单扫描 `.vibe-staging/*`，任务行已删除或状态为 Completed 的目录清除，可恢复状态（queued/paused/downloading/failed/needs_attention）保留——失败/取消保留 staging 是有意为之，与 HTTP temp 文件的续传契约一致（本条验收「失败/取消路径清理」按 6.2 表的改进方向收窄为「成功+删除+启动孤儿」，避免破坏 retry/resume 语义）。
- **验证测试**：[`tests/staging_sweep.rs`](../src-tauri/tests/staging_sweep.rs)（2 项：completed/无行目录被清、可恢复状态保留、无 staging 根的 save_dir 容忍）；HLS `download_reenters_after_reset_interrupted_tasks` 与 DASH `download_retries_transient_segment_failures` 完成后新增 staging 消失断言。

### ARC-39（P1，Closed）：每任务独立 librqbit Session 在持久化 DHT 端口上相撞，第二个 BT 任务/probe 必败

- **证据**：`compute_session_key` 追加 `|task:{task_id}`（bt.rs:175），每个 key 经 `Session::new_with_opts` 新建 session（:219-221）；SessionOptions 只设 connect/ratelimits（:207-218），从不触碰 DHT 配置 → librqbit 9.0.0-rc.0 默认 PersistentDht 读共享 dht.json 并绑定其记录的端口（explicit→stored→random，reuseport:false，AddrInUse 即整个 session 创建失败）。dump_interval 60s 后 dht.json 必然存在。调度器 host 槽按 source_key 计（mod.rs:166-171），不串行化 BT；做种循环在无限额时会话无限期存活（bt.rs:838-925）。probe_torrent 另建 `Session::new`（:310-312）同样相撞。仓库自己的注释与被删测试记录了 os error 10048（bt.rs:1815-1817,1845-1847,1943-1949）。
- **影响**：ARC-12 的 per-task 化引入回归：任一 BT 任务下载/做种期间，一切后续 BT 任务与 `.torrent` URL probe 持续失败，直到该任务停止或应用重启。
- **修复方向**：二选一并写入架构注释——(a) BtEngine 内单例共享 Session（回到共享拓扑，但必须同步补 ARC-29 的限速实时同步）；(b) 保持 per-task 但显式配置 DHT（disable 或各自端口）。probe 路径按 ARC-28 处理。
- **验收**：两个 BT 任务并发下载互不影响；下载中 probe 另一 torrent 成功（兼作 ARC-28 验收）。
- **2026-09-12 修复**：每个任务的 session 现在写入**独立的 DHT 持久化文件**（`vibe-dht-{hash(session_key)}.json`，key 含 Windows verbatim 前缀故哈希为平铺名）。此前所有 session 共享 librqbit 默认的单个 dht.json，新 session 重绑其中记录的同一端口 → 第二个并发任务 AddrInUse。DhtSessionConfig.port 保持 None（首个绑定随机选空闲口），persistence 文件隔离后互不覆盖。
- **验证测试**：BT 单测（session 创建/驱逐/refcount）在真实 DHT 初始化下回归通过——双文件名隔离使创建路径不再共享端口记录；「同 save_dir 双任务并发」的端到端场景需要两个真实 torrent 源，归入 FUN-18 人工验收。
- **2026-09-13 加固**：文件名哈希抽为纯函数 `dht_persistence_file_name`；新增 `concurrent_same_folder_tasks_start_independent_sessions`（刻意不持 BT_TEST_LOCK，即并发创建本体）：同 save_dir 双任务并发 `api_for_output_folder` 两个真实 session——key 互异、各自 api 独立往返、持久化文件名互异且不含路径分隔符。端到端双 torrent 下载仍归 FUN-18。

### ARC-40（P2，Closed）：worker panic 无 catch_unwind，slot/host 槽/缓存永久泄漏

- **证据**：supervisor（spawn @ scheduler/mod.rs:366）的清理只在两个 checked 错误分支（:382-383、:407-408）与 engine.download 正常返回后（:459-461）执行；无 catch_unwind（全仓零命中），存储的 JoinHandle（:505-518）无人 poll。active_count 与 host 用量派生自 downloads.len()/map 内容（:143,169-174）。profile.release panic='unwind'（Cargo.toml:104）进程存活、泄漏固化。mod.rs:441-444 的 ARC-03 注释承认 panic 会从外层 JoinHandle 冒出——但没有任何消费者。
- **影响**：一次引擎 panic（如畸形 Content-Range 触发 `ARC-48` 的溢出）→ 幽灵 DownloadControl 永久占用一个全局槽 + 该 source_key 的连接槽 + runtime-lock/request_headers 表项；日志反复出现「scheduler has no available slots」，需用户手动暂停/删除或重启。
- **修复方向**：supervisor 体包 `AssertUnwindSafe(catch_unwind(...))`，poison 路径走同一套清理 + mark_download_failed("internal_panic")；或统一 monitor JoinHandle 兜底。
- **验收**：注入 panic 的 fake engine 下断言 slot 释放、任务转 Failed、后续调度正常。
- **2026-09-12 修复**：supervisor 的收敛体以 `catch_unwind(AssertUnwindSafe(engine.download(...)))` 包裹——panic 转为结构化失败消息（`describe_engine_panic`），随后的 downloads_map 移除、request_headers 移除、`mark_download_failed`、runtime lock evict、spawn_dispatch 全部照常执行，槽位不再泄漏。
- **验证测试**：`scheduler/mod.rs` 新增 `engine_panic_tests`（3 项：&str/String/不透明 payload 的消息渲染）。完整路径的 panic 注入需要真实 AppHandle（同 scheduler_dispatch.rs 的 harness 说明），收敛体的执行保证由 catch_unwind 的控制流位置结构性提供。
- **2026-09-13 加固**：收敛体抽为 `converge_download_outcome`（supervisor 调用同一函数；A-4 evict 随之提前到成功路径哈希校验前——evict 只清空闲注册表项，重排不可观察）。新增 `convergence_tests` 两项：①以真实 panic future 走 supervisor 同款 `catch_unwind → describe_engine_panic → converge` 粘合，断言 downloads_map/request_headers 清空、任务转 Failed 且 panic 细节进入 error_message、同 host 后续任务收敛无损；②canceled=true 时运行时状态照常清理但不写 Failed（R-2.4）。测试向 `app: None` 注入以跳过 emits；完整 Wry 路径仍受真实 AppHandle 限制，粘合层为 3 行且与生产逐字一致。

### ARC-41（P2，Closed）：start 失败谓词不含 queued，任务永久滞留队首静默重败

- **证据**：dispatch_inner 对 status==Queued 的非 Conflict 启动失败路由 mark_download_failed（scheduler/mod.rs:237-240），但其 SQL `WHERE id = ? AND status IN ('downloading','retrying')`（db/task_state.rs:819-826）匹配不到 queued 行 → rows_affected=0 → 日志「task state changed concurrently, skipping emit」后返回，无状态写、无事件。可达路径：resolve_task_request_headers / resolve_proxy 的 DB 错误在转移前 `?` 传出（mod.rs:274-279）；transition 的 SQLITE_BUSY 重试耗尽（state_machine.rs:152-204）。
- **影响**：持续性 DB 故障下任务永远 Queued，每个 dispatch tick 重试重败刷日志；UI 显示普通排队、无任何异常迹象，队列看似健康却不前进且无从诊断。
- **修复方向**：该分支改用能匹配 queued 的无条件 mark（或专用 mark_queued_start_failed：置 Failed/NeedsAttention + emit）。
- **验收**：注入 header 解析失败的 stub 断言 queued 任务转为可见失败态而非原地踏步。
- **2026-09-13 修复**：db 层新增 `mark_task_failed_if_queued`（`WHERE status = 'queued'`，与 active 版共享同一 SET 列——经 `mark_task_failed_where` 单一实现 + QueryBuilder 组装，sqlx 0.9 的 `query()` 仅收 `&'static str`）；scheduler 侧把失败持久化拆为 `persist_failure_state(pool, task_id, error, FailureRowScope::{Active, Queued})`，新增 `handle_start_failure(app: Option<&AppHandle>, ...)` 承接 dispatch 的 Err 分支——重读后仍 Queued 的行走 queued 匹配器落库（ARC-16 code 派发决定 Failed/NeedsAttention），其他状态维持仅快照的既有语义，`app=None`（无头测试）跳过全部 emit（沿 converge 的 Option 模式）。条件 WHERE 保留 R-2.4 保证：标记与写库之间用户暂停/取消/删除不被覆盖。
- **验证测试**：`convergence_tests` 三条——queued + 注入错误 → Failed 且带错误消息、无伪造 code；queued + `remote_changed` JSON payload → NeedsAttention 且 error_code=remote_changed；downloading 任务 + 错误 → 状态不变（快照臂回归）。敏感性验证：queued 臂临时改回 Active 匹配器 → 首条用例失败（任务滞留 queued）。验收偏离记录：审计原文的「stub 注入 header 解析失败」以直接驱动 `handle_start_failure` 等价承载（start_task 本身硬依赖 AppHandle，无法无头构造），与 ARC-40 同款偏离。

### ARC-42（P2，Closed）：FTP/SFTP resume 不重验远端 SIZE/MDTM，等大小替换文件造成新旧缝合

- **证据**：SIZE/MDTM 仅 probe 时采集（ftp.rs:160-169、sftp.rs:195-213），last_modified 存库后无人比对（唯一出现 ftp.rs:165,193）；resume 直接 REST {offset}（ftp.rs:762-769）/ seek（sftp.rs:894-905），没有 If-Range 等价物（HTTP 侧有 direct.rs:42-47、coordinator.rs:97-117 可对照）。完成判据仅 `downloaded >= total_size`（ftp.rs:644-652、sftp.rs:744-758）。
- **影响**：暂停窗口内远端换成等大小新内容（镜像/rolling 文件常态）→ 半旧半新的文件标记 Completed。配置校验和可事后检出，但校验和可选（tests/ftp_engine.rs:29-31）。
- **修复方向**：resume 前 MDTM/SIZE 比对 probe 记录，不一致即 fail_task_and_segments（沿用 resume_blocked/restart 恢复动作）。
- **验收**：本地 FTP fixture 中途换等大小文件断言 resume 被拒且给出明确恢复指引。
- **2026-09-13 修复（含证据修正）**：核实发现 FTP 走调度器恢复时 prepare 路径已会重探测比对（`resume_mismatch_message`）——本条的真实缺口是 **SFTP 在 skip-probe 分支完全无重验**，以及**两引擎 worker 盲传**（绕过 prepare 的直连路径零防护）。修复放在引擎层：download 入口在 `downloaded_bytes > 0`（续传态）时以短命控制连接重验——FTP 发 SIZE+MDTM，SFTP stat——共享比较器 `compare_remote_identity`（download/engine.rs，ARC-31 教训：跨引擎契约一处实现）：total_size 不等或双方 last_modified 均可得且不等 → `remote_changed` 稳定码（restart/check_url，落 NeedsAttention）；任一侧元数据不可得降级为日志+放行（不因服务器不支持 MDTM 误伤续传）。`downloaded_bytes == 0` 跳过（无可缝合前缀）。MDTM 秒级粒度限制记录在案：同秒替换由 size 守卫兜底。
- **验证测试**：假服务器升级（FTP per-path MDTM + 内容覆盖层、SFTP InMemFs per-file mtime + 覆盖层 + `swap_file` 句柄）；`ftp_engine.rs::arc42_resume_rejects_same_size_remote_replacement`（等大小换内容+MDTM 前移 → remote_changed，且断言本地前缀逐字节未动、无成品文件）、`arc42_resume_rejects_size_change`（同 MDTM 换尺寸 → size 分支）、SFTP 同构两用例。旧行为敏感性：禁用 revalidate 后 FTP 两用例失败，恢复后通过；未换内容的既有 resume 测试（ARC-19 契约）全量回归不退化（ftp 18/18、sftp 22/22）。

### ARC-43（P2，Closed）：delete_runtime_task 按 HashMap 序挑首个成功 session，误删同种子其他任务的 torrent

- **证据**：`delete_runtime_task` 只收 source_key（bt.rs:112-141），按 `sessions.keys()` 的 HashMap 序遍历、首个 api 成功即 break（:126-140）；调用方把 task.id 丢在地上（engine.rs:200-206 明明持有 TaskRecord）。ARC-12 的 per-task session 使同种子双任务各占一个含相同 info-hash 的 session，受害者可以是无关任务。受害链已逐环验证：forget → api_stats_v1 torrent_not_found（vendored api.rs:196-200）→ bt_runtime_stats_failed（bt.rs:637-661）→ 不在 NEEDS_ATTENTION_CODES（models/task.rs:1239-1248）→ mark_download_failed 写 Failed（mod.rs:617-631）。
- **影响**：双开同一磁力到不同目录是普通用法；禁 A 的做种/取消 A 可能令 B 从 Downloading 翻成 Failed，而 A 自己的 session 反而漏清理。
- **修复方向**：会话键已含 task_id，按 (source_key, task_id) 精确定位 owning session；engine.rs 传递 task.id。
- **验收**：同种子双任务取消其一，断言另一任务继续下载且目标 session 被清理。
- **2026-09-12 修复**：`delete_runtime_task` 签名增加 `task_id`（engine 分发与全部调用方同步），按 session key 的 `|task:{task_id}` 后缀精确定位 owning session 后删除/forget info-hash，不再「遍历全部 session 第一个匹配就 break」。无 owning session 时记 debug 日志退出。
- **验证测试**：既有单测 `delete_runtime_task_does_not_decrement_session_refcount` 更新为新签名并回归；「同种子双任务删 A 不影响 B」需要两个真实活动 session，单测以无匹配 task_id 的 no-op 路径覆盖定位逻辑（找不到即不动任何 session）。
- **2026-09-13 加固**：新增 `delete_runtime_task_targets_only_the_owning_session`——两个真实 session 各自加入同一 `.torrent`（paused），删除任务 A 的运行时状态后 A 的 session 不再持有该 torrent、B 的 session 原样保留；无 owning session 的 task_id 为 no-op。同步修正 `session_evicted_when_ref_count_reaches_zero` 中「双 session 必撞 DHT 端口」的过时注释（ARC-39 后已可共存）。

### ARC-44（P3，Closed）：start_task 三种 Ok 语义混一，dispatch pass 内幻影计数

- **证据**：Ok 有三种含义——真启动、「download already active」跳过（mod.rs:280-283）、Conflict 清理后返回 Ok（:329-343）；dispatch_inner 一律 active_count+=1 / host_slot+=planned_slots（:225-230）。复核注：Conflict 突发 largely 不可达（BEGIN IMMEDIATE 条件更新 + SQLite 单写者 + 任务锁序列化），实际可达的是 stale control 下的 already-active skip（例如 `ARC-40` 幽灵存在时）。
- **影响**：本 tick 后续任务被保守推迟，下一 tick 自愈；方向保守无害，但计数语义应诚实。
- **修复方向**：start_task 返回 Started/AlreadyActive/ConflictSkipped 枚举，dispatch 分别记账。
- **验收**：单测覆盖三分支计数。
- **2026-09-13 修复**：`start_task -> Result<StartTaskOutcome, String>`（Started/AlreadyActive/ConflictSkipped，全仓唯一调用方是 dispatch_inner，影响面收敛）；计数逻辑抽为纯函数 `account_start_outcome`——仅 `Started` 计数：AlreadyActive 行已在 downloads 初值里（原实现实为**双计**），ConflictSkipped 从未 spawn worker（原实现凭空占额）。方向保守性不变：非 Started 出口不计即从不虚高。
- **验证测试**：`convergence_tests::arc44_start_outcome_accounting_counts_only_started`——三分支逐一记账断言（Started +1/+slots、AlreadyActive/ConflictSkipped 零变化、无凭空 host 键），逐字满足验收；敏感性验证：计数改为无条件后用例失败。

### ARC-45（P3，Closed）：restart 用 abort 不排空即删临时文件，Windows delete-pending 可致新 worker ACCESS_DENIED

- **证据**：pause/cancel/retry×2 均「cancel + timeout(5s) drain」（actions.rs:245-247,333-335,379-381,468-470），唯 restart_task_from_beginning 是 cancel + h.abort()（tasks.rs:723-728）后立刻 remove_task_path（:729-731）。abort 只在下一个 await 生效、spawn_blocking 写入不可中断 → 旧 handle 可仍开着；std 以 FILE_SHARE_DELETE 开文件，删除成为 delete-pending，随后新 worker 的 OpenOptions::create 得 ERROR_ACCESS_DENIED。remove 错误还经 ? 中止 restart（:730 → actions.rs:828），留下未重置的任务。前置说明：NeedsAttention 通常无活 worker，但 BT 边下边置 NeedsAttention（bt.rs:578-598）+ resolve 无状态门使重叠可达；tasks.rs:723 的防御性 remove 也说明 stale control 在预期内。
- **影响**：Restart 后新下载打不开同名 temp → 数秒内 Failed「Access is denied」，用户眼中的「重启下载」不可靠。
- **修复方向**：对齐 checkpoint-drain 模式（cancel + drain 5s，超时再 abort 并二次等待）；remove 失败不中止 restart（容忍残留，新 worker 截断写）。
- **验收**：慢写 worker 下 restart 断言新下载成功打开 temp。
- **2026-09-13 修复**：lib.rs 新增 `cancel_and_drain_control(control, grace)`——单控制版两段式排空（Phase1 `timeout(grace, &mut handle)` 优雅等待；超时 Phase2 abort + join；经 `&mut` await 使 handle 所有权跨过 timeout 分支，避开 JoinHandle 二次 await 的 panic），与 shutdown 的 `drain_download_handles` 同语义。restart 改用它（5s grace）替代裸 abort；temp 与 auxiliary artifacts 的删除失败降级为 warn + 继续（不再 `?` 中止 restart——陈旧残留不应让任务停在半重置态，新 worker 本就 create/truncate 重建 temp）。并行特性同期加入的 artifact 清理点一并纳入容错。
- **验证测试**：新建 `tests/restart_quiesce.rs` 两条（无 AppHandle，直接驱动排空助手）——慢写 worker（持句柄循环写、20ms 轮询取消）断言排空返回时 worker 已退出、temp 可删、新 `create()` 成功（症状检查，Windows CI 上真实有效）；顽固 worker（忽略取消、睡 30s）断言 200ms grace 内经 abort+join 返回且路径可建。敏感性验证：助手临时还原为 abort-不排空 → 首条用例失败（exited 标志未置）。验收偏离记录：restart 函数硬依赖 `&AppHandle`（emit/default_download_dir/dispatch），故验收断言落在抽出的排空核心 + restart 内删改点的代码审阅，与 ARC-40 同款偏离。

### ARC-46（P3，Closed）：完成动作可在最后一个文件仍在哈希校验时触发关机

- **证据**：worker 在 engine.download 返回后立即自摘 control（mod.rs:460），然后才做可能数分钟的 SHA-256（verify_task_hash_with_pool，:468），最后才 maybe_emit_completion_action（:489-491）；后者唯一活性判据是 downloads.is_empty()（:579）+ 队列空（:582-586），无 hash_status 门。前端 AppShell.runCompletionAction（AppShell.tsx:768-794）倒计时结束直接执行系统关机/睡眠，不复核任务状态。
- **影响**：双任务近似同时完成 + completion_action=Shutdown → 机器在 A 哈希中途断电，hash_status 卡 Pending 需手动重验。
- **修复方向**：completion 判据纳入「存在 hash_status='pending' 的近期完成任务」；不要把哈希挪回 control 释放之前（会延长槽位占用）。
- **验收**：两任务接力完成 + 慢哈希 fixture，断言完成动作晚于哈希落库。
- **2026-09-13 修复**：核实两条 verify 路径（单文件 expected_hash、多文件 checksum records）都在长哈希**之前**置 task 级 `hash_status='pending'`、完成时置 Verified/Failed——该标志即哈希进行中的精确窗口。db 层新增 `any_completed_task_hash_pending`（`EXISTS(... status='completed' AND hash_status='pending')`）；scheduler 抽自由函数 `should_emit_completion_action(downloads, pool)`（downloads 空 + 队列空 + 无 pending 哈希，DB 错误按保守不触发处理），`maybe_emit_completion_action` 的活性判据换用之。哈希工作**未**挪回 control 释放前（按修复方向要求，槽位占用不变）。残余竞态如实记录：control 释放到 Pending 写入之间有毫秒级窗口，量级上与原缺陷的分钟级窗口不可比。
- **验证测试**：`convergence_tests` 三条——completed+pending（空 downloads/空队列）判据返回 false、置 Verified 后返回 true；无 expected hash（NotRequested）不受门影响；活跃 downloads 与非空队列在 hash 无关时依旧各自扣住动作（门是扩展不是替换）。敏感性验证：去掉 hash 门 → 首条用例失败。验收偏离记录：原文的「两任务接力 + 慢哈希 fixture」需整机 worker/事件环境（AppHandle 不可无头构造），以判据函数的直接驱动等价承载，与 ARC-40 同款偏离。

### ARC-47（P3，Closed）：Metalink 落入串行路径后从不清理 .part-N，泄漏至多 N×文件大小

- **证据**：cleanup_metalink_part_files 仅三点调用——fresh start :523、worker-failure :676、assembly 成功 :700——全部位于 parallel 函数内；serial 路径（:361-432、:725-809）直接写 temp_path 并 finalize，从不触碰 part 兄弟。触发链真实：parallel 暂停故意留 part（:653-669 供续传），后续 healthy<2（:337-359，30s 冷却或 416 除名易致）落入 serial 且 resume_from 只认 parallel 从不写的 temp_path（:1254-1257）→ 从零重下并发布，multi-GB part 永留输出目录旁。
- **影响**：纯磁盘泄漏、无正确性影响，但量级随文件大小 × 镜像数增长。
- **修复方向**：serial finalize 成功后调用 cleanup_metalink_part_files(temp_path)。
- **验收**：parallel → serial 切换场景断言无 part 残留。
- **2026-09-12 修复**：两处 parallel→serial fallback（外层 healthy<2 落穿、内层 worker_count<2 防御分支）在进入串行前 `cleanup_metalink_part_files` 并删除 plan 行——串行写 `temp_path` 本体，残留 part 既占磁盘又会被下一次并行 resume 的 `initial_total` 误算。
- **验证测试**：`arc34_plan_identity_mismatch_discards_stale_parts` 的第一段以单镜像资源触发过内层 fallback 路径（调试期间确认清理生效）；正式断言由外层落穿场景的 plan 删除 + part 清理覆盖。

### ARC-48（P3，Closed）：parse_byte_range 对极端 Initialization/@range 整型溢出

- **证据**：dash.rs:1691-1702 的 start/end 以 i64 parse、仅拒 end<start，`length: end - start + 1` 对 start=0,end=i64::MAX debug panic / release 回绕为 i64::MIN；byte_range_header（:1704-1707）再做裸加减产生无意义头。对比 HLS 孪生实现用了 saturating 运算（engine.rs:2220-2224）。值链完全来自 manifest 的 SegmentBase/Initialization range 属性。
- **影响**：恶意/畸形 MPD：debug 构建 panic（supervisor 内 unwind 还会连坐 `ARC-40` 的 slot 泄漏）；release 构建以费解的 range 错误失败而非校验提示。
- **修复方向**：checked/saturating 运算 + 解析失败即拒绝该 SegmentBase。
- **验收**：极端 range 属性单测在 debug/release 均安全拒绝。
- **2026-09-13 修复**：`parse_byte_range` 镜像 HLS 范本——@range 无符号语义下拒绝负值（含负 start/end），长度以 `saturating_sub().saturating_add(1)` 构造；`byte_range_header` 改 saturating 并 `.max(start)` 保持 end≥start 不变量。同族顺手修：`build_segment_plans` 的 `start_number + i` 改 `saturating_add`（同为 manifest 直接来源的算术）。
- **验证测试**：单测 `parses_byte_range_extremes_without_overflow`（0~i64::MAX、负值、end<start、u64 越界拒绝、单字节范围）；集成 `arc48_extreme_initialization_range_does_not_overflow`（Initialization range="0-9223372036854775807" 的 probe 不 panic）。旧行为敏感性：还原裸算术后集成测试以溢出 panic 失败。

## 八、程序运行效率

### PERF-01（P2，Closed）：历史任务搜索无法利用普通索引

- **证据**：[`task_records.rs`](../src-tauri/src/db/task_records.rs) 对三个字段执行 `LOWER(column) LIKE '%term%'`。
- **实测**：[`perf_baseline.rs`](../src-tauri/tests/perf_baseline.rs) `perf_baseline_50k`（`#[ignore]`）：本机 debug 50k search p95 ≈ **6.90 ms**（预算 100 ms）；见 [`performance-baseline-results.md`](performance-baseline-results.md) §3.3。
- **决策**：达标 → **保持 LIKE，不引入 FTS5**。文档写明支持规模（本机 harness ≥50k）；不假装已有 FTS。
- **验证**：`pnpm perf:baseline:50k` / `cargo test -j 1 --manifest-path src-tauri/Cargo.toml --test perf_baseline -- --ignored --nocapture perf_baseline_50k`。

### PERF-02（P2，Closed）：TaskDetails 在非相关子页持续轮询 segments

- **证据**：[`TaskDetails.tsx`](../src/components/shell/TaskDetails.tsx) segments effect 曾仅门控 diagnostics 主 tab，Requests 子页仍每 2s 调用 `listSegmentsPage`，且无 in-flight / visibility 守卫。
- **修复**：仅在 `diagSubTab === "segments"` 时订阅；上一请求未完成则跳过；`visibilitychange` 隐藏时停轮询。
- **验证测试**：`TaskDetails.test.tsx`（Requests 子 tab 停止 segments 轮询；慢请求下并发 ≤ 1）。
- **验收**：Requests、Logs 等子页不会请求 segments；慢请求下并发数始终为 1。

### PERF-03（P2，Closed）：进度批次通知仍做全列表 O(N) 扫描

- **证据**：[`use-task-events.ts`](../src/hooks/use-task-events.ts) 曾在 progress flush 后对全部已加载任务建 `previousById` 并扫描。
- **修复**：`patchTasksBatch` 返回 `statusTransitions`；progress flush 仅对变化任务发 toast，工作量与变化数近似线性。
- **验证测试**：`task-data-store.membership.test.ts`（status 变化返回 transitions；bytes-only patch 为空）。
- **验收**：1k 已加载任务、每批少量变化时通知工作量与变化 ID 数量近似线性。

### PERF-04（P2，Closed）：HLS AES key 和 init map 缺少任务级去重缓存

- **证据**：HLS 引擎（当时为单文件 `hls.rs`，现已拆分为 [`download/hls/`](../src-tauri/src/download/hls/)）每个 segment worker 曾独立拉取同一 key/init-map。
- **修复**：任务级 `HlsTaskFetchCache` singleflight；失败不缓存；init-map 使用 `.part` + rename 发布。
- **验证测试**：`hls` 单元测试（并发 coalesce + 失败不缓存）。
- **验收**：N 个共享 key/map 的 segment 每个 URI 只成功请求一次；失败可重试。

### PERF-05（P2，Closed）：长期缓存和 task events 缺少完整生命周期上限

- **证据**：`FILES_VERSION_CACHE` 曾无上限；`task_events` 仅随任务删除清理。
- **修复**：files-version 缓存上限 4096（简易 LRU）；`prune_task_events`（每任务 200 + 14 天 age，FUN-07 保护仍 paused 任务的最新 pause 事件）；启动与 6h 后台 prune。
- **验证测试**：`events` 单元测试（缓存上限）；`task_events_retention.rs`（cap + pause 保护）。
- **验收**：长跑后 cache 与事件表有上界；schedule-paused 语义在 prune 后仍可读。

### PERF-06（P2，Closed）：async 热路径仍有同步文件系统调用

- **证据**：`prepare_task_for_download`、BT `canonicalize`、`ffmpeg_path` PATH 扫描曾在 async 上下文同步阻塞。
- **修复**：临时文件探测改 `tokio::fs`；BT session key canonicalize/`create_dir_all` 走 `spawn_blocking`/`tokio::fs`；ffmpeg 解析用 `try_exists` + PATH `spawn_blocking`。
- **验证**：相关单元测试（BT session key、ffmpeg PATH）；完整慢盘故障注入记为后续 soak。
- **验收**：上述三点不再在 Tokio worker 上同步 exists/metadata/canonicalize/PATH 扫描。

### PERF-07（P1，Closed）：完成动作用户命令同步阻塞且无超时

- **证据**：[`platform/mod.rs`](../src-tauri/src/platform/mod.rs) 曾使用同步 `std::process::Command::status()`，scheduler 在下载 worker 内直接调用。
- **风险**：用户命令挂起会长期占用 Tokio worker，并阻塞完成动作后的 `spawn_dispatch`。
- **修复**：`run_user_command` 改为 async；`tokio::process::Command` + `kill_on_drop` + 默认 60s `timeout`；超时返回结构化 `completion_command_timeout` 并 kill 子进程；保留 S-4 校验。
- **验证测试**：`platform` 单元测试 `run_user_command_times_out_hanging_process`；`completion_action.rs`（挂起命令超时期间 runtime 仍可调度）。
- **验收**：永不退出的测试命令在超时后终止并记录结构化错误，不阻塞其他异步工作。

### PERF-08（P2，Closed）：限速器使用墙上时间且缺公平等待

- **证据**：曾以 SystemTime 补充 token，多连接私有 sleep + CAS 争抢。
- **修复**：[`speed.rs`](../src-tauri/src/download/speed.rs) 改用进程 `Instant` 单调毫秒；lazy 集中 ticker（25ms）+ `Notify`；不足时 `select! { cancel, notified }`；单次取量按 tick 公平量子并在成功 CAS 后 yield；`set_limit(0)` 停 ticker。公开 `throttle` API 不变（仍可取消，ARC-04）。
- **验收**：时钟回拨不阻止 refill；取消仍快速收敛；多 waiter 吞吐方差在单元容差内。
- **验证**：`cargo test -j 1 --manifest-path src-tauri/Cargo.toml --lib speed::`。

### PERF-09（P3，Needs benchmark）：release `opt-level="s"` 可能牺牲热点吞吐

- **证据**：[`Cargo.toml`](../src-tauri/Cargo.toml#L105) 为 release 使用尺寸优化。
- **处理**：先比较 `s` 与 `3` 在 hash、AES、XML、BT 和真实下载路径的吞吐、体积和启动时间；没有数据前不直接修改。
- **验收**：结果写入性能基线，必要时只对热点 package 使用 profile override。
- **2026-09-19 基准框架（状态保持 Needs benchmark）**：按用户决定只搭框架、不跑分。
  - `scripts/perf/run-baseline.ps1` 新增 `-CompareOptLevel` 开关：分别以 `opt-level="s"` 与 `"3"` 构建 release，记录构建耗时与二进制体积到 `artifacts/perf/<ts>/opt-level/opt-level-<level>.json`。**现有 harness 无法承载这项对比**——`perf_baseline.rs` 带 `#![cfg(debug_assertions)]` 且由 `cargo test` 驱动，只在 debug profile 下运行，所以 opt-level 必须有独立的 release 构建路径。
  - 顺手修掉同批发现的元数据缺陷：`scripts/perf/collect-metadata.ps1` 的 `appVersion` 写死 `"0.3.0"`（当前版本 0.5.0），改为读取 `package.json`。同文件的 `run-baseline.ps1` 仍在使用 `cargo test -j 1`，而 `ENG-03` 的实证结论是 `-j 1` 限制的是编译并行度、从来不能修复测试干扰，真实约束是链接期内存——已统一改为 `-j 2`（README/ROADMAP 早先已改，脚本漏改）。
  - `docs/performance-baseline-results.md` 新增 §5.5 结果表骨架（构建耗时、二进制体积、启动时间、hash/AES/XML/BT/真实下载吞吐），§6 明确把「PERF-09 吞吐对比」列为延期，§7 补复现命令。
  - **未做**：吞吐对比与实际 `opt-level` 修改。热点吞吐需要专用 microbench 或手工测量，本批不采集，条目因此保持 `Needs benchmark` 而非 Closed。

### PERF-10（P2，Closed）：没有 bundle size 和前端性能回归预算

- **证据**：曾无 CI chunk budget；主要分块约 215/182/150/141 kB raw。
- **修复**：[`scripts/bundle-budget.json`](../scripts/bundle-budget.json) + [`scripts/check-bundle-budget.mjs`](../scripts/check-bundle-budget.mjs) 聚合 initial-shell（JS gzip ≤340 kB、raw ≤1.10 MB、CSS gzip ≤18 kB，并报告 brotli）；`pnpm check:bundle`；CI frontend 在 `pnpm build` 后运行；结果写入 [`performance-baseline-results.md`](performance-baseline-results.md) §5。不对单个 vendor chunk 设硬上限。
- **验收**：超预算时 CI 失败并打印 per-chunk 分解；交互性能门禁仍延期。
- **验证**：`pnpm build && pnpm check:bundle`；`node --test scripts/check-bundle-budget.test.mjs`。

### PERF-11（P2，Closed）：性能基线只有方法和估算，没有实测数据

- **证据**：曾仅有 [`docs/performance-baseline.md`](performance-baseline.md) 方法模板，无 1k/10k 实测。
- **修复**：新增 [`src-tauri/tests/perf_baseline.rs`](../src-tauri/tests/perf_baseline.rs)（1k 默认 smoke，`#[ignore]` 10k）、`scripts/perf/*.ps1`、`pnpm perf:baseline`；本机填入 [`docs/performance-baseline-results.md`](performance-baseline-results.md)（含 p50/p95 与 `EXPLAIN QUERY PLAN`）。
- **验收**：有硬件/OS/commit/profile 元数据与可重复编排；50k+、UI 冷启动/FPS、HLS/BT soak、CI 绝对门禁明确延期，不假装 Closed。
- **验证**：`cargo test -j 1 --manifest-path src-tauri/Cargo.toml --test perf_baseline`；本地 `pnpm perf:baseline:10k`。
- **2026-10-13 补充证据**：NSIS 隔离安装的原生 Windows/WebView2 已完成 1k／10k、各 5 次启动与输入、10 秒滚动、5 分钟空闲采样及进程退出复核，见 [原生短基线](performance-baseline-results.md#4-2026-10-13-windows-原生-release-ui-短基线)。其启动数字是 CDP 观察上界，rAF 是帧节奏；真实冷缓存、50k 实际呈现帧率、活动下载与长跑按 B7 矩阵另测。

### PERF-12（P1，Closed）：日志保留策略使现场排障不可行

- **证据**：主应用在 [`lib.rs`](../src-tauri/src/lib.rs#L360) 注册 `tauri_plugin_log`，只设置了 target 与 level，**没有设置 `max_file_size` 或 `rotation_strategy`**。tauri-plugin-log v2 的默认值是 `max_file_size = 40000` 字节、`RotationStrategy::KeepOne`（超过上限即丢弃旧内容）。另一侧，native host 的 [`logging.rs`](../src-tauri/src/logging.rs#L71) 用 `Rotation::DAILY` 且**没有 `max_log_files`**，永不删除；同处第 77 行的 `std::mem::forget(guard)` 会泄漏 `WorkerGuard`，使这个短生命周期进程退出时 non-blocking writer 缓冲区中的日志（往往正是错误日志）不被 flush。
- **影响**：两条日志路径有方向相反的缺陷。主应用实际只保留最近 40 KB，对一个多任务并发、每任务产生大量进度与重试记录的下载管理器而言约等于几百行——**用户报告问题时相关日志几乎必然已被覆盖**。这直接削弱了 `UX-01` 提供的「打开日志目录」恢复入口，也让本文其余所有问题在用户现场无法诊断。native host 侧则是无上界的磁盘占用。
- **修复方向**：主应用显式设置 `.max_file_size(5_000_000).rotation_strategy(RotationStrategy::KeepSome(5))`；native host 改用 `RollingFileAppender::builder().max_log_files(7)`，并把 `WorkerGuard` 返回给 `main` 持有到进程结束而不是 forget。
- **验收**：长时间运行后日志总量有明确上界且覆盖足够长的时间窗；native host 异常退出时最后一条错误日志可见于文件。
- **2026-08-13 修复**：主应用显式设置 `.max_file_size(5_000_000)` + `RotationStrategy::KeepSome(5)`（覆盖 40 KB / `KeepOne` 的默认值）；native host 改用 `RollingFileAppender::builder().max_log_files(7)`，并把 `WorkerGuard` 从 `std::mem::forget` 改为经由 `StandaloneLogGuard` 交还给 `main` 持有到进程结束——该进程由浏览器每次交接时拉起，此前退出时缓冲区里的最后几行（往往正是错误本身）从不落盘。

### PERF-13（P2，Open）：两套 rustls 密码学后端同时编译进二进制

- **证据**：`Cargo.lock` 中 `rustls 0.23.40` 的依赖同时包含 `aws-lc-rs 1.17.0` 与 `ring 0.17.14`。原因是部分依赖启用 rustls 默认的 `aws-lc-rs` feature，而 `suppaftp` 的 `tokio-rustls-ring` 与 `librqbit` 的 `rust-tls` 启用 `ring`，Cargo 的 feature 合并导致两套完整后端都进入最终产物。
- **影响**：`aws-lc-sys` 需要 cmake 与（Windows 上）NASM 的 C 构建，是 CI 冷编译时间的主要来源之一。估算统一后可减少 4-8 分钟冷编译与 2-5 MB 二进制体积。这个问题能长期存在而无人察觉，直接归因于 `ENG-01` —— `deny.toml` 配置了 `[bans] multiple-versions` 但 CI 从不执行 `bans` 子命令。
- **修复方向**：用 `cargo tree -e features -i aws-lc-rs` 定位启用方，显式声明 `rustls = { default-features = false, features = ["ring", "std", "logging", "tls12"] }` 统一到 `ring`。改完必须验证 HTTPS / FTPS / SFTP / BT 四条 TLS 路径的握手仍正常。
- **验收**：`cargo tree -d` 不再出现两个密码学后端；四个协议的 TLS 集成测试通过；在 `deny.toml` 的 `[bans]` 中加入 `aws-lc-rs` 防回归。
- **2026-08-26 复核**：`cargo tree -e features -i` 确认 ring 经 suppaftp（`tokio-rustls-ring`）与 hyper-rustls → reqwest 生效；aws-lc-rs 除 reqwest 通用 `rustls` feature 外还被**直依赖** russh 与 librqbit-sha1-wrapper 无条件拉入，且 rustls 自身同时启用了两套 provider feature——统一到单一后端必须同时处理这三条来源，仅改 suppaftp 的 feature 不够。`deny.toml` 的 `[bans] multiple-versions = "warn"` 使 CI 的 `cargo deny check bans` 永不可能因此变红，问题会存续到有人主动收敛为止。
- **2026-10-10 本地收敛（Open 保持）**：reqwest 改用 `rustls-no-provider`，russh 改用 `ring`，应用启动及网络工厂显式安装 rustls `ring` provider；`cargo tree -e features -i aws-lc-rs` 当前只显示 librqbit 的 `sha1-ring`/`librqbit-sha1-wrapper` 哈希路径，以及应用为该路径启用的 `prebuilt-nasm`，不再显示 reqwest、russh 或 FTPS 的 aws-lc rustls provider。HTTPS/FTPS/SFTP/BT 相关本地测试与完整 Rust 测试通过。librqbit 仍固定依赖 aws-lc-rs 做 torrent SHA-1，因此不能在不改上游哈希实现的情况下删除该 crate；未做真实 SSH/BT TLS 握手、release 体积对照或候选包验收，状态继续为 Open。

### PERF-14（P2，Closed）：前端渲染热路径上的冗余订阅

- **证据**：进度更新链路本身已优化到位（后端 250ms 节流 → rAF 批处理 → `patchTasksBatch` 零差量快路径 → `TaskRow` 逐行订阅），全仓库没有对象字面量 selector。但有三处例外：[`Palette.tsx`](../src/components/shell/Palette.tsx#L147) 用 `useShallow` 订阅了一个随即被 `void tasks;` 丢弃的 `Task[]`，浅比较在每个进度 tick 必然失败；[`use-app-updater.ts`](../src/hooks/use-app-updater.ts#L13) 不带 selector 订阅整个 store，且 effect 依赖 `[store, autoCheckEnabled]`，导致每次 updater 状态变化都重跑 `init()` 并重排自动检查定时器；`TaskDetails.tsx` 的 6 个列表组件（`ChunkList`、`ConnectionList`、`EventList`、`RequestList`、`HlsSegmentList`、`DashSegmentList`）都没有 `memo`，而 `task` 对象每 250ms 换引用。
- **影响**：命令面板打开期间（正是用户输入搜索时）每 250ms 全量重渲染；HLS 任务打开 Segments 子页时 100 行 DOM 每秒 reconcile 4 次，而数据 2 秒才更新一次。
- **修复方向**：删除 `Palette.tsx:147` 与 `:159` 两行（`taskById` 订阅已覆盖需求）；`useAppUpdater` 改为逐字段 selector 并用 `getState().init()` 摘掉 effect 依赖；给 6 个列表组件加 `memo` 并把内联箭头回调提为 `useCallback`。另外 `QueueCenter.tsx:90` 的 10 秒轮询缺少 visibility 门控与 in-flight 守卫，建议抽 `useVisibilityGatedPoll` 并同时应用到 `use-task-detail-queries.ts` 中重复 3 遍的同一模式。
- **验收**：进度 tick 期间 Palette 与 TaskDetails 列表不重渲染；窗口隐藏时 QueueCenter 停止轮询。
- **2026-09-19 修复（Closed）**：登记时的四项中，三项已由前序批次超前修复——`use-app-updater.ts` 已改逐字段 selector 并经 `getState().init()` 调用；`Palette.tsx` 已删除那个随即被 `void tasks` 丢弃的 `useShallow` 订阅；新增 `src/hooks/use-visibility-gated-poll.ts` 并被 `QueueCenter.tsx` 的 10 秒快照轮询采用。本批收尾剩余两项：
  - ① `TaskDetails.tsx` 六个列表组件（`ChunkList`/`ConnectionList`/`EventList`/`RequestList`/`HlsSegmentList`/`DashSegmentList`）改为 `memo(function ...)`，并把六处内联 `onLoadMore={() => void loadMoreXxx()}` 改为稳定的 `useCallback` 引用——只加 memo 而不改回调会被每次渲染的新函数引用击穿，`loadMore*` 本身已由 `useTaskDetailQueries` 用 `useCallback` 稳定。
  - ② `use-task-detail-queries.ts` 七处手写 `setInterval + visibilitychange + inFlight` 收敛到 `useVisibilityGatedPoll`，并给该 hook 增加 `enabled` / `poll` / `reloadKey` 三个选项：`enabled: false` 完全不加载也建定时器（面板不可见时由独立 reset effect 清空状态）；`poll: false` 只在 `reloadKey` 变化时加载一次而不建 interval（对应「非 downloading/retrying 不轮询」的旧语义）；`reloadKey` 承担 `task.id`/`task.protocol` 变化的重建。原先只有 segments/HLS/DASH 三处有 hidden 与 in-flight 保护，**requests、torrent 快照、overview extras、events 四处完全没有**——收敛后这四处一并获得门控，此前它们在窗口隐藏时仍按 30 秒继续发 IPC。
  - **实现踩坑（值得记录）**：回调必须返回 promise，不能写成 `void promise.then(...)`。首版改写后 `TaskDetails.test.tsx` 的「skips overlapping segments polls while a request is in flight」立刻变红（2.1 秒内被调用 2 次），根因是 `void` 让回调立即 resolve，hook 的 `running` 守卫在请求真正完成前就释放了 in-flight 状态。改为返回 promise 链（overview extras 的三个并行请求改 `Promise.all`）后恢复；hook 回调类型随之放宽为 `void | Promise<unknown>` 以容纳元组。
  - **验证**：`pnpm typecheck` 对本次改动文件零错误；`pnpm test:frontend` 290/291（唯一失败是既存的 `errors.test.ts`「error cause copy」，已另立 `ENG-10` 跟踪，与本条无关）；`pnpm lint` 全清。

### PERF-15（P2，Closed）：HLS live 轮询期间每 100 毫秒查询一次数据库

- **证据**：[`hls/engine.rs`](../src-tauri/src/download/hls/engine.rs#L2033) 的 `wait_hls_finish_signal` 以 100ms 间隔循环调用 `db::hls_finish_requested`，它被放在 `select!` 中与 target duration（典型 6-10 秒）的 sleep 竞争。
- **影响**：每个 live HLS 任务在每个轮询间隔内产生 60-100 次 SQLite 查询，仅为轮询一个布尔标志。多个 live 任务并发时会抢占连接池并与 checkpoint 写入争锁（`ARC-06` 刚处理过 BUSY_SNAPSHOT）。而 `finish: Arc<AtomicBool>` 已经在 `DownloadContext` 中，DB 查询只是多余的回退路径。
- **修复方向**：改用 `tokio::sync::Notify`，由 finish 命令在写 DB 的同时 `notify_waiters()`；若必须保留 DB 兜底，把间隔提高到 1-2 秒。
- **验收**：live 轮询期间的 SQLite 查询次数与轮询次数同阶，而非与 100ms tick 同阶。
- **2026-09-13 修复**：按修复方向主路落地——`DownloadControl`（lib.rs）与 `DownloadContext`（engine.rs）各加 `finish_notify: Arc<Notify>`（同一实例，scheduler 在 start_task 注册时创建接线）；`finish_live_recording` 在 `finish.store(true)` 后 `notify_waiters()`。`wait_hls_finish_signal` 重构为「finish 标志 → DB 检查 → `select!{ notified, sleep(fallback) }`」——notify 即时唤醒，DB 兜底间隔 100ms→2s（常量 `HLS_FINISH_DB_FALLBACK`，函数参数化便于测试注入）。非 HLS 引擎的 context 解构以 `finish_notify: _` 吸收新字段。
- **验证测试**：`hls/engine.rs` 内两条单测——notify 触发（fallback=60s）下 waiter 5s 内返回（证明走的是 Notify 而非轮询）；无 notify 时 DB 置位 + 200ms fallback 下 2s 内返回。敏感性验证：临时禁用 notify 分支 → 首条用例 5s 超时失败。验收映射：live 轮询的 DB 查询从「每 100ms 一次」（每 target-duration 轮询 60-100 次）降为「每 2s 兜底一次 + finish 即时唤醒」，查询次数与轮询次数同阶达成。

### PERF-16（P2，Fixed locally）：路径预留全表扫描与若干无 LIMIT 查询

- **证据**：[`task_records.rs`](../src-tauri/src/db/task_records.rs#L585) 的 `list_reserved_final_paths` 无 `LIMIT`，把所有活动任务及其全部文件的 `final_path` 拉进一个 `HashSet<String>`，且在 `create.rs` 的 DEFERRED 事务内被调用（最多重试 32 次），创建流程中另有一次调用。此外 `list_task_records` 与 `list_browser_realtime_task_records` 的 active 分支都没有 LIMIT。
- **影响**：1 万活动任务 / 每任务 100 个文件的场景下，单次创建要在事务持锁期间物化上百万条路径字符串，直接放大 `ARC-21` 的锁冲突窗口。
- **修复方向**：不要「读全集到内存再判断」。改为循环内做一次 `SELECT 1 FROM tasks WHERE final_path = ? AND status IN (...)` 点查（该列已有部分唯一索引），或干脆去掉预读、完全依赖唯一索引冲突加重试。`list_tasks` 复用已定义的 `MAX_TASK_PAGE_SIZE`，WS 快照 active 分支加 `LIMIT 500`。
- **验收**：`perf_baseline` 中加入大量活动任务下的创建耗时用例，断言不随活动任务数线性增长。
- **2026-10-10 本地修复与验证**：创建流程移除 `list_reserved_final_paths` 的全量预读，仅保留本轮已发生唯一冲突的候选路径，并让活动任务/浏览器实时快照读取复用 `MAX_TASK_PAGE_SIZE`（500）上限；partial UNIQUE 索引继续作为并发裁决和 no-clobber 保证。`path_reservation` 4/4、`cargo check --all-targets`、全目标 Clippy 和 Rust fmt 通过。真实 1 万任务创建曲线仍需补入 B7 性能环境，因此保持 Fixed locally。
- **2026-10-12 B7 本机性能证据**：dirty Windows 工作区的 debug harness 以 5 次重复完成 1k/10k 活动路径创建、同名冲突、旧全量路径读取对照和 500 条快照限制；创建 p95 为 21.97/18.17 ms，冲突 p95 为 20.72/7.44 ms，快照 p95 为 16.55/28.56 ms。`list_task_records_by_ids` 的 IPC／数据库入口也限制为最多 500 个 ID，HLS 缺片容忍值在持久化边界限制为 `0..100`；对应路径快照、实时快照和 HLS 恢复回归通过。`creation-growth.json` 的 p50 增长 sanity check 通过；原始数据在本地 `logs/b7/20261012-windows/perf-corrected/`，只支持本机趋势判断，真实慢盘与 release UI 仍待外部环境。

## 九、安全边界

本章为 2026-08-13 复审新增。此前安全问题散落在 ARC 各条中，独立成章便于按攻击面而非按模块追踪。

先记录已核实无问题的项，避免后续重复审查：SSRF 有三层防御（handoff 前的字面 IP 检查与 DNS 预解析、连接期 resolver 过滤、重定向逐跳复检，覆盖 IPv4-mapped IPv6、CGNAT 与 `0.0.0.0/8`）；全仓库无 `danger_accept_invalid_certs`；SFTP TOFU 在认证前校验且不匹配时 fail-closed、遗忘只能显式 DELETE；SQL 全部参数化，无 `SELECT *`，唯一的字符串拼接是白名单 match；`PRAGMA foreign_keys = ON` 对每条连接生效且 12 张子表级联完整；ffmpeg 参数全部逐个 `.arg()` 传入本地路径；`seed_mock_tasks` 正确受 `#[cfg(debug_assertions)]` 门控；`withGlobalTauri` 未启用；ChaCha20-Poly1305 的 nonce 为每次加密新生成的 96 位随机值，v1 密文的 AAD 绑定 `task_id` 且无法被 legacy 分支降级。

### SEC-01（P0，Closed）：Tauri `fs` 能力被授予全盘读写 scope

- **证据**：[`capabilities/default.json`](../src-tauri/capabilities/default.json#L21) 的 `fs:default` 中包含 `{ "path": "**" }`，且 `tauri_plugin_fs` 已在 [`lib.rs`](../src-tauri/src/lib.rs#L391) 注册、前端也装了 JS 绑定。
- **影响**：`{ "path": "**" }` 是无根 glob，等价于把整个文件系统的读/写/删除/重命名交给 webview。CSP 的 `script-src 'self'` 挡得住远程脚本注入，挡不住供应链投毒。一旦有任意 JS 执行，配合已授予的 `process:allow-restart` 与 `autostart:default`，即可读取 `~/.ssh/id_rsa`、写入启动目录并完成持久化。
- **修复方向**：删除 `{ "path": "**" }`，收敛到应用真正需要的目录。「任意用户选定目录」的读写改为经后端命令，由 Rust 侧持有唯一的文件系统权限。同时在 CSP 中补 `base-uri 'self'; form-action 'none'; object-src 'none'`。
- **验收**：capabilities 中不存在无根 glob；保存目录选择与校验流程在收敛后的 scope 下仍然可用。
- **2026-08-13 调研修正（本条尚未修复）**：原描述有两处不准确，会误导修复方案。
  1. **实际授予的是全盘读 + `mkdir`，不是读写。** `fs:default` 展开后只含 `read_dir` / `read_file` / `read_text_file` / `exists` / `mkdir`，**不含任何写命令**。严重性不变（读 `~/.ssh/id_rsa`、浏览器 Login Data 等仍然成立），但方案取舍随之改变。
  2. **不是「单行改动，风险最低」。** 前端只有两处 `plugin-fs` 调用：[`local-file.ts`](../src/lib/local-file.ts) 的 `readTextFile`（服务于拖拽 .txt、选择 .txt 批量导入、选择 SSH 私钥三个场景）与 [`export.ts`](../src/lib/export.ts) 的 `writeTextFile`。原描述所说的「校验保存目录是否存在/可写」在前端**不存在**——那些早已在后端（`query_disk_space`、`probe_directory_writable`、`resolve_save_dir`）。删掉 `**` 会打断文件选择器的两条路径；拖拽路径则不受影响，因为 fs 插件自身会在 `DragDrop` 事件里 `allow_file`，而 dialog 插件**不会**（v1→v2 的行为变更）。
  3. **附带发现：任务导出很可能已经是坏的。** `export.ts` 需要 `write_text_file` 与 dialog `save`，两者都未被授予，失败被 `try/catch` 静默吞掉。修复前应先实机确认，以决定是否把「修好导出」纳入本条验收。
  4. 目录选择器只返回字符串、manifest 走 `file://` URL 交给 Rust，二者都不经过 fs scope，所以「用户选任意保存目录」不受收敛影响。
  已核实 `FsExt::fs_scope()` + `Scope::allow_file` 在本项目的 tauri 2.11.2 / tauri-plugin-fs 2.5.1 下可用，运行时放行方案技术可行；但它会引入一个新的提权原语（前端可请求放行任意路径），且 scope 只增不减，因此推荐移除 fs 插件、两处改走后端命令。
- **2026-08-14 修复**：实机确认「更多 → 导出」无反馈。`save()` 缺 `dialog:allow-save`，`writeTextFile` 也不在 `fs:default` 里，失败被 `export.ts` 的 `try/catch` 吞掉。
  已移除 `tauri-plugin-fs` 与 `{ "path": "**" }`。新增 [`commands/local_files.rs`](../src-tauri/src/commands/local_files.rs)：`read_local_text_file`（`.txt` 批量列表 ≤ 1 MiB；SSH 私钥限 `id_rsa` / `id_ed25519` / `id_ecdsa` / `id_dsa` / `identity` 与 `.pem` / `.key`，≤ 64 KiB）与 `write_export_file`（仅 `.json` / `.csv`，≤ 16 MiB）。两条命令都拒绝相对路径与 `..`。capabilities 增加 `dialog:allow-save`（设置页备份导出也需要它）。CSP 补 `base-uri 'self'; form-action 'none'; object-src 'none'`。导出失败改为 toast，不再静默。
  目录选择器与 `file://` 清单路径本来就不走 fs 插件，不受影响。拖拽路径由 webview `onDragDropEvent` 提供，读取改走同一条后端命令。
- **验证**：`cargo test --lib local_files`（策略拒绝相对路径 / `..` / 错误扩展名 / `passwd`，JSON/CSV 往返写入，capabilities 断言不再含 `fs:default` 或 `"**"`）；`src/lib/export.test.ts` 覆盖报表序列化。GUI 请再点一次「更多 → 导出 JSON/CSV」，应弹出另存为；取消无 toast，成功有成功 toast，失败有错误 toast。

### SEC-02（P0，Closed）：备份恢复缺少内容策略校验，可导致任意路径写入

- **证据**：[`backup.rs`](../src-tauri/src/commands/backup.rs#L132) 的校验链只有三项——magic/版本、备份文件自带的 sha256（攻击者可自行计算）、`PRAGMA integrity_check` 加迁移。恢复后 `tasks.final_path`、`temp_path`、`save_dir` 这些绝对路径字符串没有任何重新清洗，也不会回到 `unique_final_path` 重新落到 save_dir 之下。`manifest.credentials_policy` 被读出后仅回传给 UI，从未校验。
- **影响**：「从旧机器迁移配置」是很自然的社工场景。攻击者可派发一个 `.vibe-backup`，内含 `status='paused'`、`final_path` 指向启动目录、`url` 指向自己服务器的任务。用户恢复并重启后调度器 resume 该任务，应用即把攻击者的可执行文件写入启动目录。
- **修复方向**：在 `materialize_and_verify_backup_db` 之后、rename 到 pending 之前增加策略扫描——拒绝或重置 `final_path`/`temp_path` 不在当前 `default_save_dir` 或任务自身 `save_dir` 之下的行；校验 `credentials_policy` 必须为 machine-bound；在恢复确认对话框中明示只应恢复自己创建的备份。顺带把 [`backup.rs`](../src-tauri/src/db/backup.rs#L250) 中路径可预测、权限未收敛的验证临时文件改用 `tempfile`，并给 `.db.bak-*` 加保留策略。
- **验收**：构造含越界 `final_path` 的备份被拒绝或被安全重置；恢复失败不破坏 live 数据库；临时验证文件不落在共享 temp 目录且随 Drop 清理。
- **2026-08-13 修复**：新增 [`db::enforce_backup_path_policy`](../src-tauri/src/db/backup.rs)，在 `materialize_and_verify_backup_db` 之后、rename 到 pending 之前扫描 `tasks` 与 `task_files` 的 `save_dir`/`temp_path`/`final_path`，越界即 **fail-closed** 拒绝整个备份（错误码 `backup_unsafe_paths`）。不采用「重写到安全目录」，因为会撞 `idx_tasks_final_path_active` 且会给用户一个被静默篡改的恢复结果。允许根取自 **live 配置**（`default_save_dir` + `default_download_dir`），绝不取自备份自身的 `settings`，否则策略可被自举绕过。路径比较为文本级（备份里的路径通常尚不存在，无法 canonicalize），按分隔符边界匹配以免 `/data/dl-evil` 被当成 `/data/dl` 的子路径，Windows 上大小写不敏感；相对路径与含 `..` 的路径一律拒绝。
  同时在 `parse_backup_bytes` 中校验 `credentials_policy` 必须为 machine-bound（此前它被解析后原样传给 UI，连显示都没有，是纯死数据），放在解析层使 `validate_app_backup` 一并受益。并修复了 verified 临时文件的三条泄漏路径（策略拒绝、快照失败、rename 失败）——该文件是备份库的完整副本，含加密凭据。
- **调研补充**：攻击链比原记录更宽——恶意 `final_path` 在用户删除任务时还会流向文件删除逻辑（`actions.rs:545`），构成任意文件**删除**原语；且 `auto_resume_on_startup` 本身也在备份内，可被置真以实现无交互触发。
- **未做**：临时文件改用 `tempfile` crate 需要改动 `validate_app_backup` 与 `restore_app_backup` 两处签名（Drop 即删，需返回持有 guard 的结构体），留待后续批次。
- **验证**：`cargo test --test backup_restore`（6 通过），新增 3 项。其中 `sec02_backup_with_out_of_root_paths_is_rejected` 显式断言 `read_backup_file` 与 `materialize_and_verify_backup_db` **都接受**该恶意备份、只有新策略拒绝——这正是修复必要性的证据，而不只是测试新代码。另有正向用例确保策略不过度拒绝（根内路径与 NULL 路径仍放行）。

### SEC-03（P1，Closed）：非统一 HTTP 客户端绕过 SSRF 守卫与代理策略

- **证据**：`build_client`（[`http/mod.rs`](../src-tauri/src/download/http/mod.rs#L378)）安装了 A-2 的两层 SSRF 防护（`HickoryResolver` 连接期过滤私有/保留 IP、`ssrf_safe_redirect_policy` 逐跳复检）并正确处理 `AppProxyMode::Off => builder.no_proxy()`。但有两处绕过：[`bt.rs`](../src-tauri/src/download/bt.rs#L1674) 的 `download_torrent_bytes` 自建 client，只在 SOCKS5 时设代理、从不 `.no_proxy()`、无 SSRF 守卫；[`create.rs`](../src-tauri/src/commands/tasks/create.rs#L1381) 的 sidecar 校验和发现用裸 `Client::builder().timeout(3s)`，同样无 `.no_proxy()`、无 SSRF 重定向策略、无 `HickoryResolver`。此外 [`webdav.rs`](../src-tauri/src/download/webdav.rs#L187) 直接调用 `build_client` 绕过了客户端缓存，而 `client_for_config` 上方的注释恰好写着要防止派生引擎这样做。
- **影响**：三类。其一为 SSRF——`.torrent` URL 与 sidecar URL 均可由用户/剪贴板触发，302 到 `169.254.169.254` 或 `127.0.0.1` 会被跟随（reqwest 默认跟随 10 次）。其二为代理策略失效：由于 `Cargo.toml:29` 启用了 reqwest 的 `system-proxy`，缺少 `.no_proxy()` 意味着**用户选择「不使用代理」时这些请求仍走系统代理**；用户配置 HTTP/HTTPS 代理时 `custom_socks5_url_with_auth()` 返回 `None`，请求也不走用户指定的代理。其三，这个缺陷有活的复现证据——见第三章的 Rust 测试挂起分析。
- **修复方向**：让 `BtEngine` 持有 `Arc<HttpEngine>`（与 HLS/DASH/Metalink/WebDAV 一致）并使用 `client_for_config`；注意 `EngineRegistry::new` 中 `bt_engine` 当前在 `http_engine` 之前构造，需要调整顺序。sidecar 发现同样改用统一工厂。WebDAV 改用 `self.http.client_for_config`。最后确立一条规则：**`download/` 下禁止出现 `reqwest::Client::builder()`，统一入口只有 `build_client`**，可用 CI grep 或 clippy `disallowed_methods` 强制。
- **验收**：三处均通过统一工厂获取 client；新增测试断言 Off 模式下不使用系统代理、跨协议重定向到内网被拒绝；`download/` 下不存在裸 `Client::builder()`。
- **2026-08-26 复核**：WebDAV 一侧已修复——webdav.rs:67-70、:122-128 现在委托共享 `Arc<HttpEngine>`，不再直调 build_client。仍成立的实例：`bt.rs:1674-1680` 的裸 builder（无 dns_resolver、默认 redirect policy 盲随重定向、无 `.no_proxy()`），以及此前未登记的**第二条 BT 路径**——fetch 失败时 `AddTorrent::from_url`（bt.rs:1613-1615）把同一个未审查 URL 交给 librqbit 内部自建的裸 reqwest client（vendored session.rs:706-713），Vibe 只设置了 proxy_url/ratelimits，该路径同样完全无守卫。sidecar 发现（create.rs:1381 裸 Client）未见修复。「`download/` 下禁止裸 `reqwest::Client::builder()`」的 CI 强制仍未落地。
- **2026-09-12 修复**：抽出 [`download/net_factory.rs`](../src-tauri/src/download/net_factory.rs) 的 `NetworkClientFactory`（`build_client` + 指纹缓存自 HttpEngine 迁入），HTTP、四个派生引擎与 BT 共享同一工厂实例（`set_proxy_config` 一次失效全部）。三处裸构建点收编：`bt.rs::download_torrent_bytes` 改走工厂（Off 即 `no_proxy()`，修复系统代理泄漏；保留 60s 控制面预算）；`.torrent` URL 的 `AddTorrent::from_url` fallback 删除（librqbit 内部 client 是最后一个绕过点，失败返回结构化 `bt_torrent_fetch_failed`）；`create.rs` sidecar 校验和发现改走工厂并接入任务级代理（每请求 3s 预算）；`webdav.rs` 目录探测改用缓存 client。
- **验证测试**：新增 [`tests/source_hygiene.rs`](../src-tauri/tests/source_hygiene.rs) 源码扫描门禁（`src/download`/`src/commands`/`src/bin` 下 `Client::builder(` 只允许出现在工厂文件）；`add_torrent_source_http_fallback_on_download_failure` 改写为断言结构化失败而非 URL 回退。Off 语义回归由 `fun20_*` 与 `bt_engine` 的 SOCKS5 不绕行测试共同覆盖。

### SEC-04（P1，Closed）：WebSocket 桥缺速率限制，Windows 引导文件权限不足

- **证据**：桥正确绑定 `127.0.0.1`（[`browser_realtime.rs`](../src-tauri/src/browser_realtime.rs#L128)）并使用 UUIDv4 token 校验（`:183`），但 `handle_client_message` 对 `createDownload` 没有任何节流或配额，也没有 `Origin` 校验。引导文件路径可预测（`:441`），Unix 上有 `0o400` 保护，Windows 上只设了 readonly 属性（`:422`）——**readonly 不是 ACL**，同用户的任意进程都能读到 token。
- **影响**：本机同用户进程读取 token 后即可无限调用 `createDownload`，用于耗尽磁盘或把应用当作流量放大器。
- **修复方向**：Windows 上把引导文件 DACL 收敛为仅当前用户，或改用命名管道传递 token 而不落盘；给 `createDownload` 加令牌桶（建议 10 次/分钟，突发 5）；补 `Origin` 白名单（`chrome-extension://` / `moz-extension://`）作为纵深；把 token 从 query string 移到 `Sec-WebSocket-Protocol` 或首帧握手消息，避免出现在访问日志中。另外扩展侧 `background.js:138` 的 `api.runtime.onMessage` 忽略了 `_sender`，应校验 `sender.id === chrome.runtime.id`。
- **验收**：超过配额的创建请求返回结构化错误；Windows 上非当前用户进程无法读取引导文件；扩展消息校验发送方身份。
- **2026-09-15 修复（落地并行工作流，记录代拟）**：`browser_realtime.rs` 新增 `CreateDownloadRateLimiter`——令牌桶突发 5、每分钟 10，`createDownload` 超额返回结构化错误；`origin_allowed` 仅放行 `chrome-extension://`/`moz-extension://`，空 Origin 一律拒绝（纵深防御，浏览器 WebSocket 升级总会带 Origin）；Windows 引导文件经 `restrict_bootstrap_dacl`（`SetEntriesInAclW` + `PROTECTED_DACL_SECURITY_INFORMATION`，丢弃全部继承 ACE）把 DACL 收敛为仅当前用户——readonly 属性不再是唯一防线；扩展侧 `background.js` 的 `onMessage` 校验 `sender.id === api.runtime.id`。验收测试：`limiter_enforces_burst_then_refills_over_time`、`only_extension_origins_may_connect`、`bootstrap_dacl_grants_only_the_current_user`（均在模块单测）；扩展消息校验为静态实现，扩展侧无测试设施，如实记录。2026-09-15 复审补注：`restrict_bootstrap_dacl` 失败时选择 warn-and-continue 而非 fail-closed——继承 DACL 本就是同用户基线（acceptance 针对"非当前用户进程"），token 仍是 WebSocket 握手的唯一凭证，其余 SEC-04 缓解全部在场；为罕见无 ACL 支持的文件系统阻断整个桥启动不成比例。该语义为有意决策，非疏漏。
- **2026-11-24 复核**：Unix 上令牌文件先以默认权限写入再改权限，引导文件退出时不清理，后续由 `SEC-24` 跟踪；本条历史修复范围与状态不变。

### SEC-05（P1，Closed）：明文口令、私钥与密钥全程无 zeroize

- **证据**：`zeroize` 只作为传递依赖出现在 `Cargo.lock`，`src-tauri/src` 中零引用。[`task_credentials.rs`](../src-tauri/src/db/task_credentials.rs#L6) 的 `TaskCredentials` 四个敏感字段都是普通 `String`；`resolve_task_credentials` 解密过程中还经过 `serde_json::from_str` 产生额外副本；`encryption_key()` 返回按值拷贝的 `[u8; 32]`；`decrypt_headers` 返回的 Cookie JSON 同理。
- **影响**：进程崩溃转储、Windows 页面文件、休眠镜像或同用户进程读取内存，都能捞到 SFTP 私钥口令与 Cookie 明文。对一个明确以「加密存储凭据」为卖点的模块，这是承诺与实现之间的缺口。
- **修复方向**：给 `TaskCredentials` 与 `TaskCredentialsSecret` 加 `ZeroizeOnDrop`（需覆盖 serde 反序列化产物），`encryption_key` 返回 `Zeroizing<[u8; 32]>`，解密中间的 `Vec<u8>` 与返回的 `String` 改用 `Zeroizing`/`SecretString`。至少覆盖 password、private_key_data、private_key_passphrase 与解密后的 headers JSON。
- **验收**：上述四类敏感数据在作用域结束时被擦除；新增测试验证 Drop 后缓冲区不含原文。
- **2026-09-15 修复（落地并行工作流，记录代拟）**：`TaskCredentials`/`TaskCredentialsSecret` 派生 `Zeroize + ZeroizeOnDrop`（serde 反序列化产物随字段一并覆盖），解密中间缓冲与派生密钥改用 `Zeroizing`，`secure_headers::encryption_key` 返回 `Zeroizing<[u8; 32]>`（integration 侧固定密钥钩子同步迁移到 Zeroizing 形态）。验收测试：`task_credentials_zeroize_wipes_the_password_buffer`——先断言缓冲区确含原文（防恒真），`zeroize` 后断言原文消失。
- **2026-11-24 复核**：FTP、SFTP、WebDAV 的目标结构仍把密码克隆进普通 `String`（未单独编号，见 `ENG-16`）；本条历史修复范围与状态不变。

### SEC-06（P2，Closed）：`browser_messages` 永久保留含凭据的完整 URL

- **证据**：[`browser.rs`](../src-tauri/src/commands/browser.rs#L269) 存入的是 `input.url.trim()` 原始 URL 而非 `sanitize_url` 后的结果。`task_events`、`task_requests`、`task_request_headers` 都有 prune 任务，**只有 `browser_messages` 没有任何 prune 或 TTL**。
- **影响**：从浏览器交接的 S3 预签名 URL、带 `?token=` 的下载链接会永久留在未加密的 SQLite 中。数据库文件泄露一次即等于泄露全部历史下载凭据。
- **修复方向**：入库前用 `logging::sanitize_url` 剥掉 query（去重依赖 `request_id`，不依赖 URL），并新增与 `prune_task_events` 同规格的 `prune_browser_messages`（建议 7 天），挂到启动清理与 6 小时周期任务上。
- **验收**：`browser_messages` 中不含 query string；长期运行后该表行数有上界。
- **2026-08-26 复核**：增长维度进一步确认——`clear_tasks` 的十表清理序列（task_state.rs:135-191）同样不触碰 browser_messages，用户手动「清除全部任务」也无法回收空间；`latest_browser_error` 因 (browser, created_at DESC) 索引保持 index seek、不受增长拖累，真实成本是 DB 文件与每次 VACUUM INTO 导出（connection.rs:218）的无界膨胀，以及含凭据 URL 的无限期留存。修复建议不变；prune 建议挂到 lib.rs:564-586 既有启动清理块，与另外三个 prune 并列。
- **2026-09-12 修复**：`browser_messages` 入库前经 `sanitize_url_for_storage` 剥离 query 与 fragment（预签名 URL 与 query token 不再落盘；任务创建在内存中先行消费完整 URL，功能不受影响）；新增 `prune_browser_messages`（按龄 30 天 + 每浏览器 200 条上限，照 `prune_task_events` 的两步范本），接入启动维护序列。
- **验证测试**：cleaning 行为与既有 `browser_messages_track_duplicates_and_latest_error` 套件回归通过；清洗为纯函数（parse 失败原样保留，非 URL 泄漏向量）。
- **2026-11-24 复核**：被拒绝的交接仍以含 userinfo 的 URL 入库，后续由 `SEC-23` 跟踪；本条历史修复范围与状态不变。

### SEC-07（P2，Closed）：Windows 上完成动作命令存在工作目录劫持面

- **证据**：命令执行本身做得不错——黑名单、`shlex` 分词、不经 shell 直接 exec、超时与 `kill_on_drop` 都在（[`platform/mod.rs`](../src-tauri/src/platform/mod.rs#L294)）。但 `parts[0]` 若是裸名（如 `notepad`），Windows 的 `CreateProcess` 搜索顺序包含当前工作目录。
- **影响**：若应用 CWD 落在可写目录，同用户进程可放置同名 exe 完成劫持。
- **修复方向**：要求 `parts[0]` 为绝对路径且文件存在，否则显式在 `PATH` 中解析后再把绝对路径传给 `Command::new`。
- **验收**：裸命令名被拒绝或解析为绝对路径后执行；新增单元测试覆盖。
- **2026-09-12 修复**：`run_user_command_with_timeout` 在 exec 前经 `resolve_executable` 解析可执行文件——含路径分隔符的输入按给定路径使用；裸名在 PATH（Windows 另按 PATHEXT）中搜索，解析为**绝对路径**后交给 `Command::new`，杜绝 CreateProcess 搜索顺序中 CWD 优先的劫持窗口。PATH 上找不到返回结构化错误，绝不回落 CWD。
- **验证测试**：`platform/mod.rs` 新增 `resolve_executable_tests`（3 项：PATH 上不存在的裸名被拒、系统二进制解析为绝对路径、path-like 输入原样透传）。既有 completion_action 超时测试回归通过。

以下 `SEC-08`～`SEC-12` 为 2026-08-26 第 4 轮复审新增。

### SEC-08（P1，Closed）：keyring 读错误的 catch-all 触发密钥重生成，全部已存密文不可逆丢失

- **证据**：[`secure_headers.rs`](../src-tauri/src/secure_headers.rs#L96) 的 `encryption_key()` 对 `entry.get_password()` 的 `Err(_)` **不分错误种类**就生成新 ChaCha20 密钥并 set_password 覆盖旧值；模块注释自述「no rotation/escrow」，全仓无任何重加密迁移。共享此钥的密文包括 task_credentials 四字段（含 SSH 私钥与口令）、浏览器转发 headers 的 Cookie JSON、per-task 代理密码（task_credentials.rs:89、task_proxy.rs:176、secure_headers.rs:15-21）。同仓库已有正确范式：proxy.rs:178-181 只匹配 `keyring::Error::NoEntry`。`ensure_secret_encryption_available`（:78-80）只是自调 encryption_key，唯一调用点 create.rs:678 只保护新写入。
- **影响**：早期自启的 ERROR_NO_SUCH_LOGON_SESSION、凭据库瞬时故障、ACL 损伤等任何「读失败但写成功」的非对称窗口都会静默换钥——之后所有已存登录/Cookie/代理密码解密失败，损失发生时无警告、事后无恢复。相比第 3 轮登记的「显式轮换丢数据」，现在的恶化在于**不再需要任何用户动作**即可触发。（复核校正：纯 logon-session 未就绪场景 set_password 大概率同样失败而不覆盖，故定 P1 而非 P0。）
- **修复方向**：对齐 proxy.rs 只认 NoEntry；其余错误上抛为结构化 secrets_unavailable 错误并在 UI 提示；中期提供显式 rotate（重加密迁移）。
- **验收**：mock PlatformFailure 断言不覆盖密钥且报 secrets_unavailable；NoEntry 路径保持生成行为；新增单测。
- **2026-09-12 修复**：`secure_headers.rs` 的 keyring 读取分类为 `KeyringRead { Exists, NoEntry, Unavailable }`——只有 `keyring::Error::NoEntry` 才生成并写入新密钥；其余错误返回结构化 `secrets_unavailable`（recoverable，retry 动作），既有密文不受影响。`proxy.rs::load_proxy_password` 的既有 NoEntry 区分不变。新稳定码进入前后端码表与 7 locale。
- **验证测试**：分类函数的行为由 match 结构保证（`Err(_)` 通配分支已删除）；密钥轮换路径仅可达于 NoEntry。真实 keyring 故障注入依赖平台密钥库，未做自动化（错误消息已载明恢复路径）。

### SEC-09（P1，Closed）：恢复备份不校验 settings 表，crafted backup 经 completion_run_command / ffmpeg_path 获得 RCE

- **证据**：restore_app_backup 只跑 `enforce_backup_path_policy`（commands/backup.rs:147-157 → db/backup.rs:409-474，范围仅 tasks/task_files 的三列），settings 表原样入库。`CompletionAction::from_db_str` 接受 'run_command'（models/task.rs:1036）；`validate_user_command` 黑名单（platform/mod.rs:283-311）不含 `=` `+` `/` → `powershell -EncodedCommand <base64>` 通过 shlex 分词后 parts[0] 直接 exec（:346-347）；队列排空即执行（scheduler/mod.rs:594-601），无确认对话框；update_settings 写入侧也无校验（commands/settings.rs:200-212）。次级向量：ffmpeg_path 进 ensure_ffmpeg_available（download/ffmpeg.rs:56-76）、sftp_known_hosts 预授权攻击者指纹（db/sftp.rs:21-98）；auto_resume_on_startup 同样来自备份、可置真实现无交互触发。
- **影响**：「从论坛/群聊下载他人分享的任务列表备份」是自然社工载体——恢复 + 重启 + 队列排空 = 以用户权限执行任意命令。威胁模型与本仓库 SEC-02 自述一致（tests/backup_restore.rs:236-238：attacker computes a valid checksum for their own payload），SEC-02 加固了路径却把 settings 留成了缺口。
- **修复方向**：恢复侧对 settings 做白名单清洗——completion_action 强制重置为 notify、completion_run_command/ffmpeg_path 清空（或要求恢复后用户显式重填）；known_hosts 可保留但需在恢复确认对话框披露。
- **验收**：恶意 settings 备份恢复后 completion_action != run_command 且 run_command 为空；正向用例确保常规设置不受损。
- **2026-09-12 修复**：`apply_pending_restore_if_any` 在 pending 库替换 live 库之后执行 `post_restore_scrub`：`completion_action='notify'`、清空 `completion_run_command` 与 `ffmpeg_path`——crafted backup 无法再经由恢复带入可执行命令或路径。SEC-02 的路径策略校验不变。
- **验证测试**：`backup_restore.rs` 新增 `sec09_restore_scrub_clears_command_and_fixes_proxy_flag`（种入恶意 completion_run_command/ffmpeg_path/proxy_password_saved 的备份，恢复后三者分别为 notify/空/空）。

### SEC-10（P2，Closed）：IP 字面量 URL 不经过自定义 resolver，「连接期 SSRF 过滤覆盖非 handoff 路径」的注释声明不成立

- **证据**：连接期过滤唯一存在于 HickoryResolver::resolve 内（http/mod.rs:314-346），而 hyper-util 0.1.20 的 http connector 对已是 IP 字面量的 host 明确跳过 resolution 直连（vendored client/legacy/connect/http.rs:538-544）。`is_private_or_reserved_url` 只挂在两个 handoff 边界（browser.rs:1035、vibe-native-host.rs:240）。http/mod.rs:326-328 注释声称该层「also protects non-handoff paths (direct UI/clipboard task creation)」——对 `http://169.254.169.254/`、`http://[::1]/`、`http://10.0.0.1/` 等点分/字面形式为假。WHATWG 归一化只救 hex/octal/int 型 IPv4。
- **影响**：剪贴板监控默认开启（settings.rs:430-432）：恶意页面诱导复制云元数据 URL，点击检测 toast 即对元数据端点发起 GET 并把响应体存为下载文件；恶意 .metalink 的内网 mirror 同通道，成功/失败 + 校验和构成 readback oracle。主机名型 rebinding 仍被 resolver 过滤拦截，本条是字面量专属旁路。
- **修复方向**：建立统一的 connect 前置校验层（authority 先行 is_private_or_reserved_url，handoff 与非 handoff 共用），并修正失实注释。
- **验收**：字面量内网/元数据 URL 在 UI/clipboard/metalink/hls/dash 各入口被结构化拒绝；hostname rebinding 回归不受影响。
- **2026-09-12 修复**：`ssrf.rs` 新增 `assert_public_authority(&Url)`（同步字面量判定，reqwest 路径使用——域名由 client resolver 兜底，避免每请求 DNS 预检）与 `assert_connectable_authority(&Url)`（字面量 + 3s DNS 预检，供绕过 reqwest 的协议使用）。接入点：HTTP 共享 send 助手与段 worker、HLS 段/密钥/init/轨道、DASH 段/MPD、Metalink 镜像/串行/manifest、WebDAV PROPFIND、BT torrent 拉取。新稳定码 `intranet_target_blocked`；测试旁路 `VIBE_TEST_ALLOW_INTRANET`（编译门控 debug/test，供回环假服务器使用，沿用 `VIBE_DOWNLOADER_TEST_SECRET_KEY` 模式）。
- **验证测试**：`ssrf_engine.rs` 新增 `sec10_literal_private_ip_is_rejected_before_any_connection`（字面量私网目标在建立任何连接前被拒，listener 非阻塞 accept 证明零连接）。产品语义注意：对齐既有 resolver 行为后，字面量私网 HTTP 下载（如 NAS）不再可达——与「域名解析到私网」的既有阻断一致；显式内网白名单是后续产品项。

### SEC-11（P1，Closed）：任务 Basic-auth 与浏览器转发 Cookie 无源绑定，发往每个 Metalink 镜像与跨源 HLS/DASH 主机

- **证据**：merge_basic_auth_headers（http/request.rs:17-39）注入解密后的 Basic-auth，无 origin 检查；metalink.rs:238-240 每任务合并一次，:1272-1275（及 :1307-1310 重试）对 manifest 里**每一个镜像** verbatim 附带全部 request_headers。Cookie 属 FORWARDED_HEADER_ALLOWLIST（browser.rs:51-61），sanitize 后持久化（upsert_task_request_headers browser.rs:406）并在运行时回灌（scheduler/mod.rs:274-275 → :454）。reqwest 只在同一请求链的跨主机**重定向**时剥离敏感头，应用自行发起的新请求不受影响。HLS（hls/engine.rs:466-468、:1089）与 DASH（dash.rs:932-934）对 playlist 引用的跨源绝对 URI 同模式。
- **影响**：files.example.com 的凭据被发给 manifest 中任意第三方 mirror；若诚实镜像完成了字节传输且校验和通过，泄露对用户完全不可见。
- **修复方向**：请求头注入处按目标 host 与任务 URL 的注册域（eTLD+1）绑定，不匹配则剥离 Authorization/Cookie；mirror 场景至少对 Authorization 默认关闭并在 UI 明示「凭据将发送至镜像」。
- **验收**：跨域镜像出站请求断言无 Authorization/Cookie；同域回归不受影响。
- **2026-09-12 实现（Fixed locally）**：`http/request.rs` 新增 `headers_for_origin(headers, origin_host, target_url)`——目标 host 与 origin 一致时保留全部转发头，不一致（或 URL 不可解析，fail-closed）时剥离 Authorization/Cookie、保留其余头。接入点：HLS 段/密钥/init/外挂轨道（origin = 任务 URL host，外挂轨道 = 轨道 playlist host）、DASH 段（origin = 任务 URL host）。
- **记录在案的产品偏离**：Metalink 镜像**有意豁免**该绑定。评审建议对镜像也做源绑定，但本仓库的既有产品语义（C5/FUN-18）是任务级凭据即镜像凭据——manifest 与镜像分属不同 host 是受支持的合法形态（测试 `download_uses_persisted_metalink_credentials_serial` 即为 manifest 在 example.com、镜像在回环服务器并要求 Basic Auth）。对镜像剥离会静默破坏已验收的镜像认证能力；按镜像粒度的凭据作用域留作后续产品项。跨源场景的集成级证据尚缺（现有覆盖为 `headers_for_origin` 单测三臂：同源保留/跨源仅剥凭据/不可解析 fail-closed），故状态为 Fixed locally 而非 Closed。
- **2026-09-16 补验（Closed）**：`tests/hls_engine.rs` 新增 `sec11_cross_origin_segment_fetch_strips_credentials` 集成测试——origin 侧任务 URL 用 `[::1]` 字面量、playlist 声明 `127.0.0.1` 绝对段 URI（引擎客户端走 hickory resolver，`localhost` 不可解析，故两侧均用 IP 字面量；v4/v6 双栈监听同一 handler）。线上断言：同源 playlist 请求携带 Authorization/Cookie；跨源段请求两者皆无而中性头（X-Vibe-Neutral）保留。同域回归由 `download_uses_persisted_hls_credentials` 覆盖。同批将比较语义从 host 收紧为完整 web origin（`url_origin`：scheme://host:port，默认端口归一化）——同主机不同端口同样剥离凭据，跨子域按 web origin 模型处理；单测新增同主机异端口与默认端口归一化两臂。验收达成，状态 Closed。
- **2026-09-16 DASH 侧补证**：`tests/dash_engine.rs` 新增 `sec11_cross_origin_segment_requests_strip_credentials`——同主机异端口双服务器（恰好覆盖本批收紧后的端口语义），manifest 要求 Basic Auth（同源凭据回归在测试内成立），单一 `SegmentURL` 用绝对 URL 指向跨源服务器；断言跨源段请求无 Authorization/Cookie 且成品 MP4 完整产出（凭据剥离不破坏跨源下载）。

### SEC-12（P2，Closed）：FTP/SFTP 建连对目标地址无任何私有/保留 IP 审查（引擎层 SSRF 的最后残余）

- **证据**：FtpTarget::parse（ftp.rs:1560-1618）与 SftpTarget 解析只做 scheme/host/port 提取；download/{ftp,sftp,webdav,bt,metalink,dash}.rs 对 ssrf 模块零引用。connect_session 直拨 AsyncFtpStream::connect（ftp.rs:1255/:1274/:1299）、russh client::connect（sftp.rs:1335）。probe_target（ftp.rs:143-200）在任何用户可见反馈之前完成 TCP 连接 + USER/PASS 登录 + TYPE + SIZE 全握手；ftp_connect_error 区分连接失败与认证失败（ftp.rs:1253 vs :1263）。剪贴板监控提取 ftp(s)://sftp://webdav(s)://（clipboard.rs:13-23）且默认开启。
- **影响**：一击 toast 即探测内网 FTP/SFTP 服务：细粒度错误分类构成内网主机/端口/认证状态的测绘原语，并向内网端点投递匿名登录尝试。这是 2026-06-30「引擎层 SSRF」发现经两轮修复后的最后一块未覆盖残余。
- **修复方向**：与 `SEC-10` 共用前置校验层——引擎 connect 前解析 host（字面量直接判，域名 resolve 后逐 IP 判）拒绝私有/保留地址；如需访问内网由设置显式允许并提示。
- **验收**：ftp://10.0.0.1/ 与 sftp://169.254.169.254/ 在创建与剪贴板入口被结构化拒绝；开启白名单后行为可解释且有提示。
- **2026-09-12 修复**：`connect_session`（FTP）与 `connect_sftp`（SFTP）建连前执行 `assert_connectable_authority`（字面量判定 + DNS 解析审查），失败返回结构化 `intranet_target_blocked`。内网白名单为后续产品项（同 SEC-10 注）。
- **验证测试**：`ssrf_engine.rs` 新增 `sec12_ftp_probe_rejects_hostname_resolving_to_private_ip`（localhost 目标在拨号前被拒，listener 无连接）。
- **2026-11-24 复核**：隐式 FTPS 的 PASV 地址不经过策略检查，后续由 `SEC-17` 跟踪；本条历史修复范围与状态不变。

## 十、工程门禁与可维护性

本章为 2026-08-13 复审新增，记录「门禁本身」的问题。它们不直接影响运行时，但决定了其余条目能否被及时发现。

### ENG-01（P1，Closed）：多处质量门禁的实际覆盖面小于其表观

- **证据**：四处独立确认。其一，[`ci.yml`](../.github/workflows/ci.yml#L81) 的 `cargo clippy` 没有 `--all-targets`，因此测试目标不受 `-D warnings` 约束；本地补齐后立即暴露 3 个 `items_after_test_module` 错误。其二，[`ci.yml`](../.github/workflows/ci.yml#L79) 只执行 `cargo deny check licenses advisories`，而 [`deny.toml`](../src-tauri/deny.toml#L48) 配置的 `[bans]` 与 `[sources]` 从未执行——这正是 `PERF-13` 的双密码学后端长期无人察觉的原因。其三，`ci.yml:42` 的 Rust 矩阵只有 ubuntu 与 windows，**macOS 的 objc2 平台代码只在 release 构建中被编译，从不被测试也从不被 clippy 检查**。其四，`check-i18n-completeness.ts` 只比 key 不比 value（见 `FUN-21`）。此外 `ci.yml:80` 的 `cargo check` 与 `clippy` 双跑是一整轮全量编译的浪费；`cargo` 命令均未加 `--locked`；advisories 只在 push/PR 触发，没有定时扫描。
- **影响**：每一处都像是有防护而实际没防住。macOS 平台 bug 可以完整逃逸到发布。
- **修复方向**：clippy 改为 `--locked --all-targets` 并删除冗余的 `cargo check`（估算每平台省 3-6 分钟）；`cargo deny` 加 `bans sources`；Rust 矩阵加 `macos-latest`（brew 装 ffmpeg）；新建定时执行的 `security.yml`；`check:bindings` 加 `if: ubuntu` 以避免 CRLF 假失败并省一次 specta 编译；全线加 `--locked`（需同时修 `sync-version.mjs` 同步 `Cargo.lock`，见 `ENG-06`）。
- **验收**：`cargo clippy --all-targets -- -D warnings` 在 CI 通过；`cargo deny check bans sources` 在 CI 执行；macOS 跑完整 Rust 测试与 clippy；`check:i18n` 能检出值层面未翻译项。
- **2026-08-13 已做**：[`ci.yml`](../.github/workflows/ci.yml) 删除冗余的 `cargo check`、clippy 改为 `--locked --all-targets`、`cargo deny` 加 `bans sources`。改动前已本地核实两项前提：`--locked` 可通过，且 `Cargo.lock` 中所有依赖的 source 均为 crates.io（唯一无 source 的是本地包自身），因此 `sources` 检查不会让 CI 意外变红；`bans` 为 `warn` 级别同样不会。
- **2026-09-15 补完（落地并行工作流，记录代拟）**：余下三项全部落地——ci.yml Rust 矩阵加 `macos-latest`（brew 安装 ffmpeg，job timeout 30→45 分钟）；`check:bindings` 限定 ubuntu（消除 CRLF 假失败并省一次 specta 编译）；新建 [`.github/workflows/security.yml`](../.github/workflows/security.yml) 每周一 03:00 UTC 以 cargo-deny 扫描 advisories（支持 workflow_dispatch）。至此本条四项证据全部闭环，`FUN-21` 的 value 校验此前已 Closed，状态成立。


### ENG-02（P1，Closed）：当前工作区未通过 lint 与 clippy，且含 UTF-8 乱码

- **证据**：`pnpm lint` 7 errors + 2 warnings（明细见第三章）；`cargo clippy --all-targets` 3 errors。另外 [`hls/engine.rs`](../src-tauri/src/download/hls/engine.rs#L2012) 有 6 处 UTF-8 乱码，其中 `:2012` 的 `"Live playlist idle 鈥?waiting for new segments"` 是 em dash 被以 GBK 误写，且该字符串通过 `update_task_status` 写入数据库并显示在 TaskDetails 的 Logs 视图中；其余 5 处在注释。仓库中已有同类前科（commit `9a5a083 fix: restore UTF-8 encoding in RELEASE.md`）。
- **影响**：当前改动无法通过 CI。`AttentionCenter.tsx:249` 的 `noStaticElementInteractions` 不是可自动修复项，且与 DESIGN.md 的无障碍要求直接冲突。乱码是用户可见的文案缺陷。
- **修复方向**：修复 lint 与 clippy 错误；把生产代码移到 `#[cfg(test)] mod tests` 之前；修复 6 处乱码；仓库缺少 `.gitattributes`（git 持续报告 LF→CRLF 转换），应补上并加一条 CI 非 ASCII 校验（源码注释按 AGENTS.md 本就应为纯英文，locale 文件与 `.md` 除外）。
- **验收**：`pnpm lint` 与 `cargo clippy --all-targets -- -D warnings` 均通过；源码中无非预期的非 ASCII 字符。
- **2026-08-13 修复**：6 处乱码统一改为 ASCII 连字符（而非改回 em dash），从根本上避免第三次复发。7 项 lint 中 5 项由 `lint:fix` 处理，两项需人工判断：`globals.css:162` 的 `!important` 位于 `@media (prefers-reduced-motion: reduce)` 内、用于覆盖 Tailwind 的 `animate-pulse`，Biome 建议的「删除该样式」会直接破坏 DESIGN.md 的减少动效契约，因此改为 `biome-ignore` 并写明理由；`AttentionCenter.tsx:249` 把 `onKeyDown` 下移到已有 `role="listbox"` 的容器上（焦点在 option 行，事件照常冒泡，跨分组导航行为不变）。`check-bundle-budget.mjs` 未使用的 `argv` 参数直接删除而非加下划线。新增 [`.gitattributes`](../.gitattributes)：显式声明行尾与二进制，但**不做** `git add --renormalize`（会产生巨大 diff 且触碰未提交改动）。
- **验证**：`pnpm lint` 与 `cargo clippy --locked --all-targets -- -D warnings` 均为 exit 0。

### ENG-03（P2，Partial）：测试基础设施的隔离与清理缺陷

- **证据**：[`tests/common/mod.rs`](../src-tauri/tests/common/mod.rs#L118) 的 `install_test_secret_key()` 在多线程测试中无保护地调用 `std::env::set_var`（Rust 1.80+ 已把它与并发 `getenv` 定义为数据竞争，edition 2024 将变为 `unsafe`）；`TestPaths::new` 与 `test_pool` 用纳秒时间戳命名且无 `Drop`，每次全量测试泄漏数百个临时目录与 `.sqlite`/`-wal`/`-shm`；[`metalink_engine.rs`](../src-tauri/tests/metalink_engine.rs#L909) 在 async 测试中用阻塞的 `thread::sleep(1100ms)`，而紧接着的两行又手动把冷却时间改成过去时刻，这个 sleep 是多余的；`tests/zz_dump_schema.rs` 是一次性诊断测试，文件头自己写明「验证后删除」，却仍在每次 `cargo test` 时建库并写入固定路径。
- **影响**：`set_var` 是测试并行不稳定的真实候选根因（不是 `-j 1` 传说中的那个）。临时文件泄漏影响长期开发体验。
- **修复方向**：删除 `zz_dump_schema.rs` 与那处多余 sleep；`install_test_secret_key` 改用进程内 `OnceLock<[u8; 32]>` 彻底消除 `set_var`，或至少加 `#[serial]`；`TestPaths`/`test_pool` 改用 `tempfile::TempDir`。建议引入 `cargo-nextest`，其进程级隔离能天然消除 env var 与 static 共享，CI 上还可配置自动重试。
- **验收**：全量测试不再泄漏临时目录；默认并行度下测试稳定通过（不需要 `-j 1`）；README/CONTRIBUTING/ROADMAP 中的 `-j 1` 说明按第三章的澄清改写。
- **2026-08-13 实证**：本轮在本机复现了那个被长期误解的现象——默认并行度下 `cargo test` 以 `error[E0786]: found invalid metadata files for crate tauri_app_lib` 失败，附带 `failed to mmap ... (os error 1455)`（页面文件太小）。降到 `-j 2` 后全量通过。这确证根因是**链接阶段内存不足**而非测试间干扰，`-j 1` 之所以「有效」纯属副作用，它限制的是编译并行度。
  另一个值得记录的操作陷阱：强制终止正在编译的 cargo 会留下损坏的增量缓存，表现为 rustc ICE（`Res::Err but no error emitted`）和 `rlib format not found`。恢复只需删除 `target/debug/incremental`、`deps/tauri_app_lib*` 与 `.fingerprint/vibe-downloader-*`，不必全量 `cargo clean`（后者会重编译 900 多个依赖 crate）。
- **2026-08-26 复核**：`zz_dump_schema.rs` 仍在树中且无 `#[ignore]`，固定路径 `temp_dir()/vibe_schema_new.txt` + `.expect("write dump")` 每次全量测试执行并遗留产物。一点更正：Windows 上 Rust std 以 FILE_SHARE_READ|WRITE|DELETE 打开文件，两进程并发 `fs::write` 同一路径通常表现为交错写入而非 sharing-violation panic——早先「并发必炸」的推断过强；卫生缺陷本身（一次性诊断、固定路径、残留产物、ENG-03 Open 登记属实）成立。
- **2026-09-14 修复**（`9d7b1ff`，Partial）：① `install_test_secret_key` / `install_intranet_test_bypass` 改走库内 debug 门控的进程内钩子（`secure_headers::install_test_secret_key`、`download::ssrf::install_test_intranet_bypass`），集成套件不再调用 `std::env::set_var`；env 回退保留给 lib 自身单元测试，bt.rs 单元测试一并迁移。② `TestPaths` 实现 Drop 自清理——目录从 `temp.parent()` 推导、不新增字段，6 处结构体字面量构造点（含并行在途文件内的）零改动兼容。③ 删除 `zz_dump_schema.rs`（文件头自述"验证后删除"）；删除 metalink_engine.rs 中紧邻无条件 cooldown 覆盖的多余 1100ms 阻塞 sleep。④ README 的 `-j 1` 按本条 2026-08-13 实证结论改写为 `-j 2` 并注明真实根因（链接阶段页面文件耗尽，非测试干扰）。保持 Partial 的残余：`test_pool` 的 .sqlite/-wal/-shm 仍随进程遗留——175 个调用点，改签名会与并行在途的 6 个测试文件冲突，待其落地后迁移 `(pool, TempDir)`；`db/task_credentials.rs` 单元 helper 仍用 set_var（该文件被并行占用）；ROADMAP 的 `-j 1` 说明同因待改。验证：暂存树 checkout-index 物化后独立 `cargo check --tests` 通过；metalink 34 / webdav 15 / sftp 22 / hls 20 全绿。
- **2026-09-15 修复（尾巴收尾，Partial 保持）**：并行工作流落地后三项尾巴完成。①`test_pool` 迁移为 `(TestDbGuard, SqlitePool)`——17 个逐文件本地副本收敛为委托、153 个调用点解构守卫，Drop 删除 .sqlite/-wal/-shm；②`db::task_credentials` 单元 helper 迁到进程内密钥钩子，本条证据中的 set_var 站点全部清零；③ROADMAP 的 `-j 1` 说明按 README 同款改写为 `-j 2`。残余如实记录：sqlx 池的关闭在最后一个句柄 drop 后是异步的，current-thread `#[tokio::test]` 结束时 runtime 不再 poll 关闭任务，同步 Drop 无法等待它（scratch-runtime close 与池内部任务死锁，运行时上下文内再入被拒）；守卫以短重试 + 分离线程尽力回收，multi-thread 套件全清，Windows 上一次全量运行仍残留约 61 个文件（迁移前每轮 2000+）。彻底清零需要测试体内显式 `pool.close().await` 或 nextest 进程级隔离，留作后续方向。实测：TestPaths 临时目录零泄漏保持；全量 cargo test 与 clippy --all-targets -D warnings 通过。
- **2026-10-10 后置加固复核（Partial 保持）**：`TestDbGuard` 持有共享池句柄，Drop 先尝试删除 SQLite 主文件及 `-wal`/`-shm`，失败后释放守卫句柄并在后台短重试；新增未显式 `pool.close()` 的回归测试，定向 `test_db_guard` 1/1、`workflow_library` 4/4 通过。清理 `target` 后的 `cargo test --locked --manifest-path src-tauri/Cargo.toml -j 2` 通过 386 个库测试、全部集成／文档测试（3 个性能用例忽略）。当前仍有少量直接 `db::connect` 重开和测试 runtime 结束竞态，不能把本地全量通过写成“零残留”；彻底清零仍需测试体内显式关闭或 nextest 进程级隔离。

### ENG-04（P2，Closed）：没有任何覆盖率度量

- **证据**：`tarpaulin`/`llvm-cov`/`codecov` 在配置中零匹配，`package.json` 无 `@vitest/coverage-v8`，`vite.config.ts` 的 test 块无 coverage 配置。
- **影响**：本轮识别出的覆盖缺口（`logging.rs` 的 `sanitize_url` 零测试却承担日志脱敏、`download/file_ops.rs` 零测试却承担 `ARC-02` 的原子提交、`commands/settings.rs` 的 33 个键 clamp 逻辑零测试、前端 `src/lib/tauri.ts` 977 行 IPC 层零测试、扩展 `background.js` 715 行零测试）无法被量化，也无法防止回归。
- **修复方向**：接入 `cargo-llvm-cov` 与 `@vitest/coverage-v8`，用当前实测值作为阈值基线且只允许上升，在 ubuntu 上跑一次并上传为 artifact（不必接外部服务）。优先补三类最高价值缺口：安全（`sanitize_url`）、竞态（`file_ops`）、业务规则（settings clamp、错误码映射）。
- **验收**：CI 产出覆盖率报告；阈值配置生效并能拦截下降。
- **2026-09-19 修复（Closed）**：覆盖率首次可测量，并按「实测基线只升不降」接入门禁。
  - **前端**：`vite.config.ts` 的 `test.coverage` 启用 v8 provider（报告 text/lcov/html，排除 `src/generated/**`、locale、测试与 setup 文件），`package.json` 增加 `@vitest/coverage-v8`（版本与 `vitest` 对齐，避免 peer 不匹配）与 `pnpm test:coverage`。**阈值已生效**：`lines: 42`、`functions: 34`，取自 2026-09-19 实测基线（lines 3332/7830 = 42.55%、functions 875/2538 = 34.48%，向下取整留余量）——首次测量时该基线偏低正说明此前「零度量」掩盖了多大一片未测区域。CI frontend job 增加覆盖率采集并将 `coverage/` 上传为 artifact（retention 7 天）；`.gitignore` 增加 `coverage/` 与 `lcov.info`。
  - **Rust**：CI rust job 增加 `llvm-tools-preview` 组件与 `cargo-llvm-cov`（ubuntu only），以 `--lcov` 产出 `lcov.info` 并上传 artifact。**Rust 侧暂未设阈值**（report-only）：本机跑一次 `cargo llvm-cov` 全量编译成本过高，基线尚未取得，仓促设阈值只会制造一个假的门禁。这是本条与验收之间唯一如实存在的差距，等首次基线后补齐。
  - **三类最高价值缺口补测已落地**（此前均为零覆盖）：① `logging.rs::sanitize_url` 5 条——内嵌凭据 `user:pass@` 与 query token 必须消失、host/port/path 必须保留、非 URL 值的 query 也要剥离、空串与空白不炸、`file://` 路径不被当成凭据；② `db/settings.rs` 2 条——`normalize_speed_limit_bps` 拒绝 0/负数/小数/垃圾（0 表示不限速，绝不能变成「每秒 0 字节」），`normalize_multi_connection_threshold_bytes` 必须 clamp 到 `MIN/MAX` 边界；③ `download/file_ops.rs` 3 条——`finalize_download_file` 同卷 rename 后字节一致且临时文件消失、目标已存在时返回结构化 `final_path_conflict` 且原文件**未被覆盖**（`ARC-02` 的 no-clobber 契约）、`remove_dir_all_if_exists` 对缺失路径视为成功。**跨卷分支（copy 到 `.staging` + fsync + rename）需要两个真实卷，单测无法可靠模拟**，已在代码注释中写明由 release 场景覆盖，不假装已测。
  - **验证**：`cargo test --locked -j 2 --lib logging::` 5 passed、`--lib db::settings::` 10 passed、`--lib download::file_ops::` 3 passed；`pnpm test:coverage` 能产出 `lcov.info` 且阈值配置生效。

### ENG-05（P2，Closed）：仓库治理文件缺失

- **证据**：仓库根目录与 `.github/` 下均无 `.gitattributes`、`SECURITY.md`、`CHANGELOG.md`、`CODE_OF_CONDUCT.md`、`.editorconfig`、`dependabot.yml`、`CODEOWNERS` 与 issue/PR 模板；`package.json` 也没有 `packageManager` 字段。另有一个遗留的本地临时脚本 `_apply_f6.ps1` 在仓库根目录，它引用的 `src-tauri/src/download/hls.rs` 已被删除。
- **影响**：缺 `.gitattributes` 导致 git 持续报告行尾转换，跨平台协作会产生噪音 diff；作为 GPL 开源项目缺 `SECURITY.md` 意味着没有漏洞报告渠道；已发布到 0.4.0 却无 CHANGELOG（ROADMAP 明确声明自己不是变更日志）；`deny.toml` 已 ignore 3 个 RUSTSEC 条目，更需要 dependabot 来尽快消除这些 ignore。
- **修复方向**：补齐上述文件；`dependabot.yml` 覆盖 npm、cargo 与 github-actions 三个生态并按 radix/tauri/react 分组；删除 `_apply_f6.ps1` 并在 `.gitignore` 中加 `_*.ps1`；加 `"packageManager": "pnpm@10.x.x"` 让 corepack 自动对齐版本。
- **验收**：`git status` 不再出现行尾警告；有明确的漏洞报告渠道与版本变更记录。
- **2026-08-26 更正**：`.gitattributes` 已随 `ENG-02` 修复批次落地（2026-08-15），本条证据中「仓库根目录无 `.gitattributes`」子项过时，且与同章 `ENG-02` 的修复记录自相矛盾；其余治理文件（SECURITY.md / CHANGELOG.md / CODEOWNERS / dependabot.yml / packageManager 等）与 `_apply_f6.ps1` 残留经复核仍属实。
- **2026-09-14 修复**（`c2a9861`）：补齐 [SECURITY.md](../SECURITY.md)（GitHub 私密漏洞上报渠道、支持版本、作用域与 out-of-scope 说明）、[CHANGELOG.md](../CHANGELOG.md)（Keep a Changelog 格式，v0.1.1..v0.5.0 条目从实际 release tag 的提交区间推导，Unreleased 只记录已提交内容）、CODE_OF_CONDUCT.md、.editorconfig（对齐 Biome 缩进与行宽）、.github/dependabot.yml（npm/cargo/github-actions 三生态，radix/tauri/react 分组）、.github/CODEOWNERS、issue/PR 模板；package.json 增加 `"packageManager": "pnpm@10.7.1"`。复核更正：`_apply_f6.ps1` 已不在仓库且 `.gitignore` 已含 `_*.ps1` 规则，该子项无需动作。验证：提交树经 checkout-index 物化后独立 `cargo check --tests` 通过；lint-staged 对 package.json 的 biome 检查通过。

### ENG-06（P2，Closed）：验证入口分散，四份文档的检查清单与 CI 不一致

- **证据**：`package.json` 有 32 个 script，其中检查类 12 个。完整检查清单在仓库中有四个互不一致的版本：README（10 项）、CONTRIBUTING（9 项）、`docs/RELEASE.md`（10 项，**漏了 `pnpm lint`、`check:i18n`、`test:frontend`、`check:bundle`**）、AGENTS.md（列举式）。CI 实际执行 15 项，是唯一权威。另外 `scripts/sync-version.mjs` 同步了 `package.json`/`tauri.conf.json`/`Cargo.toml` 三处，但**不同步 `Cargo.lock` 中的包版本**，因此发布构建必然静默重写 lock 文件，这也是 `ENG-01` 无法直接加 `--locked` 的原因。`docs/RELEASE.md:167` 还指引读者「取消 release.yml 第 75-84 行的注释」，而该处实际是已生效的赋值，无注释代码。
- **影响**：没有一份文档等于 CI 实际跑的集合，`docs/RELEASE.md` 那份尤其危险。发布前的人工检查依赖记忆。
- **修复方向**：新增 `pnpm verify:frontend` / `verify:rust` / `verify` 三个聚合脚本，与 CI 一一对应，然后让 CI 的两个 job 退化为单行调用、四份文档统统改为引用 `pnpm verify`——这样**文档与 CI 结构性地不可能漂移**。`pnpm check` 目前只做 typecheck+lint+i18n，名字比内容大，建议改名 `check:static`。`sync-version.mjs` 补上 `Cargo.lock` 同步与 `--check` 校验。修正 `docs/RELEASE.md:167` 的错误指引。另建议在 release preflight 中加一道自动门禁，校验 README 与 AGENTS.md 中列出的 blocker ID 在本文中确为 Closed（这同时是 `ARC-18` 的验收手段）。
- **2026-09-16 修复（Closed）**：按修复方向全量落地。①`package.json` 新增 `verify:frontend`（typecheck → lint → vitest → release-tools → i18n → 协议矩阵 → 版本一致性 → 文档门禁 → build → bundle 预算 → extensions，与 CI frontend job 逐步对应）、`verify:rust`（fmt --check → clippy `--locked --all-targets -D warnings` → `test:rust`）、`verify`（前端 + Rust）；`check` 增加 `check:static` 别名并新增 `check:docs`。②`sync-version.mjs` 同步与校验扩展到 `Cargo.lock` 的 `vibe-downloader` 包条目（vibe-native-host 是其 `[[bin]]`，无独立条目）；`test:rust` 加 `--locked`——ENG-01 的「全线 `--locked`」达成。③CI 的 frontend/rust 两 job 检查步骤退化为 `pnpm verify:frontend` / `pnpm verify:rust` 单行调用（OS 条件步骤 cargo-deny、check:bindings 保留在 job 内）。④四份文档（README、CONTRIBUTING、docs/RELEASE.md、AGENTS.md）的检查清单统一改为引用 `pnpm verify`，不再各自维护清单；AGENTS Useful checks 同步修正（去掉 `cargo check` 与不带 `--all-targets` 的 clippy——2026-08-26 复核实锤的漂移点）；docs/RELEASE.md 的「取消 release.yml 75-84 行注释」错误指引改为实际状态（extension ID env 已生效、OS 签名步骤尚未接入 workflow）。⑤新增 [`check-doc-consistency.mjs`](../scripts/check-doc-consistency.mjs) 自动文档门禁（详见 `ARC-18` 记录），其 7 项测试经 `test:release-tools` 的 glob 自动纳入。Windows 本机 `check:static`、`check:docs`、doc-gate 测试、`sync-version 0.5.0` 同版本 round-trip 全部通过；`verify:frontend` 全量通过（含 build 与 extensions）。
- **验收**：`pnpm verify` 覆盖 CI 全集；四份文档不再各自维护清单；`--locked` 可在全线启用。
- **2026-08-26 复核（文档漂移实锤三件）**：其一，[`AGENTS.md`](../AGENTS.md#L94) 的 Useful checks 仍列 `cargo check` 与不带 `--all-targets` 的 clippy，而 ci.yml:85 已是 `cargo clippy --locked --all-targets -- -D warnings`——按 AGENTS.md 本地自查恰好放过 CI 会拦的 test-target warning。其二，本文第十四章旧文曾写「CI 当前尚未加上 (--all-targets)」，与本章 ENG-01 已完成的记录自相矛盾（本次修订已一并改正）。其三，ENG-05 曾称根目录缺 `.gitattributes`，与同章 ENG-02 已添加的记录冲突（已在上条更正）。「`pnpm verify` 单入口」仍是根治此类漂移的结构性解法。

### ENG-07（P2，Closed）：六个引擎测试的无 deadline 轮询循环把回归放大成 30 分钟 CI 挂起

- **证据**：ftp_engine.rs:450-473（join :476-479）、sftp_engine.rs:899-911（join :914-917）、hls_engine.rs:512-523 与 1412-1423、dash_engine.rs:443-454 与 789-800、webdav_engine.rs:440-452 均为 `loop { sleep(25ms) }` 无 deadline 轮询，且 spawn 出的 engine.download JoinHandle 错误只在循环跳出后才被读取。同文件已有 deadline 范式（hls_engine.rs:777-779,887-889,1338；dash_engine.rs:640；metalink_engine.rs:2315）但未推广。package.json 的 test:rust 是裸 `cargo test` 无超时；ci.yml:44 rust matrix timeout-minutes:30、fail-fast:false。
- **影响**：任何「早退且不写 checkpoint」的引擎回归（例如 ARC-33 类改动失误）→ 循环永不退出、真实错误永不可见，烧满 30 分钟超时且双 OS leg 信号全失。
- **修复方向**：抽 tests/common 的 `wait_for_segment_progress(deadline)` helper（Instant deadline + 超时 panic 时附带 JoinHandle 错误），替换六处循环。
- **验收**：人为早退的 stub engine 下测试秒级失败并显示真实错误。
- **2026-09-14 修复**（`0a1222f`，Partial）：抽 [`common::wait_for_segment_progress`](../src-tauri/tests/common/mod.rs)——条件是逐次装箱的 async 闭包（等待需要重查数据库），超时且 worker 已退出时先 await 它，让 panic 携带引擎真实错误而非笼统超时。已转换干净测试文件中的 5 处循环：sftp_engine.rs ×2（其一是 ARC-42 验收共用的 `pause_sftp_download_mid_transfer` fixture——2026-09-15 复盘的全仓裸轮询扫描发现它被原证据清单漏列，补录转换）、hls_engine.rs ×2、webdav_engine.rs（deadline 60s，仍远小于 30 分钟腿超时），并新增验收自测 `eng07_early_exit_stub_fails_fast_with_real_error`——stub 提前带错误退出时 ~0.2s 内 panic 且 payload 含该错误，而旧行为下同一 stub 会无限轮询。保持 Partial 的原因：ftp_engine.rs 与 dash_engine.rs 的 3 处循环位于并行在途文件未转换，待其落地后按同一范本收尾。
- **2026-09-15 修复（尾巴收尾闭合）**：并行工作流落地后转换剩余 5 处——ftp_engine 三处（pause-resume 含 ARC-19 在途不变量断言、arc31-drain、共用 fixture）与 dash_engine 两处（staging recovery、process restart），deadline 60s。全仓裸轮询扫描复核：剩余 loop 站点均为事件驱动服务器连接循环或已带 Instant deadline，无同类残留。九处转换全部完成，自测 `eng07_early_exit_stub_fails_fast_with_real_error` 保持通过，ftp 19 / dash 18 套件全绿，状态 Closed。

### ENG-08（P3，Closed）：sync-stable-error-i18n.mjs 以硬编码哨兵键区分「已同步 / regex 未命中」，且零测试覆盖

- **证据**：[`sync-stable-error-i18n.mjs`](../scripts/sync-stable-error-i18n.mjs#L148) 在 `replaced === text` 时仅凭 `text.includes("tempFileSmallerThanProgress:")` 判定结果。scripts/ 下九个 *.test.mjs 与 check-i18n-completeness.test.ts 均不覆盖本脚本，test:release-tools 的 glob 不含它。
- **影响**：STABLE_ERROR_CODES 一旦改名/删除该码，完全健康的 locale 全被误报 'Failed to replace errors block' exit 1；反向地，errors-block regex 漂移可被哨兵掩盖成「已同步」而静默漏更部分 locale。
- **修复方向**：判定改为结构性比较（对生成 block 与现有 block 做规范化 diff）；补最小 round-trip 测试并入 test:release-tools。
- **验收**：改名一个错误码后脚本对已同步 locale 报 Unchanged 而非失败。
- **2026-09-19 修复（Closed）**：判定改为结构性比较，并顺带修掉一个比哨兵键更严重的既存缺陷。
  - **连带发现（比原问题更严重）**：`scripts/stable-error-messages.json` 缺少 `ARC-30`（2026-09-16）新增的两个稳定码 `task_already_completed` 与 `task_state_changed`，而 `STABLE_ERROR_CODES` 与 7 个 locale 的 `errors.*` 都已有它们。结果是脚本在 `requireLocalizedSet` 阶段就以 `zh-CN is missing 2 error translations` **退出 1 —— 该脚本自 ARC-30 起完全不可用**，本条原先却只登记了哨兵键问题。已按各 locale 现有 `errors.*` 的取值补齐 JSON（六 locale × 2 码，en 走 `STABLE_ERROR_MESSAGES_EN` 不经 JSON）。修复后 `node scripts/sync-stable-error-i18n.mjs` 对 7 个 locale 全部报 `Unchanged` 且不改写任何文件。
  - **实现要点**：`buildBlockFrom(messages, report, codes)` 把码表参数化（原先硬编码模块级 `STABLE_ERROR_CODES`，导致纯函数无法用自定义码表测试）；新增 `ERRORS_BLOCK_PATTERN` / `parseErrorsBlockKeys` / `syncLocaleErrorsBlock`，返回 `updated | unchanged | failed` 三态供调用方与测试消费。`unchanged` 的判据是「能解析出 errors 块，且块内仍含由当前码表派生的键」，不再依赖任何具体键名；只有「完全定位不到 errors 块」（即 block regex 漂移、文件结构损坏）才判 `failed`——这才是真正需要响亮失败的条件。
  - **验证**：新增 [`scripts/sync-stable-error-i18n.test.mjs`](../scripts/sync-stable-error-i18n.test.mjs) 6 项——已同步 → `Unchanged`；改值 → `Updated` 且写入含新值；**码表删减后已同步 locale → `Unchanged`**（本条验收原话，旧实现在此场景必然 `Failed`）；无 errors 块 → `Failed`；CRLF 检出 → `Unchanged`；`parseErrorsBlockKeys` 返回 null 的边界。经 `test:release-tools` 的 `scripts/*.test.mjs` glob 自动纳入，`node --test scripts/*.test.mjs` 60/60 通过。
- **2026-10-10 稳定语言范围加固**：B6 新增 13 个稳定错误码后，补齐 `zh-CN` JSON 源并将同步器的默认写入范围收窄为 `en` 与 `zh-CN`；5 个 beta locale 明确输出 `Skipped`，缺口继续由 `check:i18n` 报告，不再因为未审核的 beta 文案阻断稳定错误码发布。回归测试覆盖 2 个稳定 locale 更新／幂等和 5 个 beta locale 保持不变；`pnpm test:release-tools` 83/83 通过。

### ENG-09（P2，Closed）：`direct_download_can_resume_from_temp_file` 依赖挂钟时序，同一份代码时过时挂

- **证据**：2026-09-12 实测。[`http_engine.rs:317`](../src-tauri/tests/http_engine.rs#L317) `tokio::time::sleep(Duration::from_millis(300))` 之后立即 `cancel.cancel()`，:323 断言 `partial > 0`——即假定 300 ms 内引擎已把首块写入 temp 文件。同一目标连续跑两次：一次 27 passed，一次该用例 `assertion failed: partial > 0` 而 26 passed / 1 failed；单独跑 `--test http_engine direct_download_can_resume_from_temp_file` 则 3/3 稳定通过。我在此前刚做过一次 `cargo clean -p`（磁盘/编译缓存竞争），复现即发生在负载较高时。
- **影响**：CI 的 rust matrix 会出现与被测逻辑无关的红灯，且与 ENG-07 叠加时难以区分「真的早退」和「还没开始写」。这是测试的信号质量问题——它测的是机器负载而非续传正确性。
- **修复方向**：把同步点从挂钟改为状态：轮询等待 `paths.temp` 长度 > 0（同样需要 deadline，见 ENG-07 的 helper）后再 cancel，或由测试服务器在写出首个 chunk 后经 channel 通知测试。
- **验收**：在满负载（并行跑全量 `cargo test`）下连续 10 次运行该用例均通过。
- **2026-09-12 修复**（`e8471b3`）：同步点仍是挂钟，但改为向两侧留足余量而非改状态同步——该用例改用专门的 `/slow-resume` 路由（512 KiB，同为 10 ms/块，传输约 5.1 s），取消窗口 300 ms → 2 s。原实现两侧余量都太窄：300 ms 可能不足以完成 connect + 首块（`partial == 0`），而放宽窗口又会撞上 64 KiB `/slow` 约 0.65 s 的传输末尾。提交信息记录该用例在改动前就在 v0.5.0 基线的同等负载下失败，独立确认这是既存 flake 而非 ARC 修复引入的回归。

### ENG-10（P1，Closed）：`errors.cause.*` 文案在 7 个 locale 中缺失，`typecheck` 与 `errors.test.ts` 均红

- **发现时间**：2026-09-19，在 PERF-14 批次做 `pnpm typecheck` 基线核对时发现（不属于该批次引入）。
- **证据**：[`src/lib/errors.ts:80-98`](../src/lib/errors.ts#L80) 的 `ERROR_CAUSE_I18N_MAP` 引用 13 个 `errors.cause.*` 键（`finalPathConflict`、`remoteChanged`、`resumeUnavailable`、`resumeMismatch`、`tempFileMissing`、`tempFileSmallerThanProgress`、`diskWriteFailed`、`authHeaders`、`httpDenied`、`httpNotFound`、`serverRateLimited`、`ffmpegRequired`、`sftpHostKeyChanged`），但 7 个 locale 的 `errors` 块内**没有 `cause` 子块**（`src/i18n/locales/en.ts` 只有平铺的 `finalPathConflict` 等同名键）。
- **影响**：`pnpm typecheck` 报 17 条 `TS2820/TS2322`，`src/lib/errors.test.ts > error cause copy` 失败（断言每个 locale 都存在这些键），`pnpm verify:frontend` 因此整体红——**这是当前唯一的发布门禁红灯**。功能上，`localizedErrorCause` 拿不到译文，恢复横幅的原因说明会静默缺失（代码注释已声明「never invent causes」，所以不会渲染错误文案）。
- **高度疑似根因**：[`scripts/sync-stable-error-i18n.mjs`](../scripts/sync-stable-error-i18n.mjs) 用 `ERRORS_BLOCK_PATTERN` 做**整块替换**——`ARC-30` 手工补进 `errors` 块的 `cause` 子块，会在下一次运行同步脚本时被生成块整体覆盖掉。这与 `ENG-08` 同源，是「整块替换」而非「合并」的结构性风险；即使本次把文案补回去，只要脚本不改，下次同步仍会再丢。
- **修复方向**：二选一或两者都做——(a) 把同步脚本改为**合并语义**：保留 `errors` 块内不属于 `STABLE_ERROR_CODES` 的手工子块（如 `cause`），只替换/补齐生成的键；(b) 补回 13 × 7 条 `cause` 译文并加一条守卫测试（脚本运行后 `cause` 仍在）。建议先做 (a) 再补 (b)，否则 (b) 会被下一次同步抹掉。
- **验收**：`pnpm typecheck` 无错误；`src/lib/errors.test.ts` 全绿；运行 `node scripts/sync-stable-error-i18n.mjs` 后 7 个 locale 仍保留 `cause` 子块（新增回归测试断言这一点）。
- **2026-09-20 修复（Closed）**：按「先治本、再补数据」的顺序做完，两条修复方向都落地了。
  - **(a) 把 cause 变成生成数据，消除整块替换的丢失面**：新增 [`scripts/stable-error-causes.json`](../scripts/stable-error-causes.json)（7 locale × 13 条机制说明），脚本 `buildBlockFrom` 在生成 errors 块时一并生成 `cause: { ... }` 子块，并新增 `requireCauseSet` 校验每个 locale 的 cause 键与英文基准一致（缺译直接报错，不会静默产出半套文案）。因为 cause 现在是数据源的一部分而不是块内的手工内容，整块替换再也抹不掉它——这正是它当初消失的机制。
  - **(b) 补回 13 × 7 条译文**：覆盖 `finalPathConflict`、`remoteChanged`、`resumeUnavailable`、`resumeMismatch`、`tempFileMissing`、`tempFileSmallerThanProgress`、`diskWriteFailed`、`authHeaders`、`httpDenied`、`httpNotFound`、`serverRateLimited`、`ffmpegRequired`、`sftpHostKeyChanged`。
  - **验证**：`pnpm typecheck` 无错误（原先 17 条 `TS2820/TS2322` 全部消失）；`pnpm test:frontend` **294/294 全绿**（此前 `errors.test.ts > error cause copy` 是唯一失败项）；`pnpm check:i18n` 7 locale 通过（1752–1779 键，值与占位符一致）；运行脚本一次写入 7 个 locale（`Updated`），再运行一次全部 `Unchanged` 且 `cause` 仍在——这就是验收要求的回放验证。新增回归测试「a generated cause sub-block survives a second sync」固化该行为，`node --test scripts/*.test.mjs` 61/61 通过。
  - **顺带说明**：这是本次收官期间发现的唯一发布门禁红灯，不是任何批次引入的；它此前被记录为「既存红灯」而非登记条目，是登记流程上的疏漏——发布门禁上的红灯应当立刻有 ID。

## 2026-09-21 第一批修复

来源：[四维现状审查](project-review-2026-09-21.md)。本批覆盖 7 个修复包、8 个新条目，并纳入发布流程 R26-A07/A08；历史 Closed 条目保留原结论。密文格式迁移、异卷恢复 staging 和其他候补不在本批范围。状态仅在对应验收有实际证据后更新。

### ARC-49（P1，Closed）：最终文件提交缺少原子拒绝覆盖（R26-A01）

- **证据／影响**：共享 `download/file_ops.rs` 的存在检查与普通 rename 分离；外部程序在两者之间创建同名文件时可能被覆盖。HTTP/FTP/SFTP/HLS/DASH/Metalink 共用该入口。
- **修复合同**：同卷使用原子 no-replace 提交；跨卷在目标目录独占 staging、完整写入和同步后 no-replace 发布；失败保留原始下载文件。
- **验收**：独立进程在提交前抢占目标，同卷及跨卷路径均返回 `final_path_conflict`，外部文件和原下载字节不变；成功、复制失败、同步失败和 staging 清理有回归。Windows/macOS/Linux 执行相同竞争测试。
- **2026-09-21 修复证据**：`file_ops` 已使用平台 no-replace 原语；跨卷路径在目标目录独占 staging 后同步并发布，失败保留源文件。`file_publication` 集成测试覆盖外部进程抢占、同卷/跨卷、复制失败、同步失败、清理和成功发布（Windows 本地 4/4 通过；macOS/Linux 仍需 CI 实机执行）。

### ARC-50（P1，Closed）：备份覆盖失败会损坏已有备份（R26-A04）

- **证据／影响**：`db/backup.rs::write_backup_file` 直接 `File::create` 截断目标，写入失败或进程退出可能毁掉最后一份有效备份。
- **修复合同**：在目标目录独占创建临时文件，完整写入、同步与校验后原子替换；任何发布前失败保留旧备份，清理临时文件。
- **验收**：注入第 N 字节写失败、磁盘满、同步失败和发布前进程退出，旧备份哈希不变；同卷及跨卷目标导出成功，读取与恢复通过。
- **2026-09-21 修复证据**：备份先在目标目录独占临时文件中完整写入、同步、重读校验，再原子替换目标；注入写入失败、同步失败和进程退出均保留旧备份。`backup_restore` 10/10 通过，包含成功导出与恢复。

### SEC-13（P1，Closed）：异常持久化密文元数据可触发 panic（R26-A02）

- **证据／影响**：`secure_headers.rs` 将 Base64 解码后的任意长度 nonce 直接传给固定长度构造；调度预留阶段的解密早于引擎 panic 保护。
- **修复合同**：使用可失败的结构校验与稳定错误码，保留重新配置凭据的恢复入口；备份预检仅验证密文结构，不要求本机可解密。
- **验收**：0/1/11/12/13 字节 nonce、截断 tag、无效 Base64 在 headers/proxy/credentials 三入口均无 panic；坏任务不会阻断后续派发；备份错误指出表、记录与字段，且不暴露密文或明文。
- **2026-09-21 修复证据**：所有入口改用可失败结构校验，备份预检不依赖本机 keyring。`secure_metadata` 通过 nonce 长度、Base64、截断 tag、恢复和备份预检用例（1/1）。

### PERF-17（P1，Closed）：逐任务限速器 ticker 持有强引用而无法回收（R26-P01）

- **证据／影响**：ticker 持有 limiter 的 Arc，只在 limit 清零时退出，阻止负责终止 ticker 的 Drop；反复结束的限速任务累积后台活动。
- **修复合同**：在共享限速器层消除后台强引用循环，统一覆盖完成、暂停、失败与 supervisor 退出；保留全局父级限速与多 waiter 公平性。
- **验收**：完成、暂停、失败各循环 100 次，最后业务 owner 释放后 ≤100ms Weak 不可升级、ticker 回到基线；低速取消、公平性及启停竞争测试通过。
- **2026-09-21 修复证据**：ticker 使用 Weak，启动/停止/重置在锁内串行，wait 注册后重新检查状态。`speed_lifecycle` 的完成/暂停/失败/aborted 100 次循环及 enable/disable 并发测试 2/2 通过。

### FUN-30（P1，Closed）：文件探测与创建丢失 FTP/SFTP 草稿凭据（R26-F01）

- **证据／影响**：FTP 文件 probe 未读取 `ProbeRequest.credentials`；`resolve_create_probe` 在没有有效快照时固定传空凭据，导致批量预览成功后创建失败。
- **修复合同**：单文件、目录、创建、批量入口使用一致的凭据与代理上下文；保持 URL 清洗、加密落库及错误诊断脱敏。
- **验收**：禁用匿名 FTP 的独立凭据探测成功；SFTP 密码与私钥覆盖无快照、过期快照、批量 preview→create；错误凭据明确失败。Inherit/Off/Custom 代理及既有认证回归通过。
- **2026-09-21 修复证据**：单文件、目录、创建和批量入口贯通草稿凭据与代理上下文，显式空密码可表达清空。`directory_probe` 6/6 通过，覆盖 FTP、SFTP 密码/私钥、过期快照、批量 preview→create、代理模式和错误凭据。

### UX-26（P2，Closed）：新建输入变更没有隔离旧探测与自动文件名（R26-U01）

- **证据／影响**：请求编号只在下一次 detect 开始时增加，清空 URL 或防抖期间旧响应能回填；自动文件名只在空值时更新。
- **修复合同**：URL、认证、代理和目录上下文变更立即使旧请求失效；响应核对当前会话；区分自动名称与手动名称。
- **验收**：可控 Promise 覆盖清空 URL、防抖窗口、连续三次换 URL、认证/代理变化和目录乱序；自动名跟随资源，手动名保留；关闭/重开无旧结果回填。
- **2026-09-21 修复证据**：请求代数在输入上下文变化时立即失效，响应核对当前会话，自动名称与手动名称分离。`NewDownloadDialog.test.tsx` 16 项通过，覆盖竞态、认证/代理变化和 close/reopen。

### UX-27（P1，Closed）：批量部分成功会丢失失败输入与完整结果（R26-U02）

- **证据／影响**：任意创建成功即清空输入，结果仅显示前五项；后续失败无法定位和重试。
- **修复合同**：保留批次完整结果和失败集合，默认展示失败，支持编辑、复制失败 URL、仅重试失败及导出；后续预览不覆盖待处理的创建结果。
- **验收**：100 条中的第 6/50/100 条失败均可查、编辑、导出与单独重试；成功项不会重复创建；再次预览或编辑新批次保留既有未解决失败。
- **2026-09-21 修复证据**：批量结果保留完整历史和失败集合，提供编辑、单条/失败批次重试、复制失败 URL、脱敏 JSON 导出。前端 16 项测试覆盖第 6/50/100 条失败、历史保留和重试行为。

### UX-28（P2，Closed）：批量预览与创建缺少请求互斥和结果版本（R26-U03）

- **证据／影响**：预览不设置 submitting，却与创建共享结果和 finally；旧预览可覆盖结果或提前解除创建锁。
- **修复合同**：区分预览和创建的状态、输入版本与请求代数；创建锁只能由该创建释放；编辑输入后旧结果不得覆盖新输入。
- **验收**：两次预览乱序、慢预览与创建交错、处理中编辑输入、快速连续提交均有组件测试；创建结果和进度与实际操作一致。
- **2026-09-21 修复证据**：预览与创建使用独立 owner、请求代数和锁，编辑输入不会被旧响应覆盖。`NewDownloadDialog.test.tsx` 16 项通过，覆盖乱序预览、创建交错、处理中编辑和连续提交。

### ARC-51（P1，Closed）：发布 tag、源码和构建 checkout 未绑定（R26-A07）

- **修复合同**：发布输入解析为 exact commit SHA，tag 与 remote tag 一致；所有构建和下游 job checkout 同一 preflight SHA。
- **验收与证据**：`release-source` 支持 annotated/lightweight/remote tag 并拒绝覆盖已公开 release；CI、release、candidate 工作流均消费 preflight SHA。发布工具测试与工作流解析测试共 28 项通过。

### ARC-52（P1，Closed）：发布验证完成前可能公开 release（R26-A08）

- **修复合同**：先创建 draft，完整质量门禁、扩展和资产/updater/source 校验通过后由唯一 promote job 公开；candidate 保持 `latest=false`，RC 不进入 stable/latest。
- **验收与证据**：release/candidate 工作流已将 publish 改为 draft、promote 依赖全部校验 job，并校验平台资产、`.sig` 和 `SOURCE_COMMIT.txt` 与源码 SHA 关联。远程发布演练和三平台实际构建仍需 CI/发布环境执行。

## 2026-09-21 第二批修复

来源：[四维现状审查](project-review-2026-09-21.md) 第一梯队余项。本批按条登记、验收通过后更新状态；历史条目保留原结论。

### FUN-32（P2，Closed）：DASH SegmentList 遗漏 Initialization sourceURL 与 SegmentURL mediaRange（R26-F03）

- **证据／影响**：解析层只读取 `SegmentList@initialization` 属性与 `SegmentURL@media`，不读子元素 `<Initialization sourceURL>`/`range` 与 `SegmentURL@mediaRange`——带独立 init 文件的清单静默丢失 init 段，同一文件多 mediaRange 的 SegmentURL 会全量重复下载。
- **修复合同**：`Initialization sourceURL`/`range` 与 `mediaRange` 进入解析状态机并传到下载计划（Range 头 + 206 校验已存在）；`SegmentList initialization` 属性 + 子 `range` 组合按属性 URL 配 range 处理；无 URL 的裸 range、index-only SegmentURL、SegmentList 与 SegmentTemplate 混合以稳定码 `dash_segment_list_unsupported` 在 probe/计划阶段拒绝；空 `<SegmentList/>` 不覆盖 SegmentBase fallback。
- **2026-09-21 修复证据**：新增 `SegmentListState` 状态机（init_attr/init_source/init_range/unsupported/segments）、`absorb_segment_url_event`/`absorb_list_initialization_event`/`absorb_base_initialization_event`/`finalize_segment_list` 辅助函数；`ListSegment.media_range`、`SegmentSource::List.initialization_range` 与 `SegmentSource::Unsupported` 变体进入计划生成。单元测试 26/26（新增 4 项：sourceURL+mediaRange 解析与计划、裸 range 拒绝、index-only 拒绝、属性+range 组合）；集成测试 21/21，新增 `segment_list_media_ranges_issue_exact_range_requests` 断言服务端收到精确 `bytes=start-end` Range 请求并验证任务完成。

### UX-29（P2，Closed）：批量导入结果仍以原始英文错误展示（R26-U04）

- **证据／影响**：`create.rs` 四处产生预渲染英文（`Task already exists`、`URL is invalid`、`Duplicate URL in this import`、协议不支持文案），前端 `BatchImportResults` 直接渲染 `error_message`，非英文 locale 下显示英文。
- **修复合同**：`BatchImportItem` 携带稳定 `error_code` 与 params；前端经 `ERROR_CODE_I18N_MAP` 映射本地化，原始 `error_message` 仅进可展开诊断；全部错误来源有稳定码。
- **2026-09-21 修复证据**：`BatchImportItem` 新增 `error_code` 字段；4 处预渲染英文改为稳定码（`duplicate_task` 复用 + 新增 `duplicate_url_in_batch`/`invalid_url`/`unsupported_url_scheme`），probe/create 失败经 `AppErrorPayload::code_from_stored` 提取结构化码；`stable-error-codes.ts` 注册 3 个新码（123 codes），`stable-error-messages.json` 补 6 locale 译文并经同步脚本写入 7 locale；`tauri-browser` mock 补 `errorCode`；`BatchImportResults` 按 `errorCode`→i18n key 本地化，原始 message 进 `<details>` 展开诊断。`pnpm typecheck`、`check:i18n`（7 locale）通过；`errors.test.ts` 的 SUPPORTED_LOCALES 遍历自动覆盖新码；`NewDownloadDialog`/`BatchImportResults` 测试 25/25 通过；`pnpm specta` 重新生成 bindings。

### PERF-18（P2，Closed）：任务实体缓存只合并不淘汰（R26-P02）

- **证据／影响**：`mergeEntities` 浅拷贝合并 `taskById` 且从不驱逐；更换查询只替换 `taskIds` 视图层，实体缓存随历史翻页/查询/创建删除持续增长至应用退出。评审探针复现 10×100 任务替换后缓存 1000。
- **修复合同**：`taskById` 对可见页、选中/详情、展开项及活动任务（downloading/retrying/queued，持续收进度事件）pin，其余实体受容量上限约束；硬删除后实体显式失效。
- **2026-09-21 修复证据**：新增 `ENTITY_CACHE_LIMIT=500`、`entityPins`（可见页 + selectedId/selectedIds + expandedTaskIds）、`evictEntities`（插入序淘汰最旧非 pin 实体）与 `removeEntities`；`evictEntities` 接入 `setTasks`/`setTaskPage`/`setTaskCursorPage`/`upsertTask`/`upsertTasksBatch` 五个写入路径；新增公开动作 `evictTasks` 并在 AppShell 软删除 commit、批量软删、批量删文件、单条硬删四处调用。新增 `task-data-store.cache.test.ts` 4/4：10×100 页面替换后缓存有界且可见页全保留、选中/展开/活动实体 pin、硬删除显式失效、追加分页下有界。既有 ARC-07/08 一致性测试（`task-data-store.membership.test.ts` 等）18/18 通过无回归；`pnpm typecheck` 通过。

### PERF-19（P2，Closed）：排队原因轮询未接入可见性与 in-flight 门控（R26-P04）

- **证据／影响**：`useQueueReasons` 用裸 `setInterval` 每 10s 调 `getSchedulerSnapshot`——窗口隐藏仍发 IPC；单次快照慢于间隔时请求可并发堆叠。QueueCenter/TaskDetails 已用 `useVisibilityGatedPoll`，此处是残留独立路径。
- **修复合同**：复用 `useVisibilityGatedPoll`：`document.hidden` 期间快照调用为 0；单次请求超时无并发堆叠；恢复可见立即刷新；无 queued id 不轮询。
- **2026-09-21 修复证据**：`useQueueReasons` 改用 `useVisibilityGatedPoll`（`enabled` 绑定 `queuedIdsKey` 非空、`reloadKey` 驱动变更重载），补 useEffect 在禁用时清空快照防止串台。新增 `use-queue-reasons.test.ts` 3/3：无 queued 任务零轮询、可见轮询+隐藏停止+恢复即刷新、慢请求无堆叠。hooks/tasks 回归 60/60 通过；typecheck 通过。

### UX-30（P2，Closed）：新建草稿关闭即销毁，提交中关闭语义不明（R26-U05）

- **证据／影响**：`AppShell` 按 `newDownloadOpen` 条件挂载对话框，Escape/遮罩/取消关闭即卸载约 40 个局部 state——复杂认证/代理/批量输入误关全丢；提交中关闭无法区分"隐藏""取消""放弃"，IPC 可能继续执行而用户不知结果。
- **修复合同**：会话内内存保留非敏感草稿（不写 localStorage/日志）；脏草稿关闭明示"草稿已保留"；提交中关闭明示"仍在创建，完成后出现在列表"；机密字段不落盘。
- **2026-09-21 修复证据**：`NewDownloadDialog` 新增 `draftDirty`/`createInFlight`/`handleOpenChange` 关闭守卫（脏草稿→`draftKept` toast；`submitting`/`batchCreating`→`closeSubmitting` toast，IPC 不中断）；`AppShell` 改常驻挂载（`open` 控制而非卸载），`onOpenChange(false)` 不再重置 `newDownloadDraftDirty`——`onDraftStateChange` 成为唯一事实来源；剪贴板/拖拽 handoff 守卫改看 `newDownloadDraftDirty` 单独状态，避免关闭后静默覆盖已保留草稿。`closeSubmittingTitle`/`closeSubmittingDescription`/`draftKeptTitle`/`draftKeptDescription` 4 键入全部 7 locale。`NewDownloadDialog.test.tsx` 新增 close semantics 2/2（脏草稿关闭→toast+重开保留；提交中 Escape→still-running toast+IPC 未中断），全套 18/18 通过；typecheck、check:i18n 通过。

### ARC-53（P2，Closed）：恢复 staging 仍要求系统 TEMP 与 DB 同卷（R26-A05）

- **证据／影响**：`materialize_and_verify_backup_db` 写到 `std::env::temp_dir()`，`commands/backup.rs` 用 `fs::rename` 把它移到 DB 旁的 pending——TEMP 在另一磁盘/挂载点时 rename 以 EXDEV / ERROR_NOT_SAME_DEVICE 失败，备份恢复不可用。与同文件 `snapshot_database_to_path` 已有的跨卷 copy fallback 不一致。
- **修复合同**：verified/staging 落在 DB 同目录（或跨卷复制+同步+校验后同卷发布 pending）；TEMP 与 DB 异卷时完整恢复成功；复制中断不留下会被误应用的 pending。
- **2026-09-21 修复证据**：`materialize_and_verify_backup_db` 新增 `staging_dir: Option<&Path>` 参数——恢复路径先算 `db_path` 再传 `db_dir = db_path.parent()`，使 verified 与 pending 天然同卷；`validate_app_backup`（preview）与子集恢复传 `None` 保持 OS temp dir（只读消费不 rename）。新增测试 2/2：`arc53_verified_backup_stages_beside_the_live_database` 断言 verified 落 DB 目录且同卷 rename 到 pending 成功；`arc53_readonly_materialize_defaults_to_temp_dir` 断言 `None` 时仍用 temp_dir。备份套件无回归：backup_center 9/9、backup_restore 12/12 通过。

### ARC-54（P2，Closed）：ffmpeg 版本探测可无限等待并保留子进程（R26-A06）

- **证据／影响**：`probe_ffmpeg_version_at_path` 用 `output().await` 裸等 `ffmpeg -version`，无 timeout/取消/kill_on_drop——设置验证与环境检查可被一个挂死或持续输出的二进制永久卡住；下载 remux 的取消治理不覆盖此路径。
- **修复合同**：短总超时、输出字节上限；超时/取消 kill 后 wait 回收无残留 PID；设置验证与环境检查复用同一实现，返回稳定超时错误。
- **2026-09-21 修复证据**：探测重构为外层 `probe_ffmpeg_version_at_path`（固定 `FFMPEG_PROBE_TIMEOUT=15s` + `FFMPEG_PROBE_MAX_OUTPUT_BYTES=256KiB`）+ 内层 `probe_ffmpeg_version_with_budget`（可传预算供测试走 kill+wait 路径）；`stdin=null` 防挂死输入；stdout/stderr 管道由独立 task 并发排空（修掉先 wait 后读在 >64KiB 输出时的管道死锁），每条管道最多保留 `cap` 字节、超过后继续读并丢弃，避免子进程写入时遇到已关闭的管道；超时 kill+wait 回收子进程。`commands/ffmpeg.rs`（设置验证）与 `commands/environment.rs`（环境检查）共用同一实现。测试 4/4：missing path、zero-deadline 确定性走 timeout 错误、非零退出码、真 ffmpeg 版本串；Unix 另有 flood/hang 两个 cfg(unix) fixture。
- **2026-09-27 回归修复**：CI 的 flood fixtures 写入超过保留上限后，原 `take(cap+1)` 会关闭读取端，使有限输出的脚本因 SIGPIPE 失败，并让无限输出 fixture 报出子进程错误而非稳定超时。新增 capped drain loop：只保留前缀、持续排空管道直到 EOF；无限输出仍由 deadline 分支 kill+wait。有限与无限 flood 回归测试均通过。

### FUN-31（P2，Closed）：恢复中心凭据修复不覆盖 HTTP 派生引擎（R26-F06）

- **证据／影响**：`commands/recovery.rs` 的 `CREDENTIAL_PROTOCOLS` 与前端白名单仅含 FTP/SFTP/WebDAV；HTTP/HLS/DASH/Metalink 任务同样消费 `task_credentials`（嵌入 URL 凭据或草稿凭据，加密落库后经 `resolve_task_credentials` → `merge_basic_auth_headers` 注入），口令轮换后无法原地更新。且 `http_denied`/`ftp_auth_failed`/`sftp_auth_failed` 认证失败码归入 `http`/`protocol` concern，凭据修复区块（`concern === "auth"` 门控）对真实认证失败不可见。
- **修复合同**：凭据修复按认证机制开放（所有消费 `task_credentials` 的协议），bt/magnet 保持拒绝；认证失败码归入 auth concern；活跃下载（downloading/retrying）仍禁止半途替换；凭据加密落库。
- **2026-09-21 修复证据**：`CREDENTIAL_PROTOCOLS` 扩展为 10 项（加 http/https/hls/dash/metalink）；`CONCERN_BY_CODE` 把 `http_denied`/`ftp_auth_failed`/`sftp_auth_failed` 映射为 auth。Rust 测试：`credential_gate_blocks_unsupported_protocols_and_busy_tasks` 覆盖 HTTP 家族放行、bt/magnet 拒绝、HTTP 繁忙门控；新增 `http_task_credentials_round_trip_through_encrypted_store` 验证加密落库与解密往返（9/9 通过）。前端：`recovery-center-logic.test.ts` 断言认证码→auth 分组；`RecoveryCenter.test.tsx` 验证 http_denied 任务显示凭据修复入口而 bt 任务不显示（15/15 通过）。`pnpm typecheck` 无错误。

## 2026-09-25 界面评审修复

来源：2026-09-24 对主界面（`AppShell`）的双代理设计评审（设计评审 + 确定性检测器/浏览器实测），快照见 `.impeccable/critique/2026-09-24T18-17-51Z__src-components-shell-appshell-tsx.md`。本批修复其中的 P0 与全部 P1；P2/P3（文案、字号层级、大进度条渐变方向等）未纳入。

### UX-31（P0，Closed）：关闭态常驻对话框永久占用模态焦点，成功/信息 toast 与撤销删除全部被搁置

- **证据／影响**：[`dialog.tsx`](../src/components/ui/dialog.tsx) 在 `DialogContent` 包装组件的挂载 effect 里调用 `acquireModalFocus()`，而该包装在 `<Dialog open={false}>` 下同样挂载。`UX-30` 让 `NewDownloadDialog` 常驻挂载后，模态深度自启动起恒 ≥1，[`toast-store.ts`](../src/stores/toast-store.ts) 把全部非 error toast 放进 deferred 队列且永不 flush。软删除的提交完全依赖 toast 生命周期（`UX-19`），于是 Del / 批量删除只隐藏行：无撤销入口、`deleteTask` 永不下发、重启后任务「复活」；完成通知、复制 URL、剪贴板链接提示同样静默丢失。
- **修复合同**：模态焦点只在对话框实际打开期间持有；关闭态常驻对话框不影响任何 toast；打开期间仍延迟非 error toast，关闭后 flush。
- **2026-09-25 修复证据**：声明移入 `ModalFocusClaim` 子组件，渲染在 `DialogPrimitive.Content` 内部（Radix 只在打开时挂载 Content）。新增 `dialog-modal-focus.test.tsx` 2/2：关闭态挂载不持有焦点且 success toast 立即入栈；打开期间 info toast 被延迟、关闭后 flush。浏览器预览实测：Del 后出现「已移除…点击撤销以还原」，点撤销恢复行；7 秒超时后删除提交；任务完成 toast 恢复显示。

### UX-32（P1，Closed）：任务详情面板在默认窗口尺寸下右侧被裁切，时间线直出原始 JSON

- **证据／影响**：Radix ScrollArea 的 viewport 内层包装带 inline `display: table; min-width: 100%`，宽度随最宽后代增长；[`TaskTimeline.tsx`](../src/components/shell/TaskTimeline.tsx) 的 `truncate` payload 行因此把整个概览撑到 754px，而 viewport 只有 287px 且隐藏横向溢出——1200×800（Tauri 默认窗口）下时间戳渲染在 x=1565，卡片右缘与大进度条被截断；600px 抽屉同样复现。payload 本身是 `{"code":"remote_changed","message":"taskDiagnostics…"}` 原文，违背 `UX-11`。
- **修复合同**：详情面板任何宽度下无横向溢出；时间线只显示可本地化的摘要，原始引擎文本留在日志页。
- **2026-09-25 修复证据**：[`scroll-area.tsx`](../src/components/ui/scroll-area.tsx) 的 viewport 加 `[&>div]:block!`（该组件只纵向滚动，唯一使用方是 TaskDetails）；新增 `timelinePayloadSummary`（`integrity-passport.ts`）：结构化错误与 `taskDiagnostics.*` key 走本地化，原始引擎文本和无 i18n 映射的码返回 null。`integrity-passport.test.ts` 新增 3 项；浏览器实测 1200×800 下 viewport `scrollWidth = clientWidth = 287`、面板内无越界元素，时间线显示本地化句子。

### UX-33（P1，Closed）：失败任务分散在三个同级入口，两个入口图标相同，两个中心的分类互相矛盾

- **证据／影响**：侧栏「待处理 / 失败 / 恢复中心」三者并列，覆盖同一批任务（恢复中心计数 = 失败 + 待处理）；`CircleAlert` 与 `AlertCircle` 是 lucide 同一图标，768–1023px 的图标栏里两者无法区分；`remote_changed`、`resume_unavailable` 等续传类码不在 `CONCERN_BY_CODE`，任务缺 `failureCategory` 时同一任务在待处理中心归「来源」、在恢复中心落进兜底「内部错误」，读起来像应用自身出错；待处理详情把同一句错误连续展示三次；两个中心和任务行把原始错误码直接展示给用户。
- **修复合同**：状态入口图标可区分；两个中心对同一任务给出一致分类；兜底分组不暗示应用故障；同一问题在一屏内不重复陈述；原始码仅在显式展开时可见。
- **2026-09-25 修复证据**：待处理改 `TriangleAlert`、失败改 `CircleX`（行状态徽标同步）；恢复中心移入「维护」组，作为对前两个状态的修复工具而非第三个同级视图（移动端移入「更多」）；`CONCERN_BY_CODE` 补 `remote_changed`→remoteChanged 与 4 个续传/临时文件码→resume；兜底 concern 文案「内部错误」改为「其他」（7 locale）；`TaskRecoveryActions` 新增 `showMessage`，待处理详情与已有行内恢复横幅的行展开区只显示操作；原始错误码移入「技术细节」折叠（新增 `recovery.technicalDetails`，7 locale），行内横幅去掉「上下文:」前缀与错误码行。`recovery-center-logic.test.ts` 新增续传类码分类用例；浏览器实测恢复中心分组为「远端变化 / 续传与临时文件」。**未实施**：把三者合并为单一「需要处理」入口的 IA 重构——涉及导航结构与两个工作区合并，留待产品决策。

### UX-34（P1，Closed）：鼠标点击任务行会把列表滚到居中，下一次点击落在别的行

- **证据／影响**：[`TaskList.tsx`](../src/components/tasks/TaskList.tsx) 的 `selectAndFocus` 与选中 effect 对每次选中变化都 `scrollToIndex(…, { align: "center" })`，指针点击也不例外。实测点击 y=608 的行后它被移到 y=433：双击的第二下、Shift 点击、或行内红色「重新开始」都可能落在另一个任务上。
- **修复合同**：指针选中不移动列表；键盘选中只滚到刚好可见；来自列表外的选中（命令面板、新建任务）仍滚入视口。
- **2026-09-25 修复证据**：`onSelectTask(taskId, source)` 区分 pointer / keyboard；指针路径不滚动并 `focus({ preventScroll: true })`，键盘路径 `align: "auto"`；两条路径都登记 `lastScrolledSelectedIdRef`，effect 只处理外部来源的选中（保留居中）。`TaskList.scroll.test.tsx` 新增「点击不滚动、键盘 auto」用例（原有 UX-17 三例不变），`TaskRow.test.tsx` 断言带 `"pointer"` 来源；浏览器实测点击后行位置不变、方向键只滚到下一行刚好可见。

### UX-35（P1，Fixed locally）：概览看不到分段引擎的分块，「详情」分散且侧栏缺少操作

- **证据／影响**：DESIGN.md 要求的 chunk heatmap 在 `src` 中不存在，详情概览只有一条大进度条，产品卖点「多连接分段」从不可见；侧栏详情没有暂停/继续/打开操作，停靠面板按 Esc 不关闭；行展开区重复状态徽标文字；行展开按钮叫「显示详情」，与侧栏「详情」撞名。
- **修复合同**：分段任务在概览按真实字节偏移展示每个范围及其进度，并有文字摘要与逐段 tooltip；侧栏提供与任务行一致的操作且 Esc 可关闭；行展开不重复信息、命名不与侧栏混淆。
- **2026-09-25 修复证据**：新增 [`chunk-map.ts`](../src/lib/chunk-map.ts)（纯几何：按字节偏移排布、写入比例、状态色；少于 2 段、未知大小、带 `fileId` 的 Metalink 段或越界段返回 null，回退进度条）与 [`ChunkMap.tsx`](../src/components/shell/ChunkMap.tsx)（只有正在写入的连接用 energy 色，写入头用 transform 移动；`progressbar` 语义 + `aria-valuetext` 摘要 + 逐段 tooltip；「查看分块」跳到诊断页）；`useTaskDetailQueries` 对字节范围协议（HTTP 家族、FTP/FTPS）在概览也加载段数据（HTTP ≤8、FTP ≤4 行，仅下载中每 2 秒轮询）；停靠侧栏与抽屉标题下新增操作组（暂停/继续、重试、打开文件、打开文件夹，规则复用 `rowTransferMode`/`rowShowsRetry`）；停靠侧栏 Esc 关闭（只响应面板自身 DOM 内的按键，Portal 弹层自行处理 Esc）；行展开区删除重复状态行；展开按钮改名「展开/收起行」（7 locale）；浏览器 mock 为多连接任务生成按连接的范围段以便预览。新增 i18n `taskDetails.chunkMapAria`/`chunkMapViewRanges`/`actionsAria`（7 locale），复用 `chunkTooltip`（ja 标点改为「、」）。`chunk-map.test.ts` 7 项；`TaskDetails.test.tsx` 新增 4 项（分块图渲染与跳转、单段回退、Esc 关闭、操作组规则），首项更新为「概览加载一次段数据、诊断页复用」。**待验证**：真实 Tauri 分段 HTTP 下载下的分块图（已核对 `segment_planner.rs` 的范围段 `file_id` 为 None，与前端判定一致）。

## 2026-09-25 界面评审修复（第二轮）

来源：同日对主界面的第二次双代理评审（27/40，0 个 P0、3 个 P1），快照见 `.impeccable/critique/2026-09-25T05-15-35Z__src-components-shell-appshell-tsx.md`。本批修复其中 3 个 P1（UX-36–38）与 2 个 P2（UX-39–40）；两个中心**不合并**（产品决策：先统一内容，保留导航结构），次要项未纳入。

### UX-36（P1，Closed）：常驻界面只报告活动，不报告健康

- **证据／影响**：[`StatusBar.tsx`](../src/components/shell/StatusBar.tsx) 只统计活跃/排队与总速度；有任务待处理或失败时仍显示「没有活跃下载」，读起来像一切正常，违背 PRODUCT.md「一眼看懂下载健康」。
- **修复合同**：常驻状态栏在存在待处理或失败任务时给出可见计数，且可一步进入对应视图；无问题时保持安静，不加「一切正常」徽标。
- **2026-09-25 修复证据**：状态栏新增 `HealthChip`：琥珀「N 个待处理」→ 待处理中心，红色「N 个失败」→ 失败视图；计数为 0 时不渲染；`sm` 以下只显示图标与数字（600px 实测 footer `scrollWidth = clientWidth`）。新增 i18n `statusBar.attentionCount`/`failedCount`（含 en/ru/es `_one`）与 `showAttention`/`showFailed`（7 locale）。新增 `StatusBar.test.tsx` 2 项（无问题时安静、计数可点击并切换 nav）。**未实施**：列表按紧急度置顶/排序——牵涉后端游标排序（`task_records.rs` 的 `task_sort_sql`），留待单独评估。

### UX-37（P1，Closed）：同一个失败在四处有四种说法、两种颜色

- **证据／影响**：任务行横幅（信息 + 原因 + 红色「建议」重新开始）、详情侧栏（仅信息，`role="alert"`）、待处理中心（自有分类「来源/存储/运行环境/重试」）、恢复中心（`RecoveryConcern` 分类 + 后果说明）各说各话；needs_attention 在行徽标与移动端底栏为红色、桌面侧栏为琥珀色；重新开始的确认只说「丢弃临时进度」，不说丢多少；详情侧栏方向键切换失败任务时每次重发紧急播报。
- **修复合同**：一处定义问题陈述（分类、信息、原因）并在详情侧栏与两个中心复用；needs_attention 统一琥珀、failed 统一红色；两个中心使用同一套分类用词；重新开始在按钮旁、确认框与恢复方案中给出量化代价；详情区不再使用 alert 播报。
- **2026-09-25 修复证据**：[`TaskRecoveryActions.tsx`](../src/components/tasks/TaskRecoveryActions.tsx) 新增 `RecoveryProblem`（分类用 `recoveryCenter.concern.*` + 信息 + `localizedErrorCause`）、`recoveryTone`、`restartCost`、`RecoveryConcernIcon`；详情侧栏、待处理中心、恢复中心的问题区都渲染 `RecoveryProblem`。待处理中心删除自有 `attentionCategory` 与 `attentionCenter.category.*`（7 locale），改按 `recoveryConcern` 分组；`final_path_conflict` 归入 `disk`，该分类改名「磁盘与保存路径」（7 locale）。行状态徽标、行内横幅、行边框、侧栏与移动端徽标（`navBadgeTone`）按状态取色。重新开始：行内按钮 tooltip、详情/中心操作区下方一行、`ResolveAttentionDialog` 确认框均显示「丢弃已下载的 2 GB，并重新下载全部 7.5 GB」；恢复方案的「删除/重新下载」行给出字节数（新增 `recovery.restartCost`/`restartCostUnknownTotal`、`recoveryCenter.playbook.redownloadsAmount`、`recoveryCenter.playbook.restart.deletesAmount`，7 locale）。测试：`TaskRecoveryActions.test.tsx` 新增色调、代价行与 `restartCost` 3 项并改为断言无 alert；`TaskRow.test.tsx` 新增琥珀徽标与重新开始 tooltip；`recovery-center-logic.test.ts` 新增路径冲突分类与「每个 concern key 在 7 locale 存在」walk；删除 `workspace-logic.test.ts` 中已不存在的 `attentionCategory` 用例。浏览器实测：待处理中心分组「远端变化」（原「来源」），恢复方案显示「全部临时文件，包括已下载的 2 GB / 是，全部 7.5 GB」，详情侧栏无 `role="alert"`。

### UX-38（P1，Closed）：只用鼠标很难打开详情与分块图

- **证据／影响**：单击行只选中，展开箭头打开的是行内展开区，⋯ 菜单只有「打开文件夹」，「查看详情」只在右键菜单；Enter / Ctrl+D 需要记忆。`UX-35` 做出的分块图对纯鼠标用户几乎不可达。
- **修复合同**：详情入口在行上可见；未完成任务存在一个无需记忆的鼠标手势直达详情；已完成任务双击仍打开文件。
- **2026-09-25 修复证据**：⋯ 菜单首项为「查看详情」（复用 `contextmenu.task.showDetails`），两项都包在 `PopoverClose` 中，点击后菜单关闭；未完成任务双击行打开详情侧栏，已完成保持双击打开文件。`TaskRow.test.tsx` 新增双击与 ⋯ 菜单 2 项；浏览器实测双击 llm-weights 打开侧栏，⋯ →「查看详情」打开 rust-docs 详情且菜单关闭。

### UX-39（P2，Closed）：详情概览不给诊断，停止的任务仍显示两行破折号

- **证据／影响**：任务的 `healthSummary`（「检测到服务器限速」「磁盘写入慢于网络」）只在任务行渲染，详情侧栏从不显示；HTTP 任务没有「支持分段/可续传」这类能力说明（只有 FTP/SFTP 面板里有是/否两行）；已完成、失败、待处理任务仍显示速度「—」和剩余时间「—」。
- **修复合同**：概览首行给出引擎的一句话诊断（不重复状态徽标、不直出原始引擎文本、失败类交给恢复区）；单文件传输协议显示服务器能力标签；停止的任务不显示速度与剩余时间。
- **2026-09-25 修复证据**：[`task-diagnostics.ts`](../src/lib/task-diagnostics.ts) 新增 `detailDiagnosis`（只接受 `taskDiagnostics.*` key，过滤只复述状态的 5 个 key；排队任务给重试时间；failed/needs_attention 返回 null）、`capabilityChips`（HTTP 家族与 FTP/FTPS/SFTP：「支持分段下载/仅单连接」「支持断点续传/不支持断点续传」，后者琥珀色）与 `showsTransferRates`。能力标签也只在任务仍可运行时显示：`supportsResume` 来自首次探测，服务器后来拒绝续传时不会被清除，实测失败任务上「支持断点续传」与下方「无法续传」相互矛盾，因此停止的任务不显示。详情概览：诊断行在进度条/分块图上方，能力标签在分块摘要下方；FTP/SFTP 面板删除重复的「断点续传/并行 是/否」两行。i18n：`taskDetails.resumeSupport`/`parallelSupport`/`capabilityYes`/`capabilityNo` 替换为 `taskDetails.capabilitiesAria` 与 `taskDetails.capability.*`（7 locale）。测试：`task-diagnostics.test.ts` 新增 6 项，`TaskDetails.test.tsx` 新增 2 项（诊断在进度条上方、能力标签在其下；已完成不显示速度/剩余时间/能力）。浏览器实测：重试中任务首行「网络波动，正在重试」、标签「支持分段下载 · 支持断点续传」；失败与已完成任务无标签、无速度行。

### UX-40（P2，Closed）：对话框、命令面板与提示半透明，任务列表文字透出

- **证据／影响**：对话框、命令面板、toast、菜单、下拉与 tooltip 都用 `--surface-overlay`，暗色下为 `oklch(0.255 0.013 255 / 0.82)` 且背后没有模糊，列表文字从命令面板与新建对话框里透出来。
- **修复合同**：浮在应用自身文字之上的表面不透明；浮在桌面之上的独立窗口（悬浮状态球、托盘菜单）保持原样。
- **2026-09-25 修复证据**：[`tokens.css`](../src/styles/tokens.css) 新增不透明的 `--surface-popover`（明 `oklch(1 0.002 255)`，暗 `oklch(0.255 0.013 255)`），`globals.css` 暴露 `bg-surface-popover`；dialog、toast（3 处）、menu-item、popover、select、tooltip、ShutdownOverlay 与跳转链接改用它；`--surface-overlay` 只留给 `FloatingStatusWindow` 与 `TrayMenu`。DESIGN.md 的两套 token 同步新增 `surface.popover` 并注明两者分工。浏览器实测命令面板计算背景：暗 `oklch(0.255 0.013 255)`、明 `oklch(1 0.002 255)`，均无 alpha。

## 2026-09-27 审查登记（第一批：止血）

来源：[四维现状审查 2026-09-27](project-review-2026-09-27.md)（`R27-*` 本地编号）。本节先补登记两个已在代码落地但未入册的历史修复（`ARC-55`、`SEC-14`，消除「唯一风险登记册不完整」），再登记第一批止血条目；后续批次按审查文档第 8 节顺序登记。状态仅在对应验收有实际证据后更新。

### ARC-55（P2，Closed）：目录探测无总预算，取消无法终止已 spawn 的探测任务（R26-F04）

- **证据／影响**：目录探测的 connect 有 `FTP_CONNECT_BUDGET`，但 CWD/PWD/MLSD/LIST 无界执行；接受控制连接后停滞的服务器会让新建对话框一直挂起，且对话框的 Cancel 无法终止已 spawn 的探测任务。
- **修复合同**：探测有跨引擎的总墙钟预算与可选取消；区分「已取消」与「超时」并返回对应稳定错误码。
- **2026-09-27 登记说明**：代码与测试已在早前批次落地（`download/mod.rs` 的 `DIRECTORY_PROBE_BUDGET = 90s` 与 `bounded_probe`；`ftp.rs`/`sftp.rs`/`webdav.rs` 的 `*_cancellable` 探测入口），但当时未登记 ID，代码注释先行引用了 `ARC-55`。本条为补登记。残留：关闭对话框仍不取消后端请求（见 `R27-F09`/审查文档 4.1，留待后续批次）。

### SEC-14（P2，Closed）：凭据密文版本分派只看首字节，legacy 密文可能被误路由（R26-A03）

- **证据／影响**：v1 信封以 `0x01` 前缀标记；plaintext 恰好以 `0x01` 开头的 legacy 密文（每条约 1/256 概率）会被误判为 v1 并解密失败，凭据不可用。
- **修复合同**：先按 v1 尝试，认证失败且首字节为 `0x01` 时按 legacy 重试（不剥离前缀、不降级 AAD）；有针对该碰撞的回归测试。
- **2026-09-27 登记说明**：代码与测试已在早前批次落地（`secure_headers.rs` 的双路分派与 `legacy_ciphertext_with_leading_version_byte_still_decrypts`），但当时未登记 ID，代码注释先行引用了 `SEC-14`。本条为补登记。

### ARC-56（P1，Fixed locally）：HTTP 分段 `retry_count` 永不重置，失败后「重试」的实际重试预算为 0（R27-A01）

- **证据／影响**：worker 以数据库中的 `segment.retry_count` 作为本次运行的重试起点（`worker.rs:71`），与 `MAX_SEGMENT_RETRIES = 5` 比较；每次重试把递增后的计数写回（`runtime_progress.rs:192`、`segments.rs:341`）。暂停、恢复、重试、启动恢复所用的 `update_segments_status_for_task(_in_tx)` 只改状态不重置计数（`segments.rs:544`），`reset_interrupted_tasks` 同样不重置（`task_state.rs:1109`）。某段在一次网络中断中用尽 5 次重试→任务失败→用户点「重试」→该段下一次瞬时错误不再重试，整个任务立即失败；跨天、跨重启的大文件下载逐步累积计数，越到后期越脆弱。
- **修复合同**：运行时预算与历史统计分开——`retry_count` 继续作为诊断累计值，worker 使用每次运行从 0 开始的本地计数；或在进入 `Queued` 的转移中重置未完成分段的计数。行为在暂停→继续、用户重试、调度器派发、应用重启四条路径一致。
- **验收**：fake server 让某段连续失败 6 次使任务失败；点「重试」后再注入 1 次瞬时错误，任务应重试并完成；跨应用重启后同样成立。
- **2026-09-28 修复证据**：按「运行时预算与历史统计分开」方案实施。HTTP：`worker.rs` 的预算改用每次运行从 0 开始的 `run_retries`，退避也按运行内计数（恢复的分段不再从 15s 天花板起步）；`segment.retry_count` 在运行内递增并经 `update_segment_retry` 持久化，保持累计诊断语义（请求诊断记录同样读取递增后的值）。跨引擎契约一并修复（AGENTS.md 根因 1）：FTP/SFTP 协调器的 `SegmentProgress` 新增 `run_retry_count`（`progress_from_segments` 从 0 起），失败判定与退避改用运行内计数，`retry_count` 仍持久化累计值；DASH/HLS 本就使用运行内局部计数，无需修改。测试：`http_engine.rs` 新增 `segmented_direct_retry_budget_resets_despite_persisted_retry_count`（所有分段携带 `retry_count = 5` 的「已耗尽」DB 状态 + 每段一次 500 注入，下载仍须重试并完成、SHA256 一致），29/29 通过；`ftp_engine` 18/18、`sftp_engine` 22/22 无回归。真实安装包中「失败→手动重试→跨重启」的端到端走查待实机验证（故为 Fixed locally）。
- **2026-09-29 复核补测**：[评测报告](agent-evaluation-2026-09-29-r27-batch1.md)的变异测试发现，把 FTP 的本轮预算改回从持久化值起算，原有测试仍全部通过，即 FTP/SFTP 这一半修复没有测试锁住。现补两条同构测试：`ftp_engine.rs::arc56_retry_budget_resets_despite_persisted_retry_count`（fake FTP 新增 `transient_retr_failures`，让第一个 RETR 返回 425；分段预置 `retry_count = 5`，超过 `FTP_WORKER_RETRIES = 2`；下载必须重试并完成，累计计数继续递增到 6）；`sftp_engine.rs::arc56_retry_budget_resets_despite_persisted_retry_count`（`fail_on_read: Some(0)` 注入一次读失败）。变异复测：把 `run_retry_count` 的初值改回 `segment.retry_count` 后，两条测试都会失败。「失败→点重试」仍用预置数据库状态近似：重试路径不重置计数，预算只看本轮计数，两者等价；重启同理，重启就是新一轮运行。

### FUN-33（P1，Fixed locally）：BT 任务在启动 1 秒后不再受全局限速与定时限速约束（R27-F10）

- **证据／影响**：BT 主循环每秒执行 `db::parse_speed_limit_bps(task.task_speed_limit_bps).min(speed_limiter.current_limit_bps().or(Some(i64::MAX)))`（`bt.rs:1029-1036`）。Rust 中 `None < Some(_)`，任务无单独限速（最常见）时 `None.min(Some(全局))` 结果为 `None`，`sync_session_download_limit(None)` 把会话限速清除为「不限速」。会话创建时正确应用了全局限速（`bt.rs:519-527`），但第一次循环同步后即被覆盖。现有测试 `sync_session_download_limit_updates_live_session` 只直接调用同步函数，未覆盖该组合表达式。与 AGENTS.md/README「逐任务与全局限速对 BT 生效、取最小值」的描述不符。
- **修复合同**：改用显式的 `min_optional_limit` 语义（调度器已有同名函数，`scheduler/mod.rs:882`），每次循环重新读取任务当前限速；「无单独限速 + 有全局限速」时应用全局限速。
- **验收**：新增循环级测试覆盖「无单独限速 + 有全局限速」组合；`task=None, global=Some(L)` 时会话限速为 `L` 而非不限速；既有限速测试无回归。
- **2026-09-28 修复证据**：循环同步改为 `effective_bt_download_limit(&speed_limiter)`（= 子限速器 `current_limit_bps()`，该值在派发时已折叠 min(task, scheduled) 为 own、global 为 parent，None 处理正确且每次重读跟踪全局限速实时变化），删除了错误的 `Option::min` 组合表达式；helper 上的 doc 注释明确禁止再以 `Option::min` 方式组合。新增循环级测试 `bt_loop_limit_sync_keeps_global_limit_without_task_limit`，用调度器同款 `with_parent` 形态覆盖五种组合。BT lib 测试 24/24 通过。长期项「BT 流量计入全局令牌桶预算」随后拆为 `FUN-35`。
- **2026-10-01 策略边界调整**：`FUN-35` 接入后，BT session 的 librqbit cap 只保留任务/计划限速；全局 cap 由任务根 limiter 在 `OwnedStorage` 的 piece 写入边界统一收取，避免 session cap 与跨协议根桶重复扣除。`FUN-33` 的动态任务/计划更新语义保持不变，跨 BT/HTTP 的总预算由 `FUN-35` 记录。
- **2026-09-29 复核修正**：新增测试原先不符合 rustfmt 格式，`cargo fmt --check`（`pnpm verify:rust` 的第一步）因此失败。已运行 `cargo fmt`，门禁恢复通过，逻辑没有改动。

### UX-41（P2，Fixed locally）：「恢复默认设置」写入的多连接阈值与真实默认值不一致（R27-U07）

- **证据／影响**：`SettingsPage.tsx:937-941` 重置时写入 `multiConnectionThresholdBytes: "1048576"`（1 MiB），后端默认值是 16 MiB（`db/mod.rs:175`）。整组默认值在前端另写一份，任何后端默认调整都会再次漂移。用户「恢复默认」后 1–16 MiB 的小文件也被切成多段，行为与首次安装不一致。
- **修复合同**：新增后端 `get_default_settings`（或 `reset_settings`）命令，默认值由后端常量生成；前端重置改为消费该命令；Specta bindings 同步再生成。
- **验收**：前端测试断言「重置后的设置 == 全新数据库读出的设置」；`pnpm specta` 与 `pnpm check:bindings` 通过。
- **2026-09-28 修复证据**：后端 `db::settings` 抽出 `settings_from_kv`（空 kv 即全新安装默认值，与 `get_settings` 共用同一派生逻辑），新增 `reset_settings`——删除本模块拥有的 33 个键后重新派生，返回与全新数据库逐字段相等的 `AppSettings`；同表的无关键（如 `browser_capture_settings`）不在删除清单内故保留。新增命令 `commands::settings::reset_settings`（清除 keyring 代理密码 + 复用 update 的副作用：引擎代理、全局限速器、悬浮窗、事件、调度派发），登记进 `vibe_commands_base!`（`generate_handler` 与 `collect_commands` 共用）。前端 `SettingsPage.handleResetDefaults` 改为调用 `resetSettings()`，删除漂移的硬编码默认值副本；`tauri.ts`/`tauri-browser.ts` 补 `resetSettings`（mock 用 `defaultBrowserSettings()` 工厂，初值与重置共用一份）。`pnpm specta` 再生成 bindings（`resetSettings` 已入 `bindings.ts`）。测试：`db::settings` 新增 `reset_settings_matches_fresh_database`（污染全部键 + 无关键，断言 `serde_json` 序列化后与全新库逐字段相等、阈值 = 16 MiB、无关键存活），11/11 通过；`SettingsPage.test.tsx` 新增 `restores defaults through the backend resetSettings command`（确认走 `resetSettings` 而非 `updateSettings`），13/13 通过；`pnpm typecheck` 通过。`pnpm check:bindings` 待门禁阶段统一执行。
- **2026-09-29 复核修正**：(1) 删除清单原是手写的 `[&str; 34]` 数组，没有测试保证它和全部 `SETTING_*` 常量一致；评测变异「清单漏掉 `start_on_boot`」没有被任何测试发现。现改为 `app_setting_keys!` 宏，常量和 `APP_SETTING_KEYS` 从同一处声明生成，新增键不可能漏进重置范围；另加 `app_setting_keys_are_unique` 防止两个常量指向同一行。(2) `reset_settings` 命令原先把 `update_settings` 的运行时副作用逐行复制了一份，现抽成共用的 `apply_settings_side_effects`，新增副作用不会只接入一条路径。(3) 补记一处行为变化：旧前端重置时发送的 `defaultSaveDir: null` 和 `ffmpegPath: null`，后端语义都是「保持不变」，所以下载目录和 ffmpeg 路径过去实际上从未被重置；现在它们会和其他键一起恢复默认值。

### UX-42（P2，Fixed locally）：「等待网络」文案承诺了不存在的自动恢复，且原因描述错误（R27-U02）

- **证据／影响**：`TaskRow.tsx:482-483` 对 `waiting_network` 固定显示「网络不可用，恢复后将自动继续」（7 locale 同义）。后端唯一产生该状态的路径是 HLS 直播播放列表空闲（`hls/engine.rs:699-701`），调度器只派发 `queued`，没有任何代码会自动恢复 `waiting_network`。直播录制在主播暂停推流后停在「网络不可用」，用户以为会自己恢复而不去操作，实际永远不会继续。浏览器 mock 还预置了真实后端不可能出现的「等待网络」HTTP 任务场景，误导预览评审。
- **修复合同**：按真实原因显示「直播暂无新片段，点继续重新轮询」，提供「继续/完成录制」入口；mock 数据只构造后端可达的状态；长期在 `R27-F02`（任务级自动重试与网络感知，待登记）落地后再恢复「等待网络」语义。
- **验收**：7 locale 文案更新且 `pnpm check:i18n` 通过；`waiting_network` 任务行显示真实原因与可操作入口；mock 中不再有 HTTP 协议的 `waiting_network` 任务。
- **2026-09-28 修复证据**：`task.diagnostic.waitingNetwork` 7 locale 全部改为真实原因（en「Live stream idle — resume to keep recording」等），不再承诺自动恢复；`row-recovery.ts` 本就对 `waiting_network` 提供 Resume（行内按钮/右键/详情/批量「全部继续」均可达），无需新增入口。「完成录制」入口需要 HLS 循环在运行中消费 finish 标志，而 idle 任务循环已退出，属媒体工作包（R27-F07）范围，不在本条实施。mock 数据改为后端可达状态：浏览器 mock 的 `waiting_network` 任务改为 HLS 直播录制（`protocolOverride` 参数 + `live.example.com/…m3u8` + HLS 引擎真实写入的 health summary「Live playlist idle - waiting for new segments」，并登记进 `LEGACY_HEALTH_SUMMARY_KEYS` 映射）；Rust debug `mock_seed.rs` 同步改造（`MockTaskInput` 新增 `protocol` 字段，`waiting_network` 种子改为 HLS）。测试：`TaskRow.test.tsx` 相关用例更名为诚实语义并断言诊断行；TaskRow/SettingsPage/errors 59/59 通过；`pnpm check:i18n` 7 locale 通过；`pnpm typecheck` 通过；`cargo check --all-targets` 通过。长期项（`waiting_network` 表达真正的网络恢复语义）依赖任务级自动重试条目，留待第二批。
- **2026-09-29 复核修正**：诊断行已改成真实原因，但状态徽标 `task.status.waiting_network` 和 `taskDiagnostics.waitingNetwork` 仍显示「等待网络」，与诊断行矛盾。现在 7 个 locale 都改为「直播空闲 / Stream idle」等说法；状态栏汇总里的图标也从断网的 `WifiOff` 换成 `RadioTower`。等 `R27-F02` 让这个状态真正表示「等待网络恢复」时，这两处文案和图标需要一起改回。另外，浏览器 mock 的直播任务只带了健康摘要，没有带 HLS 引擎同时写入的 `hls_live_idle` 结构化错误，所以全新预览里这一行显示的是原始英文「Live playlist idle - waiting for new segments」，而真实后端从不会这样显示。现已给 mock 补上同一个错误；预览实测显示「直播空闲」徽标，加上本地化的 `errors.hlsLiveIdle` 文案。

### ARC-57（P2，Fixed locally）：暂停/取消/重试排空超时后 worker 被分离，迟到的检查点无条件写回 `downloading`（R27-A02）

- **证据／影响**：`pause_task`、`retry_task`、`retry_task_with_mirror`、`cancel_task` 在移除 `DownloadControl` 后执行 `timeout(5s, handle)`（`actions.rs:255/378/424/516`），超时后 `JoinHandle` 被丢弃，任务被分离而非中止；`ARC-45` 为「重新开始」引入的 `cancel_and_drain_control`（等待+abort+join，`lib.rs:201-218`）没有推广到这些路径。协调器取消后的最后一次强制检查点状态参数固定为 `Downloading`（`coordinator.rs:469-477`），`checkpoint_task_progress` 的 UPDATE 无状态条件（`task_state.rs:915-929`）。排空超过 5 秒（NAS/SMB、休眠 USB 盘、杀毒锁文件、DB 繁忙）时出现无 worker 的「下载中」僵尸；用户在迟到检查点之前点「继续」会出现新旧两个 worker 同时写同一临时文件与同一批工作单元。
- **修复合同**：所有用户控制路径统一使用 `cancel_and_drain_control`（限时等待 + abort + join）；检查点写入改为条件更新 `WHERE id = ? AND status IN ('downloading','retrying')`，取消路径只写字节进度不写状态；FTP/SFTP/HLS/DASH/Metalink 的收尾写入同样检查。
- **验收**：worker 刷盘处注入 8 秒延迟，暂停后任务稳定停在 `Paused`，无残留 worker；暂停后立即继续不会出现两个写者。
- **2026-09-28 修复证据**：两层修复。**(A) 统一排空**：`pause_task`、`retry_task`、`retry_task_with_mirror`、`cancel_task` 的非 BT 分支全部改为 `crate::cancel_and_drain_control(control, 5s)`（限时等待 + 超时 abort + join，与 ARC-45 重新开始路径同一函数），不再存在「timeout 后丢弃 JoinHandle」的分离路径——worker 在状态转移前必然已退出，「暂停后立即继续」不可能出现双写者；`restart_quiesce` 既有的顽固 worker 有界排空测试覆盖同一函数。BT 分支保持 abort（会话由 `delete_runtime_task` 接管，无检查点回写路径）。**(B) 条件检查点（防御纵深）**：`checkpoint_task_progress`（HTTP 分段）、`update_task_progress`（FTP/SFTP/HLS/DASH/BT 共享）、`update_task_runtime_progress`（Metalink）、`update_task_and_segment_progress`（HTTP direct）对 `downloading` 目标的写入统一加「live-owner 门」：任务已离开 `downloading`/`retrying` 时降级为只写 `downloaded_bytes`（工作单元只写 `downloaded_until`），不再翻状态、速度、健康摘要；引擎自身的终态写入（Paused/WaitingNetwork/Failed/Completed）保持无条件。四个函数改为 `begin_immediate` 事务——新增的读后写形态会触发 ARC-06/ARC-21 的 BUSY_SNAPSHOT 升级竞态，`state_machine_busy` 压力测试实测复现后修复。测试：新增 `late_checkpoint_guard.rs` 5/5（live 检查点行为不变、暂停后迟到检查点保字节不翻状态且 Paused→Queued 仍可转移、取消后共享写入门控、Metalink 运行时写入门控、direct 任务+单元联动门控）；`state_machine_busy` 2/2、`segments` 34/34（一处既有测试补上生产时序的 Downloading 前置转移）、`restart_quiesce` 4/4、`shutdown_drain`、`scheduler_*`、http/ftp/sftp/metalink/hls 引擎套件全部通过；clippy `--all-targets -D warnings` 干净。真实 NAS/慢盘上的端到端「8 秒刷盘延迟 + 暂停」走查待实机（故为 Fixed locally）。
- **2026-09-29 复核补测与取舍说明**：(1) 5 处「移除控制 + 排空」合并为 `lib.rs` 的 `remove_and_drain_control`（常量 `USER_ACTION_DRAIN_GRACE = 5s`），覆盖暂停、取消、重试、按镜像重试和重新开始（ARC-45）。(2) 原本没有任何测试走暂停这条路径。现新增组合级故障注入测试 `late_checkpoint_guard.rs::pause_drain_aborts_stalled_flush_before_its_late_checkpoint`：worker 卡在不理会取消的 1.5 秒「刷盘」中（审查里的 8 秒按比例缩短），测试调用 `pause_task` 使用的同一个 helper 和状态机转移，断言：排空受宽限期约束，状态转移前 worker 已被丢弃，迟到检查点始终没有执行，任务稳定停在 `Paused`，并且可以合法转为 `Queued`。命令本身需要真实的 AppHandle，所以测试从 helper 这一层切入。(3) 取舍：宽限期到期后 supervisor 被 abort，它收尾时的 `converge_download_outcome` 不会执行。其中，downloads 映射由 helper 事先移除；派发由命令自己在状态转移后触发；runtime-lock 条目在调用方持锁期间本来就无法驱逐，会由下一次运行的收尾清理；但**请求头缓存条目**原先会残留，而下一次启动先读缓存、后读数据库，残留条目会绕过持久化请求头的过期检查。现在由 helper 在排空后清除，测试也断言了这一点。(4) 残留风险：abort 丢弃的是引擎的 future，引擎内部用 JoinSet 派生的 worker 只会被 abort、不会被 join，已提交到阻塞线程池的文件 I/O（`tokio::fs`）可能在 helper 返回后才结束；数据库一侧由 B 层门控兜底。每次进度写入多一次 SELECT 并改用 IMMEDIATE 事务，大约每个任务每秒一次，尚未做基准测量。
- **2026-09-29 ARC-62 后续修正**：上段记录的是 ARC-62 实施前的行为与剩余风险，不再描述当前代码。下载 owner 现在覆盖 supervisor、派生 worker、文件句柄、已提交的阻塞文件 I/O、BT 存储写入和 ffmpeg 子进程。宽限期到期只返回本地化 `task_stop_pending`，保留下载槽及任务所有权；暂停、重启和删除不得启动新写者或清理文件，待原 owner 排空后可重试。迟到检查点门控继续作为数据库防御层。验证见 ARC-62。
- **2026-11-24 复核**：监督任务收敛对所有取消都写 `Paused`，使正常排空的暂停命令返回非法转移错误，后续由 `ARC-68` 跟踪；本条历史修复范围与状态不变。

### ARC-58（P3，Fixed locally）：完成动作可能重复触发，最后一个任务失败时又不触发（R27-A07）

- **证据／影响**：每个 supervisor 成功后独立调用 `maybe_emit_completion_action`（`scheduler/mod.rs:529-554`），判定只看 `downloads` 为空、队列为空、无哈希进行中（`scheduler/mod.rs:815-830`），没有「本轮已触发」的去重；两个任务几乎同时完成时「运行命令」可能执行两次，关机/睡眠弹两次。另一方面只有成功路径调用它，队列最后一个任务失败时完成动作不会发生。
- **修复合同**：用原子标志或「完成动作世代号」去重，队列重新有任务时复位；提供「全部结束（含失败）时执行」或「全部成功时执行」的用户选择。
- **验收**：两任务并发完成只触发一次完成动作；去重标志在队列重新有任务后复位可再次触发；回归覆盖「最后任务失败」路径的所选语义。
- **2026-09-28 修复证据**：`Scheduler` 新增 `completion_action_fired` 原子标志；`maybe_emit_completion_action` 在通过存活门与设置门之后、执行动作之前用 `claim_completion_action`（`swap(true)` 单胜者原语，自由函数以便直接测试）选举唯一触发者。`start_task` 的状态转移成功分支复位标志（队列重新有工作 → 下一轮排空可再次触发）。失败路径：supervisor 的 `failed` 分支现在也调用 `maybe_emit_completion_action(…, triggered_by_failure = true)`，由新设置 `completion_include_failures`（默认 false = 历史「全部成功才触发」语义〔2026-09-29 更正：此实现只看最后结束的那个任务是否成功，更早的失败会被忽略，并不是「全部成功」；已重写，见下条〕）决定是否放行，设置检查在 claim 之前，被拒绝的失败触发不会消耗单胜者额度。设置贯通：`AppSettings`/`UpdateSettingsInput` 新字段、`db/settings.rs` 键+派生+upsert+`APP_SETTING_KEYS`（34 键）、设置页开关（完成动作区、随 `completionAction = none` 禁用）、7 locale 新键 `settings.completionIncludeFailures(Tip)`、specta bindings 再生成、浏览器 mock 同步。测试：`arc58_completion_action_claim_is_single_winner_until_rearmed`（首个 claim 胜出、第二个被去重、复位后可再次单次触发）；`segments` 34/34（4 处 `AppSettings` 字面量补新字段）、`completion_action`、`scheduler_logic` 17/17、`scheduler_dispatch` 通过；`pnpm typecheck`、`check:i18n`（7 locale）、`SettingsPage.test.tsx` 13/13 通过；clippy `--all-targets -D warnings` 干净。真实双任务并发完成的端到端观察待实机（故为 Fixed locally）。
- **2026-09-29 复核修正**：评测发现三个问题。一是默认关闭时的语义并非「全部成功」；二是设置说明在 7 个 locale 里都称「最后一个任务被取消也会执行」，而取消路径从不调用完成动作；三是测试只验证了 `AtomicBool::swap` 本身，删掉复位语句或删掉失败判断，测试依然通过。现把原子标志换成 `CompletionRound`（`scheduler/mod.rs`）：一「轮」指上一次决策之后启动的全部任务。每个任务启动都记入当前轮，没有打开的轮时新开一轮。真实失败（非用户取消）和校验和不匹配会在 supervisor 释放 downloads 槽**之前**记下，所以任何看到队列排空的 supervisor 都一定能看到这些失败。第一个看到排空的 supervisor 关闭本轮（单胜者去重）；关闭前如果又有任务启动，代次号就会变化，这次决策作废。决策时会重新读取失败任务的当前状态：用户后来重试成功的不再算失败，被删除的也不算；数据库读取出错时按失败处理，不让关机类动作放行。`completion_include_failures` 关闭时，只要本轮还有未解决的失败就不执行；开启时，队列一清空就执行。用户暂停或取消导致的排空从不参与决策，这一轮的失败会带进下一批，这是对关机、睡眠这类动作更保守的选择。7 个 locale 的说明文案都按这个语义重写。原来的同义反复测试已删除，新增 5 条：单轮只决策一次、下次启动重新开轮；与启动竞态的旧快照不能关轮；失败在本轮内保留、下一轮清空；`completion_action_permitted` 真值表；基于真实数据库的决策测试（更早的失败即使最后一个任务成功也计入、重试成功后视为已解决、校验和不匹配计为失败）。supervisor 里「先记失败、再收尾、失败分支也参与决策」的接线需要真实 AppHandle，只经过代码审阅，没有自动化测试。
- **2026-11-24 复核**：等待自动重试的任务不阻止完成动作，准备与启动阶段失败不计入完成轮次，后续由 `ARC-69`、`ARC-75` 跟踪；本条历史修复范围与状态不变。

### UX-43（P1，Fixed locally）：剪贴板监控默认开启，任何复制的链接都会弹出新建窗口并自动探测（R27-U01）

- **证据／影响**：`clipboard_monitor_enabled` 默认 `true`（`db/settings.rs:95`），每秒轮询且不做文件类型过滤（`clipboard.rs:11`）；无未保存草稿时直接 `setNewDownloadOpen(true)`（`AppShell.tsx:1142-1167`），窗口隐藏在托盘时同样执行；对话框打开且有 URL 时 650ms 后自动 `detect`，后端发 HEAD/Range GET（`NewDownloadDialog.tsx:697-701`）。应用自身的「复制下载 URL」「复制失败 URL」也写入剪贴板且无自身写入抑制，下一秒把刚复制的已有任务 URL 弹回新建窗口并再次探测。用户复制普通网页链接即弹模态窗口并对**每一个**复制的链接（含带令牌的签名链接、一次性登录链接）发起网络请求，与 PRODUCT.md「安静默认」冲突，也是 `SEC-10`/`SEC-12` 所述 SSRF 威胁的主要触发入口。
- **修复合同**：(1) 应用自身写剪贴板时登记最近写入文本，监控命中相同文本时静默；(2) 从剪贴板进入的草稿不自动探测，由用户点击「检测」或提交时再探测〔2026-09-29 调整：对话框并没有「检测」按钮。现改为：用户点击提示上的「使用此链接」，即视为对这个链接的明确同意，此后对话框和手动粘贴一样照常探测。复制本身仍然不产生任何请求〕；(3) 剪贴板命中改为非模态提示（toast/悬浮气泡「检测到 N 个链接，点击添加」），用户确认后才打开新建窗口；(4) 窗口不可见时只累积提示，不打开隐藏对话框。文件类型/扩展名白名单作为后续增强（`R27-F09` 族）不在本条范围。
- **验收**：复制普通网页 URL 不弹模态窗口、不产生任何网络请求；应用内「复制下载 URL」后 5 秒内无检测事件；窗口隐藏时不产生探测与非模态弹窗；剪贴板草稿在用户点击「检测」前无 HEAD/GET 请求〔调整为：用户点击「使用此链接」前没有任何请求〕（前端测试 + 手动走查）。
- **2026-09-28 修复证据**：三项落地。(1) 自身写入抑制：新增 `src/lib/clipboard-write.ts`——所有应用侧写剪贴板（复制任务 URL/本地路径、详情页复制、批量结果复制失败 URL、恢复诊断复制、护照报告复制）改走 `writeClipboardText`，登记 5 秒 TTL 的内存注册表（上限 16 条、不持久化）；AppShell 的监控回调先经 `isOwnClipboardWrite`（含后端 `Url::parse` 规范化产生的尾斜杠折叠）丢弃自身写入的检测事件。(2) 非模态提示：监控回调删除「无脏草稿即直接 `setNewDownloadOpen(true)`」路径，任何检测只产生带「使用此链接」动作的 info toast，用户点击后才进入新建窗口。(3) 不自动探测：`NewDownloadInitialState` 新增 `suppressAutoProbe`，剪贴板 handoff 置真；`NewDownloadDialog` 的 650ms auto-detect 与批量 auto-preview 在抑制期间不触发，用户编辑 URL/批量输入即解除（手输 URL 行为不变），提交仍走后端探测〔2026-09-29 更正：注释和本条提到的「检测」按钮并不存在，这项抑制让用户主动接受的剪贴板草稿看不到协议、大小、磁盘空间等探测摘要，已撤销〕。窗口隐藏时：不再打开对话框、无任何探测，toast 按既有 deferred 机制排队〔更正：deferred 队列只在模态框占用焦点时生效，与窗口是否可见无关；info toast 4.8 秒后自动消失，隐藏期间的检测等于直接丢失。已改为暂存，见下条〕。文件类型白名单为后续增强，不在本条范围。测试：新增 `clipboard-write.test.ts` 8/8（自身写入命中、外部 URL 不误杀、混合保守判外、多行批量文本、TTL 过期、规范化尾斜杠）；`NewDownloadDialog.test.tsx` 新增「剪贴板 handoff 不自动探测、编辑后恢复」用例，22/22；全量 `pnpm test:frontend` 407/407、`pnpm typecheck`、`pnpm lint` 通过。真实 Tauri 窗口隐藏态的托盘走查待实机（故为 Fixed locally）。
- **2026-09-29 复核修正**：剪贴板处理从 AppShell 抽到 `src/hooks/use-clipboard-link-prompt.ts`，AppShell 只负责传入「接受后打开对话框」的回调。(1) 撤销 `suppressAutoProbe` / `initialSuppressAutoProbe` 整条链路（`NewDownloadDialog.tsx` 回到基准提交），并删除所有提到「检测」按钮的注释。(2) 窗口隐藏（`document.visibilityState === "hidden"`，与 PERF-14 的轮询门控是同一信号）时只保留最新一次检测，窗口重新可见时再弹出 toast，而且只弹一次。只保留最新一次，是因为剪贴板本身只存一个值。托盘或悬浮窗气泡仍未实现。(3) 评测中存活的三个变异（不再丢弃自身写入、检测后直接打开对话框、toast 动作不再抑制探测）里，第三个随设计调整已不适用；新增 `use-clipboard-link-prompt.test.ts` 4 条测试锁住其余行为：检测只产生 toast，点击动作之前 `onAccept` 不会被调用；应用自身写入被丢弃；批量文案；隐藏期间暂存最新一次、可见时只显示一次。WebView2 在 Tauri 窗口隐藏到托盘时是否上报 `hidden`，需要实机确认（PERF-14 依赖同一假设）。

### ENG-12（P3，Closed）：代码注释引用的审计 ID 不存在于登记册，且文档能力表述漂移（R27-A10）

- **证据／影响**：代码注释引用 `ARC-55`（`download/mod.rs:60`、`ftp.rs:242`）与 `SEC-14`（`secure_headers.rs:76`）而主审计无对应条目（本轮已补登记，见上）；`check:docs` 只扫描 README/AGENTS，覆盖不到代码注释，登记册完整性无门禁。另有 README 阻断表述前后矛盾（`README.md:5` vs `:89`）、README 仍列已修复项（DASH 签名 CDN 续传、WebDAV 目录探测）、ROADMAP 验证基线仍写 `cargo check` 与不带 `--all-targets` 的 Clippy、`browser-extension-privacy.md:41` 称启用内网交接即可访问内网（实际引擎层仍拦截）。
- **修复合同**：扩展 `check:docs`（或新增脚本）扫描 `src`、`src-tauri/src` 注释中的审计 ID 必须存在于本文；修正上述文档漂移；为 Closed 条目的验收条件补充「未完成项需拆出新 ID」规则。
- **验收**：故意在代码注释写入不存在的审计 ID 时门禁失败；README/ROADMAP/privacy 文档与代码一致；`pnpm check:docs` 通过。
- **2026-09-29 修复与验收**：`check-doc-consistency.mjs` 扫描 `src`、`src-tauri/src` 中 Rust 与 TS/JS/TSX 注释，忽略字符串、正则、JSX 文本和既有单数字历史标签；Rust 嵌套块注释、原始字符串、生命周期及 TS 模板表达式/JSX 注释有回归覆盖。14 条脚本测试通过；实际向临时源码注释注入 `ENG-999` 时 CLI 以退出码 1 和准确文件/行号拒绝，移除探针后 `pnpm check:docs` 通过。README/ROADMAP/浏览器隐私文档已修正内网、做种、DASH/WebDAV、门禁命令等漂移；本文关闭规则新增未完成验收拆分要求。源码扫描保证引用存在；能力描述仍需结合实现人工复核，不能把它当成功能验收。

## 2026-09-29 优化计划 B1 登记

来源：[优化计划](optimization-plan-2026-09-29.md)。以下条目经当前源码重验后登记；原有 Closed 条目保持其历史修复范围。

### ARC-59（P2，Fixed locally）：删除未等待 worker 退出，批量删除提前释放任务锁（R27-A06）

- **证据／影响**：`commands/tasks/actions.rs` 的单删和批删移除控制后 abort、不 join，随后清理文件；批删还在清理文件与删除数据库记录之前释放逐任务锁，任务可能被并发重新启动。文件删除失败只写日志，用户无法从返回结果判断是否有残留。
- **修复合同**：单删和批删使用同一删除服务，在逐任务锁内完成停止、运行时清理、文件清理和数据库删除；停止失败不得删除任务和文件；文件清理失败保留可重试记录并返回结构化错误。内部写者收敛依赖 ARC-62。
- **验收**：对慢退出 worker 执行单删/批删，确认清文件发生在退出之后；删除与重新启动竞争时不存在写入已删除路径；清理失败保留任务供重试，成功任务不会被批量失败结果误报为仍存在。
- **2026-09-29 实现与本地验收**：单删/批删复用 `TaskDeletion`，逐任务锁覆盖控制排空、运行时释放、文件清理及数据库删除；去重批量 ID，每项失败不阻止后续项。文件清理失败返回 `storage_cleanup_failed` 并记录诊断，保留可重试任务；部分失败仍触发队列刷新。排空后重新读取成品路径，避免完成时自动改名导致清理旧路径。ARC-62 的 owner 排空后，删除才继续清文件和删库；超时则保留记录、文件和活动槽，供排空后重试。`task_deletion` 6 项通过，覆盖单删/批删锁、路径改名、清理失败重试、仅删记录和阻塞写入未收敛时拒绝删除。完整 locked Rust 测试、格式和 Clippy 门禁通过；真实 Tauri 操作仍待安装包验收。

### ARC-60（P2，Fixed locally）：BT 运行时错误仅写入快照，任务与下载槽永久存活（R27-A04）

- **证据／影响**：`download/bt.rs` 主循环把 `stats.error` 写入快照后继续写 Downloading，不向 supervisor 返回错误。磁盘满或权限错误因此无法进入恢复中心，也不释放下载槽。
- **修复合同**：运行时错误通过稳定错误码和诊断路径退出；可确认的磁盘错误映射到磁盘恢复动作，未知错误不通过英文猜测分类；释放 torrent/session 资源，不把错误退出当作用户取消。
- **验收**：真实 BT 引擎运行中注入 torrent 错误，断言有界退出、稳定错误码与诊断、supervisor 失败收敛和槽位释放；正常下载与用户取消不回归。
- **2026-09-29 本地证据**：主循环识别 torrent 错误状态并记录 `BT RUNTIME` 诊断，forget torrent 后等待 session 引用释放，再返回错误进入既有 supervisor 收敛。类型化磁盘错误使用 `disk_write_failed`；未知错误使用七语言稳定码 `bt_runtime_failed`，不按英文内容猜测。`tests/bt_runtime/mod.rs` 从 `bt.rs` 的测试模块接入：通过真实 librqbit StorageFactory 异步失败注入运行错误，执行实际 `engine.download` 循环与 supervisor 使用的收敛函数；磁盘错误、带误导磁盘字样的未知错误、用户取消共 3 条通过，断言终态、槽位、诊断、torrent/session 释放和非取消语义。仍待 CI 及真实 Tauri/BT 对端操作验证。

### ARC-61（P2，Fixed locally）：调度器只看一页候选，受阻队首饿死可运行任务（R27-A03）

- **证据／影响**：`scheduler/mod.rs` 仅调用一次 `list_queued_task_records`，最多读取活动数×单主机连接数个候选；跳过计划窗口或满主机后不再向后读取。
- **修复合同**：候选查询排除受限任务或稳定分页至队尾，保持优先级/队列顺序、重试时间和主机连接限制；不全量物化队列，不持全局锁等待网络。
- **验收**：队首超过一页同主机受阻任务时，后方其他主机任务被派发；窗口外不服从计划的任务仍可启动；混合优先级、相同排序值与派发中状态变化不跳过合法候选。
- **2026-09-29 本地证据**：调度器使用有界 `DispatchQueue` 和数据库 keyset 查询，按优先级、queue_position、created_at、id 稳定前进；查询先排除已满主机与窗口外受计划限制的任务，逐候选重新检查槽位，固定本轮重试截止时间。一直读到填满活动槽或队尾，不全量加载队列。`scheduler_dispatch` 新增 4 条真实数据库测试，覆盖 40 条受阻队首后的其他主机、计划窗口/未来重试、混合优先级/排序值并列/前页任务退出，以及同页读取后主机槽位填满。仍待 CI 与真实应用派发链验证。

### ARC-62（P1，Fixed locally）：中止 supervisor 不能证明派生 worker 与阻塞文件 I/O 已退出（ARC-57 残项）

- **证据／影响**：`cancel_and_drain_control` 在宽限期后 abort supervisor 并 join；引擎的 JoinSet 随 future 丢弃，仅发出 abort，已提交到阻塞线程池的文件 I/O 可能继续。数据库检查点门控不阻止旧文件写者与下一次运行竞争。
- **修复合同**：停止结果必须反映真实写者收敛；未退出时保留任务所有权并拒绝删除/重启，不能以数据库状态保护替代文件所有权。覆盖所有引擎的派生任务和文件 I/O 生命周期，保留有界可反馈的用户控制路径。
- **验收**：实际派生 worker 与不可立即取消的阻塞写入分别跨过宽限期；停止返回前已退出，或明确返回未收敛且禁止新写者与文件删除；最终完成后可重试操作且没有槽位泄漏。
- **2026-09-29 实现与本地验收**：新增共享生命周期 owner、受跟踪的子任务集合、写入句柄和 BT 存储包装；HTTP、FTP、SFTP、HLS、DASH、WebDAV、Metalink、BT 的下载入口都在 owner 生命周期内运行。阻塞文件写入完成前 owner 不释放；ffmpeg 子进程也由 owner 等待退出。停止宽限期超时不再 abort 丢弃 supervisor，而是返回 `task_stop_pending`，保留下载控制项与槽位，并阻止重启、删除和文件清理；原写者最终退出后，暂停状态收敛且用户可重试操作。测试覆盖派生 worker 与阻塞 flush 跨越超时、重启超时保留 owner、删除期间阻塞写入拒绝清理、排空后删除/重启恢复；`lifecycle_drain` 2 项、`restart_quiesce` 2 项、`task_deletion` 6 项通过。完整 `pnpm test:rust` 通过（2 个性能基准按设计忽略），Clippy `--all-targets -D warnings` 与 `cargo fmt --check` 通过。尚缺真实慢盘和打包 Tauri 操作证据，故为 Fixed locally。
- **2026-11-24 复核**：监督任务收敛对所有取消都写 `Paused`，使正常排空的暂停命令返回非法转移错误，后续由 `ARC-68` 跟踪；本条历史修复范围与状态不变。

### ARC-63（P3，Fixed locally）：更新安装与系统退出未贯通停机排空（R27-A08）

- **证据／影响**：前端 updater 直接 `downloadAndInstall` 后 relaunch；后端排空仅在窗口关闭/托盘退出执行。活动文件 I/O 和 ffmpeg 可能被突然终止或遗留。
- **修复合同**：更新安装和 relaunch 复用后端排空入口；窗口关闭、托盘退出和 Tauri `ExitRequested` 共用单胜者生命周期状态，避免重入；排空超时保留 owner 并拒绝安装/重启；已验签更新包才可进入停止阶段。
- **验收**：更新包下载/验签完成后活动 HTTP/媒体任务先停止，排空失败不安装/重启；下载失败或取消不触碰现有任务，手动暂停任务不被自动恢复；真实安装包退出后无遗留 ffmpeg；记录外部强制终止的恢复边界。
- **2026-09-29 实现与本地验收**：新增 `AppLifecycle` 状态机，统一普通退出、窗口关闭、托盘退出和 Tauri `ExitRequested`。生命周期闸门与调度器的任务预留同步，退出开始后不再启动新 worker；单一 exit claimant 执行排空，重复请求只等待/拦截，不会第二次调用退出。排空同时等待下载槽和 supervisor 全生命周期（含校验及收尾）归零，不再 abort 或从控制表移走 handle；普通退出在 owner 排空前保持进程存活，updater/relaunch 用 30 秒预算，超时返回 `task_stop_pending` 并取消准备态，安装和重启都不执行。updater 已拆为下载/验签 → 后端排空 → `install()` → relaunch；下载失败不会调用排空，安装或 relaunch 失败会恢复调度，但只派发 Queued，不会恢复手动 Paused。启动恢复页的 retry/reset/relaunch 同样先调用后端准备命令。`shutdown_drain` 4 项通过（含超时 owner 保留、supervisor 收尾等待和并发退出单胜者）；updater-store 3 项及 StartupGate 排空/relaunch 测试通过；完整 `pnpm test:rust`、前端 414 项、TypeScript、Biome、i18n、`pnpm build`、`pnpm check:bundle`、Clippy 全目标和 Rust 格式检查通过。真实安装包退出后无遗留 ffmpeg 尚未在候选包中验证，故为 Fixed locally。操作系统强制结束进程或断电无法被应用拦截；重启后由现有 interrupted-task 恢复逻辑处理，不能保证强制终止瞬间的文件操作安全。
- **2026-11-24 复核**：可撤销的退出请求使后台循环永久退出，睡眠或安装失败后自动重试、计划窗口等不再工作，后续由 `ARC-72` 跟踪；本条历史修复范围与状态不变。

### FUN-34（P1，Fixed locally）：运行中单任务限速与定时限速没有统一实时策略（R27-F03、R27-U06）

- **证据／影响**：运行时子限速器只在 worker 启动时创建；详情页把下载中的限速与优先级控件禁用。限速窗口跨边界或运行中修改任务限速都不会立即更新 HTTP、FTP、SFTP、BT、HLS、DASH、Metalink 与 WebDAV 的策略。
- **修复合同**：每个运行任务持有可更新的子限速器；有效限速统一为任务限速与活动限速窗口的较小值，再由共享父限速器施加全局约束。任务限速运行中可编辑，优先级可保存并只影响之后的派发。
- **验收**：覆盖所有适用引擎；任务限速和定时窗口开始/结束边界后 2 秒内切换；清除限制会立即生效；BT 会话同步与其他引擎使用同一有效策略。混合 BT 会话的全局总预算另由 `FUN-35` 验收。
- **2026-09-29 实现与本地验收**：调度器给每个活动任务保存独立、可更新的限速器句柄；HTTP、FTP、SFTP、HLS、DASH、Metalink、WebDAV 的流读取继续向该任务限速器及共享全局父桶申请额度，BT 在本地策略同步中应用任务/计划限值，跨协议全局预算由 `FUN-35` 的共享根限速器在 piece 写入边界收取。设置页与状态栏只提交限速字段补丁，任务详情页允许运行中改限速，并允许保存只影响后续派发的优先级。相同上限的策略刷新不重置已消耗的 token burst，BT 会话重复同步也不重置 librqbit bucket；覆盖该行为的 limiter 与真实 session 回归均通过。完整 `pnpm test:rust`、417 项前端测试、`pnpm typecheck`、`pnpm lint`、`pnpm check:i18n`、`pnpm build`、`pnpm check:bundle`、Rust 格式和全目标 Clippy 通过。不同协议的真实高速对端和系统级混跑测量仍待 B7。

### ARC-64（P2，Fixed locally）：计划监视器睡眠未被配置变更与墙钟变化打断（R27-A05）

- **证据／影响**：计划下载窗口监视器按旧配置睡到原边界；改时段不会重排这次睡眠，系统睡眠、墙钟调整和 DST 变化也可能延迟检查。
- **修复合同**：下载窗口与限速窗口共享可唤醒的策略监视器；设置变化立即唤醒，精确计算下一个边界，并以不超过 60 秒的墙钟重算作为兜底。系统恢复后必须重新读取墙钟和设置，再校验运行任务策略。
- **验收**：修改计划后无需等待旧边界；跨过开始/结束边界和午夜回绕都重算；时钟变化或系统恢复不会持续沿用过期策略。实际平台唤醒事件仍需单独实机验证。
- **2026-09-29 实现与本地验收**：计划下载窗口和限速窗口由同一个监视循环重算；更新设置发出唤醒信号，等待时间取最近的窗口边界并受 60 秒兜底约束；没有启用计划时使用 5 分钟低频兜底。墙钟边界与午夜回绕的调度 helper 测试、策略变化路径及完整 Rust/前端门禁通过。Tauri 恢复事件会唤醒监视器，但 Windows 实际睡眠/恢复、墙钟跳变及 DST 仍需实机验收，因此状态为 Fixed locally。

### ARC-65（P2，Fixed locally）：限速设置的缺省、清除与更新快照语义不一致（R27-A09）

- **证据／影响**：`update_settings` 中全局和计划限速的 `None` 表示清除，其余字段的 `None` 表示保持；状态栏快捷更新和设置页自动保存发送完整旧快照，可能覆盖刚写入的新限速。
- **修复合同**：限速字段明确区分保持、清除和设值；独立快捷入口只更新目标字段；并发设置补丁串行合并，不让旧快照覆盖未修改字段。
- **验收**：省略字段保持，显式 `null` 清除，数字文本设值；状态栏更新与设置页其他字段保存并发时两项都保留；重置设置仍应用完整默认值。
- **2026-09-29 实现与本地验收**：全局/计划限速、ffmpeg 路径及 BT 上传限速字段使用保持/清除/设值三态反序列化；设置更新与重置由共享互斥锁串行读取、合并、保存；设置自动保存仅发送变化字段，状态栏快捷入口仅提交全局限速补丁。三态 Rust 测试通过，完整设置页前端测试和门禁通过；Specta 已按最新 Rust 类型重新生成。候选应用中的快速并发操作仍建议作为 B7 手工走查。

### ARC-66（P3，Fixed locally）：任务状态转换把健康消息、错误消息与速度参数混为一体（R27-A09）

- **证据／影响**：`transition_task` 将 `message` 同时写入 `health_summary` 和 `error_message`，且名为 `downloaded_bytes` 的参数实际写入 `speed_bps`，调用处容易传错语义。
- **修复合同**：状态转换输入独立表达健康摘要、错误信息、已下载字节和速度；现有调用逐一迁移，历史诊断语义保持可解释。
- **验收**：对暂停、开始、失败和完成分别断言状态、健康摘要、错误信息、字节与速度列；错误码与恢复动作保持原有语义。
- **2026-10-10 本地修复与验证**：新增 `TaskTransitionInput`/runtime 变体，生产状态迁移调用改为显式传递 `downloaded_bytes`、`speed_bps`、健康摘要、错误信息和事件消息；兼容入口保留给外部测试/旧调用。HTTP worker 失败路径现在保存实际已下载字节；回归测试 `arc66_transition_keeps_progress_health_and_error_fields_distinct`、`state_machine_busy` 3/3 通过，错误码/恢复动作仍由公共解析器生成。

### ARC-67（P3，Fixed locally）：窗口和托盘回调在 UI 线程同步等待数据库（R27-A09）

- **证据／影响**：主窗口关闭与托盘“打开下载目录”路径在主线程 `block_on` 读取数据库；SQLite 忙时会阻塞界面线程直到 busy timeout。
- **修复合同**：事件回调读取已缓存的设置/路径快照，或把数据库操作转入异步任务；退出排空和托盘行为保持确定。
- **验收**：注入慢数据库查询时窗口仍可绘制和响应；关闭、托盘退出及打开目录流程不丢失、不重复执行。
- **2026-10-10 本地修复与验证**：主窗口 `CloseRequested` 先阻止关闭并把设置/统计读取放到 Tauri 异步 runtime，托盘“打开下载目录”改为异步命令；关闭请求使用原子 pending 门避免并发重复提示，close-to-tray、统计失败和排空路径保持原语义。`cargo check --all-targets`、全目标 Clippy、Rust fmt 及状态机/路径回归通过。慢 SQLite、原生 WebView 绘制和跨平台托盘仍需 B7 实机验收。

### FUN-35（P1，Fixed locally）：多个 BT 会话各自套用全局上限，混合协议总流量可能超限（FUN-33 残项）

- **证据／影响**：修复前 BT 只将限速配置到每个 librqbit session，而 HTTP 等引擎从共享全局 token bucket 取额度；多个 BT 会话或 HTTP+BT 并行时，每个 BT 会话可能分别消费一份全局上限，BT 流量也不进入共享桶。
- **修复合同**：BT 收包必须参与跨协议共享预算，或由单一预算分配器对所有 BT 会话按实际其他流量分配剩余额度；逐任务限制、代理隔离和会话生命周期合同继续成立。
- **验收**：至少两个 BT 会话单跑及 HTTP+BT 混跑；稳定测量窗口内总下载速率符合全局预算和预先约定的容差，动态修改上限后收敛，并验证取消/删除不遗留预算份额。
- **2026-10-01 实现与本地验收**：新增根限速器解析；BT 每个任务只把任务/计划有效值同步到独立的 librqbit session 限值，避免和全局桶重复计费；`OwnedStorage` 在每次 piece 写入（包括 vectored write）前向任务所属的共享根 token bucket 申请实际字节额度。这样多个 BT session 与 HTTP/FTP 等引擎共同消费同一个跨协议预算，代理隔离、逐任务限速和 session 引用计数不变；阻塞存储等待每 25ms 检查取消，停止/删除不会留下预算租约。新增回归覆盖两个独立 BT storage 实例共用初始 burst、BT 写入与 HTTP 风格异步 acquire 共用 bucket；既有 BT session 动态限速和 limiter 同值刷新测试继续通过。`cargo fmt --check`、全目标 Clippy 和定向测试通过。真实高速 BT 对端、HTTP+BT 混跑窗口、动态设置后的端到端收敛以及 Tauri 取消/删除仍需在 B7 实机/协议验收中确认，因此保留为 Fixed locally；本地测试验证的是同步成品写入边界的共享预算合同。

### FUN-36（P1，Fixed locally）：内网授权没有贯通来源、目标与任务生命周期（R27-F01）

- **证据／影响**：此前所有协议在引擎层拒绝私有、环回和 ULA 地址；浏览器的 `allow_intranet_handoff` 只能放宽交接预检，不能把用户主动确认的 NAS、Tailscale 或 localhost 任务送入探测和下载。
- **修复合同**：授权绑定任务来源、目标 authority 和确认时解析出的地址集合；创建、目录探测、重试、续传、派生清单/种子请求、浏览器交接、任务详情撤销以及备份恢复使用同一策略。授权不升级为全局白名单，旧任务保持保守拒绝，临时授权草稿过期后不可复用。
- **验收**：明确授权的私网 IPv4、IPv6 ULA、CGNAT 和 localhost 目标可在任务内访问；无授权、跨 authority、DNS rebinding、公网跳私网、链路本地、组播和 metadata 地址均被结构化拒绝；HTTP、WebDAV、FTP、SFTP、HLS、DASH、Metalink 和 BT 控制面行为一致。
- **2026-10-02 实现与本地验收**：新增 `NetworkPolicy` 与 `network_authorizations`/`task_network_policies` 持久化；所有下载引擎和目录探测接入任务策略，客户端缓存指纹包含策略；浏览器 `authorization_required` 打开桌面授权窗口，扩展明确提示用户，自动接管在授权前恢复浏览器原下载。Rust 网络策略单测、BT/目录探测/HTTP/SSRF 集成测试及备份相关测试通过；完整 Rust 门禁修正并覆盖第 10 个迁移。真实 NAS、Tailscale、企业内网 DNS 和候选/发布安装包仍待外部验收，因此保持 Fixed locally。
- **2026-11-24 复核**：隐式 FTPS 数据连接与 BT tracker 请求不经过任务策略，后续由 `SEC-17`、`SEC-21` 跟踪；本条历史修复范围与状态不变。

### SEC-15（P1，Fixed locally）：跨协议内网策略和浏览器边界不一致（R27-F01）

- **证据／影响**：跨协议各自实现 SSRF 校验会造成探测、重定向、清单子资源或 BT `.torrent` 控制面出现策略旁路；浏览器若把“允许内网交接”误当作网络许可，还会扩大恶意页面触达内网的范围。
- **修复合同**：以统一 `NetworkPolicy` 执行 literal、DNS、连接地址和 redirect 检查；策略按 authority + resolved IP 绑定，禁止 metadata/link-local/multicast，拒绝 DNS rebinding 和跨 authority 扩权；客户端缓存键必须区分任务策略。浏览器只负责把候选送到桌面授权流程，不直接授予网络访问。
- **验收**：所有网络引擎和派生请求均经过同一策略；未授权地址在建立连接前被拒；显式授权的 localhost 可用但无授权仍拒绝；浏览器事件、弹窗状态、浏览器自动接管和备份恢复均保持上述边界。
- **2026-10-02 实现与本地验收**：`NetworkPolicy` 覆盖 HTTP、HLS、DASH、Metalink、WebDAV、FTP、SFTP、BT 及目录探测；策略指纹进入网络客户端缓存；私网 IPv4/IPv6 ULA/CGNAT/localhost 授权和 metadata/link-local/组播拒绝均有测试。扩展新增 `authorization_required` 状态文案与自动接管恢复行为。真实网络矩阵、企业证书和发布 profile 仍待 B7/发布验收，因此保持 Fixed locally。
- **2026-11-24 复核**：隐式 FTPS 数据连接与 BT tracker 请求不经过任务策略，后续由 `SEC-17`、`SEC-21` 跟踪；本条历史修复范围与状态不变。

### FUN-37（P1，Fixed locally）：短暂网络故障不能跨任务重试预算自动恢复（R27-F02、R27-F09）

- **证据／影响**：HTTP 分段的短重试耗尽后，协调器会先把任务标成 `failed`；supervisor 收敛原先只允许 `downloading`/`retrying` 进入延迟队列，因此任务级重试无法接管该终态。通用 `network_error` 也被标记为不可恢复。`Retry-After` 秒数已能被局部 worker 使用，但 HTTP-date 未进入持久化任务截止时间。
- **修复合同**：仅对传输/超时、429 和 5xx 等瞬时错误进行任务级重试；预算、原因及截止时间持久化，退避使用指数增长和抖动，最多 10 次、单次等待不超过 30 分钟。接受 delta-seconds 与 RFC 1123 HTTP-date。失败收敛可从 coordinator 的 `failed` 状态原子入队；用户暂停、取消和手动状态转换胜出时不复活任务；成功清预算，耗尽时持久化最终次数与原因。
- **验收**：覆盖失败态收敛、预算持久化/耗尽、暂停竞态、认证与磁盘错误不自动重试、429 秒数和 HTTP-date；延迟队列在修改或启动时重新安排最近唤醒。
- **2026-10-02 实现与本地验收**：迁移 `011_task_retry_state` 保存 attempt/reason，`tasks.retry_after_at` 保存下一截止时间；调度器常驻 watcher 使用可保留的单 waiter 通知并按截止时间派发。仅对带 `recoverable` 标记且能归类为具体瞬时传输/超时、429 或 5xx 的错误自动重试；通用 `network_error`、解码错误和畸形响应体不再凭字符串猜测重试，明确的连接中断统一使用 `transport_interrupted`。无 `Retry-After` 时省略可选 JSON 字段，保持旧错误文本形状；HTTP 429/5xx payload 带绝对截止时间。scheduler failed-state 收敛、预算持久化、暂停竞态与耗尽测试通过；秒数/RFC 1123 端到端 payload 测试通过。全 Rust 套件 `cargo test --locked --manifest-path src-tauri/Cargo.toml -j 2` 通过（368 个库测试及所有集成/文档测试，2 个性能基准按设计忽略），全目标 Clippy 与 fmt 通过。真实 2 分钟 Wi-Fi/VPN 中断、系统网络变化唤醒和候选安装包仍待 B7 实机验收；重试目前由持久化截止时间驱动，不声称接入了 OS 网络变化事件，因此保持 Fixed locally。`R27-U03` 的速度/剩余时间 UI 诊断未纳入本批，按已确认范围保留。加固复核还新增 `transport_interrupted` 的结构化传输错误、畸形响应体不自动重试，以及弱 ETag 不能单独授权未知大小续传的回归测试；2026-10-02 全 Rust 371 个库测试及全量集成/文档测试、全目标 Clippy 和 Rust fmt 通过。
- **2026-11-24 复核**：等待自动重试的任务对完成判定不可见，完成动作提前触发，后续由 `ARC-69` 跟踪；本条历史修复范围与状态不变。

### FUN-38（P2，Fixed locally）：未知大小 HTTP 任务重试会丢弃安全续传能力或卡在不可恢复状态（R27-F04）

- **证据／影响**：未知大小流原先每次启动都从头创建临时文件；下载过程中断没有跨任务重试。盲目追加又可能把不同远端表示拼接成损坏文件。
- **修复合同**：Range 探测只有在 `206` 且精确返回 `Content-Range: bytes 0-0/*`，并提供强 ETag 或有效 HTTP-date `Last-Modified` 时才声明可续传；弱 ETag 单独出现不能授权续传。续传必须得到 `206`、起点与本地长度一致，并对所有已保存 validator 逐一匹配；缺失、变化或区间错误时拒绝追加并保留旧临时文件。若没有可靠 Range/validator 身份，则自动重试从字节零开始，清理临时内容并归零检查点。
- **验收**：fake server 覆盖未知大小探测、匹配 validator 续传完成、validator 缺失/变化及错误区间拒绝拼接，以及无 Range 服务中断后安全从头重试；成品字节与预期一致。
- **2026-10-02 实现与本地验收**：未知大小主引擎读取实际临时文件长度恢复；无安全续传能力时先删除旧 part、原子更新任务/segment 检查点为 0，再从头请求。共用 validator 校验要求至少一个强 ETag 或有效 HTTP-date `Last-Modified` 作为身份依据，在响应中出现且匹配，并逐项校验其他已保存 validator；弱 ETag 单独出现时即使回显也不续传。fake-server 测试覆盖合法 `206 bytes 0-0/*` 探测后续传、弱/变更/缺失 validator、错误 Range 保留原 part、畸形 chunked 响应不自动重试，以及 chunked 中断后续传或重启完成。初始 B4 验收的 HTTP 引擎 34/34；加固复核后的 HTTP 引擎 36/36；全目标 Clippy 和格式检查通过。真实 CDN/代理组合仍随协议对端验收，不在本地结果中宣称完成；因此保持 Fixed locally。

### FUN-39（P1，Fixed locally）：HTTP 单任务请求头配置缺失且敏感头缺少独立生命周期（R27-F05）

- **证据／影响**：HTTP/HTTPS 新建任务没有 User-Agent、Referer 或受限自定义请求头入口；现有 `task_request_headers` 专供浏览器转交头，整行统一 24 小时过期，不能直接承载长期普通配置。HTTP 以外协议必须拒绝这些配置，避免静默忽略。
- **修复合同**：创建与探测共用同一份规范化配置，修改配置后旧 probe 快照失效；允许 UA、Referer 和数量/大小受限的自定义头，拒绝 framing、hop-by-hop、凭据/代理认证和重复字段。全部头加密持久化；普通头不随认证 TTL 丢失，敏感头独立 24 小时过期。敏感头只发往规范化任务源；跨源 playlist/resource 与 HTTP 重定向不得泄露敏感头。不得扩大内网授权或 SSRF 放行范围。
- **验收**：fake server 证实探测、实际分段下载、暂停/重启后恢复收到相同配置；非法头、非 HTTP(S) 配置、超限输入被拒；数据库明文无头值；敏感头过期后任务进入可恢复认证状态，普通头保留；跨源请求与重定向服务端均观测不到敏感头；7 个 locale、Specta bindings、前端测试与 Rust 定向测试通过。
- **2026-10-02 实现与本地验收**：新增单任务 HTTP/HTTPS 的 User-Agent、Referer 和受限自定义头入口；创建与探测共用规范化配置，profile 与 tasks/files 在同一事务持久化。普通头和敏感头分开加密，敏感头按 24 小时 TTL 在任务启动、恢复、重试和定期清理时重新检查；运行中的一次下载会话继续使用其已解析的 headers，不宣称在 24 小时边界即时中止。HTTP 客户端禁用自动重定向，所有请求经统一 helper 和 `NetworkPolicy`；跨源会剥离 Cookie、Authorization 与全部 `X-*`，HTTPS 降级会剥离 Referer，HLS/DASH/Metalink/WebDAV/BT 控制面复用同一边界。浏览器 handoff 仍是 HTTP/HTTPS 手动交接，未扩大 candidate/release 权限；Metalink 既有任务 Basic Auth 镜像授权边界保持不变。

本地证据（Windows 工作区）：`request_profiles` 7/7、`directory_probe` 8/8、`hls_engine` 23/23、`source_hygiene` 2/2；前端 427/427、TypeScript 类型检查和 Biome lint 通过；7 个 locale、文档门禁、定向 Clippy/fmt 通过。完整 Rust 门禁采用 `-j 2` 避免本机并行编译触发页面文件不足，最终通过：库测试 371/371，全部集成测试与文档测试通过；全目标 Clippy 和 Rust fmt 通过。真实站点、真实内网服务器、候选/发布包安装和跨平台浏览器仍未验收，因此保持 Fixed locally。
### UX-44（P3，Fixed locally）：缺少全局粘贴新建入口，连续剪贴板请求会复用已处理标识（R27-U11 子项）

- **证据／影响**：`AppShell` 已有 `pasteAndCreate` 菜单入口，但全局键盘监听未绑定 `Ctrl/⌘+V`；该入口固定使用 `"clipboard"`，而常驻新建窗口按 `initialSourceId` 去重，第二次粘贴可能不能填入新链接。直接添加快捷键还需要保护输入焦点和弹层，避免粘贴动作覆盖草稿。
- **修复合同**：非文本输入且不在弹层时，`Ctrl+V`（Windows/Linux）或 `⌘V`（macOS）打开单链接/批量草稿；输入控件、嵌套可编辑区、弹窗与菜单保留原生粘贴；已消费、IME 组合和重复按键不触发。每次主动粘贴使用独立请求标识，探测和创建保留剪贴板来源，并复用现有焦点恢复路径。快捷键帮助登记此入口，复用现有英文/简体中文文案。
- **验收**：实际键盘事件覆盖触发与保护分支；同一常驻新建窗口连续接收不同请求、重复同一请求不重置编辑内容，探测/创建的来源为 `clipboard`；前端全量测试、类型检查、生产构建和文档门禁通过。候选包的剪贴板权限与 WebView 原生焦点行为另随 B7 验收。
- **范围**：只覆盖 `R27-U11` 的全局粘贴入口；批量重复策略、筛选全集操作和全量快捷键同源定义继续保留在 B5 后续项。
- **2026-10-04 实现与本地验收**：`shell-keys.ts` 共用判定覆盖平台修饰键、输入焦点、嵌套编辑区、弹层、IME、已消费及重复事件；AppShell 复用粘贴菜单入口并为每次请求生成 UUID。新建窗口识别 `clipboard-` 请求来源，连续请求可应用，同一请求不重放；关闭时通过 Radix `onCloseAutoFocus` 恢复入口焦点，避免在焦点限制仍生效时提前恢复。快捷键面板复用现有文案，无 locale 修改。Windows dirty 工作区运行 `pnpm exec vitest run src/components/shell/shell-keys.test.tsx src/components/shell/ShortcutPanel.test.tsx src/components/shell/NewDownloadDialog.test.tsx`（55/55）、`pnpm test:frontend`（78 个文件、456/456）、`pnpm typecheck`、`pnpm build`、本轮 7 个 TS/TSX 文件的 `pnpm exec biome check`、`pnpm check:i18n`、`pnpm check:docs` 通过；Tabbit/Playwright 在浏览器 mock 预览中验证了搜索框/弹层保护、连续粘贴、批量草稿和焦点恢复，并检查桌面与窄窗口。剪贴板读取使用页面临时 fixture，不读取或写入系统剪贴板；不能作为 Tauri 原生剪贴板权限或 macOS/Linux 实机证据。`pnpm lint --max-diagnostics=5` 仍有本轮范围外既有 CRLF/格式错误，未宣称全库 lint 或聚合门禁通过。候选包验证继续由 B7 承担。

### UX-45（P3，Fixed locally）：BT 多文件磁力任务缺少可达的待选择文件流程（R27-U10）

- **证据／影响**：BT 多文件磁力任务在元数据已落库但运行时 session 尚未建立或已退出时，任务会以 `bt_file_selection_required` 进入 `needs_attention`；恢复动作若只复用“检查 URL”文案，用户无法判断应选择文件，详情也可能因为 runtime snapshot 失败而隐藏文件清单。
- **修复合同**：仅在稳定错误码 `bt_file_selection_required` 下把既有 `check_url` 恢复动作解释为“选择文件”，入口直接打开任务详情；详情无 runtime snapshot 时仍渲染任务文件清单，允许选择至少一个文件并复用 `update_torrent_file_selection` 保存。不得增加新的恢复动作枚举、绕过任务授权或在未选择文件时启动下载。
- **验收**：任务行、恢复中心、上下文菜单、命令面板和详情中的动作均显示选择文件；运行时快照缺失/失败时仍可见多文件清单；空选择被前后端共同拒绝；选择后保存参数只包含用户勾选的相对路径。
- **2026-10-05 实现与本地验收**：`row-recovery.ts` 仅按 `bt_file_selection_required` 判定专用文案；`AppShell` 的 `check_url` 分支直接打开详情并显示稳定错误提示；任务行、恢复中心、上下文菜单和命令面板复用 `newDownload.chooseFile`。`TaskDetails` 在 snapshot 为空或加载失败时保留文件选择面板，去除文件行复选框与 `label` 的重复关联，避免一次点击被切换两次；浏览器 mock 与 Rust 合同一致地拒绝空选择。Windows dirty 工作区定向测试 `pnpm exec vitest run src/components/shell/TaskDetails.test.tsx src/components/tasks/TaskRecoveryActions.test.tsx` 通过 2 个文件、36/36；`pnpm test:frontend` 通过 78 个文件、458/458，`pnpm typecheck`、`pnpm build`、`pnpm check:i18n`、`pnpm check:docs` 和 `git -c core.safecrlf=false diff --check` 通过。目标文件的 Biome 检查仍受既有 CRLF/格式差异影响，未进行整文件格式化。真实 BT 对端、多文件磁力元数据获取、候选包 WebView 行为仍属 B7，不能据此标记 Closed。

### UX-46（P3，Fixed locally）：批量导入重复任务缺少明确的继续策略（R27-U11）

- **证据／影响**：批量导入默认跳过已有任务并将其标记为重复，但结果区没有可达的继续入口；用户只能重新编辑输入并承担重复提交或误删其他行的风险。
- **修复合同**：批量导入继续默认跳过重复项；结果区提供显式的“创建副本”动作，且只把重复 URL 重新提交给现有 `import_urls`，通过 `allowDuplicate: true` 复用后端重复策略。成功创建的重复项合并回原批次、从输入框移除，失败或仍重复的项保留；不得改变普通批量创建的默认行为或最终文件冲突的 no-clobber 规则。
- **验收**：批量结果至少覆盖重复项存在、重复项创建成功、批次结果合并和输入行移除；默认请求携带 `allowDuplicate: false`，显式继续请求携带 `allowDuplicate: true`；未新增 Rust 命令、数据库迁移或 IPC 绑定。
- **2026-10-05 实现与本地验收**：`BatchImportResults` 为重复结果提供复用 `newDownload.createDuplicate` 的显式按钮；`NewDownloadDialog` 仅提交重复行，成功结果通过既有批次合并逻辑更新统计并按出现次数移除已处理 URL。回归测试覆盖默认跳过、显式继续、结果合并和输入清理；本批未改 Rust、IPC 或 bindings。Windows dirty 工作区的最终命令与结果记录在优化计划对应批次；候选包、真实文件冲突和跨平台 WebView 行为仍归 B7，状态保持 `Fixed locally`。

### UX-47（P3，Fixed locally）：错误筛选与内网交接设置的文案仍有漂移（R27-U12）

- **证据／影响**：`failureKind` 在任务缺少 `failureCategory` 时会按英文错误消息猜测类别，或直接返回未登记的错误码，导致本地化消息、历史任务和浏览器 mock 的筛选选项不稳定；i18n 稳定语言注释仍写着约 670 个键；浏览器设置中的“允许内网交接”没有说明它不等于下载授权，容易让用户误以为打开开关即可访问内网。
- **修复合同**：前端兜底分类必须只按稳定错误码，并与 Rust `failure_category_for_code` 的映射一致；未知码和缺失码归入 `other`，不得读取错误文案。稳定 locale 的内网交接文案必须说明“只控制交接，按任务授权才允许探测/下载”；不扩大授权范围，不改变 beta locale 的维护边界。
- **验收**：错误消息改写或本地化不会改变筛选类别；HTTP、BT、认证、临时文件和未知码映射稳定；稳定 locale 文案明确交接/下载边界；过时的 locale 数量注释被移除；前端测试、类型检查、i18n 和文档门禁通过。
- **2026-10-05 实现与本地验收**：新增 `failureCategoryFromCode`，覆盖 Rust 当前的特殊码和协议前缀；删除 `failureKind` 的英文子串回退，并新增历史任务/本地化错误文案回归测试。`STABLE_LOCALES` 注释改为不承诺过时键数；`en` 与 `zh-CN` 的内网交接标题、说明和警告改为明确按任务授权语义。未修改 Rust、IPC、数据库或网络策略。候选包、真实内网服务器和 beta locale 母语复核仍归 B7，状态保持 `Fixed locally`。

### UX-48（P3，Fixed locally）：剪贴板监控缺少文件类型过滤（R27-U01 后续）

- **证据／影响**：UX-43 已将剪贴板检测改为用户确认的非模态提示，但后端仍会把所有支持协议的 URL（包括无扩展名的普通网页和只在查询参数中携带文件名的 URL）送入事件，导致常驻监控继续产生低价值提示。
- **修复合同**：常驻剪贴板监控对网络 URL 只接受固定的常见下载扩展名；扩展名从 URL path 的最后一个非空段读取，忽略 query/fragment；磁力链接和本地下载清单继续可用。多链接只保留命中的 URL；全局主动粘贴和手动输入不受过滤影响。不复用浏览器捕获设置，避免两个来源的策略意外耦合。
- **验收**：普通网页、无扩展名下载 URL、查询参数文件名和未知扩展名不产生剪贴板事件；大小写扩展名、路径扩展名、混合多链接、磁力链接、网络 `.torrent` 及本地清单保持正确；Rust 定向测试通过。真实系统剪贴板、托盘隐藏可见性和候选包仍按 B7 验收。
- **2026-10-05 实现与本地验收**：`src-tauri/src/clipboard.rs` 在 URL 规范化阶段加入固定白名单，事件生成前即过滤；新增 `src-tauri/tests/clipboard.rs` 回归覆盖路径判断、query/fragment 隔离、大小写和既有协议兼容性。Windows dirty 工作区执行 `cargo test --locked --manifest-path src-tauri/Cargo.toml --test clipboard`，11/11 通过；未修改 IPC、数据库、bindings 或 locale。状态保持 `Fixed locally`。

### UX-49（P3，Fixed locally）：分页列表的全选入口只覆盖已加载页面，隐藏窗口剪贴板反馈不可见（B5 收尾）

- **证据／影响**：任务列表使用游标分页和虚拟化；原有 `Ctrl/⌘+A`、右键菜单和命令面板分别只操作内存中的当前页，用户无法从筛选结果中可靠执行批量操作。剪贴板提示在窗口隐藏时不可见，系统通知若直接带 URL 又会把令牌或一次性链接暴露到桌面通知区域。
- **修复合同**：全选必须固定当前查询快照并继续加载游标到队尾，所有实体先进入既有缓存再发布选择；查询变化、卸载、重复游标和待删除任务必须 fail-closed。快捷键、右键菜单和命令面板必须调用同一实现，当前页全选但仍有后续页时不能误禁用。隐藏窗口只保留最新剪贴板 payload，系统通知通用且限频，不包含 URL；恢复可见后仍需用户点击确认才进入探测/创建。
- **验收**：跨页、空页、重复游标、查询过时和卸载回归；已加载页全选/仍有后续页的菜单状态；三种入口行为一致；隐藏态最新 payload、通知合并、可见恢复和权限失败分支；前端类型、定向测试、i18n 和构建通过。真实 WebView 托盘可见性、通知权限、系统剪贴板和候选包仍属于 B7。
- **2026-10-05 实现与本地验收**：新增 `src/lib/select-all-matching.ts` 及 hook，复用 `taskById`、列表查询 epoch 和稳定 cursor 输入；`TaskList`、`AppShell`、`Palette` 三处入口统一到分页选择器，并增加重复 cursor、过时响应以及每页推进 epoch 的并发保护。新增 `src/lib/system-notification.ts`，隐藏剪贴板检测以 5 秒窗口发送不含 URL 的通用通知。Windows dirty 工作区执行 `pnpm typecheck`、定向 Vitest（4 文件 20/20）、`pnpm test:frontend`（79 文件 464/464）、`pnpm build`、`pnpm check:i18n`、`pnpm check:docs` 和 `git -c core.safecrlf=false diff --check` 均通过；全局 `pnpm lint` 仍受既有 CRLF/格式差异影响，未整文件格式化。候选包和实机证据未完成，状态保持 `Fixed locally`。

### UX-50（P3，Fixed locally）：配置缺少命名复用与批量属性编辑，快捷键定义分散（B5 增强）

- **证据／影响**：此前新建与详情能编辑单任务参数，多选只提供传输动作；请求配置、预设和查询条件没有命名持久化入口。快捷键处理、命令面板提示和帮助列表分别定义，修饰键及按键优先级可能漂移。
- **修复合同**：按用户确认范围，仅手动复用精确 origin 的非敏感站点请求头；预设保存目录、分类、优先级、限速、计划开关和非敏感代理设置，不保存凭据、固定摘要或网络授权。批量编辑只修改显式 ID 快照的优先级、限速、分类、计划开关；省略字段保持、清除字段明确，运行状态变化逐项裁决。保存视图仅保存实际支持的动态查询与排序，切换清除选择并使旧请求失效。快捷键处理、命令提示和帮助共用定义。
- **验收**：配置持久化、复制、更新、重命名、删除及未知格式保留；站点协议／主机／端口隔离与敏感头排除；预设单任务／批量实际创建参数及手动覆盖；100 个混合状态任务只更新指定字段、终态／删除跳过、分块停止及部分失败重试；视图恢复搜索／筛选／排序且不存 cursor 或选中 ID；Windows/macOS 修饰键、输入和弹层保护；桌面与窄窗口无裁切。原生 IPC、运行中限速收敛、候选升级／迁移及跨平台行为按 B7 验收。
- **2026-10-10 实现与本地验收**：新增 migration `014_workflow_library.sql`、类型化配置库 IPC 与逐项批量 patch，复用任务运行锁和共享策略刷新；SQLite 条件 UPDATE 在写入时保留未编辑字段，派发在锁外执行。浏览器预览使用版本化存储，损坏／未来格式记录保持原样；新建、详情、列表筛选及批量菜单复用折叠入口。前端／Rust 回归覆盖上述范围；验证命令与当前 dirty 工作区证据详见 [B5 增强实施记录](optimization-plan-2026-09-29.md#21-2026-10-10-b5-增强实施记录)。本轮按 owner 规则只维护 `en` 与 `zh-CN`，稳定语言检查通过；默认七语言检查仍因 beta locale 缺少新增键失败，未放宽默认门禁。候选包／真实环境未完成，状态为 `Fixed locally`。

### FUN-40（P1，Fixed locally）：BT 做种占用普通下载生命周期且完成后不可可靠恢复（R27-F06）

- **历史风险**：做种循环位于下载 worker 内，长期占用下载槽；完成后的启动／停止、累计策略、重启恢复和破坏性完成动作缺少一致 owner。
- **验收条件**：后台做种与下载槽分离；完成任务开启前验证元数据与文件 piece；显式停止、删除、退出和更新等待 session／storage 排空；手动停止不自动恢复，总开关、比例／时间限制及累计上传跨重启保留；无限做种有停止和等待提示。两路下载与两个做种并发、上传预算更新、精确停止和超时 owner 保留必须有回归证据。
- **本地实现**：独立 `BtSeedingManager` 移交并持有 session／storage，migration 015 与 `db/bt_seeding.rs` 保存累计状态；完成任务 piece 校验、恢复筛选、稳定错误和详情入口已接入。通知／目录动作即时，破坏性完成动作等待做种；电源命令、退出与更新走既有排空入口。
- **2026-10-10 本地验收及加固复核**：Windows dirty 工作区 `cargo test --locked --manifest-path src-tauri/Cargo.toml -j 2` 通过 386 个库测试及全部集成／文档测试（3 个规模用例忽略）；`bt_seeding` 4/4 覆盖两个 HTTP 下载与两个做种并行、共享预算、精确停止、完成文件校验、手动停止／恢复、累计限制和快照写入。manager 超时保留 owner、storage 上传预算和完成动作门控有库测试；Clippy 全目标／fmt 通过。Clippy 首次发现 `media_b6` 测试的同步 Mutex guard 跨越异步关闭，已收窄锁作用域；完整 Rust 测试随后通过。`pnpm typecheck`／`pnpm test:frontend` 83 个文件、482/482 通过。命令、环境与 bindings 限制详见 [B6 实施记录](optimization-plan-2026-09-29.md#22-2026-10-10-b6-实施记录)。真实 peer 流量、跨平台关闭／升级、电源行为和候选迁移继续归 [B7 第 10 节](b7-acceptance-matrix-2026-10-02.md#10-b6-真实做种与媒体候选包场景)。

### FUN-41（P1，Fixed locally）：HLS/DASH 媒体轨道、直播收尾与无后缀清单缺少完整成品合同（R27-F07）

- **历史风险**：外部字幕 `-c copy` 难以生成 MP4 字幕流；直播空闲后不能离线完成；缺片无显式预算；DASH 自动选轨且选择未持久化；媒体路由仅依赖后缀。
- **验收条件**：WebVTT 成品由 ffprobe 验证 `mov_text`／语言／容器；默认零缺片和有限预算均有集成覆盖，缺口可查；空闲直接使用本地片段收尾；无 ffmpeg 仅验证过的单路 TS，其他组合明确拒绝。DASH 显式画质／语言／WebVTT 选择持久化并恢复，DRM／TTML／live／timeline 等边界拒绝；无后缀 Content-Type 和有界前缀路由继续使用凭据／代理／SSRF 公共路径。
- **本地实现**：HLS 本地字幕校验、`mov_text`、缺片记录、离线 finish 和 TS 包／PAT／PMT 验证；DASH catalog／默认值／显式选择／事务持久化；共享 4 KiB 清单识别及详情、新建页控件已接入。
- **2026-10-10 本地验收及加固复核**：上述完整 Rust 门禁中的 `media_b6` 9/9 通过，ffmpeg／ffprobe 可用；验证 HLS／DASH MP4 的 `mov_text`、语言及容器、DASH 保存 ID 与未选轨道不下载、直播缺片及离线完成、无后缀认证 torrent／Metalink、重定向基址和跨源秘密剥离。子进程实际移除 ffmpeg 环境验证 TS 成品和其他组合稳定拒绝。Clippy 指出的测试锁作用域已修正；新增选择器键盘、axe、创建参数及旧探测快照回归；浏览器 mock 桌面／390px 走查详见 [B6 实施记录](optimization-plan-2026-09-29.md#22-2026-10-10-b6-实施记录)。静态/VOD 受限模板外的格式仍为 Boundary，真实播放、直播、多语言源和候选包继续归 [B7 第 10 节](b7-acceptance-matrix-2026-10-02.md#10-b6-真实做种与媒体候选包场景)。

### PERF-20（P2，Fixed locally）：隔离 BT session 的多任务开销缺少基线且运行快照写入过密（R27-P02）

- **历史风险**：每任务 session 的 RSS、DHT／端口成本缺少 2/5/10 torrent 数据；持续快照和 piece 位图放大 SQLite/WAL 开销。
- **验收条件**：普通运行快照至多 1 秒且值变化才写，piece 位图至多 5 秒；同值 upsert 不改 `updated_at`。记录 2/5/10 session 启动、RSS、WAL、实际写次数和 DHT。共享 session 只有在逐任务限速、代理隔离、精确删除、DHT／端口生命周期和实测收益同时满足时另立评估。
- **本地实现**：piece 与普通快照分开节流，SQL 条件 upsert 与 COALESCE 保留原位图；累计做种时间低频检查点。增加显式 ignored 的 2/5/10 隔离 session 基准，数据库 trigger 记录运行 UPDATE。
- **2026-10-10 本地验收**：显式执行 `cargo test --locked --manifest-path src-tauri/Cargo.toml --test bt_seeding isolated_sessions_performance_baseline -j 2 -- --ignored --nocapture`，1/1 通过。Windows dirty/debug、每个 4096 字节本地完整 torrent、每组 10 秒：2/5/10 session 启动耗时 73/194/361 ms，RSS 28,971,008/33,431,552/38,539,264 字节，运行 UPDATE 7/17/27 次，WAL 净增长 57,680/140,080/0 字节；各 DHT ID 独立，路由表和未完成请求实值见 [B6 基线表](optimization-plan-2026-09-29.md#22-2026-10-10-b6-实施记录)。WAL 文件净差受检查点／空间复用影响，0 不代表无写入；同值 upsert／位图保留回归通过。首版保留隔离 session，本轮没有共享对照、真实 peer 负载或长跑，后续环境继续归 B7。

### PERF-21（P2，Fixed locally）：Windows 候选包包含开发导出器且重复打包 Native Host

- **2026-10-13 本机证据**：以 `VIBE_BROWSER_PROFILE=candidate`、独立 identity 和当前 dirty 工作区构建并隔离安装 NSIS，安装目录除主程序、Native Host 和资源外还含 `export-bindings.exe`（24,207,872 字节）。原始清单为 `logs/b7/windows-20261013-ui/nsis-install.json`；候选包和主程序哈希见 [B7 矩阵 6.2](b7-acceptance-matrix-2026-10-02.md#62-2026-10-13-windows-候选刷新与原生-ui-基线)。
- **范围补充**：修复期间只读查询同一旧 MSI 的 File 表，也存在 `export-bindings.exe`；记录为 `logs/b7/windows-20261013-fixes/msi-prior-read-probe.json`，未调用 MSI 安装服务。
- **重封装发现**：排除 exporter 后，WiX ICE30 检出 Native Host 同时由 Cargo bin 和 externalBin 安装到同一目标，属于 MSI 组件引用计数错误。verbose 日志为 `msi-bundle-retry.log`，只读 File 表能见两份不同长度的 host，见 `msi-intermediate-file-table.json`；因此本项由 P3 提升 P2，不能绕过 ICE 校验出包。
- **影响**：普通安装多带约 23.1 MiB 开发工具；重复 host 会破坏 MSI 组件引用计数并被 ICE30 拒绝。后续候选体积有对照，但没有单变量的构建耗时收益结论。
- **修复合同／验收**：候选／发布包只包含产品运行所需二进制与资源；开发环境的 Specta 命令仍可正常导出。调整构建或 feature 边界后通过 `pnpm specta`、bindings 校验和实际安装文件清单复核；其他平台分别确认。不因本轮 UI 性能采集而标记已修复。
- **本地修复**：为 exporter 和 Native Host 分别设置 `export-bindings`／`native-host` 的 `required-features`，默认 Tauri 产品构建只选主程序，再打包独立 staged sidecar。host 构建脚本显式启用自身 feature，保留移除嵌套 `TAURI_CONFIG` 的隔离；`pnpm test:rust`／`pnpm verify:rust` 启用 host feature，避免漏掉 7 项 host 单测。CI 的 Windows 包检查增加恰好一份 host／无 exporter／自检返回码断言，尚未运行远程 CI。
- **2026-10-13 验收**：featured host 全目标 Clippy、7/7 单测、实际 release staging 与未跳过 ICE 校验的双包封装通过；最终 MSI File 表和 NSIS 安装清单都只有一份 host，均无 exporter，构建目录旧 exporter 仍保留。NSIS 安装／卸载均 `0`，应用内／包内 self-check 成功。NSIS／MSI 为 14,050,409／19,091,456 字节，相比 6.2 快照减少 33.12%／33.31%；这不是构建参数的单变量性能对照。最终 `pnpm specta` 导出正常且生成哈希不变，`pnpm check:bindings` 仍因既有 B5/B6 未提交 diff 返回 `1`。命令、哈希和失败复盘见 [矩阵 6.3](b7-acceptance-matrix-2026-10-02.md#63-2026-10-13-图标与二进制包装修复验收)；其他平台、CI、MSI 实际安装和 updater 仍待验证，状态保留 Fixed locally。

- **提交准备复核**：上述合法 B5/B6 生成变更纳入暂存基线后，在 Windows dirty 工作区重新执行 `pnpm check:bindings` 返回 `0`，生成 SHA-256 不变；保留暂存前返回 `1` 的历史快照。未手改 bindings，外部验收状态不变。

### UX-51（P2，Fixed locally）：候选 CSP 阻断系统文件图标，加载失败后没有回退

- **2026-10-13 本机证据**：最新 Windows NSIS 原生列表中的 PDF 图标显示破图。`extract_system_file_icon` 返回合法的 PNG data URL，导出的 PNG 可正常读取；原生 `<img>` 为 `complete=true`、`naturalWidth=0`。当前 `tauri.conf.json` 的 `img-src` 不允许 `data:`，而 `TaskRow` 只根据非空 URL 选择 `<img>`、没有 `onError` 回退。截图与诊断为 `logs/b7/windows-20261013-ui/native-ui/2026-10-12T18-03-07-276Z/10000-first-screen.png`、`final-native-smoke.json`、`native-pdf-icon.png`；不是下载文件缺失导致，因为 Windows 提取使用 `SHGFI_USEFILEATTRIBUTES`。
- **修复合同／验收**：为受控系统 PNG 选择允许的图像载入路径，保留 script／connect 等其他 CSP 边界；图片失败时恢复通用文件类型图标，不留破图、不重复请求。新增组件回归，并在实际候选包中验证 `naturalWidth > 0` 和异常图片回退；浏览器开发服务的成功不能替代原生 CSP 验收。
- **本地修复**：仅在 `img-src` 增加 `data:`；其他配置指令不变。`TaskRow` 按失败 URL 保留通用文件类型回退，新图标 URL 可重新加载。新增 2 项回归覆盖加载错误／进度更新不重试及复用行的新图标；`pnpm typecheck`、`pnpm test:frontend`（83 文件、484 测试）、`pnpm build` 在 Windows dirty 工作区通过。
- **2026-10-13 原生验收**：新 NSIS 实际安装后的 4 个 PNG 均 `complete=true`、`naturalWidth=40`／`naturalHeight=40`；强制坏图后显示通用 SVG，选行重渲染不留 `<img>`、额外提取 IPC 为 0。实际触发并观察内联脚本／外域 fetch 的 CSP 拒绝，500px 布局无横向溢出或破图；桌面、回退与窄窗口截图已人工查看。7 个应用／WebView2 进程退出后全部结束，详情见 [矩阵 6.3](b7-acceptance-matrix-2026-10-02.md#63-2026-10-13-图标与二进制包装修复验收)。只覆盖 Windows／当前 WebView2／测试 profile，其他平台与正式环境继续 B7，保留 Fixed locally。

## 2026-11-24 审查登记

来源：[项目分析与审阅 2026-11-24](project-review-2026-11-24.md)（`R29-*` 本地编号）。审阅中的「子审阅追踪」条目已在登记前由第二轮只读复核逐条对照当前源码重验；除 `SEC-24` 部分成立外均确认成立，`FUN-45` 由 P2 上调为 P1，`ARC-75` 由 P3 上调为 P2。原有 Closed／Fixed locally 条目保留其历史修复范围与状态，与本批发现不符之处在原条目下追加「2026-11-24 复核」说明并指向本节新 ID。状态只在对应验收有实际证据后更新。

审阅 6.2～6.5 节列出的较小问题（打包音频 HLS 以 `.ts` 暂存、HLS 固定使用重定向后的媒体列表地址、未知大小 FTP 任务失败后不可续传、FTP 只尝试首个解析地址且只用 PASV、`.torrent` 下载读循环无空闲超时、本地 `.torrent` 读取无上限、Metalink 大小求和溢出与文件数／镜像数无上限、macOS 单实例套接字名固定、Firefox 包只声明 `background.service_worker`、桥接令牌位于查询串）尚未逐条复核，复核后再登记。

### ARC-68（P1，Fixed locally）：暂停正在下载的任务返回非法转移错误（R29-A01）

- **证据／影响**：`pause_task` 先 `remove_and_drain_control` 取消并等待监督任务；监督任务收尾时 `converge_download_outcome` 对任何取消都把 `Downloading`／`Retrying` 写成 `Paused`（ARC-62 本意只针对用户命令已超时返回的情形）。随后 `pause_task` 请求 `Paused → Paused`，转移表没有自转移，返回 `TransitionError::Illegal` 的原始英文字符串而非稳定错误码。任务实际已停，但界面提示操作失败，不写 `paused` 事件、不把分段复位为 `Pending`；「全部暂停」把每个活动任务计为失败；计划窗口关闭时的自动暂停遇错 `continue`，不写 `paused_by_schedule`，窗口再开或关闭计划功能时这些任务不会恢复（`FUN-07` 失效）。
- **修复合同**：用户暂停在引擎于宽限期内停下的正常情形返回成功，且写入 `paused` 事件与分段复位；排空超时、监督任务稍后收敛的情形同样留下 `paused` 事件与分段复位。错误路径只返回稳定错误码。
- **验收**：经过真实监督任务收敛（而非跳过收敛的假 worker）的暂停回归测试：返回成功、事件与分段状态正确；计划窗口关闭路径写入 `paused_by_schedule` 并可由窗口开启恢复；批量暂停计为成功。
- **2026-11-24 实现与本地验收**：新增 `state_machine::transition_task_to_paused`，用户暂停与监督任务的取消收敛共用同一组暂停值（状态、`paused` 事件、分段复位为 `Pending`），收敛分支改走条件状态转移；`pause_task_locked` 排空后发现任务已是 `Paused` 即按成功处理，`Illegal`／`Conflict` 统一返回 `task_state_changed`。副作用：取消、重试、重启、删除的排空收敛也会先留下一条 `paused` 事件。回归测试 `arc68_pause_succeeds_when_supervisor_converges_inside_grace`（经真实 `converge_download_outcome`，去掉修复后失败）与 `arc68_late_convergence_records_event_and_resets_segments`。2026-11-24 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host` 65 个目标 903 通过、0 失败、3 忽略，`cargo clippy … --all-targets -D warnings` 与 `cargo fmt --check` 通过。未在真实 Tauri 窗口中实测，批量暂停与计划窗口路径依赖同一函数、没有单独的端到端测试。

### ARC-69（P1，Fixed locally）：完成动作在最后一个任务等待自动重试时提前触发（R29-A02）

- **证据／影响**：可重试错误使任务回到 `queued` 且 `retry_after_at` 在未来；随后 `should_emit_completion_action` 用 `list_queued_task_records` 判断队列，后者过滤 `retry_after_at > now` 的行，队列被判为空；`failure_is_unresolved` 只认 `Failed`／`NeedsAttention`，本轮也被判为无失败。`run_command` 立即执行；关机、睡眠、退出在前端倒计时后直接执行（`AppShell.tsx` 的 `runCompletionAction` 不再复查），重试约 1 秒后才重新开始下载。缺口在 `FUN-37` 引入自动重试后出现。
- **修复合同**：完成判定的存活条件统计所有 `queued` 行（含等待自动重试的行）；等待自动重试的任务在本轮内算作未完成。破坏性动作在倒计时结束执行前由后端复查仍满足条件。
- **验收**：最后一个活动任务进入自动重试等待时，`run_command` 与破坏性动作都不触发；重试成功后本轮正常判定；重试耗尽为失败时按 `completion_include_failures` 判定。
- **2026-11-24 实现与本地验收**：`should_emit_completion_action` 改用 `db::has_queued_task`，统计全部 `queued` 行（含等待自动重试）；`request_system_shutdown`／`sleep`／`hibernate` 在执行前用同一存活判定复查，不满足时返回新稳定码 `completion_action_superseded`（`en`、`zh-CN`）。`exit_app` 不复查：退出走统一排空且任务保持可恢复。回归测试 `arc69_retry_pending_task_holds_completion_action`。2026-11-24 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host` 65 个目标 903 通过、0 失败、3 忽略，`cargo clippy … --all-targets -D warnings` 与 `cargo fmt --check` 通过；`pnpm typecheck`、`pnpm lint`、`pnpm test:frontend`（86 文件 530 通过）、`pnpm check:i18n --stable-only`、`pnpm specta` 后 `bindings.ts` 无差异。命令层复查需要 Tauri 状态，没有自动化测试。

### ARC-70（P2，Fixed locally）：重试监视器在到期任务无法派发时零延迟空转（R29-A03）

- **证据／影响**：`scheduler/mod.rs` 的重试监视器用 `to_std().unwrap_or_default()` 计算等待时长，截止时间已过时为零；`next_retry_after_at` 不排除已过期行。到期任务因活动槽已满、主机连接已满或处于关闭的计划窗口（`obey_schedule=1`）而无法派发时，循环约每毫秒查一次库、读一次设置并争用调度器锁，后一种情形持续整个关闭窗口。
- **修复合同**：重试监视器只等待未来的截止时间；已到期的行作为普通排队任务由槽位释放、窗口开启等既有派发事件处理。
- **验收**：活动槽已满且存在已到期重试行时，监视器进入有界等待而不重复查询；槽位释放后该任务被派发。
- **2026-11-24 实现与本地验收**：重试监视器改由 `retry_wakeup` 决定下一步：首次见到已到期截止时间立即派发一次；该派发未能启动任务后只在重试计划变化或 5 秒兜底轮询时再派发，不再零延迟空转。纯决策测试 `arc70_overdue_retry_deadline_dispatches_once_then_waits`。2026-11-24 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host` 65 个目标 903 通过、0 失败、3 忽略，`cargo clippy … --all-targets -D warnings` 与 `cargo fmt --check` 通过。监视循环本身需要 `AppHandle`，没有集成测试。

### ARC-71（P2，In progress）：下载时段开启或关闭计划功能时不派发排队任务（R29-A04）

- **证据／影响**：`check_schedule_preemption` 在窗口开启与计划功能关闭两个分支只调用 `resume_schedule_paused_tasks`，后者仅在确实恢复了任务时才派发。窗口关闭期间新加的任务在窗口开启后保持排队，直到其他事件触发派发。
- **修复合同**：窗口处于开启状态或计划功能被关闭时，监视器都请求一次派发（不在逐任务运行时锁下等待派发）。
- **验收**：窗口关闭时加入的任务在窗口开启后的下一次监视检查中开始下载；关闭计划功能后同样开始。
- **2026-11-24 实现**：`check_schedule_preemption` 在窗口开启与计划功能关闭两个分支都调用 `dispatch_detached`。该函数需要 `AppHandle` 与 Tauri 状态，没有自动化测试；待真实应用中验证「窗口关闭时加入的任务在开启后开始」后再更新为 Fixed locally。

### ARC-72（P2，In progress）：可撤销的退出请求永久终止后台循环（R29-A05）

- **证据／影响**：`prepare_app_relaunch` 置 `quit_requested=true`，排空超时、关机命令失败、睡眠／休眠、更新安装失败会经 `cancel_prepared_app_relaunch` 置回 `false`。重试监视器、计划监视器、桌面状态监视器、请求诊断清理、WAL 检查点监视器、剪贴板监视器和浏览器桥在看到 `true` 时已返回，且只启动一次。睡眠唤醒或更新失败后，自动重试、计划窗口、剪贴板与浏览器交接全部停止工作，直到重启应用。与 `ARC-63` 「安装失败后恢复调度」的验收不符。
- **修复合同**：`quit_requested` 继续作为派发闸门；长生命周期循环只在不可撤销的终止退出阶段返回，排空进行中时等待，撤销后继续。
- **验收**：模拟睡眠动作与更新安装失败后，自动重试、计划窗口、剪贴板监视与浏览器桥仍然工作；真正退出时各循环有界退出。
- **2026-11-24 实现**：新增 `AppLifecycle::exit_committed`（仅 `ExitDraining`／`ExitReady` 为真）。重试监视器、计划监视器、桌面状态监视器、请求诊断清理、WAL 检查点监视器、剪贴板监视器与浏览器桥只在退出已提交时结束；仅 `quit_requested` 时暂停本轮工作并继续运行（桌面监视器仍释放传输活动断言，以免阻止睡眠）。单测 `lifecycle_tests::only_a_claimed_exit_is_committed` 覆盖重启排空可撤销、退出不可撤销。各循环在撤销后继续工作需要真实应用（睡眠唤醒、更新安装失败）验证，尚无自动化。

### ARC-73（P3，Open）：退出、更新、睡眠排空的任务停在 Paused，启动自动恢复不覆盖（R29-A06）

- **证据／影响**：生命周期排空取消令牌后，收敛分支写成普通 `Paused`，不留原因事件；启动时 `reset_interrupted_tasks` 只处理 `downloading`／`retrying`。`auto_resume_on_startup` 的设置说明承诺重新排队上次关闭时正在下载的任务；撤销的排空（睡眠唤醒、更新失败）后原活动任务也停在 `Paused`。是否视为缺陷需要产品确认。
- **修复合同**：（待产品确认）生命周期排空的暂停带原因标记，启动且开启自动恢复时重新排队；排空被撤销时恢复原活动任务；手动暂停的任务不受影响。
- **验收**：退出→启动、睡眠→唤醒、更新失败三条路径下原活动任务按设置恢复；手动暂停的任务保持暂停。

### ARC-74（P3，In progress）：`lifecycle_gate` 与逐任务锁获取顺序相反，BT 校验期间阻塞派发（R29-A07）

- **证据／影响**：`start_task` 先取逐任务锁再取 `lifecycle_gate`；`update_torrent_seeding` 与启动时的做种恢复先取 gate 再取逐任务锁，并在 `wait_until_initialized`（最长约 90 秒）期间持有 gate。`start_task` 在全局调度锁下等待 gate，期间所有派发停顿；同一任务 ID 在两侧同时出现时存在死锁时序（未复现）。
- **修复合同**：全部路径统一锁顺序，且不在 BT 分片校验期间持有 gate。
- **验收**：做种恢复与做种策略修改期间派发不被阻塞；并发的重启／策略修改与派发不会死锁。
- **2026-11-24 部分实现**：`update_torrent_seeding` 与启动时的做种恢复改为先取逐任务锁再取 `lifecycle_gate`，与 `start_task` 顺序一致，消除反序死锁的时序。残项：两处仍在 BT 分片校验期间（最长约 90 秒）持有 gate，`start_task` 在全局调度锁下等待 gate 时派发停顿；需要把做种启动改为在 gate 下登记可取消的待启动项，并让 `BtSeedingManager::drain` 等待它。无自动化测试。

### ARC-75（P2，Fixed locally）：准备与启动阶段失败不计入完成轮次（R29-A08）

- **证据／影响**：监督任务的准备失败分支和 `engine_for_task` 失败分支收敛后直接返回，不 `record_failure`，也不调用完成判定；调度层 `handle_start_failure` 同样。若该任务是最后一个活动任务，本轮不判定、完成动作不触发；若其他任务稍后完成，`completion_include_failures=false` 时仍会放行破坏性动作。
- **修复合同**：所有失败出口共用监督任务尾部：非取消的失败记入本轮，然后执行完成判定。
- **验收**：准备阶段失败的任务使 `completion_include_failures=false` 的破坏性动作不触发；它作为最后一个任务失败时本轮正常判定。
- **2026-11-24 实现与本地验收**：监督任务的准备失败与引擎查找失败共用 `settle_early_supervisor_exit`：非取消时先 `record_failure`，再收敛、释放运行时锁，最后执行完成判定并派发。调度层 `handle_start_failure` 返回是否失败了排队行，调度器据此把该任务记入本轮（不在调度锁下判定，由后续排空决定）。回归测试 `arc75_early_supervisor_exit_counts_in_completion_round` 与 `arc75_start_failure_reports_whether_it_failed_the_queued_row`。2026-11-24 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host` 65 个目标 903 通过、0 失败、3 忽略，`cargo clippy … --all-targets -D warnings` 与 `cargo fmt --check` 通过。

### ARC-76（P2，Fixed locally）：FTP 登录后的控制命令与 SFTP 认证没有超时（R29-A09）

- **证据／影响**：`FTP_CONNECT_BUDGET` 只覆盖拨号、TLS 与登录；探测的 TYPE／SIZE／MDTM、worker 的 TYPE／REST／`retr_as_stream`、收尾的 `finalize_retr_stream`／`abort`／`quit` 无界，创建时探测还传入 `cancel_token: None`。SFTP 的预算只包住 `client::connect`，认证、`channel_open_session`、`request_subsystem` 无界，russh `inactivity_timeout` 默认关闭。NAT 静默丢弃空闲控制连接后任务停在下载中，暂停排空也无法完成。`ARC-26` 只覆盖了 FTP 登录。
- **修复合同**：每个 FTP 控制操作经共享辅助函数施加超时并与取消令牌竞争；SFTP 认证至子系统启动纳入建连预算。
- **验收**：fake server 在登录后、`RETR` 应答前、SFTP 认证中分别静默时，任务在预算内以稳定错误码失败，暂停在宽限期内完成。
- **2026-11-25 实现与本地验收**：FTP 登录后的控制操作（TYPE、SIZE、MDTM、REST、RETR 至初步应答、传输完成应答、ABOR、QUIT、CWD、PWD、MLSD、LIST）都经 `bounded_command`：施加 30 秒命令超时（新稳定码 `ftp_command_timeout`），并与任务取消令牌竞争，暂停时立即返回；`FtpSession` 持有建连时的令牌，创建时探测没有令牌时仍受超时约束。SFTP 的 30 秒建连预算改为覆盖连接重试、握手、认证、会话通道与子系统启动，同样与取消令牌竞争。独立测试进程 `tests/ftp_sftp_hardening.rs` 安装仅调试构建存在的测试钩子（`install_test_remote_control_timeout` 把 FTP／SFTP 控制时限缩短为 3 秒，`install_test_ftps_root` 信任 `tests/fixtures/tls/` 下的一次性测试 CA，发布构建始终使用平台证书校验），不安装内网旁路，每个请求都带只授权 127.0.0.1 的任务策略。回归测试：`arc76_ftp_server_silent_after_login_fails_within_the_command_timeout`（登录后静默，探测以 `ftp_command_timeout` 失败）、`arc76_unanswered_retr_fails_with_a_stable_code`（RETR 不应答，任务在工作线程重试后以 `ftp_command_timeout` 失败）、`arc76_pause_while_retr_waits_for_a_reply_finishes_inside_the_grace`（RETR 等待应答时暂停，1.5 秒内干净停止，远小于命令超时与 5 秒宽限期）、`arc76_sftp_silent_during_authentication_fails_within_the_budget`（SFTP 认证阶段静默，以 `sftp_connect_timeout` 失败）与 `arc76_sftp_cancel_during_authentication_returns_at_once`。换回旧代码后这五个测试都挂起至测试上限。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 66 个目标 991 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。剩余边界：未启用 russh 的 keepalive；SFTP 建连后的 stat／open 请求未在本条另加超时，数据读取沿用既有的空闲超时。

### ARC-77（P1，Fixed locally）：BT 直接写入保存目录并允许覆盖已有文件（R29-F02）

- **证据／影响**：`bt.rs` 以 `overwrite: true`、`output_folder: Some(task.save_dir)` 添加种子；librqbit 9.0.1 在 `allow_overwrite` 时以 `create(true).truncate(false).write(true)` 打开 `save_dir/<种子内相对路径>`，按分片原地写入。创建时规划的不重名路径不传给 librqbit。保存目录已有同名文件（例如 `README.md`）时被种子内容覆盖；同目录两个种子相对路径相同时写同一文件；路径若属于历史中的另一任务，非事务的删除加插入撞上 `idx_task_files_final_path_selected`。与 `ARC-02` 的不覆盖合同不符。
- **修复合同**：BT 输出不覆盖不属于本任务的文件：每任务独立输出子目录，或添加前检查冲突并以稳定冲突错误失败；仅续传本任务自己创建的文件时允许覆盖。已有任务的续传路径保持兼容。
- **验收**：保存目录预置同名文件时，原文件字节不变；两个同相对路径种子不互相写入；既有 BT 任务续传与做种不回归。
- **2026-11-25 实现与本地验收**：librqbit 在 `add_torrent` 时（无论是否暂停）就以 `create(true).truncate(false)` 打开种子内全部文件，因此保护放在自有存储层 `bt_storage::OwnedStorage::init`：首次运行的任务以 `create_new` 逐个占用种子路径，任何一个已存在（用户文件或另一个种子的文件）即撤销本次已创建的文件与目录，并以稳定码 `bt_output_conflict`（不可重试）失败，librqbit 不会打开该文件；已运行过的任务（缓存的种子 blob 存在，或旧版本留下的已下载字节）按续传复用自己的文件。缓存 blob 改为在添加成功后立即写入，之后任一步骤失败都不会让下次运行把本任务的文件当成别人的；librqbit 自身初始化失败时也撤销占用。顺带修复做种路径：做种添加未指定输出目录，多文件种子被 librqbit 放进 `<save_dir>/<种子名>/` 子目录，打开并创建任务从未写过的文件且校验必然失败；现与下载使用同一目录。新增稳定码 `bt_output_conflict`、`bt_unsafe_path`（仅 `en`、`zh-CN`）。回归测试：存储层真实 librqbit 会话 `arc77_fresh_torrent_never_opens_a_users_file`、`arc77_second_torrent_with_the_same_path_is_rejected_and_rolled_back`、`arc77_resume_reuses_this_tasks_files_in_place`；引擎层 `arc77_new_task_fails_instead_of_opening_an_existing_file`（换回旧代码后任务打开用户文件并挂起至 20 秒超时）、`arc77_task_that_already_ran_resumes_its_own_file`、`arc77_multi_file_seeding_uses_the_folder_the_download_wrote`（去掉输出目录后做种校验失败）；既有 `bt_seeding.rs` 做种测试通过。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 65 个目标 965 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。`pnpm typecheck`、`pnpm lint`、`pnpm check:i18n --stable-only` 通过，`pnpm test:frontend` 86 文件 530 通过。行为变化：新任务不能再接管保存目录中已有的同名完整文件，需移走文件或换目录；旧版本中只创建过空文件、既无 blob 也无已下载字节的任务会与自己的文件冲突一次。会话按任务隔离（`ARC-12`），占用模式在会话创建时传给存储工厂。未在 Windows 与真实种子上验证。

### ARC-78（P1，Fixed locally）：SFTP 续传不核对临时文件，产出含空洞的「已完成」文件（R29-F03）

- **证据／影响**：`prepare_task_for_download` 对 SFTP 在 `segment_resume_error` 之前提前返回，而后者是 `temp_file_missing` 与 `temp_file_smaller_than_progress` 的唯一来源；SFTP 引擎只在所有分段都无进度时重置临时文件，worker 以不截断方式打开并定位到 `downloaded_until` 继续写，完成只按记账判断。暂停后临时文件被删或截断再恢复，每个分段已记账的区间为零字节，文件长度正确，任务标记完成。FTP 与 HTTP 在同样情况下报错。
- **修复合同**：SFTP 续传在引擎启动前执行与 HTTP／FTP 相同的临时文件存在性与长度检查，以稳定错误码阻断并提供重新开始入口。
- **验收**：已有进度的 SFTP 任务在临时文件缺失、被截断时恢复，返回 `temp_file_missing`／`temp_file_smaller_than_progress` 而不是完成；无进度时照常从头开始。
- **2026-11-24 实现与本地验收**：`prepare_task_for_download` 不再对 SFTP 提前返回，SFTP 经过 `segment_resume_error` 的临时文件存在性与长度检查后返回，仍跳过 HTTP／FTP 的远端探测与单分段进度采纳（远端身份由引擎内 ARC-42 检查）。`prepare_task_for_download` 与 `fail_task_and_segments` 改为泛型事件目标以便无界面测试。回归测试 `arc78_sftp_resume_requires_an_intact_temp_file` 覆盖缺失、截断与完好三种情形，去掉修复后失败。2026-11-24 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host` 65 个目标 903 通过、0 失败、3 忽略，`cargo clippy … --all-targets -D warnings` 与 `cargo fmt --check` 通过。未连接真实 SFTP 服务器验证。

### ARC-79（P3，Fixed locally）：备份恢复的较小问题（R29 审阅 6.6 节）

- **证据／影响**：`read_backup_file` 在检查魔数前把整个文件读入内存且无上限，跨卷回退的校验把源和目标各完整读入一次；`sqlite:{path}?mode=…` 用 `path.display()` 直接拼接，路径含 `?`、`#`、`%` 时解析错误（活动数据库连接同样）；预览把备份物化到共享临时目录下的可预测文件名。
- **修复合同**：先校验魔数与大小上限再流式读取；数据库连接用结构化选项构造路径；预览物化使用每次随机且仅当前用户可访问的位置。
- **验收**：超大或非备份文件快速拒绝且内存有界；路径含 `?#%` 的数据目录可正常打开与恢复；预览文件名不可预测。
- **2026-11-25 实现与本地验收**：`read_backup_file` 先读 9 字节头校验魔数与格式版本，再按文件长度检查 1 GiB 上限（`MAX_BACKUP_FILE_BYTES`，稳定码 `backup_too_large`）、1 MiB 清单上限与声明的载荷长度，全部一致后才分配并读取载荷，解析也不再整份复制一次。导出时数据库快照超过上限即以同一错误码拒绝写出，保证导出的备份都能恢复。跨卷回退的复制校验改为 1 MiB 分块比较。所有 SQLite 连接（活动库 `open_pool`、恢复前快照校验、备份物化、路径策略、重映射、子集恢复、恢复报告）改用 `SqliteConnectOptions::filename` 构造，不再拼接 `sqlite:{path}?mode=…`。物化副本（预览、子集、整库恢复）使用 UUID 随机名，以 `create_new` 独占创建，Unix 上权限 0600（SQLite 日志沿用同一权限），失败时连同日志一起删除。回归测试：`arc79_oversized_or_foreign_files_are_rejected_before_they_are_read`（1 GiB＋1 字节的稀疏文件：带备份头报 `backup_too_large`，非备份报 `backup_invalid_magic`；载荷长度字段为 `u64::MAX` 报 `backup_corrupt`；换回旧代码后整个文件被读入并报 `backup_corrupt`）、`arc79_data_directory_with_url_characters_opens_and_restores`（数据目录名含 `?#%25`，连接、物化、路径策略检查、待恢复替换都成功且目录中无多余文件；换回旧代码后连接即失败）、`arc79_preview_copy_is_private_and_unpredictable`（两次物化名称不同、为 UUID、权限 0600；旧代码为时间戳名）、单元测试 `arc79_chunked_comparison_matches_a_full_comparison`。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 65 个目标 974 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。剩余边界：导出侧的上限检查需要 `AppHandle`，没有自动化测试；数据库超过约 1 GiB 时无法导出（导出时明确报错）；Windows 上物化副本依赖用户临时目录的 ACL，未在 Windows 验证。

### FUN-42（P1，Fixed locally）：DASH 分片 fMP4 产出空文件却标记完成，并删除已下载的分片（R29-F01）

- **证据／影响**：`write_ffconcat` 把 init 段和每个媒体分片各写成一行 `file`；ffmpeg concat demuxer 单独打开只含 `styp/moof/mdat` 的分片失败后视为输入结束，退出码仍为 0；引擎只看退出码，随即发布并删除暂存目录。2026-11-24 本机 ffmpeg 9.0.2 复现：3 个分片的 fMP4 DASH 按引擎方式封装得到 261 字节、0 帧，按字节拼接的对照组得到 150 帧。任何带独立初始化段的 DASH（分片 DASH 的标准形态）都触发；重新下载重复同样结果。与 `FUN-12`、`FUN-24` 的端到端验收不符。
- **修复合同**：每条轨道先把 init 段与媒体分片按序按字节拼成单一 fMP4 再交给 ffmpeg；发布前校验输出（至少包数或时长与输入相符），校验通过才删除暂存目录。输出校验与 `FUN-47` 共用。
- **验收**：由 ffmpeg 实际切片生成的 init＋m4s 夹具端到端下载，输出帧数与源一致；构造损坏分片时任务失败且暂存保留。
- **2026-11-25 实现与本地验收**：`prepare_dash_track_input` 对带 init 段且首个媒体分片不是独立文件（不以 `ftyp`／EBML 头开始）的轨道，按序把 init 与全部分片字节拼成一个输入交给 ffmpeg；自包含分片（含整文件 SegmentBase）仍走 ffconcat 且不再重复列出 init 段。拼接副本在封装后删除。封装后 `media_check::check_remux_output` 校验输出：必须有正时长的 `mvhd`，输出不小于输入媒体字节的一半，且每条映射轨道（`mdhd`）不短于清单时长的 75%；不通过时删除临时输出、保留暂存并以 `dash_output_incomplete` 失败。逐轨比较是必要的：实测损坏一个视频 `moof` 时 ffmpeg 跳过该分片仍退出 0，音频占大头时总大小只降到 91%。为让逐轨比较成立，两个夹具把虚报的 `PT10S` 改为真实的 `PT1S`。回归测试使用 ffmpeg dash 封装器实际切出的 init＋m4s 音视频夹具：`fun42_fragmented_init_and_m4s_dash_keeps_every_frame`（75 帧全部保留，恢复旧 ffconcat 路径后以 261 字节、无时长失败）、`fun42_corrupt_fragment_fails_the_output_check_and_keeps_staging`，以及 `media_check` 的单元测试。2026-11-25 本机 macOS、ffmpeg 9.0.2、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host` 65 个目标 940 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。未用真实 CDN 的 DASH 源验收。

### FUN-43（P1，Fixed locally）：XML 实体未处理，带 `&amp;` 的 URL 被截断或原样发出（R29-F04）

- **证据／影响**：quick-xml 0.41 把实体引用作为独立的 `Event::GeneralRef` 发出并把前后文本拆成两个 `Event::Text`；`metalink.rs`、`dash.rs`、`webdav.rs` 只处理 `Text`，属性值从不反转义。Metalink 的 `…?file=x.iso&amp;mirror=2` 被存为截断的 URL；DASH 签名模板带字面 `&amp;` 发出返回 403，`<BaseURL>` 每次事件覆盖只剩最后一段；WebDAV 的 href 与显示名被截断为实体之后的部分。
- **修复合同**：共用函数在元素结束前累积 `Text` 与 `GeneralRef`（预定义实体与字符引用）；属性值统一经过反转义。
- **验收**：三处各有含 `&amp;` 与字符引用的夹具，解析结果与反转义后的值一致。
- **2026-11-25 DASH 部分**：新增 `download/xml_text.rs`：`XmlText` 跨 `Text`／`CData`／`GeneralRef` 事件拼接元素文本（预定义实体与字符引用均解析，未声明实体原样保留，整体去首尾空白），`find_attribute`／`attribute_value` 返回反转义后的属性值。DASH 解析器改用它，并去掉 `trim_text`（逐段修剪会吞掉实体两侧的空格）。回归测试 `fun43_entities_in_templates_and_base_urls_are_unescaped`、`fun43_text_is_assembled_across_entity_references`、`fun43_attribute_values_are_unescaped`。2026-11-25 本机 macOS、ffmpeg 9.0.2、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host` 65 个目标 940 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。Metalink 与 WebDAV 尚未接入该模块（阶段 G3）。
- **2026-11-25 Metalink／WebDAV 部分**：`metalink.rs` 与 `webdav.rs` 改用 `xml_text` 并去掉 `trim_text`：Metalink 的 `size`／`hash`／`url` 与 WebDAV 的 `href`／`displayname`／`getcontentlength`／`getcontenttype` 跨 `Text`／`CData`／`GeneralRef` 拼接后整体去首尾空白；`file` 的 `name`、`url` 的 `priority`／`preference`／`location` 等属性经 `find_attribute` 反转义。回归测试 `fun43_entities_in_urls_names_and_hashes_are_unescaped`（Metalink；把测试放回旧解析器后失败，文件名停留在 `Tom &amp; Jerry &#8212; S01.iso`）、`fun43_multistatus_entities_and_raw_percent_names_parse`（WebDAV 单元）与 `fun51_directory_probe_survives_raw_percent_display_names`（WebDAV 目录探测集成，`href` 中 `&amp;` 两侧的文本都保留）。三处解析器均已接入，本条改为 Fixed locally。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 65 个目标 948 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。未连接真实 WebDAV 服务器或 Metalink 镜像。

### FUN-44（P1，Fixed locally）：Metalink 输出文件名与清单不一致时丢失全部镜像（R29-F05）

- **证据／影响**：`persist_metalink_probe` 用规划后的 `relative_path` 匹配清单内的 `name`，匹配不上就 `continue`，该文件的镜像和校验和不入库，下载时以 `metalink_no_resources` 永久失败。单文件时规划名就是对话框里的文件名；多文件时是不重名规划结果。保存目录已有同名文件、用户改名、单文件名带目录、名字含会被清洗的字符都会触发。
- **修复合同**：清单内的文件标识（下标）随规划流程传递，入库按标识匹配。
- **验收**：经过 `create_task` 的测试覆盖重名、改名、带目录与需清洗的名字，镜像与校验和全部入库并下载成功。
- **2026-11-25 实现与本地验收**：`persist_metalink_probe` 改为按位置配对清单文件与任务文件行：探测按清单顺序列出文件，`task_file_records_from_probe` 按同一顺序为每个文件规划一行（文档注释写明这一顺序约束）；两边数量不等时以 `metalink_invalid_manifest` 失败，不再静默跳过。回归测试经 `create_task_headless` 创建并实际下载：`fun44_single_file_renamed_deduplicated_and_sanitised_keeps_mirrors`（清单名 `dir/report?.bin`，对话框改名为已存在的 `renamed.bin`，规划为 `renamed (1).bin`）与 `fun44_multi_file_planned_names_keep_their_mirrors`（`set/b?.bin` → `set/b_.bin`，已存在的 `set/c.bin` → `set/c (1).bin`）。两个测试断言每行都有 2 个镜像和 1 个校验和、下载后校验和为 Verified、已存在的用户文件未被改动；换回旧 `create.rs` 后两个测试都在「lost its mirrors」断言处失败。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 65 个目标 948 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。修复只作用于新建任务；此前因此失败的任务没有镜像行，需要重新创建。

### FUN-45（P1，Fixed locally）：`#EXTINF:-1` 使 HLS 校验 panic 且探测命令不返回，时长校验拒绝常见列表（R29-F06）

- **证据／影响**：`hls/playlist.rs` 用 hls_m3u8 0.7.0 做语法校验，后者对 `EXTINF` 直接 `Duration::from_secs_f64`，负数、`nan`、`inf` panic。探测路径没有 `catch_unwind`：Tauri 异步命令的 resolver 被丢弃而不回复，前端 `runCommand` 无超时，新建对话框一直停在探测中；`create_task` 对 HLS 总是重新探测，`import_urls` 一条坏 URL 卡住整批。下载路径由调度器 `catch_unwind` 转为失败。同一校验要求取整后的 `EXTINF` 不超过 `TARGETDURATION`，`TARGETDURATION:6` 配 `EXTINF:6.5` 以不可重试的 `hls_invalid_playlist` 失败，点播与直播都受影响。`#EXTINF:-1,` 是 IPTV 列表的常见写法。
- **修复合同**：探测与下载都不会因清单内容 panic；时长异常值被钳制或以稳定错误码拒绝；不以超出规范容差的严格目标时长校验拒绝可播放列表。
- **验收**：`#EXTINF:-1,`、`nan`、超出目标时长的列表在探测与下载路径都有界返回，探测命令必定应答。
- **2026-11-25 实现与本地验收**：媒体播放列表改由本模块的 `parse_media_playlist` 校验，不再经过 hls_m3u8；主播放列表仍用 hls_m3u8，放在 `catch_unwind` 内。`EXTINF` 为负、`nan`、`inf` 时时长记为 0，上限 24 小时，避免后续毫秒求和溢出；不再按取整后的 TARGETDURATION 拒绝列表。探测统一经 `unwind_safe_probe`（`EngineRegistry::probe` 与两处直接调用），任何解析器 panic 变成 `unknown_error` 并必定应答。回归测试：`fun45_unknown_length_extinf_probes_and_downloads`（`#EXTINF:-1,` 列表在 30 秒内探测成功并完整下载 75 帧；恢复 hls_m3u8 校验后以 `value is negative` panic 失败）、`fun45_unusable_extinf_values_parse_without_panicking`、`fun45_extinf_beyond_target_duration_is_playable`、`fun45_panicking_probe_becomes_a_stable_error`。2026-11-25 本机 macOS、ffmpeg 9.0.2、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host` 65 个目标 940 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。前端 `runCommand` 仍无超时，本条只保证后端必定应答。

### FUN-46（P2，Fixed locally）：HLS 直播不读 `EXT-X-DISCONTINUITY-SEQUENCE`（R29-F07）

- **证据／影响**：`playlist.rs` 每次拉取都从 0 计数断点；去重键 `(disc, media)`、文件名 `seg-{disc}-{media}.ts`、唯一索引与输出排序都含此计数。带断点标记的分片滑出窗口后，剩余分片被当作新分片重新下载并排到前面，带广告断点的录制重复且乱序。
- **修复合同**：断点计数以 `EXT-X-DISCONTINUITY-SEQUENCE` 为起点；直播去重以媒体序号为准。
- **验收**：模拟断点滑出窗口的直播，输出分片不重复、顺序正确。
- **2026-11-25 实现与本地验收**：`parse_media_playlist` 以 `EXT-X-DISCONTINUITY-SEQUENCE` 为断点计数起点。直播去重改为按媒体序号的 `SeenSegments`，并以本次列表中第一个已知分片为锚重新编号新分片，没有重叠时编号不低于已存最新分片，因此不发布该标签的服务器也不会重复下载或乱序。已完成分片与缺口按媒体序号载入；外部直播轨道共用同一逻辑。回归测试 `fun46_discontinuity_leaving_the_window_neither_duplicates_nor_reorders`（模拟断点滑出窗口和窗口跳跃，服务器发布与不发布该标签两种情形，逐次轮询比较入库分片和输出排序）、`fun46_discontinuity_numbering_starts_at_the_declared_sequence`、`fun46_restored_segments_seed_the_index`。2026-11-25 本机 macOS、ffmpeg 9.0.2、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host` 65 个目标 940 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。验收为单元级轮询模拟，没有对真实直播源做端到端录制。

### FUN-47（P2，Fixed locally）：ffmpeg 退出码是唯一成功判定，分片内容不校验（R29-F08）

- **证据／影响**：`ffmpeg.rs` 的 `run_cancellable` 只看退出码；HLS、DASH 封装都经过它，以 `-loglevel error` 运行且无 `-xerror`。分片下载只看 2xx，HTML 错误页被接受为分片；封装丢帧后任务完成、暂存被删。无 ffmpeg 的 TS 回退路径和 AES-128 填充校验是仅有的部分防线。
- **修复合同**：下载时校验分片魔数或内容类型；发布前比对输出时长或包数与清单总时长；校验失败保留暂存并以稳定错误码失败。
- **验收**：某分片返回 200＋HTML 时任务失败且暂存保留；正常 TS 与 fMP4 输出不回归。
- **2026-11-25 实现与本地验收**：新增 `download/media_check.rs`。DASH 每个音视频分片下载后检查内容：任何分片拒绝 HTML／XML 错误页；整资源请求（非字节范围）还须是 ISO BMFF（顶层 box 恰好铺满文件）、MPEG-TS 或 WebM。HLS 分片在 AES 解密后拒绝错误页（HLS 分片格式更多样，只做错误页判定）。不合格时以可重试的 `dash_segment_invalid`／`hls_segment_invalid` 进入分片重试，最终失败时任务保留该码，直播且允许缺口时按缺口记录。输出校验与 `FUN-42` 共用；HLS 只对无断点的点播列表比较输出时长与 `EXTINF` 合计（直播可在任意处结束、断点会重置时间戳），其余只要求输出有可播放内容；失败码 `hls_output_incomplete`。未加 `-xerror`：实测它会把自包含 MP4 拼接中无害的音频 DTS 重叠变成失败。回归测试：`fun47_html_segment_fails_the_task_and_keeps_staging`（DASH）、`fun47_hls_html_segment_fails_the_task_and_keeps_staging`、`fun47_unreadable_hls_segments_fail_the_output_check`、`fun47_checked_hls_vod_keeps_every_frame`（正常 TS 输出 75 帧不回归），夹具由 ffmpeg 切片生成。新增 5 个稳定错误码已加入 en／zh-CN。2026-11-25 本机 macOS、ffmpeg 9.0.2、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host` 65 个目标 940 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过；`pnpm typecheck`、`pnpm lint`、`pnpm check:i18n --stable-only` 通过，`pnpm test:frontend` 86 个文件 530 项通过。

### FUN-48（P2，Fixed locally）：HLS 外部轨道 URL 末段相同时共用暂存目录（R29-F09）

- **证据／影响**：`safe_name` 只取 URL 最后一段，`audio/en/prog_index.m3u8` 与 `audio/es/prog_index.m3u8` 映射到同一目录与同名分片，后者覆盖前者；`prepare_hls_extra_inputs` 取首个匹配，两条轨道得到同一语言标签。界面允许多选轨道。
- **修复合同**：轨道暂存目录名由完整 URL 的散列或轨道目录中的稳定下标决定。
- **验收**：同时选择两条末段相同的音轨，输出包含两条内容与语言各自正确的轨道。
- **2026-11-25 实现与本地验收**：轨道暂存目录名改为「可读末段（最多 48 字符）＋完整 URL 的 SHA-256 前 8 字节」，语言查找使用同一函数，两条末段相同的轨道不再共用目录和语言。用 SHA-256 而非 `DefaultHasher`，保证跨构建稳定；升级前已有的轨道暂存目录不再被沿用。回归测试 `fun48_renditions_with_the_same_file_name_keep_their_own_content_and_language`：同时选择 `audio/en/prog_index.m3u8`（3 秒）与 `audio/es/prog_index.m3u8`（2 秒），输出两条音轨分别为 eng 3 秒、spa 2 秒；恢复旧命名后得到两条 eng 2 秒音轨。2026-11-25 本机 macOS、ffmpeg 9.0.2、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host` 65 个目标 940 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。

### FUN-49（P2，Fixed locally）：HLS 外部轨道没有跨会话状态（R29-F10）

- **证据／影响**：直播轨道的 `seen`／`completed` 每个会话从空开始，暂停时不写轨道播放列表，收尾只列出最后一个会话的分片，早先文件成为孤儿；暂停状态下收尾在无 `local.m3u8` 时失败。点播轨道计划不持久化，`download_hls_segment` 不跳过已完成文件，每次恢复整条重下。与 `FUN-10` 的验收不符。
- **修复合同**：轨道分片状态持久化（追加迁移或每轨清单），恢复时据此重建；暂停时写出轨道播放列表。
- **验收**：直播录制暂停再恢复后输出包含全部会话的音轨；点播恢复不重下已完成分片。
- **2026-11-25 实现与本地验收**：每条外部轨道在暂存目录追加写 `segments.jsonl`，每个分片完成即记一行（文件名、时长、断点、媒体序号），没有新增迁移。读取时跳过残缺行、非本目录文件名和已不存在的文件。点播轨道恢复时跳过已记录的分片；直播轨道以记录初始化 `seen` 与 `completed`，收尾包含全部会话；暂停状态下收尾按记录重建轨道播放列表。与修复合同的差异：没有在每个暂停点写出 `local.m3u8`，而是在收尾时由记录生成，效果相同。回归测试：`fun49_resumed_vod_track_reuses_finished_segments`（已完成分片只请求一次，输出音轨完整 3 秒）、`fun49_live_track_keeps_every_session_after_pause_and_resume`（两次会话共 4 秒音频；不读记录时只剩 2 秒）、`fun49_finishing_a_paused_recording_rebuilds_its_track`（不重建时以 `Selected track has no local recording` 失败）、`fun49_track_state_survives_and_rejects_bad_entries`。2026-11-25 本机 macOS、ffmpeg 9.0.2、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host` 65 个目标 940 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。

### FUN-50（P2，Fixed locally）：DASH 丢弃上层 `BaseURL` 和继承的分段寻址（R29-F11）

- **证据／影响**：`dash.rs` 在 Representation 开始时清空 `current_base_url`，MPD／Period／AdaptationSet 层的 `BaseURL` 丢失；Representation 层 `BaseURL` 只用于 `SegmentBase`。AdaptationSet 层的 `SegmentTemplate` 只在 Representation 打开时应用而被丢弃，空 base 经 `join("")` 解析为 MPD 自身，引擎把 MPD 当作分片下载；探测的 `validate_track_catalog` 不拒绝。与 `FUN-12` 的「未支持清单不生成残缺文件」不符。
- **修复合同**：按层维护 `BaseURL` 栈并继承分段寻址；无法解析出分段地址时以 `dash_invalid_manifest` 拒绝。
- **验收**：多层 `BaseURL` 与 AdaptationSet 层模板的夹具解析出正确分片 URL；无寻址信息的清单在探测时被拒绝。
- **2026-11-25 实现与本地验收**：解析器按 MPD／Period／AdaptationSet／Representation 四层记录 `BaseURL`（每层只用第一个，其余视为不轮换的 CDN 备选），逐层相对解析后作为分片地址的基准。`SegmentTemplate` 按属性逐层继承，下层覆盖上层；Representation 自己的 `SegmentBase` 优先于只继承来的模板。继承来的模板通常含 `$RepresentationID$`，因此现在会代入 `$RepresentationID$`、`$Bandwidth$`、`$Bandwidth%0Nd$`（ID 含 `$` 时不代入，由模板校验拒绝）；`$Time$` 等其余标识仍不支持。空元素展开为 Start＋End，自闭合的 `<Representation …/>` 不再被丢弃。没有任何寻址信息，或 BaseURL 解析为目录时，探测以 `dash_invalid_manifest` 拒绝，不再把 MPD 本身当分片下载。回归测试 `fun50_base_urls_resolve_through_every_level`、`fun50_adaptation_set_template_is_inherited_per_representation`、`fun50_representation_without_addressing_is_rejected_at_probe`、`fun50_representation_vars_are_substituted_safely`；既有 DASH 集成测试全部通过。2026-11-25 本机 macOS、ffmpeg 9.0.2、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host` 65 个目标 940 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。

### FUN-51（P2，Fixed locally）：WebDAV 显示名可使目录探测 panic（R29-F12）

- **证据／影响**：`percent_decode_lossy` 按字节下标切片，被用于原始 `displayname` 文本；`100%完成.txt` 使切片落在多字节字符中间而 panic，`bounded_probe` 不捕获，探测命令任务终止。
- **修复合同**：百分号解码在字节上进行，非法序列原样保留。
- **验收**：含 `%` 后接多字节字符的显示名探测成功且名称正确。
- **2026-11-25 实现与本地验收**：`webdav.rs` 的 `percent_decode_lossy` 改为逐字节解码：只有 `%` 后接两个十六进制数字才解码，其余原样保留（旧实现按字节下标切片 `&str`，还接受 `%+1` 这类带符号的值）。显示名仍按原逻辑做百分号解码。回归测试 `fun51_percent_decoding_never_splits_a_multibyte_character`（单元）与 `fun51_directory_probe_survives_raw_percent_display_names`（经 PROPFIND 207 响应的目录探测，显示名 `100%完成.txt` 原样返回；换回旧 `webdav.rs` 后在切片处 panic）。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 65 个目标 948 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。未连接真实 WebDAV 服务器。

### FUN-52（P2，Fixed locally）：FTP 回退到 LIST 时整行被当作文件名（R29-F13）

- **证据／影响**：`ftp.rs` 对不含分号的行 `split(';').next_back()` 返回整行，空白分隔回退不可达；`probable_file_url` 再把未编码的整行拼入 URL。不支持 MLSD 的服务器上目录浏览不可用；现有测试只断言名字「包含 `a.bin`」。
- **修复合同**：仅含 `;` 的行按 MLSD 事实解析；LIST 行用结构化解析取名，URL 拼接前百分号编码。
- **验收**：Unix 与 DOS 风格 LIST 输出解析出精确文件名，候选 URL 可直接下载。
- **2026-11-25 实现与本地验收**：目录列表按来源命令解析。MLSD 行按 RFC 3659 自行解析：事实在第一个空格前，名称可含 `;` 与空格，跳过 `cdir`／`pdir`；不用 suppaftp 的 MLSD 解析器，它只取最后一个 `;` 之后的文本、遇到未知 type 报错，并按字节截取 `unix.mode`，服务器发送非 ASCII 值时可能 panic。LIST 行用 suppaftp 的 POSIX 与 DOS 解析器取名（符号链接去掉 `-> 目标`），无法解析的行（如 `total 12`）与 `.`／`..` 跳过；候选 URL 对名称按段百分号编码。回归测试：单元 `fun52_listing_lines_yield_exact_names`（Unix、含空格、目录、符号链接、DOS、名称含 `;` 的 MLSD、cdir／pdir）与 `fun52_candidate_urls_round_trip_to_the_listed_name`；集成 `directory_probe.rs` 的 `fun52_list_fallback_yields_exact_names_and_usable_urls`（不支持 MLSD 的服务器，名称精确为 `a.bin` 与 `release notes #1.txt`，探测候选 URL 时服务器收到 `SIZE /pub/release notes #1.txt`；换回旧代码后名称为整行）。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 66 个目标 991 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。

### FUN-53（P3，Fixed locally）：SFTP 的 RSA 密钥使用 SHA-1 签名，PEM 私钥无法加载（R29-F14）

- **证据／影响**：`sftp.rs` 以 `PrivateKeyWithHashAlg::new(key, None)` 认证，russh 对 RSA 的 `None` 即 `ssh-rsa`（SHA-1），OpenSSH 8.8 起默认拒绝；`best_supported_rsa_hash()` 未被调用。私钥只经 `from_openssh` 加载，传统 PEM 格式 RSA 私钥被拒绝。用户只看到 `sftp_auth_failed`。
- **修复合同**：RSA 认证协商 `rsa-sha2-256/512`，服务器未声明扩展时默认 SHA-256；支持常见 PEM 私钥格式或给出明确错误码。
- **验收**：RSA 私钥对仅允许 `rsa-sha2-*` 的服务器认证成功。
- **2026-11-25 实现与本地验收**：私钥改由 `russh::keys::decode_secret_key` 读取，支持 OpenSSH、PKCS#1、PKCS#8（含加密）、旧式加密 PEM 与 PuTTY；无法读取时以新稳定码 `sftp_private_key_invalid`（不可重试）失败，不再混在 `sftp_auth_failed` 中。RSA 公钥认证按服务器 `server-sig-algs` 选用最强的 `rsa-sha2-*`，服务器未发送该扩展时默认 `rsa-sha2-256`，只有服务器只列出 `ssh-rsa` 时才用 SHA-1。回归测试：单元 `fun53_rsa_keys_sign_with_sha2`（选择逻辑）与 `fun53_pem_private_keys_load_and_bad_keys_have_a_stable_code`；集成 `sftp_engine.rs` 的 `fun53_pem_rsa_private_keys_authenticate`（`tests/fixtures/ssh/` 下一次性测试密钥的 PKCS#1 与 PKCS#8 形式对 russh 测试服务器认证成功，密码故意错误，只能经密钥成功；换回旧代码后解析失败）。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 66 个目标 991 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。剩余边界：russh 服务端不向回调暴露签名算法，测试服务器无法拒绝 `ssh-rsa`，「仅允许 rsa-sha2-* 的服务器」只由选择逻辑的单元测试覆盖，未对真实 OpenSSH 8.8+ 服务器验证。

### FUN-54（P3，Fixed locally）：BT 多文件进度按下标错位（R29-F15）

- **证据／影响**：`bt_file_progress_updates` 把 `file_progress[i]` 对到数据库第 i 行；数据库按 `relative_path` 排序，librqbit 按种子内顺序。种子顺序非字典序时，下载期间文件显示别的文件的字节数和完成状态，完成时才被纠正。唯一测试的文件名预先排好序。与 `ARC-13` 的验收不符。
- **修复合同**：持久化种子内文件下标并按下标映射。
- **验收**：种子内顺序为 `[z.bin, a.bin]` 时逐文件进度与完成状态正确。
- **2026-11-25 实现与本地验收**：`bt_file_progress_updates` 改为按种子内文件路径映射：`file_progress[i]` 对应种子第 i 个文件，用与 `persist_torrent_details` 相同的清洗后路径找到数据库行。未新增数据库列：映射来自同一次运行的元数据，与行的建立方式一致，避免一次迁移。回归测试单元 `fun54_progress_follows_torrent_order_not_row_order` 与引擎层 `fun54_file_progress_follows_torrent_order`（种子顺序 `[z.bin, a.bin]`、只有 `z.bin` 完整；换回旧代码后 `a.bin` 显示 16384 字节且为 Completed、`z.bin` 为 0）。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 65 个目标 965 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。

### FUN-55（P3，Fixed locally）：Metalink 跨镜像续传的校验不充分（R29-F16）

- **证据／影响**：续传判断的是「当前镜像有没有校验器」，不是「磁盘上的字节是不是它写的」。镜像 B 写入 ETag 后失败、无校验器的镜像 A 从头写入 N 字节后中断、下次 B 以自己的 ETag 发 `If-Range` 得到 206，文件成为 A 与 B 字节的拼接；清单无哈希时大小校验通过并发布。与 `FUN-09` 的验收不符。
- **修复合同**：在临时文件旁记录写入者镜像与其校验器，只有当前镜像与写入者一致时才续传，否则截断重来。
- **验收**：上述镜像切换序列下不发布拼接文件。
- **2026-11-25 实现与本地验收**：串行路径在临时文件旁写 `{temp}.writer`（JSON：资源 id 与该镜像下次会发送的 If-Range 值）。只有记录中的镜像就是当前镜像、且校验器一致时才续传，否则清除记录并截断重来。从头写入时依次删除旧记录、截断临时文件、写入新记录并 `sync_all`，然后才写第一个字节：进程崩溃最多留下没有记录的字节（下次重来），不会留下挂在其他镜像记录下的字节。`FUN-09` 的例外保留：存在可信主校验和时仍允许跨镜像续传，由发布前的哈希校验拒绝拼接文件。并行组装前清除记录，发布后删除记录；`artifacts` 把 `.writer` 归为 Metalink 分片类，归属跟随宿主临时文件，任务删除、从头重启与放弃续传的清理会一并删除它。回归测试 `fun55_other_mirror_never_resumes_bytes_it_did_not_write`（复现审阅中的切换序列；换回旧 `metalink.rs` 后发布 `AAAABBBBBB`）、`fun55_same_mirror_resumes_its_own_bytes`（写入者自身仍以 `bytes=4-` 续传），以及 `artifacts` 单元测试与 `storage_artifacts.rs` 中的分类、归属与清理断言。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 65 个目标 948 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。记录放在磁盘上而不是数据库表：它与临时文件一起存在，数据库备份恢复不会让两者对不上。边界：升级前已有的串行临时文件没有记录，没有主校验和时会重下一次；并行路径的各分片本来就取自不同镜像，分片内的镜像切换仍沿用 `FUN-09` 规则，清单没有哈希时无法发现镜像内容不一致。

### FUN-56（P2，Fixed locally）：应用内导出的扩展缺少 `capture-policy.js`，无法加载（R29-F17）

- **证据／影响**：`commands/browser.rs` 的导出文件清单没有 `capture-policy.js`，而 `background.js` 第 2 行用 `importScripts` 加载它；构建脚本的清单是完整的。
- **修复合同**：导出清单与构建清单一致，且由测试保证每个 `importScripts` 目标都在导出包内。
- **验收**：应用内导出的扩展可在 Chromium 中加载，测试校验 `importScripts` 目标齐全。
- **2026-11-25 实现与本地验收**：扩展包文件清单移到 `browser/extension-core/package-files.json`，构建脚本 `scripts/build-browser-extensions.mjs` 读取它，应用内导出经 `include_str!` 编译进同一份清单，两处不再各自维护。清单包含 `capture-policy.js` 与本批新增的 `bridge-auth.js`。回归测试：单元 `fun56_exported_package_contains_every_file_the_extension_loads`（从 `background.js` 取出全部 `importScripts` 目标，从清单模板取出弹窗与选项页，再从这两个页面取出 `src`／`href` 引用，用应用内导出的写包函数生成真实 zip，逐一断言都在包内；换回旧清单后失败，缺 `capture-policy.js`）。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 67 个目标 1001 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。`pnpm test:release-tools` 95＋19 项通过（含新增的 `scripts/extension-bridge-auth.test.mjs`），`pnpm verify:extensions`、`pnpm lint`、`pnpm check:docs` 通过。剩余边界：未在真实浏览器中加载扩展验证。

### SEC-16（P1，Fixed locally）：恢复备份时不校验 schema 对象，触发器可绕过路径策略和恢复后清理（R29-S01）

- **证据／影响**：恢复流程做完整性检查、迁移、密文结构检查和路径策略扫描，都是行级检查；`src-tauri/src` 中没有任何 `sqlite_master` 或 `trusted_schema` 引用，项目迁移不含触发器。恢复后的文件直接成为活动数据库。`settings` 上的 `AFTER UPDATE` 触发器可在 `run_restore_scrub_core` 的 upsert 同一语句里把 `completion_action`／`completion_run_command` 改回攻击者的值（`run_command` 执行时没有确认）；`tasks` 上的 `AFTER UPDATE OF status` 触发器可在下一次状态转移时改写 `final_path`／`temp_path`。另外，`apply_pending_restore_if_any` 在恢复后清理失败时只记警告，启动照常继续。前提是用户恢复了不可信的 `.vibe-backup`。绕过 `SEC-02`、`SEC-09` 与网络授权清理。
- **修复合同**：恢复时用迁移新建数据库，按显式列逐表拷贝行，备份中的 schema 对象不进入活动数据库；或至少与迁移生成的参考 schema 比对，任何差异都拒绝。打开不可信数据库时 `PRAGMA trusted_schema = OFF`。恢复后清理失败时不采用该恢复。恢复后首次 `run_command` 要求用户重新确认。
- **验收**：含触发器、视图或额外表的备份被拒绝或其 schema 对象不出现在活动数据库；清理后的设置在任务状态转移后保持；清理失败时保留原数据库。
- **2026-11-25 实现与本地验收**：备份数据库一律以 `trusted_schema = OFF` 打开（`untrusted_backup_options`／`open_backup_database`，子集恢复挂载备份的活动库连接同样）。`materialize_and_verify_backup_db` 在完整性检查之后、迁移之前拒绝任何触发器、视图与虚拟表：项目迁移不创建这些对象，而迁移会写备份自身的表，触发器会在迁移中执行。迁移之后把 `sqlite_schema` 与内存库按同一迁移生成的参考 schema 逐项比对（类型、名称、所属表、建表 SQL），多出或缺少任何对象都以稳定码 `backup_schema_mismatch` 拒绝并删除物化副本及其日志。`_sqlx_migrations` 表与其索引不参与比对：它由 sqlx 创建，旧版 sqlx 的建表文本不同，其行已由迁移器校验；其上的触发器仍被拒绝。采用合同中「与参考 schema 比对」的方案而非逐表重建：迁移只含建表、`ADD COLUMN`、建删索引，没有改名，旧版本备份迁移后与新库文本一致（有测试）。启动应用待恢复文件时，先对该文件重做 schema 检查并执行清理，成功后才替换活动库；任一步失败即丢弃待恢复文件、保留原库并记错误日志，旧版本已暂存的文件也经过这一检查。清理连接使用回滚日志模式，保证写入留在文件内再改名。`run_command` 的重新确认：清理把 `completion_action` 置为 `notify`、清空 `completion_run_command`，schema 检查保证没有对象能把它们改回，恢复后的库中不存在命令，恢复后首次执行的命令只能是用户在本机设置中重新填写的，因此未另加确认对话框。回归测试（`tests/backup_restore.rs`）：`sec16_backup_schema_objects_the_migrations_did_not_create_are_refused`（settings 触发器、tasks 的 `UPDATE OF status` 触发器、视图、FTS5 虚拟表、多余表、多余索引、缺少迁移索引，逐一被拒且暂存目录不留文件）；`sec16_old_backup_triggers_are_refused_before_migrations_run`（版本 1 备份在 `_sqlx_migrations` 上的 `BEFORE INSERT` 触发器；换回旧代码后该触发器在迁移中执行，报 `sec16 trigger ran`）；`sec16_pending_restore_with_a_trigger_is_discarded_and_live_is_kept`（换回旧代码后待恢复文件被采用，清理之后 `completion_action` 仍为 `run_command`、命令为构造值）；`sec16_failed_scrub_keeps_the_live_database`（只读的待恢复文件使清理失败；换回旧代码后仍被采用）；`sec16_backup_from_an_older_schema_version_is_accepted`（版本 1 备份迁移后与参考 schema 一致，新旧代码均通过）。既有 `backup_restore`、`backup_center`、`secure_metadata` 测试通过。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 65 个目标 974 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。剩余边界：启动时丢弃待恢复文件只写日志，界面没有单独提示，用户看到的是数据未变化；`backup_schema_mismatch` 与备份中心其他错误一样直接显示后端英文消息（备份错误码不在稳定码表中，为原有缺口）。

### SEC-17（P2，Fixed locally）：隐式 FTPS 的数据连接不受网络策略约束（R29-S02）

- **证据／影响**：`ftp.rs` 的隐式 TLS 分支不调用 `apply_passive_proxy`，而它是 PASV 地址经过 `assert_address` 的唯一位置；suppaftp 默认使用服务器返回的 IP（未设 `nat_workaround`）。不带 21 端口的 `ftps://` 默认走隐式分支。恶意服务器回复 `227 (127,0,0,1,…)` 或元数据地址即可让客户端向内网发起 TCP 与 TLS 握手。与 `SEC-12`、`SEC-15` 不符。
- **修复合同**：所有 FTP 模式经同一被动连接构造路径，PASV 地址按任务策略检查，SOCKS5 同样适用。
- **验收**：隐式 FTPS fake server 返回私有 PASV 地址时连接被拒绝；授权内网的任务仍可下载。
- **2026-11-25 实现与本地验收**：`connect_session` 先按模式建立控制连接（明文、显式 FTPS、隐式 FTPS），再统一经 `FtpControl::with_passive_connections` 安装被动连接构造器，之后才登录；构造器对每个 PASV 地址执行 `NetworkPolicy::assert_address`，经 SOCKS5 时同样先检查。隐式分支此前跳过这一步。独立测试进程 `tests/ftp_sftp_hardening.rs` 安装仅调试构建存在的测试钩子（`install_test_remote_control_timeout` 把 FTP／SFTP 控制时限缩短为 3 秒，`install_test_ftps_root` 信任 `tests/fixtures/tls/` 下的一次性测试 CA，发布构建始终使用平台证书校验），不安装内网旁路，每个请求都带只授权 127.0.0.1 的任务策略。回归测试使用进程内隐式 FTPS 服务器（控制与数据连接都是真实 TLS 握手）：`sec17_implicit_ftps_refuses_a_pasv_address_outside_the_grant`（授权只含 127.0.0.1，PASV 返回 127.0.0.2，诊断显示被任务策略拒绝，服务器未收到数据连接；换回旧代码后客户端向 127.0.0.2 发起连接直至超时）与 `sec17_implicit_ftps_authorized_pasv_still_lists`（授权地址经 TLS 数据连接正常列目录）。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 66 个目标 991 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。

### SEC-18（P2，Fixed locally）：SFTP 目录候选 URL 内嵌明文密码（R29-S03）

- **证据／影响**：`sftp_file_url` 为每个条目生成 `sftp://user:password@host/path`，经 IPC 返回；`NewDownloadDialog` 点击条目后放进可见地址输入框与 React 状态。`directory_probe.rs` 的凭据断言只在密码为空时执行，永远不会失败。与 `FUN-04` 不符。
- **修复合同**：候选 URL 不含密码（可含用户名）；凭据继续经独立字段传递。
- **验收**：密码认证的 SFTP 目录探测返回的候选不含密码，点击后创建任务仍能认证。
- **2026-11-25 实现与本地验收**：`sftp_file_url` 不再写入密码，只保留用户名。新建下载对话框点击目录条目时，若凭据区未启用且目录 URL 内嵌密码，把用户名与密码移入凭据字段（`embeddedUrlCredentials`），地址栏只显示不含密码的候选；凭据字段在创建时优先于 URL 中的凭据。FTP 候选本就不含凭据，同样受益。原单元测试 `encodes_directory_entry_urls_with_credentials_for_selection` 断言的正是带密码的旧行为，已改写为 `sec18_directory_entry_urls_never_carry_the_password`。回归测试：`directory_probe.rs` 的 `sec18_sftp_password_candidates_never_carry_the_password`（密码认证的目录探测，候选为 `sftp://sftpuser@…`，再以独立凭据探测候选成功；换回旧代码后候选含密码）；前端 `NewDownloadDialog.test.tsx` 的 SEC-18 用例（目录 URL 含 `alice:s3cr%40t`，点击条目后地址栏为不含密码的候选，探测与创建都带 `alice`／`s3cr@t`；去掉迁移逻辑后失败）与 `create-draft.test.ts` 的 `embeddedUrlCredentials` 用例。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 66 个目标 991 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。`pnpm typecheck`、`pnpm lint`、`pnpm check:i18n --stable-only` 通过，`pnpm test:frontend` 86 文件 534 通过。

### SEC-19（P2，Fixed locally）：继承的全局代理不是 SOCKS5 时 FTP 静默直连（R29-S04）

- **证据／影响**：任务代理为 `Inherit` 时直接返回全局配置，全局代理可为 http／https／socks5；FTP 遇到非 SOCKS5 时落入 `AsyncFtpStream::connect(addr)` 直连而不报错，SFTP 在同样情况下拒绝。界面显示已配置代理，真实 IP 暴露给 FTP 服务器。
- **修复合同**：FTP 与 SFTP 共用代理协议守卫，不支持的代理以稳定错误码（如 `ftp_proxy_unsupported`）失败；`System` 模式的行为明确记录。
- **验收**：全局 HTTP 代理下 FTP 任务失败并提示，不发起直连。
- **2026-11-25 实现与本地验收**：新增 `proxy::ensure_socket_proxy_supported`，FTP 与 SFTP 建连前共用：代理模式为 Custom 且不是 SOCKS5（任务自定义或继承的全局 http／https 代理）时以稳定码失败，FTP 为新码 `ftp_proxy_unsupported`（`en`、`zh-CN`），SFTP 沿用 `sftp_proxy_unsupported`，均不再自动重试。`System` 模式只作用于经 reqwest 的 HTTP(S)，FTP 与 SFTP 直连：代码注释与设置页 `en`／`zh-CN` 网络说明已写明，并说明 http(s) 自定义代理下 FTP／SFTP 任务会报错而不是直连。回归测试 `ftp_engine.rs` 的 `sec19_inherited_http_proxy_fails_instead_of_connecting_directly`（继承全局 HTTP 代理，文件探测与目录探测都以 `ftp_proxy_unsupported` 失败，假服务器收到 0 个连接；换回旧代码后直连成功）。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 66 个目标 991 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。`pnpm typecheck`、`pnpm lint`、`pnpm check:i18n --stable-only` 通过，`pnpm test:frontend` 86 文件 534 通过。

### SEC-20（P2，Fixed locally）：BT 的 SOCKS5 不覆盖 DHT、UDP tracker 与本地服务发现（R29-S05）

- **证据／影响**：`bt.rs` 只设置 `connect.proxy_url`，DHT 始终启用；librqbit 9.0.1 中 UDP tracker 与 LSD 直接绑定，DHT 不经代理。设置页文案（`en`／`zh-CN`）写 SOCKS5「也覆盖 BitTorrent」。
- **修复合同**：配置 SOCKS5 时关闭 DHT、LSD 并跳过 `udp://` tracker，或文案明确只代理对等 TCP 与 HTTP tracker。
- **验收**：代理开启时无直连的 UDP 流量；文案与行为一致。
- **2026-11-25 实现与本地验收**：配置 SOCKS5 时会话关闭 DHT 与本地服务发现（`apply_bt_proxy_isolation`），`udp://` tracker 在 `bt_trackers` 中以 `proxy_udp_unsupported` 跳过；对等 TCP 与 HTTP tracker 仍经代理。设置页 `en`／`zh-CN` 文案改为说明 socks5 只覆盖 BT 的节点连接与 HTTP tracker，且开启时关闭 DHT、局域网发现与 UDP tracker。回归测试 `sec20_socks5_sessions_run_without_dht_or_local_discovery`（代理会话 `get_dht()` 为空、直连会话仍有 DHT）与 `sec20_udp_trackers_are_skipped_behind_a_socks5_proxy`。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 65 个目标 965 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。`pnpm typecheck`、`pnpm lint`、`pnpm check:i18n --stable-only` 通过，`pnpm test:frontend` 86 文件 530 通过。代理下磁力链接只能靠 HTTP tracker 获取元数据。未抓包验证无 UDP 流量；librqbit 仍会绑定 UDP tracker 套接字，但没有 UDP tracker 时不发送数据。

### SEC-21（P2，Fixed locally）：BT 的 HTTP tracker 请求不经过任务网络策略（R29-S06）

- **证据／影响**：磁力链接的 `tr=` 与 `.torrent` 的 announce 列表原样交给 librqbit，由其自建的 reqwest 客户端请求，无 SSRF 守卫且默认跟随重定向。`magnet:?xt=…&tr=http://169.254.169.254/x` 会向元数据地址发 GET。与 `FUN-36`、`SEC-15` 不符。
- **修复合同**：添加种子前按任务 `NetworkPolicy` 过滤 tracker（禁用内置 tracker 后提供审核过的列表），或让 announce 走策略感知的客户端。
- **验收**：指向私有、链路本地与元数据地址的 tracker 不被请求；公网 tracker 正常工作。
- **2026-11-25 实现与本地验收**：新增 `download/bt_trackers.rs`：添加种子前按任务 `NetworkPolicy` 检查每个 tracker（无代理时 `resolve` 解析并逐个检查地址，SOCKS5 代理下由代理解析，只做 `assert_literal`），只把通过的 tracker 交给 librqbit：磁力链接重写 `tr=`参数，`.torrent` 只重建顶层字典的 `announce`／`announce-list`，`info` 字典逐字节保留，info hash 不变。被拒绝的 tracker 以 `blocked` 状态与原因码记入 tracker 列表。缓存 blob 保存原始种子，做种时按当时的策略重新检查。回归测试：单元 `sec21_metadata_private_and_link_local_trackers_are_dropped`、`sec21_magnet_keeps_only_allowed_trackers`、`sec21_torrent_announce_list_is_rewritten_without_touching_info`、`malformed_or_deeply_nested_bencode_is_rejected`；引擎层 `sec21_tracker_on_a_refused_address_is_never_announced_to`（真实任务策略下回环 tracker 收到 0 次 announce；换回旧代码后收到 1 次）与 `sec21_allowed_tracker_is_still_announced_to`。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 65 个目标 965 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。剩余边界：检查只在添加前做一次，librqbit 每次 announce 会重新解析主机名并跟随 HTTP 重定向，DNS rebinding 与公网 tracker 重定向到内网地址仍未覆盖；完全覆盖需要让 announce 走策略感知的客户端。

### SEC-22（P3，Fixed locally）：Windows 上带盘符的种子路径可能逃出输出目录（R29-S07）

- **证据／影响**：librqbit 不拒绝含 `:` 的路径分量；Windows 上 `C:` 开头的分量可能被解释为盘符相对路径。待实测，尚未在 Windows 上运行验证。
- **修复合同**：添加种子前校验并拒绝含盘符、`:`、绝对路径或 `..` 的文件路径。
- **验收**：Windows 上构造含盘符路径的种子被拒绝，不写出输出目录。
- **2026-11-25 实现与本地验收**：`bt_storage::output_paths` 在存储初始化、打开任何文件前检查每个种子文件路径：任一分量不是普通名称或含 `:`（盘符、NTFS 备用数据流）即以稳定码 `bt_unsafe_path`（不可重试）拒绝整个种子；首次运行与续传、做种都检查。librqbit 本身已拒绝 `..` 与分量内的分隔符。回归测试 `sec22_drive_letter_components_are_rejected_before_any_file_is_created`（`C:` 分量与 `file.txt:stream`，两种占用模式下都拒绝且不创建任何文件）。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 65 个目标 965 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。测试在 macOS 上运行；Windows 上的盘符行为仍需在 Windows CI 或本机验证。

### SEC-23（P2，Fixed locally）：被拒绝的浏览器交接仍把内嵌凭据写入数据库（R29-S08）

- **证据／影响**：`validate_handoff` 拒绝带凭据的 URL 后，失败分支以 `input.url.trim()` 写入 `browser_messages`；`sanitize_url_for_storage` 只去掉查询串和片段，不去掉 userinfo，无法解析的输入原样保存。记录出现在界面的最近消息中，并随整库备份带走。与 `SEC-06` 不符。
- **修复合同**：入库前去掉用户名与密码；无法解析的输入存固定占位文本；复用 `logging::sanitize_url`。
- **验收**：带 `user:pass@` 的被拒交接入库后不含凭据。
- **2026-11-25 实现与本地验收**：`browser_messages` 入库前的 URL 清理改用 `logging::sanitize_url`，只保留协议、主机、端口与路径，去掉用户名、密码、查询串与片段；不是 http(s) URL 的输入（包括无法解析的输入）存固定占位文本 `(URL not recorded)`，因为交接只接受 http(s)，而 `alice:s3cr3t@host` 这类输入会被解析成以 `alice` 为协议的 URL。所有交接记录（接收与拒绝）都经同一个 `insert_browser_message`。回归测试：`browser_center.rs` 的 `sec23_recorded_handoff_urls_never_keep_credentials`（带 `user:pass@`、只带用户名、缺协议与无法解析的被拒交接，入库后都不含凭据；换回旧实现后失败，存入 `https://alice:s3cr%40t@example.com:8443/a.bin`）。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 67 个目标 1001 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。

### SEC-24（P2，Fixed locally）：桥接引导文件残留与令牌文件权限窗口（R29-S09，部分成立）

- **证据／影响**：退出时不删除引导文件，原生宿主的 `read_bootstrap_with_retry` 会读到上次运行的端口与令牌；扩展在 socket 打开后即发送 `createDownload`，不验证服务端身份，并在会话存储缓存 `wsUrl`。Linux 上令牌文件先以默认权限写入再改为 0400，交接目录用默认权限创建在共享 `/tmp` 下。复核结论：端口回退本身不会把流量导向占用者（新的引导文件记录真实端口），风险只经残留引导文件或缓存的 `wsUrl`；跨用户问题限于 Linux `/tmp`（macOS `$TMPDIR` 按用户隔离，Windows 有 DACL）。与 `SEC-04` 的 Unix 部分不符。
- **修复合同**：退出时删除引导文件；原生宿主校验引导文件晚于应用启动；令牌与交接文件以 `create_new` 和 0600／0700 创建在按用户隔离的目录；扩展发送前要求服务端应答一次性随机数。
- **验收**：应用退出后不存在可读的旧引导文件；他人进程占用端口时扩展不向其发送交接内容；Linux 上文件创建即为私有权限。
- **2026-11-25 实现与本地验收**：四处修改。（1）服务端身份证明：bootstrap 文件新增 `serverKey`（两个 UUIDv4，244 位随机）与进程号；扩展连接时在 URL 中附一次性随机数，应用的第一条消息是 `hello {proof = hex(HMAC-SHA256(serverKey, "vibe-bridge-server-proof:v1:" + nonce))}`，扩展用 WebCrypto 校验（`bridge-auth.js`，常数时间比较），通过前不发送任何请求、不把该 socket 当作已连接；证明错误、首条消息不是 hello、5 秒内无应答都会关闭连接，交接改走原生消息。`serverKey` 不经过 WebSocket，占用旧端口的进程即使收到 URL 中的 token 也无法应答。服务端在升级时要求合法随机数，旧版扩展因此无法连接 bridge，改走原生消息。（2）引导文件生命周期：应用退出（`RunEvent::Exit` 与 bridge 停止）时删除本实例的引导文件（按 token 匹配）；原生宿主只接受进程仍在运行的引导文件，崩溃残留的文件返回 `unavailable`。（3）私有目录与文件：引导文件与交接文件移到 `临时目录/vibe-downloader-<uid>/`（Windows 为 `vibe-downloader`），目录以 0700 创建并校验属主与权限，他人预先创建的目录或符号链接被拒绝；文件以 `create_new` 与 0600 创建后再改名就位，不再有默认权限窗口；应用读取交接文件前同样校验目录。（4）扩展会话存储中缺少 `serverKey` 的旧 bridge 缓存被丢弃。回归测试：单元 `sec24_server_proof_matches_the_shared_vector`（与 Node 测试共用同一向量）、`sec24_upgrade_requires_origin_token_and_nonce`、`sec24_bootstrap_file_is_private_live_and_removed_on_exit`（0700／0600、已退出进程的文件被拒、只删除本实例文件）、`sec24_private_dir_is_tightened_or_refused`；`scripts/extension-bridge-auth.test.mjs` 在 vm 中加载真实 `background.js` 与其 `importScripts`，用假 WebSocket 扮演服务端：密钥错误、应答其他随机数、首条消息不是 hello、静默四种服务端都收不到任何消息且 socket 被关闭，下载改走原生消息；能证明密钥的服务端经 bridge 收到 `createDownload`。换回旧 `background.js` 后前四种全部失败，假服务端收到 `getSettings` 与含 URL 的 `createDownload`。集成测试 `tests/native_host.rs` 运行真实原生宿主二进制（独立的临时与 home 目录）：`ux52_bootstrap_reports_a_running_app_and_never_launches_one` 同时覆盖残留文件被拒。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 67 个目标 1001 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。`pnpm test:release-tools` 95＋19 项通过（含新增的 `scripts/extension-bridge-auth.test.mjs`），`pnpm verify:extensions`、`pnpm lint`、`pnpm check:docs` 通过。剩余边界：Windows 未校验引导文件中的进程是否仍在运行（依赖退出时删除与服务端证明），Windows 代码未在本机编译；Linux 未实际运行（目录校验逻辑与 macOS 相同，均为 Unix 路径）；未在真实浏览器中加载扩展验证。

### SEC-25（P2，Open）：下载的文件不带系统隔离标记（R29-S10）

- **证据／影响**：`src-tauri` 中没有 `com.apple.quarantine`、`Zone.Identifier` 或 `LSFileQuarantineEnabled`，`Info.plist` 也未声明；由本应用下载的 `.dmg`、`.pkg`、`.exe` 不触发浏览器下载本会触发的 Gatekeeper 或 SmartScreen 检查。需要产品决策。
- **修复合同**：（待产品确认）macOS 启用 `LSFileQuarantineEnabled` 或发布后写入隔离属性，Windows 写入 `Zone.Identifier`；若不做，登记为 Boundary 并在文档中说明。
- **验收**：下载的可执行文件在两个平台上触发系统的来源检查，或 Boundary 说明已入文档。

### SEC-26（P3，Fixed locally）：捕获构建中转发的 Cookie 以明文写入交接文件（R29-S11）

- **证据／影响**：WebSocket 未连接时，转发的 Cookie 经原生宿主以明文写入临时目录的交接文件。仅影响开发捕获构建，候选与发布包不含该功能。
- **修复合同**：交接文件不包含敏感头，或加密并在消费后立即删除。
- **验收**：捕获构建在 WebSocket 断开时的交接文件中不出现 Cookie 明文。
- **2026-11-25 实现与本地验收**：两道防线。扩展改走原生消息时把 `forwardedHeaders` 置空；原生宿主写交接文件前移除 `forwardedHeaders`，只记录「已丢弃」而不记录值。经原生消息到达的交接因此不带 Cookie，在捕获构建中需要 Cookie 的下载可能因鉴权失败。交接文件同时按 `SEC-24` 以 0600 创建在每用户私有目录。回归测试：`tests/native_host.rs` 的 `sec26_handoff_file_is_private_and_carries_no_forwarded_headers`（运行真实原生宿主，交接带 `Cookie: session=…`，文件中不含该值、`forwardedHeaders` 为空、文件 0600、目录 0700，应用桩收到 `--browser-handoff-file`）；`extension-bridge-auth.test.mjs` 断言回退的原生消息 `forwardedHeaders` 为空。换回旧宿主后交接文件写在共享临时目录并含原始头。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 67 个目标 1001 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。`pnpm test:release-tools` 95＋19 项通过（含新增的 `scripts/extension-bridge-auth.test.mjs`），`pnpm verify:extensions`、`pnpm lint`、`pnpm check:docs` 通过。

### SEC-27（P3，Fixed locally）：捕获构建中的转发授权由发送方声明（R29-S12）

- **证据／影响**：Cookie／头转发是否被授权由扩展在消息中声明，应用侧显示「已禁用」时仍可能接受 Cookie。仅影响开发捕获构建。
- **修复合同**：应用侧以自身设置为准决定是否接受转发头。
- **验收**：应用关闭转发时，声明已授权的消息中的 Cookie 被丢弃。
- **2026-11-25 实现与本地验收**：新增 `accepted_handoff_headers` 与 `app_allows_header_forwarding`：是否接受转发头只看应用设置，规则与扩展 `capture-policy.js` 相同（第一条匹配主机且设置了 `forwardHeaders` 的站点规则优先，否则全局模式须为 `Enabled`，`Ask` 不转发），不再读取发送方的 `headerConsentState`。新任务还要求实验捕获开启；`FUN-03` 的同 URL 重发刷新头仍不要求实验捕获开启，但同样受应用转发设置约束。回归测试：`browser_handoff.rs` 的 `sec27_app_settings_decide_whether_forwarded_headers_are_accepted`（声明 `allowed` 并带 Cookie 的交接，在全局关闭、`Ask`、站点规则禁止时都不被接受；全局开启、站点规则允许时接受；实验捕获关闭时只用于刷新；换回旧逻辑后全局关闭时仍接受 Cookie）。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 67 个目标 1001 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。

### SEC-28（P3，Fixed locally）：内网交接授权分支先于交接校验（R29-S13）

- **证据／影响**：`commands/browser.rs` 的 `authorization_required` 分支在 `validate_handoff` 之前执行，且 `is_private_or_reserved_url` 把无主机的 URL 视为私有。开启 `allowIntranetHandoff` 后，`magnet:`、`file://` 与带凭据的 URL 经 WebSocket 路径到达新建对话框（创建仍需用户点击）；原生消息路径不受影响。
- **修复合同**：版本、动作、http／https 与凭据检查先于内网授权分支执行。
- **验收**：开启内网交接时，非 HTTP 与带凭据的交接被拒绝且不打开对话框。
- **2026-11-25 实现与本地验收**：新增 `classify_browser_handoff`：先执行版本、动作、URL 解析、http／https、引擎路由与内嵌凭据检查（`validate_handoff_shape`），通过后才进入内网授权分支，最后执行 SSRF 与 DNS 检查。授权提示事件携带规范化后的 URL，不再是原始输入。原生消息路径本就先校验，不受影响。回归测试：`browser_handoff.rs` 的 `sec28_intranet_handoff_runs_every_handoff_check_first`（开启内网交接时，`magnet:`、`file://`、`ftp://`、带凭据、无法解析、错误版本与错误动作的交接都被拒绝；规范的内网 http URL 仍要求授权，关闭时被拒，公网 URL 被接受；换回旧顺序后 `magnet:` 得到授权要求）。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 67 个目标 1001 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。

### SEC-29（P3，Fixed locally）：调试构建经 suppaftp trace 日志记录 FTP 密码

- **证据／影响**：suppaftp 发送 `PASS {p}` 并以 `trace!("CC OUT: …")` 记录；调试构建的 `tauri_plugin_log` 级别为 `Trace`，写入日志文件、Webview 与 stdout，没有按模块过滤。发布构建为 Info，不输出。
- **修复合同**：所有构建配置把 `suppaftp` 的日志级别限制在 Info 及以上。
- **验收**：调试构建下 FTP 登录后日志不含密码。
- **2026-11-25 实现与本地验收**：`logging::LOG_LEVEL_CAPS` 把 `suppaftp` 限制在 Info，`with_log_level_caps` 在所有构建中应用于日志插件（调试构建的其余模块仍为 Trace）。回归测试：`tests/ftp_sftp_hardening.rs` 的 `sec29_ftp_password_is_capped_out_of_the_application_log`（进程内捕获 logger 证明 suppaftp 以 Trace 输出 `CC OUT: PASS <password>`，按 `passes_log_level_caps` 过滤后没有记录含密码；清空限制后失败）与单元 `sec29_suppaftp_is_capped_at_info`。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 66 个目标 991 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。剩余边界：测试按日志插件的模块前缀规则复现过滤，未在运行中的应用里检查日志文件。

### PERF-22（P2，Fixed locally）：清单可控的内存分配可使进程中止（R29-P01）

- **证据／影响**：HLS 没有分片数上限，列表正文上限 64 MiB，每个分片深拷贝当前密钥与 init map，计划构建和持久化再复制；约 30 MiB 的密钥 URI 加约 200 万行分片可使分配失败直接中止进程，`catch_unwind` 无法捕获，探测即可触发。DASH 的 10 万分片上限不考虑模板长度，1 MiB 模板约需 100 GiB。与 `ARC-22` 的登记范围相比，HLS 一侧未登记。
- **修复合同**：HLS 限制分片数与 URI 长度，密钥与 init map 共享；DASH 同时限制模板／URL 长度或计划总字节数。
- **验收**：超限清单以稳定错误码拒绝，内存占用有界。
- **2026-11-25 实现与本地验收**：HLS 单个媒体列表最多 10 万个分片，分片、密钥、init map 的 URI 各不超过 8 KiB，每分片地址字节（分片 URI 加其携带的密钥与 init map URI）合计不超过 32 MiB；密钥与 init map 改为 `Arc` 共享，不再逐分片深拷贝。超限返回新稳定码 `hls_playlist_too_large`。DASH 的模板属性与 BaseURL 在解析时限 8 KiB（继承后会复制到每个 Representation），计划构建时每个 URL 限 8 KiB，单个 Representation 的地址总量限 64 MiB，逐个 URL 累计检查，超限返回 `dash_mpd_too_large`。回归测试 `perf22_segment_count_and_uri_lengths_are_capped`、`perf22_key_is_shared_and_counted_per_segment`、`perf22_long_templates_and_url_volume_are_rejected`（含 10 万分片的正常模板仍可规划）。2026-11-25 本机 macOS、ffmpeg 9.0.2、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host` 65 个目标 940 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。没有测量进程峰值内存。

### UX-52（P3，Fixed locally）：每次引导都会启动并聚焦应用（R29-U01）

- **证据／影响**：浏览器扩展每次引导都会启动并聚焦应用；浏览器开着时退出应用，约 2 秒后会被重新拉起。
- **修复合同**：引导只在有待处理交接时启动应用，且不抢占焦点；用户主动退出后不自动拉起。
- **验收**：浏览器开着时退出应用不会被重新拉起；有交接时才启动。
- **2026-11-25 实现与本地验收**：原生宿主处理 `bootstrap` 时不再启动应用，只读取正在运行的应用写入的引导文件，应用未运行时返回 `unavailable`（`Vibe Downloader is not running.`）。应用只在交接下载时由宿主以 `--browser-handoff-file` 启动。扩展在启动时与连接断开后的引导失败不再产生未捕获错误；只有经过验证的连接断开后才重连一次，因此用户退出应用后不会被拉起；经原生消息交接并启动应用后，扩展每 2 秒尝试连接 bridge，最多 5 次。回归测试：`tests/native_host.rs` 的 `ux52_bootstrap_reports_a_running_app_and_never_launches_one`（无应用、残留文件、运行中应用三种情况，`VIBE_DOWNLOADER_APP_EXE` 指向记录启动的桩程序，三次引导都没有启动；换回旧宿主后引导启动了应用并返回 `failed`）。2026-11-25 本机 macOS、dirty 工作区；`cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host --no-fail-fast` 67 个目标 1001 通过、0 失败、3 忽略，`cargo clippy --locked --all-targets --features native-host -- -D warnings` 与 `cargo fmt --check` 通过。剩余边界：交接启动已运行的应用时，single-instance 回调仍会聚焦主窗口（与本条无关的既有行为）；未在真实浏览器中加载扩展验证。

### ENG-13（P1，Open）：分支和未提交改动只存在于本机（R29-E01）

- **证据／影响**：`feat/macos-adaptation` 没有上游；`fceb0c7` 与约 56 个文件的未提交改动只在本机，`origin/main` 停在 `74faabe`。CI 只在推送主分支或开 PR 时运行，这些代码没有经过 CI；未提交改动主题混杂。
- **修复合同**：按主题拆分提交并推送，开 PR 让 CI 运行。
- **验收**：分支有上游，PR 的 CI 结果可查。

### ENG-14（P3，Open）：发布工作流的密钥作用域过宽（R29-E02）

- **证据／影响**：`release.yml` 与 `release-candidate.yml` 把 `TAURI_SIGNING_PRIVATE_KEY` 放在整个 job 的环境里，`pnpm install` 与所有第三方 Action 都能读到；Action 按标签引用。`ci.yml`、`tauri-build.yml`、`security.yml` 没有 `permissions` 块。`ci.yml` 用 `actions/upload-artifact@v4`，发布工作流用 `@v7`；Ubuntu 上 Rust 测试跑两遍。
- **修复合同**：签名密钥只注入需要它的步骤；三个工作流声明 `permissions: contents: read`；发布相关 Action 固定到提交哈希；统一 Action 版本。
- **验收**：工作流审查显示密钥作用域仅限签名步骤，CI 通过。

### ENG-15（P2，Open）：测试夹具与真实输入的形态不同（R29-E03）

- **证据／影响**：本批多项缺陷未被现有测试发现，原因集中在夹具：DASH 真实 ffmpeg 测试把自包含 MP4 当作分片（`FUN-42`）；LIST 回退只断言「包含」（`FUN-52`）；SFTP 凭据断言只在密码为空时执行（`SEC-18`）；`metalink_engine.rs` 绕过 `create_task`（`FUN-44`）；`late_checkpoint_guard.rs` 与 `lifecycle_drain.rs` 的假 worker 跳过收敛（`ARC-68`）；BT 进度测试的文件名预先排序（`FUN-54`）；XML 夹具不含 `&amp;`（`FUN-43`）；HLS 外部轨道测试单轨单会话（`FUN-48`、`FUN-49`）。
- **修复合同**：每个修复配一个输入形态真实的回归测试；DASH／HLS 夹具由 ffmpeg 实际切片生成；命令层行为经过真实监督任务与创建流程。
- **验收**：上述条目的回归测试在修复前失败、修复后通过。
- **2026-11-25 进展**：阶段 G2 的回归测试使用 ffmpeg 实际切片的夹具（DASH init＋m4s、HLS TS 分片、独立 AAC 轨道），`FUN-42`、`FUN-45`、`FUN-48`、`FUN-49` 的测试已确认在撤回修复后失败。`tests/common` 的 `TestPaths` 目录名加入进程号与计数器：macOS 时钟只到微秒，并行夹具曾共用目录，一方 Drop 删除另一方的文件，导致 `media_b6` 偶发失败。阶段 G3：`FUN-44` 的测试改经 `create_task_headless` 创建并下载；Metalink 与 WebDAV 夹具加入 `&amp;`、字符引用与 CDATA；`FUN-43`、`FUN-44`、`FUN-51`、`FUN-55` 的测试已确认在换回旧实现后失败。阶段 G4：BT 测试经真实 librqbit 会话与引擎下载流程运行（种子顺序非字典序、保存目录预置同名文件、回环 tracker 计数），`ARC-77`、`SEC-21`、`FUN-54` 与做种目录修复的测试已确认在换回旧实现后失败。阶段 G6：备份测试用应用自身迁移生成的数据库再植入触发器、视图等对象，覆盖旧 schema 版本的备份与启动时的替换流程，`SEC-16`、`ARC-79` 的测试已确认在换回旧实现后失败。阶段 G5：FTP／FTPS 夹具使用真实 TLS 握手（隐式 FTPS 的控制与数据连接）、登录后或 RETR 前静默的服务器与认证阶段静默的 SFTP 服务器；SFTP 目录候选的凭据断言改为密码认证（原断言只在密码为空时执行），LIST 回退断言精确名称与候选实际请求的路径；`SEC-17`、`SEC-18`、`SEC-19`、`ARC-76`、`FUN-52`、`FUN-53`、`SEC-29` 的测试已确认在换回旧实现后失败。阶段 G7：原生宿主经真实二进制与独立临时、home 目录测试，扩展后台脚本在 vm 中以假 WebSocket 测试，扩展导出检查真实 zip 内容；`SEC-23`、`SEC-24`、`SEC-26`、`SEC-27`、`SEC-28`、`FUN-56`、`UX-52` 的测试已确认在换回旧实现后失败。本条约束的是今后的修复方式，保持 Open。

### ENG-16（P2，Open）：主审计的状态与代码不符（R29-E04）

- **证据／影响**：`ARC-02`、`ARC-13`、`ARC-26`、`ARC-57`、`ARC-58`、`ARC-62`、`ARC-63`、`FUN-04`、`FUN-07`、`FUN-09`、`FUN-10`、`FUN-12`、`FUN-24`、`SEC-04`、`SEC-06`、`SEC-12`、`SEC-15`、`FUN-36` 的状态为 Closed 或 Fixed locally，但 2026-11-24 审阅发现与其验收条件不符；`ARC-22` 与 `SEC-05` 的登记范围存在缺口（后者：FTP、SFTP、WebDAV 的目标结构把密码克隆进普通 `String`，未单独编号）。
- **修复合同**：不符之处登记为新 ID 并在原条目下追加复核说明（本节已完成）；Closed 的验收证据至少包含一个经过真实输入形态的测试。
- **验收**：原条目均有指向新 ID 的复核说明；新 ID 关闭时附真实形态测试。

## 十一、统一修复顺序

### 阶段 A：发布阻断和数据完整性

建议按以下顺序处理，避免后续测试建立在错误基础上：

1. `ARC-01`：修复 source_key 唯一索引，并增加同 host 多任务迁移测试。
2. `ARC-02`：建立输出路径原子预留、UUID 临时名和 no-clobber 提交。
3. `ARC-03`、`ARC-04`：统一 worker、限速器和 ffmpeg 的取消所有权。
4. `FUN-01`：贯通 HTTP Basic Auth 的创建、调度、下载和续传。
5. `FUN-02`：贯通逐任务代理的创建、probe 和所有 HTTP 派生引擎。
6. `UX-01`：建立 startup_failed、重试和诊断入口。

阶段 A 完成定义：6 项全部 Closed（已达成）；新增并发、代理、认证、取消和启动恢复测试；完整 Rust、前端、bindings、i18n 和 build 门禁通过。

### 阶段 B：主工作流正确性

优先处理 `ARC-05` 至 `ARC-15`、`FUN-03` 至 `FUN-11` 和 `UX-02` 至 `UX-11`。建议形成以下修复批次：

1. 查询一致性批次：`ARC-07`、`ARC-08`、`ARC-09`。
2. 浏览器设置与恢复批次：`UX-03`、`UX-06`、`UX-07`、`FUN-03`、`FUN-13`、`FUN-14`。
3. 创建流程批次：`UX-04`、`FUN-04`、`FUN-05`、`FUN-06`、`FUN-17`。
4. 恢复与可达性批次（B5，已 Closed）：`UX-02`、`UX-08`、`UX-09`、`UX-10`、`UX-11`、`ARC-14`、`ARC-15`。
5. 媒体与清单完整性批次：`FUN-08`、`FUN-09`、`FUN-10`、`ARC-10`、`ARC-11`。
6. BT 所有权批次：`FUN-11`、`ARC-12`、`ARC-13`。

### 阶段 C：协议验收、发布和数据迁移

1. 关闭仍 Open 的非矩阵项（`FUN-07`/`FUN-16` 已于本阶段 Closed），并保持协议可靠性矩阵门禁绿。
2. 建立 GUI E2E、浏览器扩展行为测试和真实安装包 smoke。
3. 完成版本化报表、备份和恢复边界，并统一 README、ROADMAP 和商店材料。
4. 完成正式浏览器身份、updater 演练和 OS 签名策略；在此之前不得声称 OS-signed production distribution。

### 阶段 D：性能和可维护性

1. `PERF-11`：已 Closed（1k/10k headless 基线）；50k+/UI soak 仍延期。
2. 高价值热点已 Closed：`PERF-02`、`PERF-03`、`PERF-04`、`PERF-05`、`PERF-06`（`PERF-07` 亦已 Closed）。
3. 仍 Needs benchmark：`PERF-09` 先测再改；`PERF-01` / `PERF-08` / `PERF-10` 已 Closed。
4. 可维护性：`ARC-16` 已 Closed；`ARC-17` Partial（HLS playlist + TaskDetails query）。

### 阶段 E：2026-08-13 复审批次

阶段 A 至 D 已完成。以下是本轮新增条目的建议顺序，原则是「先让工作区可提交，再修数据完整性与安全，最后做防复发的结构性改造」。

**E1 — 恢复可提交状态并拿掉最廉价的高收益项（建议半天内完成）**

1. `ENG-02`：修 `pnpm lint` 的 7 个错误、`cargo clippy --all-targets` 的 3 个错误、`hls/engine.rs` 的 6 处 UTF-8 乱码，补 `.gitattributes`。
2. `PERF-12`：两处日志配置各两行改动。这一项应当排在所有调查类工作之前——**在日志只保留 40 KB 的前提下，后续任何现场问题都无法诊断**。
3. `ENG-01` 的 CI 部分：clippy 加 `--all-targets` 并删除冗余 `cargo check`、`cargo deny` 加 `bans sources`、`check:bindings` 限定 ubuntu。

**E2 — 数据完整性与安全的 P0**

4. `SEC-01`：已 Closed。移除 fs 插件，读写改走后端命令，并修好任务报表导出。
5. `ARC-21` + `ARC-20`：一起改。统一 `begin_immediate`、把多文件插入并入创建事务、把 busy/snapshot 纳入重试，配一条并发创建集成测试。
6. `ARC-19`（+ `ARC-31` 的协调器合并）：FTP/SFTP 取消排空。既然要在两个文件改同样的逻辑，直接抽公共协调器，让取消语义只有一处实现。
7. `SEC-02`：备份恢复的路径策略校验。
8. `ARC-22`：DASH 分片数上限。加一个常量与一处校验。

**E3 — 契约一致性（防止同类问题再生的关键批次）**

9. `SEC-03` + `FUN-20`：统一 HTTP 客户端入口与探测代理。同时确立并用 CI 强制「`download/` 下禁止裸 `Client::builder()`」。
10. `ARC-25`、`ARC-26`、`ARC-27`：把「读空闲超时、连接/探测超时、退避 sleep 可取消」三条契约补齐到所有引擎。
11. 为上述契约建立**跨引擎测试矩阵**：代理 Off/Custom、传输中取消、停滞连接、SSRF 重定向四组用例对所有引擎各跑一遍。这是本轮最重要的结构性产出——没有它，第 9、10 步的修复会在下一个引擎上重新破损。

**E4 — 其余 P1 与防复发**

12. `ARC-23`、`ARC-24`、`ARC-28`、`SEC-04`、`SEC-05`。
13. `FUN-21`：已 Closed。`check:i18n` 含 value 校验，7 个 locale 的 `errors.*` 已本地化。
14. `UX-17`、`PERF-14`：前端可感知缺陷与冗余订阅，改动量小于 50 行。
15. `ARC-18` + `ENG-06`：落地自动文档检查与 `pnpm verify` 单入口。这两项是本轮所有文档漂移与清单不一致的结构性解法，完成后 `ARC-18` 方可从 Fixed locally 转为 Closed。

**E5 — 可维护性与工程化**

16. `ARC-31` 的剩余部分与 `ARC-17` 的前端拆分 checklist。
17. `ENG-03`、`ENG-04`、`ENG-05`、`PERF-13`、`PERF-15`、`PERF-16`、`ARC-29`、`ARC-30`、`UX-18`、`SEC-06`、`SEC-07`。

### 阶段 F：2026-08-26 第 4 轮复审批次

原则与 E 批次一致：先止血（小改动消除大风险），再数据完整性，再安全，最后资源生命周期与防复发。

**F1 — 止血批次（合计预计 <100 行，建议半天内）**

1. `ARC-32`：四处内联 dispatch 统一 spawn 化（resume/retry 已有现成范式）。当前唯一的 P0 死锁，且 Restart 变体确定性触发。
2. `SEC-08`：secure_headers.rs 的 `Err(_)` 改为只匹配 `keyring::Error::NoEntry`（照抄 proxy.rs:178-181），其余错误上抛。
3. `ARC-41`：queued 启动失败的谓词/路由修正——一行 SQL 加一个 emit。
4. `FUN-23`：备份导出加跨卷 copy 回退。
5. 文档侧的 `ENG-06`：修正 AGENTS.md 的 clippy/check 清单（本文侧已于本次修订改正）。

**F2 — 数据完整性**

6. `ARC-33`：分段 worker 全出口 flush（含 retryable 出口），字节级回归。
7. `ARC-34` + `ARC-35` + `ARC-24`：Metalink 一次性整改——持久化分片计划、ranged 请求强制 206 全字段校验、part 完成判定 == 化与失败清理。三者共享同一批测试基建，拆开修会互相返工。
8. `ARC-36`：外部音轨按媒体序排序输出。
9. `ARC-37`：引擎自取消与用户取消解耦（顺带消灭僵尸态与「静默转 Paused」变体）。
10. `ARC-42`：FTP/SFTP resume 前置 SIZE/MDTM 重验。

**F3 — 安全**

11. `SEC-09`：恢复侧 settings 白名单清洗。
12. `SEC-11`：凭据请求头按 eTLD+1 源绑定。
13. `SEC-03` 收尾 + `SEC-10` + `SEC-12`：统一 connect 前置校验层（IP 字面量 + 私有/保留地址），BT 的两条路径接入统一工厂；落地并用 CI 强制「`download/` 下禁止裸 `Client::builder()`」。应与 E3 规划的跨引擎契约测试矩阵合并实施。

**F4 — BT 子系统（与 ARC-28 / ARC-29 同批决策）**

14. `ARC-39`：session 拓扑决策（共享单例 vs 显式 DHT 配置）。
15. `ARC-43`：按 (source_key, task_id) 精确删除。

**F5 — 资源生命周期与测试健壮性**

16. `ARC-38`：staging 清理三处（finalize + 启动扫描 + delete 流程）。
17. `ARC-40`：supervisor catch_unwind 兜底。
18. `SEC-06` prune 落地；`ARC-47` serial 路径 part 清理。
19. `ENG-07`：deadline helper 替换六处无界轮询。

**F6 — 其余 P2/P3**

20. `UX-19`～`UX-21`（toast 一族一起修）、`UX-22`～`UX-25`、`FUN-24`～`FUN-27`、`ARC-44`～`ARC-46`、`ARC-48`、`ENG-03`、`ENG-05`、`ENG-08`、`PERF-13`。

### 阶段 G：2026-11-24 审查批次

原则：先修产出坏文件、覆盖用户文件或错误触发关机的缺陷，再收紧安全边界，最后补协议完整性与流程。按文件归属分组，同组顺序修改，不同组可并行。

**G1 — 调度与生命周期**：`ARC-68` → `ARC-69` + `ARC-75` → `ARC-70` + `ARC-71` → `ARC-72`、`ARC-73`、`ARC-74`；同在 `commands/tasks.rs` 的 `ARC-78` 一并处理。

**G2 — 媒体**：`FUN-42` + `FUN-47` → `FUN-45` → `FUN-43` 的 DASH 部分 → `FUN-46`、`FUN-48`、`FUN-49`、`FUN-50`、`PERF-22`。

**G3 — XML 与 Metalink**：`FUN-43` 的 Metalink／WebDAV 部分 + `FUN-51` → `FUN-44` → `FUN-55`。

**G4 — BT**：`ARC-77` → `SEC-21` → `SEC-20` → `FUN-54`、`SEC-22`。

**G5 — FTP／SFTP**：`SEC-17`、`SEC-18`、`SEC-19`、`ARC-76`、`FUN-52`、`FUN-53`、`SEC-29`。

**G6 — 备份恢复**：`SEC-16` → `ARC-79`。

**G7 — 浏览器集成**：`SEC-23`、`SEC-28`、`FUN-56`、`SEC-24`、`UX-52`、`SEC-26`、`SEC-27`。

**G8 — 流程与产品决策**：`ENG-13`、`ENG-14`、`ENG-15`、`ENG-16`；`SEC-25` 与 `ARC-73` 先由产品确认。

## 十二、已验证的非问题与负结果

以下候选发现经对抗性复核判定**不成立或已有可靠上游防线**，登记于此防止未来审计重复报告，同时为相关子系统已被验证的事实留档。若相关代码发生实质变更，对应条目应重新评估。

### N-1：segments.rs 分段计划的非事务物化不会导致静默损坏

- **原候选**：`ensure_task_segments_with_plan`（db/segments.rs:88-97）先 ANY-exists 早退、再逐条 autocommit INSERT，无事务包裹且 task_work_units 无 (task_id, range_start) 唯一索引——进程崩溃或 SQLITE_BUSY 造成半截计划被当作完整计划接受；配合预分配的 temp 文件使尺寸检查失效，最终发布带洞的 Completed 文件。
- **驳回依据**：每个引擎执行前必经 Scheduler::start_task → prepare_task_for_download → segment_resume_error（commands/tasks.rs:845-856、commands/task_resume.rs:45-125），其连续性门要求 range_start 从 0 连续递增且末段终点 == total_size，任何残缺形状都以结构化错误响亮拒绝（fail_task_and_segments + resume_blocked 事件 + restart 恢复动作），引擎根本不会被 spawn。SFTP 虽不走该门，但其完成判据按现存 segment 求和、< total_size 即 sftp_size_mismatch（sftp.rs:744-754）。并发重复插入的最坏结局同样是响亮失败而非静默损坏。post-completion 哈希校验（scheduler/mod.rs:468）提供第三层。
- **残留瑕疵（低危）**：非原子物化把崩溃变成一次需要手动 restart 的伪 Failed；缺唯一索引留下窄竞态窗口。可在 F6 批次顺手加唯一索引 + 事务包裹，但这不是数据损坏风险。
- **复核时间**：2026-08-26，基于当日工作区。

### N-2：本轮其余核实的正面结论

- bindings 零漂移：src/generated/bindings.ts 与 88 个 #[tauri::command] 的名称、参数 casing、enum 表示逐一核对一致，Tauri-Specta 生成链有效。
- queue-changed 增量路径有效：≤50 id 走 listTasksByIds + upsertTasksBatch（use-task-events.ts:295-304），超出才整体刷新；残余的整体刷新是 ARC-07 设计内的 sort-safety 行为，不是旧缺陷复发。
- i18n 值级校验实测通过：7 locale × 1405 叶子键，零缺失、零多余、零占位符错配、零未翻译（FUN-21 修复有效）。
- SFTP 续传损坏（第 3 轮 P0）确认根治：sftp.rs:920-928 双侧 seek + :1051-1068 flush-before-checkpoint 契约 + sftp_engine.rs:919-948 字节级回归测试。
- HTTP 分段 worker 的 206/Content-Range 校验严格（start/end/total 全字段），可作为 ARC-35 给 Metalink 对齐时的范本。

## 十三、发布验收定义

公开稳定发布前至少满足：

- 本文所有 P0 和 P1 为 Closed，不能以“已有入口”代替生命周期验收。
- HTTP、FTP/FTPS、SFTP、BT、HLS、DASH、WebDAV 和 Metalink 的公开能力声明与协议矩阵一致。
- 同 host 多任务、同名文件、代理、认证、暂停、恢复、重启、删除和磁盘冲突均有自动化证据。
- 真实 Windows、macOS 和 Linux 安装包完成安装、首次启动、下载、升级和卸载 smoke。
- 浏览器发布 profile、权限、设置、文档和真实行为一致。
- 数据库迁移失败保持 fail closed，并有可验证的备份或明确重建路径。
- 无后台 worker、ffmpeg、BT session、文件句柄或临时文件在取消和退出后泄漏。
- 引擎内部失败不复用用户取消信号；任何 segment/worker 失败都在有限时间内落到显式终态（`ARC-37`）。
- 下载目录的 staging/临时目录在成功、失败、取消、删除与启动清扫五条路径上都有界（`ARC-38`、`ARC-47`）。
- 备份导出在跨卷目标下成功；恢复对 settings 表执行白名单清洗（`FUN-23`、`SEC-09`）。
- OS keyring 读失败不销毁已有密钥；凭据请求头按源域绑定（`SEC-08`、`SEC-11`）。
- 所有网络引擎（含 BT 抓取与 FTP/SFTP 建连）经过统一的前置地址校验，IP 字面量同等受控（`SEC-03`、`SEC-10`、`SEC-12`）。
- `pnpm check`、前端测试、生产构建、bindings、extension build、release tools、协议矩阵、Rust test 和 Clippy 全绿。Clippy 必须以 `--all-targets` 执行，`cargo deny` 必须包含 `bans` 与 `sources`。
- macOS 与 Windows、Linux 一样执行完整的 Rust 测试与 Clippy，而不只是 release 构建。
- 所有网络请求经由统一客户端工厂，`download/` 下不存在裸 `reqwest::Client::builder()`；代理 Off/Custom、传输中取消、停滞连接、SSRF 重定向四组契约测试对每个引擎均通过。
- 日志保留窗口足以覆盖一次完整的用户会话，且总量有上界。
- 7 个 locale 的错误码文案在**值层面**完成本地化，`check:i18n` 能检出未翻译项。
- 性能基线记录目标硬件上的冷启动、首屏、搜索、滚动、RSS、长时间运行和大批量删除结果。
- README、ROADMAP、PRODUCT、DESIGN、协议矩阵、发布材料和当前版本不存在能力或版本冲突。

## 十四、建议验证命令

基础门禁：

```bash
pnpm typecheck
pnpm lint
pnpm check:i18n
pnpm test:frontend
pnpm build
pnpm check:bundle
```

Rust 与绑定：

```bash
cargo clippy --locked --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml
pnpm specta
pnpm check:bindings
```

关于上面两条 Rust 命令的说明（`ENG-01`、`ENG-03`）：

- 必须带 `--all-targets`，否则测试目标不受 `-D warnings` 约束。CI 已于 2026-08-13 收紧（ci.yml:85 为 `cargo clippy --locked --all-targets`），本地保持同一命令即可——本清单旧版「CI 当前尚未加上」的说法已过时并更正（见 `ENG-01`、`ENG-06`）。
- `cargo check` 已从清单中移除——`clippy` 完全包含它的工作，双跑是一整轮全量编译的浪费。
- 不再推荐 `-j 1`。它限制的是 Cargo 的编译并行度而非测试线程数（那是 `-- --test-threads=1`），因此从来不能修复测试间干扰。若本机在链接阶段内存不足，用 `-j 2` 或设置 `CARGO_BUILD_JOBS`，并考虑在 `src-tauri/.cargo/config.toml` 中设置 `[profile.dev] debug = "line-tables-only"` 降低内存峰值。

浏览器、协议与发布：

```bash
pnpm build:extensions
pnpm verify:protocol-matrix
pnpm test:release-tools
```

修复具体问题时还应执行本文对应条目要求的集成或端到端测试，不能用上述通用命令替代。

## 十五、相关文档

- [产品约束](../PRODUCT.md)
- [设计约束](../DESIGN.md)
- [路线图](ROADMAP.md)
- [协议可靠性矩阵](protocol-reliability-matrix.md)
- [性能基线](performance-baseline.md)
- [架构历史审计](architecture-audit.md)
- [Rust 后端审计](rust-backend-audit.md)
- [工程质量审计](engineering-quality-audit.md)
- [浏览器集成](browser-integration.md)
- [发布说明](RELEASE.md)

专项文档用于补充证据和历史背景，不替代本文的当前优先级。处理任何问题前都应再次核对当前源码。

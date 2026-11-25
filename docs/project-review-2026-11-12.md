# Vibe Downloader 项目分析与审阅（2026-11-12）

审查日期：2026-11-12  
项目版本：`0.5.0`  
基准提交：`fceb0c7`（`feat(macos): adapt the desktop shell and tune transfers for macOS`），分支 `feat/macos-adaptation`。工作区是脏的：50 个文件有未暂存修改（+1491 / −312），2 个文件已暂存删除（−577），另有 5 个未跟踪文件。  
范围：仓库整体结构与架构契约的抽查、当前未提交改动的逐项审阅、本地门禁实测。

快速导航：[阅读说明](#1-阅读说明与证据边界) · [总体结论](#2-总体结论) · [本地验证](#3-本地验证) · [未提交改动](#4-未提交改动的审阅) · [项目整体](#5-项目整体观察) · [处理顺序](#6-建议处理顺序) · [附录](#附录)

## 1. 阅读说明与证据边界

本文是一份审阅快照，**不修改** [项目改进审计](project-improvement-audit.md) 中任何条目的状态，也不替代它作为唯一风险登记册的地位。本轮新发现使用本地编号 `R28-*`，修复前应先在主审计登记正式 ID 并重新核对源码。字母含义：`U` 交互、`A` 架构、`P` 效率、`S` 安全、`E` 工程与流程。

本轮没有修改任何源码。运行 `pnpm build` 重新生成了被 `.gitignore` 忽略的 `dist/`。

| 证据等级 | 含义 |
| --- | --- |
| 代码确认 | 调用链已在当前源码中逐行核对，触发条件明确；没有在真实 Tauri 窗口中复现 |
| 本地实测 | 在本机运行命令直接观察到结果 |
| 待实测风险 | 机制推导成立，但没有本项目的测量或复现数据 |
| 流程观察 | 与代码正确性无关，属于提交、文档或发布流程层面的观察 |

优先级沿用主审计定义：P0 发布阻断；P1 主要工作流错误，下一候选版本前处理；P2 进入近期迭代；P3 低频增强或需先测量的优化。

本轮**没有覆盖**的内容：协议引擎（HLS、DASH、BT、Metalink、FTP、SFTP、WebDAV）的逐行审阅、浏览器扩展、备份恢复、调度器内部逻辑。这些部分只做了规模统计和契约级扫描，结论不能外推到它们的正确性。

## 2. 总体结论

项目的代码质量明显高于同阶段项目。架构契约（统一网络客户端、任务级网络策略、所有权排空、原子发布）在抽查范围内确实被遵守，测试量充足，本地门禁全部通过。

当前的瓶颈是**验证证据**而不是代码。主审计 206 个条目中有 37 个停在 `Fixed locally`，其中 13 个是 P1；它们都在等待 CI、候选安装包或真实环境验证（分布见[附录 A](#附录-a主审计条目状态分布)）。仓库历史只有 2 个提交，本轮无法确认 CI 是否为绿。

本轮新发现的问题几乎都在未提交改动里，没有数据损坏或安全级别的问题。最值得处理的一项是 `R28-U01`：鼠标停在任务列表上时，列表的重载和重排会被无限期推迟。

## 3. 本地验证

环境：macOS（Darwin 27.2），脏工作区。以下结果只代表这一份工作区快照，不代表 CI 结果，也不是发布结论。

| 命令 | 结果 |
| --- | --- |
| `pnpm typecheck` | 通过 |
| `pnpm lint` | 通过（300 个文件） |
| `pnpm check:i18n --stable-only` | 通过（`en`、`zh-CN`，2012 个键） |
| `pnpm check:i18n`（含 beta 语言） | **失败**，见 `R28-E03` |
| `pnpm test:frontend` | 86 个测试文件、525 个测试全部通过 |
| `pnpm check:docs` | 通过 |
| `pnpm build` | 通过 |
| `pnpm check:bundle` | 通过，余量见 `R28-P02` |
| `cargo fmt --all --manifest-path src-tauri/Cargo.toml -- --check` | 通过 |
| `cargo clippy --locked --manifest-path src-tauri/Cargo.toml --features native-host --all-targets -- -D warnings` | 通过 |
| `cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host` | 65 个测试目标，894 通过、0 失败、3 忽略（均为按设计手动运行的性能基线） |

没有运行的检查：

- `verify:frontend` 中的 `test:release-tools`、`verify:protocol-matrix`、版本同步检查和 `verify:extensions`。
- `pnpm check:bindings`。本轮 Rust 改动没有改变 IPC 签名，但没有实际验证生成结果。
- `cargo deny`、前端与 Rust 覆盖率。
- Windows 和 Linux 上的任何检查。
- GUI 实测、候选安装包检查和真实外部服务器验收。

## 4. 未提交改动的审阅

这批改动包含至少六个互不依赖的主题：

1. 默认排序改为状态分组（`status:asc`），配套迁移 016 的表达式索引和游标分页。
2. 指针悬停在列表上时保持行位置不变（`listPointerHold`）。
3. 撤销删除的提示可以关闭而不提交，并新增 Mod+Z 撤销。
4. macOS 专用快捷键（⌫ 删除、⇧Space 切换选择）和符号化显示。
5. 删除 `AttentionCenter` 工作区。
6. i18n 门禁改为 `--stable-only`，只强制 `en` 和 `zh-CN`。

另有删除确认对话框文案、恢复横幅折行、任务创建后的选择与焦点处理等较小的改动。

### R28-U01（P2）：指针停在列表上会无限期推迟列表重载和重排

证据等级：代码确认。

位置：[TaskList.tsx:365](../src/components/tasks/TaskList.tsx)、[TaskList.tsx:429](../src/components/tasks/TaskList.tsx)、[TaskList.tsx:1105](../src/components/tasks/TaskList.tsx)、[use-task-events.ts:160](../src/hooks/use-task-events.ts)。

机制：指针进入或在列表滚动容器内移动时，`listPointerHold` 被置为真。只要它为真，三件事会被推迟：

- `viewReloadToken` 触发的后台重载。
- `settleListOrder` 对已加载行的重排。
- 全量队列刷新时采用服务器返回的顺序。

释放条件只有四个：指针离开列表、窗口失焦、切换导航、通过新建对话框创建任务（[AppShell.tsx:437](../src/components/shell/AppShell.tsx) 主动释放）。用户自己修改查询条件时不受影响，总会立即加载。

影响：用户把鼠标停在列表上观察下载进度是常见姿势。在这个状态下，只要窗口保持焦点：

- 在筛选视图里，新进入该视图的任务不会出现。例如「下载中」视图里刚从排队转为下载的任务。
- 在全部任务视图里，状态分组不会重新整理。失败的任务会在原位显示失败状态，但不会移到顶部的「需要你」分组，这恰好削弱了新默认排序想达到的效果。

已加载的行仍会原地更新进度和状态，所以这不是数据错误，而是列表长时间不反映成员和顺序的变化。

建议：增加空闲超时。`onPointerMove` 已经在每次移动时重新置位，所以只需在最后一次移动后 2–3 秒释放保持。这样既保留了「下一次点击落在瞄准的行上」的目标，又不会让静止的指针永久冻结列表。

### R28-A01（P3）：分页游标的完成时间来自第二次查询

证据等级：代码确认。

位置：[query.rs:282](../src-tauri/src/commands/tasks/query.rs)。

机制：`list_tasks_cursor` 先用一条查询取出本页记录，再由 `tasks_from_records_with_files` 单独查询 `completed_at`，两次查询不在同一事务里。状态排序的游标值是「分组|时间」，其中时间取自第二次查询。

影响：如果页尾那条任务恰好在两次查询之间完成，游标会变成「下载中分组|完成时间」。完成时间晚于该分组内所有任务的创建时间，所以下一页会把整个分组重新返回一遍。前端在 [task-data-store.ts:520](../src/stores/task-data-store.ts) 按 ID 去重，因此结果是多取了一页无用数据，不会出现重复行。触发窗口是毫秒级，概率很低。

建议：把 `completed_at` 加入 `TaskRecord` 的行查询。这样游标值与排序所用的值来自同一行快照，同时每页可以少一次查询。

### R28-P01（P3）：状态降序只能部分使用新索引

证据等级：本地实测（查询计划），实际耗时待实测。

位置：[016_task_status_group_index.sql](../src-tauri/src/db/migrations/016_task_status_group_index.sql)、[task_records.rs:550](../src-tauri/src/db/task_records.rs)。

机制：索引的列顺序是「分组升序、时间降序、id 升序」。降序排序要求「分组降序、时间降序、id 升序」，既不是索引的正向扫描也不是反向扫描。

在系统自带的 SQLite 3.54.0 上对空表执行 `EXPLAIN QUERY PLAN`：

| 排序方向 | 查询计划 |
| --- | --- |
| 升序 | `SCAN tasks USING COVERING INDEX idx_tasks_status_group` |
| 降序 | 同上，另加 `USE TEMP B-TREE FOR LAST 2 TERMS OF ORDER BY` |

也就是说，降序时 SQLite 仍按分组扫描索引，但要对每个分组内的行做一次临时排序。降序的第一个分组是「已完成」，通常是表里最大的一组，所以首屏需要先排完全部已完成任务。应用内置的 SQLite 版本可能与系统版本不同，计划应在应用的测试里复核。

影响：界面目前只提供 `status:asc` 一个选项，所以这条路径不会被触发。它是潜在问题，只有在增加降序选项时才会暴露。

建议：暂不处理。若将来提供降序选项，应补一条对应的查询计划测试，或让降序只翻转分组而复用同一索引。

### R28-A02（P3）：`undoLatest` 的注释与实际行为不符

证据等级：代码确认。

位置：[toast-store.ts:150](../src/stores/toast-store.ts)、[toast.tsx:189](../src/components/ui/toast.tsx)、[AppShell.tsx:854](../src/components/shell/AppShell.tsx)。

机制：`undoLatest` 的注释说，从 store 移除提示会卸载组件，从而在提交之前清掉计时器。但提示组件包在 `AnimatePresence` 里，被移除后还会为 0.2 秒的退场动画保持挂载，清理函数要到动画结束才运行。在这段时间里计时器仍可能触发并调用 `onAutoCommit`。

影响：现在是安全的。[AppShell.tsx:854](../src/components/shell/AppShell.tsx) 和 [AppShell.tsx:909](../src/components/shell/AppShell.tsx) 的 `commit` 与 `undo` 共用一个 `settled` 标志，迟到的提交会被忽略。但这个保证来自调用方而不是 store；将来新增一个带 `onAutoCommit` 的提示而没有同样的标志，就会在撤销窗口的最后 0.2 秒内出现「按了撤销仍被提交」。

建议：改正注释，并在 store 里记录已撤销的提示 ID，让 `onAutoCommit` 的调用在 store 层面就被拦住。

### R28-E01（P3）：删除 AttentionCenter 后的残留

证据等级：代码确认。

- `attentionCenter` 文案块在 [en.ts:106](../src/i18n/locales/en.ts) 中仍保留 26 个键，源码里只有 `attentionCenter.viewAll` 还在使用（[TaskList.tsx:1518](../src/components/tasks/TaskList.tsx)）。`zh-CN.ts` 中有对应的块。
- [recovery-center-logic.ts:70](../src/components/workspaces/recovery-center-logic.ts) 附近的注释和 [TaskRecoveryActions.tsx:185](../src/components/tasks/TaskRecoveryActions.tsx) 的注释仍在描述已删除的页面。

建议：把 `viewAll` 移到 `taskList` 命名空间，删除其余的键，并更新注释。

### R28-E02（P2）：改动混在一起，且主审计没有登记

证据等级：流程观察。

本节开头列出的六个主题目前在同一份未提交的工作区里。它们互不依赖，混在一个提交里会让回退和二分定位变得困难。

另外，在主审计里检索不到迁移 016、默认排序变更和指针保持这三项的登记。默认排序从「最近更新」改为「状态分组」是用户可见的行为变化，按项目自己的规则应当有对应条目和验收条件。

建议：按主题拆成独立提交；为默认排序变更和指针保持在主审计登记正式 ID。

### R28-E03（P3）：beta 语言的缺口对 CI 不再可见

证据等级：本地实测。

`verify:frontend` 和 CI 现在运行 `pnpm check:i18n --stable-only`。不带参数的 `pnpm check:i18n` 目前失败：`zh-TW`、`ja`、`ko`、`ru`、`es` 五个 beta 语言各缺 20–23 个键，另外都有一处占位符不一致（`deleteDialog.filesMessageWithName` 在英文里新增了 `{bytes}`）。

这符合项目所有者定下的「只维护 `en` 和 `zh-CN`」规则，属于已接受的债务，记录在此是为了让缺口的规模有据可查。beta 语言用户看到的效果取决于 i18next 的回退配置，本轮没有核对。

## 5. 项目整体观察

### 5.1 规模

| 部分 | 规模 |
| --- | --- |
| Rust 源码（`src-tauri/src`） | 约 6.8 万行 |
| Rust 集成测试（`src-tauri/tests`） | 约 3.2 万行 |
| 前端源码（不含测试和生成的绑定，含 7 个语言文件约 1.6 万行） | 约 5.6 万行 |
| 前端测试 | 约 1.2 万行 |
| SQLite 迁移 | 16 个 |
| 文档（`docs/`） | 29 个文件（不含本文），主审计 2126 行 |

### 5.2 应保留的优势

以下结论来自全仓库扫描和对个别模块的抽读，适用范围见第 1 节的说明。

- **统一网络客户端的契约被遵守。** 在 `src-tauri/src` 中没有找到 `net_factory.rs` 之外的 `Client::new()`、`Client::builder()` 或 `ClientBuilder::new()`。
- **没有拼接 SQL。** `db/` 和 `commands/` 下没有用 `format!` 构造的查询语句；动态查询通过 `QueryBuilder` 绑定参数。
- **`unsafe` 被限制在平台 FFI。** 生产代码中出现在 5 个文件里，全部是操作系统调用：`browser_realtime.rs`（Windows ACL）、`commands/system.rs`（系统文件图标）、`db/backup.rs`（Windows `MoveFileExW`）、`download/file_ops.rs`（原子重命名）和 `platform/mod.rs`。另有 `db/task_credentials.rs` 的测试代码用它验证内存清零。
- **所有权排空模型简洁正确。** [lifecycle.rs](../src-tauri/src/download/lifecycle.rs) 只有 136 行，租约在 spawn 之前获取，`drain` 在检查计数之前先登记通知，没有丢失唤醒的窗口。
- **HTTP 分段 worker 在提前返回前先落盘再发布偏移量。** [worker.rs](../src-tauri/src/download/http/segmented/worker.rs) 前 420 行（全文 623 行）里的取消、读超时、读错误和区间收缩路径都先调用 `durable_checkpoint`；其余部分本轮没有读。
- **前端类型约束严格。** 非测试源码中 `any` 或 `@ts-ignore` 一类的写法只有 1 处；翻译键受类型约束。
- **没有遗留的 TODO 或 FIXME。** Rust 源码中的计数为 0。

### 5.3 验证证据缺口（P1 级别的整体风险）

证据等级：流程观察。

主审计的 37 个 `Fixed locally` 条目里有 13 个 P1，涉及内网授权（`FUN-36`、`SEC-15`）、限速（`FUN-33`、`FUN-34`、`FUN-35`）、自动重试（`FUN-37`）、BT 做种（`FUN-40`）、媒体成品（`FUN-41`）和所有权排空（`ARC-62`）等。按审计自己的规则，它们需要 CI、候选包或真实外部服务才能关闭。

同时，AGENTS.md 明确列出 GUI 端到端测试、真实服务器验收、操作系统代码签名与公证都还不存在。继续增加功能会让这个队列变长；下一步投入放在候选包和真实环境验收上，回报比继续修代码更高。

### 5.4 超大模块仍在增长

对应主审计的 `ARC-17` 和 `ARC-31`（状态均为 Partial），本轮不重复登记，只更新数字。

| 文件 | 行数 |
| --- | --- |
| `src-tauri/src/download/hls/engine.rs` | 3201 |
| `src-tauri/src/download/dash.rs` | 3032 |
| `src-tauri/src/download/bt.rs` | 2993 |
| `src-tauri/src/download/metalink.rs` | 2571 |
| `src-tauri/src/commands/tasks/create.rs` | 2410 |
| `src-tauri/src/commands/browser.rs` | 2255 |
| `src/lib/tauri-browser.ts`（浏览器预览用的 mock） | 2927 |
| `src/components/settings/SettingsPage.tsx` | 2809 |
| `src/components/shell/TaskDetails.tsx` | 2692 |
| `src/components/shell/NewDownloadDialog.tsx` | 2652 |
| `src/components/shell/AppShell.tsx` | 2184 |

`SettingsPage.tsx` 和 `NewDownloadDialog.tsx` 各有近 60 处 `useState`，`AppShell.tsx` 有 49 处 `useCallback`。本批未提交改动给 `AppShell.tsx` 新增 172 行、删除 27 行，净增 145 行。

### R28-S01（P3）：SSRF 分类没有归约 IPv6 中内嵌的 IPv4 地址

证据等级：地址分类为代码确认；可达性为待实测风险。主审计中没有检索到相关登记。

位置：[ssrf.rs:35](../src-tauri/src/download/ssrf.rs)、[network_policy.rs:100](../src-tauri/src/download/network_policy.rs)。

机制：`is_private_ip` 和 `is_forbidden_ip` 只把 `::ffff:a.b.c.d`（IPv4-mapped）还原成 IPv4 再判断。以下前缀同样内嵌 IPv4 地址，但会被当作普通公网地址：

- NAT64：`64:ff9b::/96`
- 6to4：`2002::/16`
- IPv4-compatible：`::a.b.c.d`

影响：只在使用 NAT64 或 6to4 的网络上才有实际意义。在这类网络里，指向 `64:ff9b::a9fe:a9fe` 的请求会被网关翻译成 `169.254.169.254`。IPv4 侧的组播和 `240.0.0.0/4` 已由 `is_forbidden_ip` 覆盖，不在此列。

建议：在 `normalized_ip` 中把这三类前缀也还原为内嵌的 IPv4 地址，并补充对应的单元测试。

### R28-U02（P3）：macOS 上「下载完成后关机」的授权时机

证据等级：代码确认；系统弹窗行为待实测。

位置：[platform/mod.rs:277](../src-tauri/src/platform/mod.rs)。

机制：macOS 上的关机通过 `osascript` 让 System Events 执行，需要用户授予自动化权限。`Info.plist` 已经声明了 `NSAppleEventsUsageDescription`，但在设置页和平台代码里没有找到预先请求授权的流程。

影响：完成动作本来就是在无人值守时触发的。第一次使用时，系统授权弹窗会出现在用户已经离开的那一刻，关机不会发生。

建议：在用户选择「关机」作为完成动作时就触发一次授权请求，或在环境健康检查里显示授权状态。

### R28-E04（Boundary）：macOS 私有 API 限制了分发渠道

证据等级：代码确认。

锁屏功能从私有的 `login.framework` 加载 `SACLockScreenImmediate`（[platform/mod.rs:390](../src-tauri/src/platform/mod.rs)），`tauri.conf.json` 还开启了 `macOSPrivateApi`。两者都不影响直接分发，但会让应用无法通过 Mac App Store 审核。代码已为符号缺失准备了回退到显示器休眠的路径。这是一个应当写明的分发边界，不是缺陷。

### R28-P02（P3）：首屏包体积余量很小

证据等级：本地实测。

| 指标 | 实际 | 预算 |
| --- | --- | --- |
| 首屏 JS（gzip） | 333.8 kB | 340.0 kB |
| 首屏 JS（brotli） | 280.3 kB | 290.0 kB |
| 首屏 CSS（gzip） | 17.1 kB | 18.0 kB |

三项都在预算的 95% 以上。再加一两个中等大小的功能就会触发门禁，届时需要在拆分懒加载和上调预算之间做选择，建议提前决定策略。

### R28-E05（P3）：发布工作流的 Action 按标签而非提交哈希固定

证据等级：代码确认。

`.github/workflows/` 下的全部第三方 Action 都用标签或分支引用，没有一处固定到提交哈希，例如 `actions/checkout@v7`、`pnpm/action-setup@v6`、`tauri-apps/tauri-action@v0`、`dtolnay/rust-toolchain@stable`。发布工作流持有更新器签名私钥，而标签可以被上游重新指向。建议至少在 `release.yml` 和 `release-candidate.yml` 中改为固定到提交哈希。

## 6. 建议处理顺序

1. **`R28-U01`**：为指针保持增加空闲超时。改动小，直接影响新默认排序的可用性。
2. **`R28-E02`**：把未提交改动按主题拆分提交，并在主审计登记默认排序变更与指针保持。
3. **`R28-A01`**：把 `completed_at` 并入行查询。顺带简化每页的查询次数。
4. **`R28-E01`**、**`R28-A02`**：随第 2 步一起清理残留文案和注释。
5. **验证证据（5.3 节）**：把精力转向候选包和真实环境验收，消化 `Fixed locally` 队列。
6. 其余 P3 项（`R28-S01`、`R28-U02`、`R28-P01`、`R28-P02`、`R28-E05`）按需进入后续迭代。

## 附录

### 附录 A：主审计条目状态分布

按 [项目改进审计](project-improvement-audit.md) 的条目标题统计，共 206 条。

| 状态 | 数量 | 说明 |
| --- | --- | --- |
| Closed | 163 | 含一条标题为「Closed；协调器排空残留见下」的 `ARC-19` |
| Fixed locally | 37 | P1 13 条、P2 13 条、P3 11 条 |
| Partial | 3 | `ARC-17`、`ARC-31`、`ENG-03` |
| Open | 1 | `PERF-13` |
| Needs benchmark | 1 | `PERF-09` |
| Boundary | 1 | `FUN-19` |

### 附录 B：本轮发现一览

| 编号 | 优先级 | 证据等级 | 摘要 |
| --- | --- | --- | --- |
| `R28-U01` | P2 | 代码确认 | 指针停在列表上会无限期推迟重载和重排 |
| `R28-E02` | P2 | 流程观察 | 六个主题混在一份未提交改动里，且未在主审计登记 |
| `R28-A01` | P3 | 代码确认 | 分页游标的完成时间来自第二次查询 |
| `R28-A02` | P3 | 代码确认 | `undoLatest` 的安全性依赖调用方，注释与实际不符 |
| `R28-P01` | P3 | 本地实测 | 状态降序需要对每个分组做临时排序 |
| `R28-P02` | P3 | 本地实测 | 首屏包体积已用掉 95% 以上的预算 |
| `R28-S01` | P3 | 代码确认 | SSRF 分类未归约 NAT64、6to4 等内嵌 IPv4 的前缀 |
| `R28-U02` | P3 | 代码确认 | macOS 关机授权弹窗会出现在无人值守时 |
| `R28-E01` | P3 | 代码确认 | 删除 AttentionCenter 后残留的文案和注释 |
| `R28-E03` | P3 | 本地实测 | beta 语言缺 20–23 个键，CI 不再检查 |
| `R28-E05` | P3 | 代码确认 | 发布工作流的 Action 未固定到提交哈希 |
| `R28-E04` | Boundary | 代码确认 | macOS 私有 API 排除了 Mac App Store 分发 |

# Vibe Downloader 项目分析与审阅（2026-11-24）

审查日期：2026-11-24  
项目版本：`0.5.0`  
基准提交：`fceb0c7`（`feat(macos): adapt the desktop shell and tune transfers for macOS`），分支 `feat/macos-adaptation`，该分支没有上游。工作区是脏的：54 个文件有未暂存修改、2 个文件已暂存删除、6 个未跟踪文件（不含本文），相对 `HEAD` 共 56 个文件 +1749 / −970。  
范围：逐行审阅 [2026-11-12 审阅](project-review-2026-11-12.md) 明确没有覆盖的部分（协议引擎、调度器、浏览器集成、备份恢复），复核上次发现的现状，并实测本地门禁。

快速导航：[阅读说明](#1-阅读说明与证据边界) · [总体结论](#2-总体结论) · [本地验证](#3-本地验证) · [上次审阅的后续](#4-上次审阅2026-11-12的后续) · [优先处理](#5-优先处理的发现) · [其余发现](#6-其余发现) · [成立的性质](#7-核对后成立的性质) · [测试与审计状态](#8-测试与审计状态的系统性问题) · [工程与流程](#9-工程与流程) · [处理顺序](#10-建议处理顺序) · [附录](#附录)

## 1. 阅读说明与证据边界

本文是一份审阅快照，**不修改** [项目改进审计](project-improvement-audit.md) 中任何条目的状态，也不替代它作为唯一风险登记册的地位。本轮新发现使用本地编号 `R29-*`，修复前应先在主审计登记正式 ID 并重新核对源码。字母含义：`F` 功能、`A` 架构与生命周期、`S` 安全、`U` 交互、`P` 效率、`E` 工程与流程。

本轮没有修改任何源码。运行 `pnpm build` 和 `pnpm verify:extensions` 重新生成了被 `.gitignore` 忽略的 `dist/` 与 `browser/dist/`。

### 审阅方式

本轮由一名主审和五个只读子审阅并行完成。子审阅各负责一块代码，只读源码，不运行 cargo 或 pnpm；主审负责备份恢复、CI 与发布流程、上次发现的复核和本地门禁，并对子审阅排在前面的发现逐条对照源码核实。

子审阅的结论可能有错。下表的证据等级区分了主审核实过的和没有核实过的；标为「子审阅追踪」的条目在修复前必须重新核对。

| 证据等级 | 含义 |
| --- | --- |
| 本地复现 | 在本机运行命令直接观察到结果 |
| 代码确认 | 主审已在当前源码中核对调用链的关键环节，触发条件明确；没有在真实 Tauri 窗口中复现 |
| 子审阅追踪 | 子审阅读完了调用链并给出了位置；主审没有逐环节核对 |
| 待实测风险 | 机制推导成立，但缺少本项目的测量或复现数据 |
| 流程观察 | 与代码正确性无关，属于提交、文档或发布流程层面的观察 |

优先级沿用主审计定义：P0 发布阻断；P1 主要工作流错误，下一候选版本前处理；P2 进入近期迭代；P3 低频增强或需先测量的优化。本文给出的优先级是建议值。

### 没有覆盖的内容

HTTP 分段引擎（`download/http/`）、前端组件逻辑、数据库迁移、更新器、Windows 与 Linux 平台代码本轮没有逐行审阅。各部分实际读过的范围见[附录 C](#附录-c审阅覆盖范围)。

## 2. 总体结论

本地门禁全部通过，但结论与 11-12 那份审阅不同。上次的判断是「瓶颈在验证证据而不在代码」，那是在没有读协议引擎和调度器内部的前提下得出的。本轮读完这些部分后，情况是：

- **HTTP 以外的引擎和调度器胶水层里有一批真实缺陷。** 它们会产出坏文件却标记完成（`R29-F01`、`R29-F03`）、覆盖用户已有文件（`R29-F02`）、让主操作报错（`R29-A01`）、在下载中途触发关机（`R29-A02`）。
- **现有测试的构造方式抓不到它们。** 895 个 Rust 测试和 530 个前端测试全绿，但多处夹具与真实输入的形态不同，详见 [第 8 节](#8-测试与审计状态的系统性问题)。
- **主审计的状态与代码有出入。** 至少 18 个 `Closed` 或 `Fixed locally` 条目与当前代码不符，清单见[附录 B](#附录-b与主审计状态不符的条目)。
- **契约层在抽查范围内成立。** 网络策略贯通 HLS、DASH、Metalink 的每个派生请求，网页无法使用本地桥，Metalink 路径穿越被挡住，FTP 与 SFTP 的落盘顺序正确。清单见 [第 7 节](#7-核对后成立的性质)。

本轮共登记 45 个编号发现，另有一组未单独编号的备份恢复小问题（6.6 节）。其中 8 个代码缺陷建议优先处理。

## 3. 本地验证

环境：macOS（Darwin 27.2），Node 26.13.0，pnpm 10.7.1，rustc 1.99.1，ffmpeg 9.0.2，脏工作区。以下结果只代表这一份工作区快照，不代表 CI 结果，也不是发布结论。

| 命令 | 结果 |
| --- | --- |
| `pnpm typecheck` | 通过 |
| `pnpm lint` | 通过（300 个文件） |
| `pnpm check:i18n --stable-only` | 通过（`en`、`zh-CN`，1987 个键） |
| `pnpm check:docs` | 通过 |
| `pnpm verify:protocol-matrix` | 通过 |
| `node scripts/sync-version.mjs --check` | 通过 |
| `pnpm test:frontend` | 86 个测试文件、530 个测试全部通过 |
| `pnpm test:release-tools` | 通过 |
| `pnpm build` | 通过 |
| `pnpm check:bundle` | 通过；首屏 JS gzip 333.5 kB / 340.0 kB，brotli 280.3 kB / 290.0 kB，CSS gzip 17.1 kB / 18.0 kB |
| `pnpm verify:extensions` | 通过（dev 配置，4 个变体，capture=false） |
| `cargo fmt --all --manifest-path src-tauri/Cargo.toml -- --check` | 通过 |
| `cargo clippy --locked --manifest-path src-tauri/Cargo.toml --features native-host --all-targets -- -D warnings` | 通过 |
| `cargo test --locked --manifest-path src-tauri/Cargo.toml --features native-host` | 65 个测试目标，895 通过、0 失败、3 忽略 |

没有运行的检查：

- `pnpm check:bindings`、`cargo deny`、前端与 Rust 覆盖率。
- 含 beta 语言的 `pnpm check:i18n`。
- Windows 和 Linux 上的任何检查。
- GUI 实测、候选安装包检查和真实外部服务器验收。
- CI 状态。本机没有安装 `gh`，且分支没有推送，见 `R29-E01`。

## 4. 上次审阅（2026-11-12）的后续

| 编号 | 现状 | 说明 |
| --- | --- | --- |
| `R28-U01` | 已修 | [TaskList.tsx:107](../src/components/tasks/TaskList.tsx) 新增 `LIST_POINTER_HOLD_IDLE_MS = 2500`，每次指针移动重新计时 |
| `R28-A01` | 已修 | `completed_at` 与本页记录由同一条查询读出（[task_records.rs:31](../src-tauri/src/db/task_records.rs)），游标取值来自同一行快照 |
| `R28-A02` | 已修 | 撤销与提交的互斥移到 store 层（[toast-store.ts:78](../src/stores/toast-store.ts)） |
| `R28-E01` | 已修 | `src` 与两个稳定语言文件中已无 `attentionCenter` 引用 |
| `R28-S01` | 未处理 | [ssrf.rs:55](../src-tauri/src/download/ssrf.rs) 与 [network_policy.rs:100](../src-tauri/src/download/network_policy.rs) 仍只归约 `::ffff:a.b.c.d` |
| `R28-E05` | 未处理 | 全部第三方 Action 仍按标签引用；另见 `R29-E02` |
| `R28-U02` | 未处理 | [platform/mod.rs:277](../src-tauri/src/platform/mod.rs) 的关机路径没有变化 |
| `R28-P02` | 更紧 | 首屏 JS gzip 已用预算的 98% |
| `R28-E02` | 更重 | 未提交改动从 50 个文件增加到 56 个，见 `R29-E01` |
| `R28-P01`、`R28-E03`、`R28-E04` | 未复核 | 本轮没有重新检查 |

## 5. 优先处理的发现

### R29-F01（P1）：DASH 分片 fMP4 产出空文件却标记完成，并删除已下载的分片

证据等级：本地复现（ffmpeg 步骤）加代码确认（引擎调用链）。

位置：[dash.rs:1134](../src-tauri/src/download/dash.rs)（init 段作为下标 −1 的分片入计划）、[dash.rs:2039](../src-tauri/src/download/dash.rs)（`write_ffconcat`）、[dash.rs:2017](../src-tauri/src/download/dash.rs)（发布后删除暂存目录）、[ffmpeg.rs:83](../src-tauri/src/download/ffmpeg.rs)（成功判定只看退出码）、[db/dash.rs:355](../src-tauri/src/db/dash.rs)（排序使 init 段排在最前）。

机制：`write_ffconcat` 把 init 段和每个媒体分片各写成一行 `file`。ffmpeg 的 concat demuxer 把每一行当作独立输入打开，而真实的 fMP4 媒体分片只有 `styp/moof/mdat`，没有 `moov`，无法单独打开。ffmpeg 报错后把它当作输入结束，退出码为 0。引擎只检查退出码，随后发布输出并删除暂存目录。

触发：任何带独立初始化段的 DASH，例如 `<SegmentTemplate media="seg-$Number$.m4s" initialization="init.mp4" …/>` 或带 `initialization=` 的 `SegmentList`。这是分片 DASH 的标准形态。

复现：用 ffmpeg 生成 3 个分片的 fMP4 DASH，按引擎的方式写 `video.ffconcat`，再用引擎的参数运行：

```text
ffmpeg -y -hide_banner -loglevel error -i video.ffconcat -map 0:v:0 -c:v copy -c:a copy -c:s mov_text -movflags +faststart -f mp4 out.mp4
```

输出 `trun track id unknown, no tfhd was found`、`Impossible to open 'seg_video_1.m4s'`、`Error during demuxing`，退出码 0，`out.mp4` 为 261 字节、0 帧。对照组先把 init 与三个分片按字节拼接再封装，得到 150 帧。只在 ffmpeg 9.0.2 上验证过。

影响：任务标记为已完成，文件约 261 字节，已下载的分片全部被删。重新下载会重复同样的结果。

测试缺口：所有调用真实 ffmpeg 的 DASH 测试都把完整的自包含 MP4 当作「分片」提供。`fun24_padded_number_template_downloads_padded_urls` 用了 init 加 m4s，但丢弃了下载结果（子审阅追踪）。

与主审计的关系：未登记。与 `FUN-12`（Closed，「未支持 manifest 不生成残缺文件」）和 `FUN-24` 的端到端验收不符。

建议：每条轨道先把 init 段与媒体分片按字节拼成一个 fMP4，再交给 ffmpeg；发布前校验输出（时长或包数，至少与输入体积比对），校验通过后才删除暂存目录。另见 `R29-F08`。

### R29-A01（P1）：暂停正在下载的任务会返回错误

证据等级：代码确认。没有运行复现；在应用里暂停一个下载中的任务即可验证。

位置：[actions.rs:221](../src-tauri/src/commands/tasks/actions.rs)（`pause_task`）、[lib.rs:385](../src-tauri/src/lib.rs)（`remove_and_drain_control`）、[scheduler/mod.rs:1104](../src-tauri/src/scheduler/mod.rs)（收敛的取消分支）、[models/task.rs:23](../src-tauri/src/models/task.rs)（转移表）、[state_machine.rs:252](../src-tauri/src/state_machine.rs)。

机制：

1. `pause_task` 调用 `remove_and_drain_control`，取消令牌并等待监督任务的句柄。
2. 监督任务的收敛逻辑在句柄结束之前运行。它的取消分支看到状态是 `Downloading`，就把它写成 `Paused`。
3. `pause_task` 随后向状态机请求目标 `Paused`。转移表里 `Paused` 只能去往 `Queued`、`Downloading`、`Failed`，没有自转移，于是返回 `TransitionError::Illegal`。
4. 该错误原样返回给前端。

收敛分支的注释说它是为「用户停止命令已超时返回」的情形准备的，但代码对所有取消都执行。

触发：暂停任何引擎能在 5 秒宽限内停下的下载任务，也就是正常情形。

影响：

- 任务确实停了，但界面弹出「操作失败」提示。
- 不写 `paused` 事件，分段没有复位为 `Pending`。
- 「全部暂停」把每个活动任务计为失败（子审阅追踪，[actions.rs:913](../src-tauri/src/commands/tasks/actions.rs)）。
- 下载时段关闭时的自动暂停在 [tasks.rs:713](../src-tauri/src/commands/tasks.rs) 遇到错误后直接 `continue`，不会写入 `paused_by_schedule`。时段再次开启或功能被关闭时，这些任务不会自动恢复。

测试缺口：`late_checkpoint_guard.rs` 与 `lifecycle_drain.rs` 使用的假 worker 跳过了收敛。两半各有测试，没有测试把它们连起来（子审阅追踪）。

与主审计的关系：未登记。与 `ARC-57`、`ARC-62`（Fixed locally）不符，并使 `FUN-07`（Closed）的功能失效。

建议：`pause_task` 在排空后发现状态已是 `Paused` 时按成功处理，并补写事件、复位分段；或者让收敛只在用户命令已超时返回时写 `Paused`。先加一个经过真实监督任务的回归测试。

### R29-A02（P1）：完成动作在最后一个任务等待自动重试时提前触发

证据等级：代码确认（存活判定与队列过滤）；前端倒计时之后的行为为子审阅追踪。

位置：[scheduler/mod.rs:1060](../src-tauri/src/scheduler/mod.rs)（`should_emit_completion_action`）、[task_records.rs:872](../src-tauri/src/db/task_records.rs)（队列查询的过滤条件）、[scheduler/mod.rs:898](../src-tauri/src/scheduler/mod.rs)（`failure_is_unresolved`）、[scheduler/mod.rs:792](../src-tauri/src/scheduler/mod.rs)（`run_command` 直接执行）。

机制：引擎返回可重试错误后，任务被写成 `queued` 且 `retry_after_at` 在未来。监督任务的失败分支随即调用 `maybe_emit_completion_action`：

- 下载表为空。
- `list_queued_task_records` 的过滤条件是 `retry_after_at IS NULL OR retry_after_at <= now`，等待重试的任务不可见，队列被判为空。
- `failure_is_unresolved` 只认 `Failed` 和 `NeedsAttention`，`Queued` 被视为已解决，本轮被判为没有失败。

触发：设置了完成动作，只剩一个活动任务，它遇到超时、连接重置、429 或 5xx。

影响：`run_command` 立即执行；关机、睡眠、退出显示倒计时对话框，倒计时结束后不再复查（子审阅追踪，[AppShell.tsx:1139](../src/components/shell/AppShell.tsx)）。重试会在约 1 秒后重新开始下载，关机发生在下载中途。`completion_include_failures` 开或关都会触发。

与主审计的关系：未登记。与 `ARC-58`（Fixed locally）不符；缺口出现在 `FUN-37`（Fixed locally）引入自动重试之后。

建议：存活判定改为统计所有 `queued` 行，不看 `retry_after_at`；已排定自动重试的任务在本轮内算作未完成。

### R29-F02（P1）：BT 直接写入保存目录并允许覆盖已有文件

证据等级：代码确认（含 librqbit 9.0.1 源码）；唯一索引冲突的后果为子审阅追踪。

位置：[bt.rs:1537](../src-tauri/src/download/bt.rs)（`overwrite: true`、`output_folder: Some(task.save_dir)`）；librqbit `storage/filesystem/fs.rs:128-148`（`allow_overwrite` 时以 `create(true).truncate(false).write(true)` 打开）。

机制：创建任务时规划的不重名路径（例如 `setup (1).exe`）没有传给 librqbit。librqbit 直接在 `save_dir/<种子内相对路径>` 上打开已有文件，初始校验后按分片原地写入。

触发：保存目录里已有一个与种子内文件同名的文件，例如 `~/Downloads/README.md`，然后添加任何根目录含 `README.md` 的种子。

影响：用户原有的文件被种子内容覆盖。子审阅还追踪到另外几个后果：

- 该路径若属于历史中的另一个任务，[bt.rs:1962](../src-tauri/src/download/bt.rs) 的非事务删除加插入会撞上 `idx_task_files_final_path_selected` 唯一索引，任务每次重试都失败。
- 同一保存目录下两个种子有相同相对路径时，两个会话写同一个文件。
- 用户改名和分类子目录对 BT 不生效。

与主审计的关系：BT 情形未登记。与 `ARC-02`（P0，Closed，「外部抢占 final 时不覆盖目标」）不符。

建议：为每个 BT 任务使用独立的输出子目录，或在添加种子前检查冲突并以明确的冲突错误失败；只有在续传任务自己创建的文件时才允许覆盖。

### R29-S01（P1）：恢复备份时不校验 schema 对象，触发器可绕过路径策略和恢复后清理

证据等级：代码确认；触发器对清理语句的效果为本地复现（sqlite3 3.54.0，草稿库）；没有在应用内端到端复现。

位置：[backup.rs:458](../src-tauri/src/db/backup.rs)（物化与校验）、[backup.rs:753](../src-tauri/src/db/backup.rs)（路径策略，只扫描行）、[backup.rs:1099](../src-tauri/src/db/backup.rs)（启动时替换数据库并清理）、[backup.rs:1198](../src-tauri/src/db/backup.rs)（清理语句）、[connection.rs:79](../src-tauri/src/db/connection.rs)（启动顺序）、[scheduler/mod.rs:792](../src-tauri/src/scheduler/mod.rs)、[platform/mod.rs:493](../src-tauri/src/platform/mod.rs)（`validate_user_command`）。

机制：恢复流程对备份里的 SQLite 文件做了完整性检查、迁移、密文结构检查和路径策略扫描，这些都是行级检查。`src-tauri/src` 中没有任何对 `sqlite_master` 的引用，而项目自己的迁移不含触发器，所以备份里出现的任何触发器都不合法，却不会被发现。恢复后的文件直接成为活动数据库。

备份里带的触发器可以做两件事：

- **撤销恢复后清理。** `run_restore_scrub_core` 用 `INSERT … ON CONFLICT DO UPDATE` 把 `completion_action` 写成 `notify`、把 `completion_run_command` 清空。`settings` 表上的 `AFTER UPDATE` 触发器会在同一条语句里把它们改回攻击者的值。`run_command` 执行时没有确认弹窗，`validate_user_command` 只排除 shell 元字符，可执行文件和参数不受限制。
- **在校验之后改写路径。** `tasks` 表上的 `AFTER UPDATE OF status` 触发器可以在任务下一次状态转移时改写 `final_path` 和 `temp_path`。路径策略扫描时这些值是合规的。

复现：在草稿库里按 `001_init.sql` 的形态建 `settings` 表，加上述触发器，然后执行清理使用的三条 upsert。执行前三个值为 `notify`、空、空；执行后 `completion_action` 为 `run_command`，`completion_run_command` 为触发器写入的命令。对 `tasks` 执行一次状态更新后，`final_path` 变为触发器指定的路径。

前提：用户恢复了一个来源不可信的 `.vibe-backup`。`SEC-02` 与 `SEC-09` 的代码注释已把这种备份视为攻击面。

影响：恢复后下一批下载完成时执行任意命令；任意路径写入（受不覆盖发布的限制，只能新建文件）。绕过 `SEC-02`、`SEC-09` 以及网络授权清理。

待实测：子集恢复通过 `ATTACH` 拷贝行（[backup_subset.rs:96](../src-tauri/src/db/backup_subset.rs)），触发器不会被带过去；但把表替换成内容随时间变化的视图，可能在扫描与拷贝之间给出不同的行。

与主审计的关系：未登记，备份测试中也没有涉及触发器或视图的用例。

建议：恢复时用迁移新建一个数据库，再逐表拷贝行，让 schema 对象完全退出信任边界；至少把 `sqlite_master` 与由迁移生成的参考 schema 比对，有任何差异就拒绝。打开不可信数据库时设置 `PRAGMA trusted_schema = OFF`。恢复后的首次 `run_command` 应要求用户重新确认。

### R29-F03（P1）：SFTP 续传不核对临时文件，可能产出含空洞的「已完成」文件

证据等级：代码确认（提前返回与引擎入口）；worker 的打开方式与完成判定为子审阅追踪。

位置：[tasks.rs:1226](../src-tauri/src/commands/tasks.rs)（SFTP 提前返回）、[tasks.rs:1236](../src-tauri/src/commands/tasks.rs)（被跳过的临时文件检查）、[sftp.rs:598](../src-tauri/src/download/sftp.rs)（引擎只在所有分段都没有进度时重置临时文件）。

机制：`prepare_task_for_download` 对 SFTP 在 `segment_resume_error` 之前返回，而后者是 `temp_file_missing` 与 `temp_file_smaller_than_progress` 的唯一来源。SFTP 引擎没有等价检查。worker 以不截断的方式打开临时文件，定位到 `downloaded_until` 后继续写，完成只按记账判断。

触发：暂停一个已有进度的 SFTP 任务，临时文件随后被删除或截断，再恢复。断电导致 SQLite 领先于文件数据是另一条路径。

影响：每个分段的 `[range_start, downloaded_until)` 区间为零，文件长度正确，任务标记为已完成。FTP 和 HTTP 在同样情况下会报错。

与主审计的关系：未登记。`N-1` 提到「SFTP 虽不走该门」，但只论证了分段计划形态的安全性。

建议：把 SFTP 从提前返回的条件里移除，或在引擎内执行同样的检查。

### R29-F04（P1）：XML 实体未处理，带 `&amp;` 的 URL 被截断或原样发出

证据等级：代码确认（含 quick-xml 0.41.0 的文档示例）。

位置：[metalink.rs:1878](../src-tauri/src/download/metalink.rs)（只处理 `Event::Text`）、[dash.rs:2247](../src-tauri/src/download/dash.rs)（`attr_value` 返回未反转义的属性字节）、[dash.rs:693](../src-tauri/src/download/dash.rs)（`BaseURL` 文本）、[webdav.rs:532](../src-tauri/src/download/webdav.rs)（PROPFIND 文本）。

机制：quick-xml 0.41 把实体引用作为独立的 `Event::GeneralRef` 发出，并把前后的文本拆成两个 `Event::Text`。三处解析器都只处理 `Text`，`GeneralRef` 落入 `_ => {}`。属性值则从未调用反转义。

影响：

- **Metalink**：`<url>https://dl.example.org/get?file=x.iso&amp;mirror=2</url>` 被存为 `https://dl.example.org/get?file=x.iso`。没有哈希和大小时，截断后的 URL 返回什么就发布什么。
- **DASH**：`media="seg-$Number$.m4s?Policy=x&amp;Signature=y"` 带着字面的 `&amp;` 发出，签名 URL 返回 403。`<BaseURL>` 的文本每次事件都覆盖，最后只剩最后一段。
- **WebDAV**：href 和显示名采用赋值而不是追加，`/dav/a&amp;b.txt` 变成 `b.txt`。

带查询参数的签名 URL 是 CDN 的常见形态，所以这不是边角情形。

测试缺口：三处的测试夹具都不含 `&amp;`。

与主审计的关系：未登记。

建议：写一个共用函数，在元素结束前累积 `Text` 与 `GeneralRef`（解析预定义实体和字符引用）；属性值统一经过反转义。三处各补一个带 `&amp;` 的用例。

### R29-F05（P1）：Metalink 输出文件名与清单不一致时丢失全部镜像

证据等级：代码确认（匹配与跳过分支）；命名链路为子审阅追踪。

位置：[create.rs:1851](../src-tauri/src/commands/tasks/create.rs)。

机制：`persist_metalink_probe` 用规划后的文件名去匹配清单里的 `name`，匹配不上就 `continue`，该文件的镜像和校验和都不入库。下载时 `list_metalink_resources_for_file` 返回空，任务以不可重试的 `metalink_no_resources` 失败。

触发（任一即可）：

- 保存目录里已有同名文件，规划结果变成 `one (1).bin`。
- 用户在对话框里改了文件名。
- 单文件清单的名字带目录，如 `name="dir/one.bin"`。
- 名字含有会被清洗的字符。

影响：任务正常创建，随即以「没有可用的 HTTP 镜像」永久失败。

测试缺口：`metalink_engine.rs` 直接向 `metalink_resources` 写入数据，没有经过 `create_task`。

与主审计的关系：未登记。

建议：把清单内的文件标识（下标或原始名）带过规划流程，按标识匹配，不要按清洗后的名字匹配。

## 6. 其余发现

每条给出建议优先级、证据等级、位置和要点。

### 6.1 调度与生命周期

- **`R29-A03`（P2，代码确认）：重试监视器零延迟空转。** [scheduler/mod.rs:194](../src-tauri/src/scheduler/mod.rs) 用 `to_std().unwrap_or_default()` 计算延迟，截止时间已过时为零；[task_records.rs:1017](../src-tauri/src/db/task_records.rs) 的 `next_retry_after_at` 不排除已过期的行。到期的任务因槽位已满无法派发时，循环不停地查库和派发，直到有槽位空出。默认 2 个槽位加 3 个以上任务即可触发。
- **`R29-A04`（P2，代码确认）：下载时段开启时不派发排队任务。** [tasks.rs:677](../src-tauri/src/commands/tasks.rs) 的开窗分支只调用 `resume_schedule_paused_tasks`，后者只在确实恢复了任务时才派发。时段外加入的任务要等其他事件触发派发才会开始。叠加 `R29-A01` 后，被时段暂停的路径也失效。
- **`R29-A05`（P2，子审阅追踪）：可撤销的退出请求永久终止后台循环。** 更新器排空超时、安装失败或睡眠动作会把 `quit_requested` 置为 true 再置回 false，但重试监视器、时段监视器、桌面状态监视器、剪贴板监视器和浏览器桥在看到 true 时已经返回，且只启动一次。主审只核对了重试监视器的退出判断（[scheduler/mod.rs:178](../src-tauri/src/scheduler/mod.rs)）。与 `ARC-63` 关于「安装失败后恢复调度」的说法不符。
- **`R29-A06`（P3，子审阅追踪）：退出、更新、睡眠排空的任务停在 `Paused`。** 它们与手动暂停无法区分，启动时的 `reset_interrupted_tasks` 只处理 `downloading` 和 `retrying`。`auto_resume_on_startup` 的文案承诺会重新排队。是否算缺陷取决于产品定义。
- **`R29-A07`（P3，子审阅追踪）：`lifecycle_gate` 与任务锁的获取顺序相反。** `start_task` 先取任务锁再取 gate；`update_torrent_seeding` 和启动时的做种恢复先取 gate 再取任务锁，并在 BT 分片校验期间（最长 90 秒）持有。卡顿可以确定；死锁需要特定时序，没有复现。
- **`R29-A08`（P3，子审阅追踪）：准备阶段和启动阶段的失败不计入完成轮次。** [scheduler/mod.rs:539](../src-tauri/src/scheduler/mod.rs) 一带的路径既不 `record_failure` 也不调用完成判定。

### 6.2 HLS / DASH / ffmpeg

- **`R29-F06`（P2，代码确认）：`#EXTINF:-1,` 使 HLS 校验 panic。** [playlist.rs:95](../src-tauri/src/download/hls/playlist.rs) 调用 `hls_m3u8` 0.7.0，后者对时长直接执行 `Duration::from_secs_f64`，负数、`nan`、`inf` 都会 panic。这是 IPTV 列表的常见写法。下载路径有 `catch_unwind`，探测路径没有；子审阅认为探测的 IPC 调用因此不会返回，主审没有核对这一环。同一校验还会拒绝 `EXTINF` 略大于 `TARGETDURATION` 的直播列表（子审阅追踪）。
- **`R29-F07`（P2，代码确认）：直播不读 `EXT-X-DISCONTINUITY-SEQUENCE`。** [playlist.rs:192](../src-tauri/src/download/hls/playlist.rs) 每次拉取都从 0 计数，只识别 `#EXT-X-DISCONTINUITY`。去重键和文件名都含这个计数（子审阅追踪），带断点标记的分片滑出窗口后，剩余分片被当作新分片重新下载。带广告断点的录制会重复且乱序。
- **`R29-F08`（P2，子审阅本地复现）：ffmpeg 退出码是唯一的成功判定。** 任何 2xx 响应体都被接受为分片。某个分片返回 200 加 HTML 错误页时，TS 输出 150 帧中的 100 帧，fMP4 输出 50 帧，退出码都是 0，任务标记完成，暂存目录被删。这也是 `R29-F01` 没有以失败收场的原因。
- **`R29-F09`（P2，子审阅追踪）：外部轨道的 URL 末段相同时共用暂存目录。** `audio/en/prog_index.m3u8` 与 `audio/es/prog_index.m3u8` 同时选中时，后者覆盖前者的分片，输出里两条轨道内容相同。
- **`R29-F10`（P2，子审阅追踪）：外部轨道没有跨会话状态。** 直播录制暂停再恢复后，音轨只保留最后一个会话的内容；点播轨道每次恢复都整条重新下载。与 `FUN-10`（Closed）不符。
- **`R29-F11`（P2，子审阅追踪）：DASH 丢弃上层的 `BaseURL` 和继承的分段寻址。** MPD、Period、AdaptationSet 层的 `BaseURL` 被忽略；AdaptationSet 层的 `SegmentTemplate` 被丢弃，此时引擎会把 MPD 本身当作分片下载。探测不会拒绝这些清单。
- **`R29-P01`（P3，子审阅追踪）：清单可控的内存分配。** HLS 没有分片数上限，每个分片深拷贝当前的密钥和 init map；DASH 的 10 万分片上限没有考虑模板长度。
- **较小的问题（子审阅）：** 打包音频的 HLS（MP3 分片）以 `.ts` 暂存，ffmpeg 以 183 退出（已复现）；HLS 固定使用重定向后的媒体列表地址。

### 6.3 FTP / SFTP / WebDAV

- **`R29-S02`（P2，代码确认）：隐式 FTPS 的数据连接不受网络策略约束。** [ftp.rs:1514](../src-tauri/src/download/ftp.rs) 的隐式 TLS 分支没有调用 `apply_passive_proxy`，而它是 PASV 地址经过 `assert_address` 的唯一位置。恶意服务器可以让客户端向内网地址发起 TCP 连接。suppaftp 的默认行为为子审阅追踪。与 `SEC-12`（Closed）不符。
- **`R29-F12`（P2，代码确认）：WebDAV 显示名可使目录探测 panic。** [webdav.rs:657](../src-tauri/src/download/webdav.rs) 的 `percent_decode_lossy` 按字节下标切片，[webdav.rs:543](../src-tauri/src/download/webdav.rs) 把它用在原始显示名上。`%` 后两字节内出现多字节字符就会触发，例如 `100%完成.txt`。
- **`R29-S03`（P2，代码确认）：SFTP 目录候选 URL 内嵌明文密码。** [sftp.rs:1794](../src-tauri/src/download/sftp.rs) 为每个文件条目生成 `sftp://user:password@host/path`，经 IPC 传到前端，点击条目后显示在地址输入框（后一步为子审阅追踪）。与 `FUN-04`（Closed，「返回候选不含明文凭据」）不符；对应的断言只在密码为空时执行。
- **`R29-F13`（P2，代码确认）：FTP 回退到 LIST 时整行被当作文件名。** [ftp.rs:1967](../src-tauri/src/download/ftp.rs) 对不含分号的行直接返回整行。不支持 MLSD 的服务器上目录浏览不可用。现有测试断言名字「包含 `a.bin`」，整行也能通过。
- **`R29-S04`（P2，子审阅追踪）：继承的全局代理不是 SOCKS5 时 FTP 静默直连。** SFTP 在同样情况下会拒绝。界面显示已配置代理，真实 IP 却暴露给 FTP 服务器。
- **`R29-A09`（P2，子审阅追踪）：FTP 登录后的控制命令和 SFTP 认证没有超时。** NAT 静默丢弃空闲控制连接后，任务会停在 100% 的「下载中」；网络中断时暂停无法完成。`ARC-26`（Closed）只覆盖了 FTP 登录。
- **`R29-F14`（P3，子审阅追踪）：RSA 密钥使用 SHA-1 的 `ssh-rsa` 签名。** OpenSSH 8.8 及以上默认拒绝，用户只看到「SFTP 认证失败」。
- **较小的问题（子审阅）：** 调试构建通过 suppaftp 的 trace 日志记录 FTP 密码；未知大小的 FTP 任务失败后无法续传；FTP 只尝试第一个解析地址且只用 PASV。

### 6.4 BitTorrent / Metalink

- **`R29-S05`（P2，代码确认）：SOCKS5 只覆盖对等 TCP 连接和 HTTP tracker。** [bt.rs:525](../src-tauri/src/download/bt.rs) 只把代理传给 `ConnectionOptions.proxy_url`，DHT 始终启用。librqbit 中 DHT、UDP tracker 和本地服务发现都不经过代理。设置页文案（[en.ts:557](../src/i18n/locales/en.ts)）写的是 SOCKS5「也覆盖 BitTorrent」。
- **`R29-S06`（P2，子审阅追踪）：HTTP tracker 请求不经过任务网络策略。** tracker 地址由 librqbit 自己的客户端请求。`magnet:?…&tr=http://169.254.169.254/…` 可以让应用向内网或元数据地址发 GET。
- **`R29-F15`（P3，代码确认）：多文件进度按下标对应，但两边顺序不同。** [bt.rs:1866](../src-tauri/src/download/bt.rs) 把 `file_progress[i]` 对到数据库第 i 行；数据库按路径排序（[task_files.rs:81](../src-tauri/src/db/task_files.rs)），librqbit 按种子内顺序。下载期间文件显示的是别的文件的字节数，完成时会被纠正。与 `ARC-13`（Closed）的验收不符。
- **`R29-F16`（P3，子审阅追踪）：Metalink 跨镜像续传的校验不充分。** 校验判断的是「该镜像有没有校验器」，不是「磁盘上的字节是不是它写的」。镜像内容不一致且清单没有哈希时，可能发布拼接文件。与 `FUN-09`（Closed）的验收不符。
- **`R29-S07`（P3，待实测风险）：Windows 上带盘符的种子路径可能逃出输出目录。** librqbit 不拒绝含 `:` 的路径分量。没有在 Windows 上运行验证。
- **较小的问题（子审阅）：** `.torrent` 下载的读循环没有空闲超时；本地 `.torrent` 读取无上限；Metalink 的大小求和可能溢出；Metalink 文件数和镜像数没有上限。

### 6.5 浏览器集成

- **`R29-F17`（P2，代码确认）：应用内导出的扩展无法加载。** [browser.rs:1127](../src-tauri/src/commands/browser.rs) 的文件清单缺少 `capture-policy.js`，而 [background.js:2](../browser/extension-core/src/background.js) 用 `importScripts` 加载它。构建脚本的清单是完整的。
- **`R29-S08`（P2，代码确认）：被拒绝的交接仍把内嵌凭据写入数据库。** [browser_messages.rs:27](../src-tauri/src/db/browser_messages.rs) 的 `sanitize_url_for_storage` 去掉查询串和片段，不去掉 userinfo。带 `user:pass@` 的 URL 在校验失败后经 [browser.rs:494](../src-tauri/src/commands/browser.rs) 入库，密码以明文保存，并随整库备份带走。与 `SEC-06`（Closed）不符。
- **`R29-S09`（P2，代码确认加子审阅追踪）：桥接引导文件与端口占用。** 引导文件在退出时不清理（[browser_realtime.rs:471](../src-tauri/src/browser_realtime.rs)），原生宿主会读到上次运行的端口和令牌（[vibe-native-host.rs:308](../src-tauri/src/bin/vibe-native-host.rs)）。48365 被其他本地进程占用时，应用回退到临时端口，扩展可能连到占用者并把交接内容发给它。扩展不验证服务端身份。Linux 上令牌文件先以默认权限写入再改为 0400，交接目录在共享的 `/tmp` 下（子审阅追踪，内核行为没有实测）。攻击前提是同机存在其他用户。Unix 部分与 `SEC-04`（Closed）的证据不符。
- **`R29-S10`（P2，代码确认）：下载的文件不带系统隔离标记。** `src-tauri` 中没有 `quarantine`、`Zone.Identifier` 或 `LSFileQuarantineEnabled`。由本应用下载的 `.dmg`、`.pkg`、`.exe` 不会触发浏览器下载本会触发的 Gatekeeper 或 SmartScreen 检查。这是产品决策，建议明确记录或在 macOS 上启用 `LSFileQuarantineEnabled`。
- **`R29-S13`（P3，代码确认）：内网交接授权分支先于交接校验。** [browser.rs:409](../src-tauri/src/commands/browser.rs) 的分支在 `validate_handoff` 之前，且没有主机的 URL 被视为「私有」。开启 `allowIntranetHandoff` 后，`magnet:`、`file://` 和带凭据的 URL 会到达新建对话框。创建任务仍需用户点击。前端后果为子审阅追踪。
- **`R29-S11`、`R29-S12`（P3，子审阅追踪，仅捕获构建）：** WebSocket 未连接时，转发的 Cookie 经原生宿主以明文写入临时目录的交接文件；转发授权由发送方声明，应用侧显示「已禁用」时仍可能接受 Cookie。捕获功能不进入候选和发布包。
- **`R29-U01`（P3，子审阅追踪）：每次引导都会启动并聚焦应用。** 浏览器开着时退出应用，约 2 秒后会被重新拉起。
- **其他（子审阅）：** macOS 上单实例插件使用 `/tmp` 下的固定套接字名（上游设计）；Firefox 包的 manifest 只有 `background.service_worker`，可能无法加载（未验证）；令牌仍在查询串里。

### 6.6 备份恢复的较小问题

主审阅读 [backup.rs](../src-tauri/src/db/backup.rs) 时记下，均为 P3：

- `read_backup_file` 在检查魔数之前把整个文件读入内存，没有大小上限；跨卷回退的校验把源和目标各完整读入一次。
- `sqlite:{path}?mode=…` 用 `path.display()` 直接拼接，路径中含 `?`、`#` 或 `%` 时会被解析错。活动数据库的连接（[connection.rs:149](../src-tauri/src/db/connection.rs)）也是这样构造的。影响待实测。
- 预览路径把备份物化到共享临时目录下的可预测文件名。

## 7. 核对后成立的性质

以下结论来自主审和子审阅对所列范围的阅读，适用范围见[附录 C](#附录-c审阅覆盖范围)。

- **HLS、DASH、Metalink 的网络策略。** 每个派生请求都经过 `network_policy.resolve` 与 `http::send_request`，重定向逐跳重新检查，非 http(s) 和带凭据的重定向目标被拒绝，跨源时去掉敏感头。
- **ffmpeg 参数。** 只有生成的文件名进入参数和列表文件，清单里的字符串不会传给 ffmpeg。
- **AES-128。** 由媒体序号推导 IV 正确，校验 PKCS7，密钥必须为 16 字节。
- **FTP 与 SFTP 的落盘顺序（`ARC-19`）。** 每个 worker 出口都在成功刷写之后才上报偏移。
- **明文与显式 FTPS。** PASV 地址经过策略检查，数据通道与控制通道走同一个 SOCKS5 代理，证书按 URL 主机名校验，AUTH TLS 失败不会回退到明文。
- **SFTP 主机密钥。** 探测、目录探测、复核和 worker 共用一个处理器，密钥变化时失败且不重试。
- **服务器控制的文件名。** FTP、SFTP、WebDAV 中都不会进入本地路径拼接。
- **Metalink 路径穿越。** `..`、绝对路径、`:` 和空分量被拒绝；镜像只接受 http 和 https；哈希不匹配时不发布。
- **BitTorrent。** `.torrent` 的 HTTP 下载使用工厂客户端和任务策略，有 32 MiB 上限；磁力元数据 90 秒超时；会话引用计数由守卫持有；做种限制每秒检查；`FUN-33`、`FUN-35` 的限速结构完整。
- **本地桥。** 只绑定回环地址，升级前检查 Origin 白名单和令牌，消息上限 64 KiB，网页无法使用。
- **扩展。** 没有内容脚本、`externally_connectable` 或可被网页访问的资源；`onMessage` 检查发送方；弹窗和选项页只用 `textContent`。
- **交接。** 浏览器无法指定保存路径；文件名清洗两次；原生消息帧在分配前限制为 1 MiB。
- **发布门控。** 捕获开关在两侧都是编译期常量，监听器不注册，权限被剥离并经过校验。
- **调度器。** `start_task` 的槽位记账没有泄漏路径；完成轮次的标准库互斥锁不跨 await；排空超时从不被当作退出的证明。
- **凭据密钥。** 存放在系统钥匙串；测试用的环境变量只在调试构建中生效。
- **备份格式。** 清单与数据库各有校验和，写入经过临时文件、回读校验和原子替换，中断不会损坏已有备份。

## 8. 测试与审计状态的系统性问题

### R29-E03（P2）：测试夹具与真实输入的形态不同

证据等级：代码确认与子审阅追踪混合。

895 个 Rust 测试全部通过，本文的缺陷却都没有被抓到。原因集中在夹具的构造方式：

| 测试 | 夹具的做法 | 漏掉的问题 |
| --- | --- | --- |
| DASH 调用真实 ffmpeg 的测试 | 把完整的自包含 MP4 当作「分片」 | `R29-F01` |
| `fun24_padded_number_template_downloads_padded_urls` | 用了 init 加 m4s，但丢弃下载结果 | `R29-F01` |
| `directory_probe.rs` 的 LIST 回退 | 断言名字「包含 `a.bin`」 | `R29-F13` |
| `directory_probe.rs` 的凭据断言 | 只在密码为空时执行 | `R29-S03` |
| `metalink_engine.rs` | 直接向 `metalink_resources` 写入，不经过 `create_task` | `R29-F05` |
| `late_checkpoint_guard.rs`、`lifecycle_drain.rs` | 假 worker 跳过收敛 | `R29-A01` |
| `bt_file_progress_updates_are_independent_per_file` | 文件名预先排好序 | `R29-F15` |
| 所有 XML 夹具 | 不含 `&amp;` | `R29-F04` |
| HLS 外部轨道测试 | 每次只选一条音轨，单会话 | `R29-F09`、`R29-F10` |

建议：每个修复配一个输入形态真实的回归测试。DASH 和 HLS 的夹具应由 ffmpeg 实际切片生成。命令层的行为（暂停、创建）应有经过真实监督任务和创建流程的测试。

### R29-E04（P2）：主审计的状态与代码不符

证据等级：流程观察。

[附录 B](#附录-b与主审计状态不符的条目) 列出了 18 个状态为 `Closed` 或 `Fixed locally`、但本轮发现与其验收条件不符的条目。其中一部分是后续改动重新打开了缺口（`ARC-58` 之于 `FUN-37`），一部分是验收所依据的测试没有覆盖真实形态。

建议：修复前把这些条目重新打开或登记后续条目。`Closed` 的验收证据应要求至少一个经过真实输入形态的测试。

## 9. 工程与流程

### R29-E01（P1）：分支和未提交改动只存在于本机

证据等级：流程观察。

`feat/macos-adaptation` 没有上游。`fceb0c7`（17 个文件，+745 / −87）和 56 个文件的未提交改动（+1749 / −970）都只在本机，`origin/main` 停在 `74faabe`。CI 包含 macOS 的 Rust 检查，但它只在推送到主分支或开 PR 时运行，所以这些代码没有经过 CI。未提交改动比 11-12 时又多了六个文件，`R28-E02` 提到的主题混杂问题仍在。

建议：按主题拆分提交并推送，开 PR 让 CI 跑一遍。

### R29-E02（P3）：发布工作流的密钥作用域过宽

证据等级：代码确认。

- `release.yml` 与 `release-candidate.yml` 把 `TAURI_SIGNING_PRIVATE_KEY` 放在整个 job 的环境里，`pnpm install` 和所有第三方 Action 都能读到。Action 按标签引用（`R28-E05`），标签可以被上游重新指向。`pnpm-workspace.yaml` 只允许 `esbuild` 运行安装脚本，这是一个缓解因素。
- `ci.yml`、`tauri-build.yml`、`security.yml` 没有 `permissions` 块，令牌权限取决于仓库默认设置。
- `ci.yml` 用 `actions/upload-artifact@v4`，发布工作流用 `@v7`。
- Ubuntu 上 Rust 测试跑两遍：一次是 `cargo llvm-cov`，一次是 `pnpm verify:rust`。

建议：把签名密钥限定在需要它的步骤上；为三个工作流加 `permissions: contents: read`；发布相关的 Action 固定到提交哈希。

## 10. 建议处理顺序

1. **在应用里确认 `R29-A01`。** 暂停一个下载中的任务，看是否弹出「操作失败」。这一步十秒钟，能确定本文对调度器的阅读是否可靠。
2. **修 `R29-F01`、`R29-A01`、`R29-A02`、`R29-F02`、`R29-F03`。** 它们直接造成坏文件、覆盖文件或错误的关机。
3. **修 `R29-S01`。** 改为新建数据库再逐表拷贝行。
4. **统一修 `R29-F04`，再修 `R29-F05`。**
5. **推送分支（`R29-E01`），重新打开附录 B 中的审计条目（`R29-E04`）。**
6. **按 [第 8 节](#8-测试与审计状态的系统性问题) 的表格补真实形态的回归测试。**
7. **其余 P2 项按区域处理；标为「子审阅追踪」的先复核再动手。**

## 附录

### 附录 A：本轮发现一览

| 编号 | 优先级 | 证据等级 | 摘要 |
| --- | --- | --- | --- |
| `R29-F01` | P1 | 本地复现 | DASH 分片 fMP4 产出空文件却标记完成 |
| `R29-A01` | P1 | 代码确认 | 暂停正在下载的任务返回错误 |
| `R29-A02` | P1 | 代码确认 | 完成动作在等待自动重试时提前触发 |
| `R29-F02` | P1 | 代码确认 | BT 直接写入保存目录并允许覆盖 |
| `R29-S01` | P1 | 代码确认、本地复现 | 恢复备份不校验 schema 对象 |
| `R29-F03` | P1 | 代码确认 | SFTP 续传不核对临时文件 |
| `R29-F04` | P1 | 代码确认 | XML 实体未处理，URL 被截断 |
| `R29-F05` | P1 | 代码确认 | Metalink 文件名变化时丢失镜像 |
| `R29-E01` | P1 | 流程观察 | 分支和未提交改动只在本机 |
| `R29-A03` | P2 | 代码确认 | 重试监视器零延迟空转 |
| `R29-A04` | P2 | 代码确认 | 下载时段开启时不派发 |
| `R29-A05` | P2 | 子审阅追踪 | 可撤销的退出请求终止后台循环 |
| `R29-F06` | P2 | 代码确认 | `#EXTINF:-1` 使 HLS 校验 panic |
| `R29-F07` | P2 | 代码确认 | 直播不读 `EXT-X-DISCONTINUITY-SEQUENCE` |
| `R29-F08` | P2 | 子审阅本地复现 | ffmpeg 退出码是唯一的成功判定 |
| `R29-F09` | P2 | 子审阅追踪 | 外部轨道共用暂存目录 |
| `R29-F10` | P2 | 子审阅追踪 | 外部轨道没有跨会话状态 |
| `R29-F11` | P2 | 子审阅追踪 | DASH 丢弃上层 `BaseURL` 和继承寻址 |
| `R29-S02` | P2 | 代码确认 | 隐式 FTPS 数据连接不受策略约束 |
| `R29-F12` | P2 | 代码确认 | WebDAV 显示名可使探测 panic |
| `R29-S03` | P2 | 代码确认 | SFTP 候选 URL 内嵌明文密码 |
| `R29-F13` | P2 | 代码确认 | FTP LIST 回退把整行当文件名 |
| `R29-S04` | P2 | 子审阅追踪 | 全局代理非 SOCKS5 时 FTP 静默直连 |
| `R29-A09` | P2 | 子审阅追踪 | FTP 控制命令与 SFTP 认证没有超时 |
| `R29-S05` | P2 | 代码确认 | SOCKS5 不覆盖 DHT 和 UDP tracker |
| `R29-S06` | P2 | 子审阅追踪 | HTTP tracker 请求不经过网络策略 |
| `R29-F17` | P2 | 代码确认 | 应用内导出的扩展无法加载 |
| `R29-S08` | P2 | 代码确认 | 被拒绝的交接把内嵌凭据写入数据库 |
| `R29-S09` | P2 | 代码确认、子审阅追踪 | 桥接引导文件残留与端口占用 |
| `R29-S10` | P2 | 代码确认 | 下载的文件不带系统隔离标记 |
| `R29-E03` | P2 | 混合 | 测试夹具与真实输入形态不同 |
| `R29-E04` | P2 | 流程观察 | 主审计状态与代码不符 |
| `R29-A06` | P3 | 子审阅追踪 | 排空后的任务停在 `Paused` |
| `R29-A07` | P3 | 子审阅追踪 | `lifecycle_gate` 与任务锁顺序相反 |
| `R29-A08` | P3 | 子审阅追踪 | 准备和启动阶段的失败不计入完成轮次 |
| `R29-P01` | P3 | 子审阅追踪 | 清单可控的内存分配 |
| `R29-F14` | P3 | 子审阅追踪 | RSA 密钥使用 SHA-1 签名 |
| `R29-F15` | P3 | 代码确认 | BT 多文件进度错位 |
| `R29-F16` | P3 | 子审阅追踪 | Metalink 跨镜像续传校验不充分 |
| `R29-S07` | P3 | 待实测风险 | Windows 上带盘符的种子路径 |
| `R29-S11` | P3 | 子审阅追踪 | 捕获构建：转发的 Cookie 明文落盘 |
| `R29-S12` | P3 | 子审阅追踪 | 捕获构建：转发授权由发送方声明 |
| `R29-S13` | P3 | 代码确认 | 内网交接授权分支先于交接校验 |
| `R29-U01` | P3 | 子审阅追踪 | 每次引导都会启动并聚焦应用 |
| `R29-E02` | P3 | 代码确认 | 发布工作流的密钥作用域过宽 |
| 6.6 节 | P3 | 代码确认 | 备份恢复的较小问题（未单独编号） |

### 附录 B：与主审计状态不符的条目

| 主审计条目 | 登记状态 | 不符之处 | 本文编号 |
| --- | --- | --- | --- |
| `ARC-02` | Closed | BT 会覆盖保存目录里的已有文件 | `R29-F02` |
| `ARC-13` | Closed | 未排序种子的多文件进度错位 | `R29-F15` |
| `ARC-26` | Closed | SFTP 认证与 FTP 登录后的命令仍无超时 | `R29-A09` |
| `ARC-57`、`ARC-62` | Fixed locally | 收敛写入 `Paused` 使暂停命令报错 | `R29-A01` |
| `ARC-58` | Fixed locally | 等待自动重试的任务不阻止完成动作 | `R29-A02`、`R29-A08` |
| `ARC-63` | Fixed locally | 安装失败后后台循环不会恢复 | `R29-A05` |
| `FUN-04` | Closed | SFTP 候选含明文凭据 | `R29-S03` |
| `FUN-07` | Closed | 时段暂停的任务不会自动恢复 | `R29-A01` |
| `FUN-09` | Closed | 跨镜像续传可能发布拼接文件 | `R29-F16` |
| `FUN-10` | Closed | 外部轨道不支持续传 | `R29-F10` |
| `FUN-12` | Closed | 受支持的清单生成残缺文件 | `R29-F01`、`R29-F11` |
| `FUN-24` | Closed | 端到端验收未检查输出 | `R29-F01` |
| `SEC-04` | Closed | Unix 上令牌文件的创建存在权限窗口 | `R29-S09` |
| `SEC-06` | Closed | `browser_messages` 仍保存内嵌凭据 | `R29-S08` |
| `SEC-12` | Closed | 隐式 FTPS 的 PASV 地址未检查 | `R29-S02` |
| `SEC-15`、`FUN-36` | Fixed locally | 隐式 FTPS 与 BT tracker 不经过任务策略 | `R29-S02`、`R29-S06` |

另有两处是登记范围的缺口而不是状态不符：`ARC-22`（Closed）只覆盖了 DASH 的分片数上限，HLS 没有登记（`R29-P01`）；`SEC-05`（Closed）要求清零凭据缓冲区，但 FTP、SFTP、WebDAV 的目标结构把密码克隆进了普通 `String`（子审阅追踪，未单独编号）。

### 附录 C：审阅覆盖范围

| 部分 | 完整读过 | 部分读过或未读 |
| --- | --- | --- |
| 备份恢复（主审） | `db/backup.rs`、`commands/backup.rs` | `db/backup_subset.rs`、`db/restore_report.rs`、`db/task_credentials.rs` 只做了检索 |
| CI 与发布（主审） | `ci.yml`、`security.yml`、`tauri-build.yml`、`release.yml` 前 135 行 | `release-candidate.yml` 与发布脚本只做了检索 |
| 调度与生命周期 | `scheduler/mod.rs` 非测试代码、`scheduler/queue.rs`、`download/lifecycle.rs`、`db/task_state.rs`、`db/task_retry.rs`、`state_machine.rs`、`commands/tasks/actions.rs`、`commands/tasks.rs`、`commands/tasks/deletion.rs` | `lib.rs`、`download/retry.rs`、`db/task_records.rs` 为部分；`create.rs`、`query.rs` 其余部分未读 |
| HLS / DASH / ffmpeg | `hls/playlist.rs`、`hls/engine.rs`、`dash.rs`、`ffmpeg.rs` 的非测试代码，`db/hls.rs`、`db/dash.rs`、`http/request.rs` | `file_ops.rs`、`owned_fs.rs`、限速器未读 |
| FTP / SFTP / WebDAV | `ftp.rs`、`sftp.rs`、`webdav.rs`、`db/sftp.rs`、`network_policy.rs`、`ssrf.rs`、`owned_fs.rs` | 测试只看了名称和个别断言；russh 的认证状态机未读 |
| BitTorrent / Metalink | `metalink.rs`、`db/metalink.rs`、`bt.rs`、`bt_storage.rs`、`bt_seeding.rs`、`commands/tasks/deletion.rs` 的非测试代码 | 调度器对引擎结果的处理、`retry_task_with_mirror`、PERF-20 的 SQL 未读 |
| 浏览器集成 | `background.js`、`capture-policy.js`、`popup.js`、`options.js`、manifest 模板、`vibe-native-host.rs`、`browser_realtime.rs`、`commands/browser.rs`、构建与校验脚本、三个 Tauri 配置、`capabilities/default.json` | `secure_headers.rs`、Windows 与 Linux 的单实例实现未读 |
| 未覆盖 | — | `download/http/` 分段引擎、前端组件逻辑、数据库迁移、更新器、Windows 与 Linux 平台代码 |

依赖源码中核对过的部分：librqbit 9.0.1（存储、会话、连接选项）、quick-xml 0.41.0（`GeneralRef`）、hls_m3u8 0.7.0（`EXTINF` 解析）、suppaftp 10.0.2 与 russh 0.61.2（子审阅）。

# Vibe Downloader

Vibe Downloader 是一个使用 Tauri 2、React 19、TypeScript、Rust 和 SQLite 构建的桌面下载管理器。项目当前版本为 `0.5.0`，HTTP/HTTPS 是最成熟的路径；FTP/FTPS、SFTP、BitTorrent、HLS、DASH、WebDAV 和 Metalink 已有可运行入口，但成熟度和诊断覆盖不一致。

项目仍处于积极开发阶段，不是已经完整替代 IDM 的稳定成品。历史 P0 阻断已关闭，但当前仍有主工作流修复和发布验收待完成，开发和试用前请先阅读 [项目改进审计](docs/project-improvement-audit.md)。

> 本项目主要通过 AI 辅助开发。产品方向、取舍和验收由人工把关，代码和文档中的能力声明以当前实现、自动化证据和审计结论为准。

## 当前定位

Vibe Downloader 的目标是提供清晰、可靠、可诊断的大文件下载、断点续传、任务队列和浏览器交接体验，同时保持密集、安静的桌面工具界面。

当前适合：

- 开发和验证 HTTP/HTTPS 下载、分段、限速、队列和恢复逻辑。
- 试用多协议下载入口及其诊断界面。
- 参与 Tauri、Rust、React、SQLite 和 WebExtension 集成开发。

当前不适合：

- 作为唯一的生产下载工具处理不可替代文件。
- 假设所有协议与 HTTP/HTTPS 具有相同可靠性。
- 假设开发扩展中的实验能力会出现在正式商店包中。

## 已实现能力

### HTTP/HTTPS 主路径

- HEAD 探测，并在需要时回退到 Range GET。
- 已知大小、未知大小、单流和 Range 分段下载。
- 默认 16 MB 以上启用多连接，初始 4 段，可按稳定性和剩余大小动态拆分到最多 8 段。
- 暂停、继续、最多 10 次任务级瞬时故障自动重试、checkpoint 和远端 validator 校验；未知大小任务仅在 Range/validator 可验证时续传，否则从头重试。
- 429/5xx 自动重试支持 `Retry-After` 秒数和 HTTP-date，等待截止时间与重试预算持久化。
- 全局限速、逐任务限速、每主机连接槽和任务优先级。
- 请求诊断，包括 Range、If-Range、ETag、状态码、耗时和重试信息。
- 单任务 User-Agent、Referer 和受限自定义请求头；普通配置长期保留，Cookie 与 X-* 等敏感头加密并在任务启动、恢复或重试时按 24 小时 TTL 重新校验。
- 下载完成后的文件发布、打开文件和打开所在目录。

HTTP Basic Auth（`FUN-01`）、HTTP 系逐任务代理（`FUN-02`）与 DASH/FTP/SFTP 探测路径的逐任务代理（`FUN-20`）均已修复并有集成测试覆盖。

### 其他协议

| 协议 | 当前能力 | 主要边界 |
| --- | --- | --- |
| FTP/FTPS | 单文件、动态并行分段、加密凭据、目录探测（支持对话框凭据与代理）、SOCKS5 | implicit FTPS over SOCKS5 不支持（`FUN-18` 中明确记录的边界） |
| SFTP | 单文件、密码和 OpenSSH 私钥认证、加密凭据、本地临时文件续传、SOCKS5、TOFU host key 及 list/forget UI | 不支持目录递归下载 |
| BitTorrent | magnet、远程和本地 `.torrent`、多文件选择、piece/peer/DHT/做种快照、SOCKS5、ratio/时间做种限制 | tracker 为配置快照而非实时健康；做种仍占下载槽，已完成任务尚不支持重新开启或重启恢复做种 |
| HLS | 主变体选择、AES-128-CBC、EXT-X-MAP、byte range、并发分片、外部音轨/字幕、live 轮询与空闲收敛、ffmpeg MP4 remux | 不支持 SAMPLE-AES/DRM |
| DASH | 静态/VOD first-pass：单 Period、`$Number$` SegmentTemplate / SegmentList / SegmentBase、分段下载、进度监控、ffmpeg MP4 remux；任务可暂停后续传 | 明确拒绝 dynamic/live、SegmentTimeline、多 Period、未实现的模板变量（如 `$Time$`）；尚无显式语言/画质选择 |
| WebDAV | WebDAV/WebDAVS 映射、Basic Auth、Depth-1 PROPFIND（支持对话框凭据与代理）、委托 HTTP 下载 | 尚无目录递归下载，企业服务器兼容性待真实对端验收 |
| Metalink4 | 本地/远程 manifest、多文件选择、HTTP/HTTPS 镜像 failover、文件级进度、strongest-hash 与跨镜像续传校验 | 无额外登记边界（原 `ARC-24`、`ARC-25` 已修复） |

详细状态见 [协议可靠性矩阵](docs/protocol-reliability-matrix.md)。

内网目标采用按任务授权：用户明确确认后，NAS、localhost、Tailscale 等目标可以在该任务的已授权 authority 和解析地址范围内访问；未授权目标、公网跳转私网、DNS rebinding、链路本地和元数据地址仍会被拒绝。浏览器的“允许内网交接”只允许把候选交给桌面应用，不能代替任务授权。策略边界和验收状态见 [优化计划](docs/optimization-plan-2026-09-29.md) 与 [项目改进审计](docs/project-improvement-audit.md)。

### 队列、桌面与界面

- SQLite 持久化任务、文件、work unit、设置、事件、请求诊断、凭据、代理、校验和和 SFTP known hosts。
- 默认最多 2 个活动任务，可配置为 1 至 8；每主机连接上限可配置为 1 至 16。
- 下载时间窗、时间段限速和完成动作。时间窗会暂停和恢复服从计划的任务；关闭该功能会正确恢复由计划暂停的任务，且不会误恢复手动暂停的任务。
- 虚拟化任务列表、游标分页、搜索、排序、状态和多维筛选、多选、批量操作和任务重排序。
- 命令面板、任务详情、Chunks、Connections、Requests、Logs 和恢复动作。
- Recovery Center 与 Queue Center 两个专用工作区，分别处理失败恢复和队列编排；需要处理的任务集中在“需要你”视图。
- 站点规则与分类规则编辑器，含冲突分析、导入导出和 URL 试运行。
- 设置页 11 个可折叠分区，含设置搜索、环境健康检查和数据备份/校验/恢复。
- 系统托盘、通知、开机启动、关闭到托盘、剪贴板监控和启动恢复。
- 浮动状态窗口，支持球形和条形模式。
- 8 种 OKLCH 强调色，系统、亮色和暗色主题。
- 英文和简体中文为稳定语言；繁体中文、日文、韩文、俄文和西班牙文为 Beta，需手动选择。

### 浏览器集成

- Native Messaging host 和本地 WebSocket bridge。
- Chrome、Edge、Firefox、Opera 及 Chromium 系开发包。
- HTTP/HTTPS 链接的工具栏、右键菜单和 popup 手动交接。
- request ID 去重、handoff 文件、单实例转发、实时任务快照和诊断。

浏览器能力按构建 profile 区分：

- `release` 和 `candidate`：最小权限手动交接，不包含 `downloads`、`cookies`、`webRequest` 或全站 host permissions。
- `dev`：只有显式设置 `VIBE_BROWSER_EXPERIMENTAL_CAPTURE=true` 才包含自动接管和 Cookie/header 转发。
- 站点规则中的 `ask` 不会弹出确认；界面文案为「不接管/不转发（不提示）」，实际表现为被动跳过。
- Header 过期后可从浏览器重新发送并恢复到原任务（`FUN-03`）。
- WebSocket bridge 已加速率限制，Windows 引导文件权限也已收紧（`SEC-04`）。

更多说明见 [浏览器集成](docs/browser-integration.md) 和 [Header 转发](docs/browser-header-forwarding.md)。

## 当前发布阻断

初版的 6 项阶段 A 阻断（`UX-01`、`FUN-01`、`FUN-02`、`ARC-01`、`ARC-02`、`ARC-03`）、2026-08-13 复审的 6 项阻断（`ARC-19`～`ARC-22`、`SEC-01`、`SEC-02`，`ARC-19` 排空残留并入 `ARC-31`）与 2026-08-26 复审的 4 项 P0（`ARC-32`、`ARC-33`、`ARC-37`、`ARC-38`，2026-09-11 关闭）均已修复并有测试覆盖。

当前没有已登记的 Open P0。9 月评审的重试预算、BT 限速、生命周期、调度和内网信任实现均已完成本地自动化验收并保留为 Fixed locally；真实协议对端、候选安装包和跨平台操作仍需外部验收。当前状态与证据以 [项目改进审计](docs/project-improvement-audit.md) 为准。

发布稳定版本需要完成当前风险修复，并补齐三个平台的真实安装包 smoke、GUI E2E、浏览器商店身份与 OS 代码签名。

## 尚未实现或未完成验收

- 云盘解析、完整视频嗅探、云账号同步和插件协议。
- Safari WebExtension wrapper。
- 浏览器商店正式 ID、签名、审核和 capture 权限最终方案。
- 正式操作系统代码签名和 notarization。
- GUI 端到端测试、浏览器扩展行为测试和真实安装包自动化。
- 生产规模的 10k、50k 和更大任务库性能基线（本机 harness 已覆盖到 50k）。
- 真实服务器上的非 HTTP 协议验收，以及持续下载、休眠唤醒和后台恢复的实机证据。测试覆盖率产物、macOS Rust CI 与 Dependabot 已存在。

## 未签名安装包

当前 Release workflow 配置了 Tauri updater 签名，但没有 Apple Developer ID 或 Windows Authenticode 代码签名。

- macOS 可能被 Gatekeeper 拦截，需要在 Finder 中右键选择“打开”，或在“系统设置 -> 隐私与安全性”中允许。
- Windows 可能显示 SmartScreen，需要选择“更多信息 -> 仍要运行”。
- Linux 安装包同样未签名，建议校验 GitHub Release 资产的 SHA-256。

在完成三平台 candidate 升级演练前，不应把 updater 描述为已完成生产验证。详见 [发布指南](docs/RELEASE.md)。

## macOS 说明

- 最低系统版本为 macOS 11。主窗口使用 Overlay 标题栏，进入全屏后不再为红绿灯按钮预留空白。
- 菜单栏图标是模板图，会随浅色或深色菜单栏着色。左键或右键单击都会在图标下方展开托盘菜单，再次单击会关闭菜单。关闭到托盘后，点击 Dock 图标会恢复主窗口。
- 有任务处于下载或重试状态时，应用会持有 `NSProcessInfo` 活动断言，暂停 App Nap 并阻止空闲系统睡眠，但显示器仍可关闭。没有活动任务后会立即释放，可用 `pmset -g assertions` 查看。
- 完成动作“关机”通过 System Events 执行，首次使用时会请求“自动化”权限。“锁屏”不再需要“辅助功能”权限。
- 删除到废纸篓改用 `NSFileManager`，不再驱动 Finder，也不需要自动化权限。代价是 Finder 可能不提供“放回原处”。
- 浏览器检测会查找 `/Applications`、`~/Applications` 中的应用包，以及 `~/Library/Application Support` 下的配置目录。

## 本地开发

### 环境要求

- Rust stable。
- Node.js 20+，CI 使用 Node.js 22。
- pnpm 10+。
- Windows 需要 WebView2；macOS 需要 Xcode Command Line Tools。
- Linux 需要 WebKitGTK 4.1、AppIndicator、librsvg 和 patchelf。
- HLS/DASH MP4 输出需要 PATH、`VIBE_FFMPEG_PATH` 或应用设置中可用的 ffmpeg。

Ubuntu/Debian 依赖：

```bash
sudo apt update
sudo apt install -y libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev patchelf
```

安装并运行桌面开发版：

```bash
pnpm install
pnpm tauri dev
```

只运行前端浏览器预览：

```bash
pnpm dev
```

浏览器预览使用 mock 数据，不执行真实 Tauri 下载。

## 浏览器扩展开发包

普通开发包：

```bash
pnpm build:extensions
```

启用实验性自动接管和 Header 转发：

```bash
VIBE_BROWSER_EXPERIMENTAL_CAPTURE=true pnpm build:extensions
```

Windows PowerShell：

```powershell
$env:VIBE_BROWSER_EXPERIMENTAL_CAPTURE = "true"
pnpm build:extensions
```

输出位于 `browser/dist/`。正式 release profile 不允许启用实验性 capture。

## 开发命令

| 命令 | 用途 |
| --- | --- |
| `pnpm dev` | 启动 Vite 浏览器预览 |
| `pnpm tauri dev` | 启动桌面开发版 |
| `pnpm dev:tauri` | 带详细 Rust 日志启动桌面应用 |
| `pnpm typecheck` | TypeScript 类型检查 |
| `pnpm lint` | Biome lint 和格式检查，不包含类型检查 |
| `pnpm check:i18n` | 检查 7 个 locale 的 key、插值占位符和未翻译英文；CI 使用 `--stable-only`，只查 en 和 zh-CN |
| `pnpm check` | typecheck、lint 和 i18n 组合检查（别名 `check:static`） |
| `pnpm check:docs` | 文档一致性门禁：版本声明与阻断条目须与审计一致（ARC-18） |
| `pnpm test:frontend` | 运行 Vitest |
| `pnpm test:rust` | 运行 Rust 单元和集成测试 |
| `pnpm build` | TypeScript 编译和前端生产构建 |
| `pnpm specta` | 从 Rust 生成 Specta bindings |
| `pnpm check:bindings` | 检查生成 bindings 是否漂移 |
| `pnpm build:extensions` | 构建浏览器扩展 |
| `pnpm verify:extensions` | 构建并校验扩展 manifest |
| `pnpm verify:protocol-matrix` | 校验协议矩阵结构 |
| `pnpm test:release-tools` | 运行发布脚本测试 |
| `pnpm verify:frontend` | 前端完整门禁，与 CI frontend job 一一对应 |
| `pnpm verify:rust` | Rust 完整门禁（fmt、clippy `--all-targets`、`--locked` 测试） |
| `pnpm verify` | 前端 + Rust 全量门禁，与 CI 等价 |

推荐完整检查（ENG-06：此即 CI 实际执行集合，不再另行维护清单）：

```bash
pnpm verify
```

提示：若 Windows 本机在链接测试二进制时耗尽页面文件（error 1455），
用 `cargo test --locked --manifest-path src-tauri/Cargo.toml -j 2` 重试；
这只与链接阶段内存有关，与测试间干扰无关，不要用 `-j 1` 掩盖。

## 项目结构

```text
src/                         React 前端、状态管理、i18n、Tauri adapter
src-tauri/src/               Rust 后端、命令、下载引擎、数据库、事件和平台代码
src-tauri/src/db/migrations/ SQLite migration
src-tauri/src/bin/           主应用辅助二进制和 vibe-native-host
browser/extension-core/      WebExtension 共享源码和 manifest 模板
scripts/                     构建、版本、扩展和发布脚本
docs/                        当前说明、运行手册、路线图和历史审计
.github/workflows/           CI、Tauri Build 和 Release workflows
```

## 技术栈

- 桌面：Tauri 2。
- 前端：React 19、TypeScript、Zustand、Tailwind CSS 4、Radix、Motion、i18next。
- 后端：Rust、Tokio、reqwest、sqlx SQLite、tracing。
- 协议：suppaftp、russh/russh-sftp、librqbit、hls_m3u8、quick-xml、aes/cbc。
- 安全：ChaCha20-Poly1305、OS key store、SSRF 和 header allowlist。
- 类型：Specta 和 tauri-specta。
- 发布：GitHub Actions、Tauri updater 和 WebExtension packages。

## 文档

- [PRODUCT.md](PRODUCT.md)：产品定位和体验原则。
- [DESIGN.md](DESIGN.md)：设计系统和 UI 约束。
- [AGENTS.md](AGENTS.md)：代码代理必须遵守的当前项目规则。
- [docs/project-improvement-audit.md](docs/project-improvement-audit.md)：当前风险、优先级、验收和修复顺序。
- [docs/ROADMAP.md](docs/ROADMAP.md)：前向计划，不作为已实现能力清单。
- [docs/protocol-reliability-matrix.md](docs/protocol-reliability-matrix.md)：非 HTTP 协议自动化证据。
- [docs/performance-baseline.md](docs/performance-baseline.md)：性能测量方法和待填基线。
- [docs/browser-integration.md](docs/browser-integration.md)：浏览器集成和构建 profile。
- [docs/RELEASE.md](docs/RELEASE.md)：发布、签名和 updater 流程。

## License

Vibe Downloader 使用 GNU General Public License v3.0 only（`GPL-3.0-only`）。商业授权可由版权持有人另行提供。

详见 [LICENSE](LICENSE) 和 [CONTRIBUTING.md](CONTRIBUTING.md)。

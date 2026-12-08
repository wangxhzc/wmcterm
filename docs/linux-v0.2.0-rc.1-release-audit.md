# Linux v0.2.0-rc.1 发布审计

产品基线为 `dc900c8`，Linux 产品化验收基线为 `e5806f6`。本地候选覆盖 Ubuntu 22.04 x86_64 单用户。候选保留 SQLite schema 10、备份格式 1 和 IPC 1.0。生产后台派发默认关闭，每个专用 ChatGPT 账户拥有一个活动 App Server 槽位。

## 发布判定

本候选用于隔离验收。公开发布与生产推广保留两个安全阻塞项。

| 严重程度 | 发现 | 处置及放行条件 |
| --- | --- | --- |
| 阻塞，宿主 sandbox 供应链 | 宿主 Ubuntu 22.04 的 `bubblewrap 0.6.1-1ubuntu0.3` 撤回沙箱挂载阶段的符号链接修复。Runner 挂载仓库与专用账户目录，Test Recipe 也调用宿主 bubblewrap。当前探针结果覆盖已测平台行为，尚未建立此公告在全部受支持挂载形态下的安全结论 | 使用修复版并复验正式 Launcher、只读 Reviewer 和 Test Recipe。候选部署保持生产派发关闭。[Ubuntu CVE-2026-87766](https://ubuntu.com/security/CVE-2026-87766) · [USN-8779-2](https://ubuntu.com/security/notices/USN-8779-2) |
| 阻塞，内嵌终端 | 固定 Ghostty `a887df42c56f6de86c0fe6da9c4eeca37931e083` 缺少 `e257bb45e6d4d61c14eacdc717be89c6110f99ff`。固定版本的 `Screen.scrollClear` 在页面回收后重载游标，沿用原页面的样式及超链接引用。PTY 和 SSH 内容进入该 VT 解析器 | 固定包含修复的兼容版本，或验证针对固定版本的回移植，再复验终端渲染、历史、重排及 FFI。已核实 Ghostty v1.4.0 包含修复，其构建声明要求 Zig 0.17.0，当前候选的 Zig 0.15.2 与缓存未完成兼容验证。[GHSA-w9q4-5jvv-mcv4](https://github.com/ghostty-org/ghostty/security/advisories/GHSA-w9q4-5jvv-mcv4) |
| 已修复，Rust 锁定依赖 | RustSec 报告 `serde_json 1.0.151` 与 `libsqlite3-sys 0.30.1` 存在公告 | 锁定 `serde_json 1.0.157`、`rusqlite 0.41.1` 及 `libsqlite3-sys 0.39.1`。保持历史迁移。使用 RustSec 数据库提交 `b5747e8b3a855e37e7667a550df07110e553de13`，命令 `cargo-audit audit --no-fetch --db ADVISORY_DB --target-arch x86_64 --target-os linux --json`，386 个依赖，0 条 vulnerability。[RUSTSEC-2026-0649](https://rustsec.org/advisories/RUSTSEC-2026-0649.html) · [RUSTSEC-2026-0650](https://rustsec.org/advisories/RUSTSEC-2026-0650.html) · [RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459.html) |
| 后续依赖跟踪 | RustSec 另有 `ttf-parser` 维护状态、`lru` 和 `rustix` API 风险警告 | 已检查 glyphon 的缓存驱逐调用与项目源内 xattr 调用。没有本轮实际触发证据。锁文件扫描覆盖 Rust 编译依赖，系统包和静态 Ghostty 另审。[RUSTSEC-2026-0192](https://rustsec.org/advisories/RUSTSEC-2026-0192.html) · [RUSTSEC-2026-0253](https://rustsec.org/advisories/RUSTSEC-2026-0253.html) · [RUSTSEC-2026-0486](https://rustsec.org/advisories/RUSTSEC-2026-0486.html) |

Ghostty 固定提交早于公告给出的窄化超宽快照、滚动行数上限和 Kitty clipboard 三项问题的受影响起始提交。已核对上游 Git 祖先关系。终端功能回归与 RustSec 扫描无法解除已确认的 Ghostty 阻塞。[超宽快照](https://github.com/ghostty-org/ghostty/security/advisories/GHSA-jqr7-69mm-v35h) · [滚动行数](https://github.com/ghostty-org/ghostty/security/advisories/GHSA-qjfx-r533-6vx3) · [Kitty clipboard](https://github.com/ghostty-org/ghostty/security/advisories/GHSA-3r5j-c6rj-xq2v)

## Linux 功能与源码审计矩阵

历史证据及 RC 回归命令见 [任务矩阵](agent-orchestration-tasks.md)。生产准入与本机 Fake、SSE 功能验收分别记录。

| 阶段 | 已验收能力和本轮审计切面 |
| --- | --- |
| P0 | 固定 Codex 协议、宿主能力探测、Linux 单用户安全契约 |
| P1 | 同 UID IPC、持久化 Project/Worktree、外部操作意图恢复。核查 `server`、`store`、Git Worker |
| P2 | 正式 Scheduler 和 Runner、写租约与账户槽、退出对账、Transcript 和审批。核查 `scheduler`、`recovery`、`codex_launcher`、`account`、`maintenance` |
| P3 | 不可变 Diff、原生 Unified 和 Side-by-side、独立只读 Reviewer 与人审；批准绑定候选和 revision。核查 Git `diff` 与 daemon 的 `review` |
| P4 | DAG 独立 Worktree、受控 Git 提交及固定 OID 汇合、冲突续作、工件、Test Recipe、候选门控、选择性重跑与计划幂等。核查 `workflow_runtime`、`workflow_files`、`test_recipe`、`schedules` |
| P5 Linux | 双二进制安装包、用户服务、离线备份恢复、诊断和 Agent Skill。核查 `maintenance`、打包脚本及服务模板；RC 执行记录追加在下方 |

调度认领和结算事务维护资源、账户槽与写租约。旧作用域对账以进程证据为依据，保留身份或外部副作用未知的认领。候选身份由可信 Git 操作和内容哈希生成，人审检查实际测试退出、证据身份及 revision。工件按消费者范围和内容身份读取。Test Recipe 的源目录只读挂载，产物写入专用位置。周期发生记录与触发走同一事务。诊断导出服务版本、结构化状态和数值，详细项目数据通过授权业务接口查询。

## 恢复契约

离线备份包含 SQLite 业务数据、受管文件工件、快照和审查记录、完整性清单、Git 身份和受管引用记录。记录的引用用于校验原仓库。仓库对象、Worktree 文件及未提交修改由独立备份保全。普通备份排除认证目录。可选 GUI 配置按原内容归档，由操作者确认。

恢复使用原数据根目录、空数据库位置和可校验的仓库身份。恢复核查 schema、SQLite 完整性、工件校验、Git 和未决副作用，提交后暂停 Scheduler 并设置生产重新准入标记。已成功工作保留原历史，未知结果维持安全协调流程。恢复后重新检查宿主及账户，由用户显式确认生产启用。这是同数据根恢复流程，跨机器搬迁需另行验证。

## 后续平台

Windows 优先验证 GNU 构建和普通终端，后续在实际 Windows 上验证 ConPTY、Named Pipe 同用户 ACL、Job Object、路径身份和 reparse point、GPU 与安装。macOS 需要真实 macOS 和 SDK，验证终端、GPU、LaunchAgent、peer identity、APFS 路径与资源隔离。两个平台的后台 Agent 生产准入均关闭。可选 Tracker 延续原状态。

## 候选产物与最终实测

版本及依赖提交 `5bbf0c5`，最终打包基线 `4c4ad135a9fb`。两种归档内的 Release 二进制逐字节相同，也与安装后完成 P1–P4 功能回归的二进制相同。文件清单、摘要和原始证据保存在 `target/dist/v0.2.0-rc.1/`。包内许可清单包含 236 项 Linux Cargo 依赖声明，附依赖发布源提供的许可及通知文件。四个 Cargo 包未随 crate 发布独立的许可证文本，清单保留其声明。内嵌 Ghostty、字体和项目许可另附全文。公开分发前仍需复核完整第三方通知及源代码提供义务。

| 最终产物 | SHA-256 |
| --- | --- |
| `wmcterm-0.2.0-rc.1-4c4ad135a9fb-linux-x86_64.tar.gz` | `1397446adee84f6c2597d2b6d21f978e1d784f87c5dd14b20a35c3ab1743e92c` |
| `wmcterm_0.2.0-rc.1-4c4ad135a9fb_amd64.deb` | `7f49b972815abaa65d5be5daa58ec3c6e98f5da9d55c28dbf76ebbf88dfb6f6b` |

| 验证 | 命令与实际结果 |
| --- | --- |
| Rust 检查 | `cargo fmt --all -- --check`，`cargo clippy --locked --offline --workspace --all-targets -- -D warnings` 均通过。保留此前存在的 Cargo manifest 未使用依赖警告。 |
| Workspace | `cargo test --locked --offline --workspace`，506 通过、0 失败、4 个默认忽略。 |
| 两个 Release 和校验 | `WMCTERM_DIST_DIR="$PWD/target/dist/v0.2.0-rc.1" CARGO_NET_OFFLINE=true scripts/package-release.sh --linux`，构建及打包通过。`sha256sum -c` 验证最终两个包成功。Debian 版本比较通过，`0.1.1 < 0.2.0~rc.1 < 0.2.0`。 |
| Debian 系统级验收 | `scripts/orchestration-debian-smoke.sh ROOTFS BASELINE.deb CANDIDATE.deb` 通过。签名校验的 Ubuntu Base 22.04.5 amd64，隔离用户、挂载、PID、网络命名空间内执行实际 dpkg。旧包安装、截断包安装失败与原版本修复、RC 升级、`dpkg --verify`、权限和路径、二进制回滚、卸载和数据保留全部通过。普通宿主 UID 运行由已安装 unit 派生的临时 user service。安装后的 GUI 在后台 Xvfb 打开。根目录无 Rust 或 Cargo。 |
| 用户归档与备份恢复 | `python3 -Bu scripts/orchestration-package-smoke.py EXTRACTED --baseline-daemon P4_WMCTERMD` 通过。实际读取 P4 schema 10、受控升级和回滚、拒绝损坏备份、坏迁移、高版本 schema 和 Git 身份偏移。 |
| P1/P2 | `scripts/orchestration-p1-smoke.py WMCTERMD WMCTERM --p2-catalog` 与 `scripts/orchestration-runtime-smoke.py --unit UNIT --daemon WMCTERMD --cli WMCTERM --codex CODEX --gui` 通过。覆盖 IPC、Git、旧 epoch、工具文件、审批、取消、多轮及 Token 统计、SIGKILL、跨单元回收和保留历史。 |
| P3 | `scripts/orchestration-diff-smoke.py --cli WMCTERM --fixture FIXTURE --screenshots DIR` 通过。并发读取、评论、快照失效及恢复复验。另使用最终包二进制运行 `orchestration-runtime-smoke.py --review-only --review-timeout`，Reviewer 8.23 秒进入 uncertain，原作用域 3 个活动进程完成清理，租约保留，无自动批准。 |
| P4 Fake | `scripts/orchestration-workflow-smoke.py --daemon WMCTERMD --cli WMCTERM --fixture FIXTURE` 通过。覆盖 DAG、计划、Git ref 发布后崩溃、上传证据篡改、Gate 与重跑事务故障、周期回滚以及恢复。 |
| P4/P5 Release GUI 及本机 SSE | 临时用户 unit 和私有网络下运行 `scripts/orchestration-workflow-smoke.py --unit UNIT --daemon INSTALLED_DAEMON --cli INSTALLED_CLI --codex CODEX --screenshots DIR --backup-roundtrip`。串行和双写者工作流、冲突续作、选择性重跑、原生 Gate 均通过。995,328 字节 schema 10 备份恢复保留二进制工件、Test Recipe 和通过的 Review，Scheduler 保持暂停，生产要求显式启动。 |
| 原生终端回归 | 后台 Xvfb 中执行 `scripts/ui-smoke.sh`、`scripts/runtime-control-smoke.sh`、`scripts/window-state-smoke.sh`，全部通过。渲染源未变，物理 GPU 性能沿用 P5 安装包记录。 |
| 四个忽略用例 | 两个 Codex 协议用例使用 `cargo test --locked --offline -p wmcterm-codex --lib actual_codex -- --ignored --test-threads=1` 在独立网络和临时账户目录通过。两个资源与清理用例使用 `scripts/orchestration-cgroup-host.py UNIT TEST_BINARY --cpu` 在独立 systemd 用户服务通过。 |
| Windows / macOS | MinGW 默认目标宏编译新版 SQLite 时缺少 `GetTickCount64`。设置 `CFLAGS_x86_64_pc_windows_gnu=-D_WIN32_WINNT=0x0A00` 并以固定 Ghostty 源及 Zig 缓存运行 `cargo check --locked --offline --workspace --target x86_64-pc-windows-gnu` 通过。macOS 缺 SDK、目标及原生宿主，未执行编译。两者均待原生验收。 |

隔离 dpkg 初次验收发现 unit 写权限继承构建 umask，值为 0664。最终包固定 0644。Ubuntu Base 默认裁剪文档，候选验收在隔离根目录为本包启用文档路径以检查全部许可及包摘要。系统用户级服务通过临时运行时链接测试，日常服务和系统软件包保持原状态。

真实 Codex 回归服务启用 `PrivateUsers=yes`、`PrivateNetwork=yes`、`KillMode=control-group` 和 `Delegate=cpu memory pids`，模型响应由本机 SSE 提供。真实在线验收沿用 P2 已记录结果。保留现有 `v0.1.1` 标签、`release/0.1.1` 分支与全部迁移文件。

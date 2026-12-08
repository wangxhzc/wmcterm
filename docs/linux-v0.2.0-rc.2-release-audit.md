# Linux v0.2.0-rc.2 安全发布审计

历史候选保留在 [v0.2.0-rc.1 发布审计](linux-v0.2.0-rc.1-release-audit.md)。本候选基于产品提交 `4c4ad135a9fb` 和验收提交 `b5b764d`。数据库保持 schema 10，生产派发默认关闭，每个专用账户仅有一个活动 App Server。

## 修复证据和构建方式

| 问题 | 修复前 | rc.2 |
| --- | --- | --- |
| Ghostty GHSA-w9q4-5jvv-mcv4 | 固定 `a887df42c56f6de86c0fe6da9c4eeca37931e083` 的 `Screen.scrollClear` 在页面回收后继续使用上一页的样式与超链接索引 | 按上游 `e257bb45e6d4d61c14eacdc717be89c6110f99ff` 重建 cursor 的页面引用。回移植适配当前 PageList 的序号、垃圾标记以及滚动失败后的修复，归位时通过现有迁移逻辑处理仍然存活的页。保持 Zig 0.15.2、Ghostty 源码基线及 Rust FFI。[安全公告](https://github.com/ghostty-org/ghostty/security/advisories/GHSA-w9q4-5jvv-mcv4) · [上游修复](https://github.com/ghostty-org/ghostty/commit/e257bb45e6d4d61c14eacdc717be89c6110f99ff) |
| Bubblewrap CVE-2026-87766 | Ubuntu Jammy 软件源及宿主 `0.6.1-1ubuntu0.3` 撤回相关补丁 | 使用上游 `v0.13.1`。源码归档 SHA-256 `0e85c8702248b8dd64144f594147553650cdd0e4c951690345faace79c217c4d` 与官方发布页一致。0.12.0 已纳入该修复，选择 0.13.1 也纳入后续维护修正。[Ubuntu CVE](https://ubuntu.com/security/CVE-2026-87766) · [Ubuntu 回退公告](https://ubuntu.com/security/notices/USN-8779-2) · [上游发布](https://github.com/containers/bubblewrap/releases/tag/v0.13.1) |

配套 Bubblewrap 由上游未修改源码通过 Meson 和 Ninja 构建。Linux 包附实际二进制 SHA-256、对应源码归档及 LGPL 许可。Ubuntu 22.04 构建使用 GCC、系统 libc、libcap 与 libselinux 开发文件。安装路径为与 daemon 相邻的 `wmcterm-bwrap`，文件模式 0755。候选保留宿主系统包和原路径，运行时无 setuid。发行前更新固定版本时，同步核对上游安全公告、源码及二进制摘要，并重跑挂载、权限和恢复验收。

生产检查打开安装文件并验证类型、链接数、属主及权限，复制有界内容到密封的可执行 memfd，校验密封副本的 SHA-256，再运行命名空间探测。Codex Runner、Reviewer 和 Test Recipe 通过文件描述符执行验收过的密封副本。安装文件的路径替换或原地写入均无法改变该副本。Linux 需要支持可执行 memfd 及文件封印。已有 `no_new_privs`、cgroup 与挂载隔离继续生效。运行时缺失、来源不符或探测失败时拒绝生产派发。系统 `/usr/bin/bwrap` 不参与候选派发。上游另有旧 setuid 模式问题 CVE-2026-41163 与 CVE-2020-5291，配套构建的普通用户路径不使用该模式。[上游安全公告列表](https://github.com/containers/bubblewrap/security/advisories)

## 最终判定

Linux x86_64 单用户安全专项通过，可提交 v0.2.0 正式发布确认。两项原始安全阻塞均有修复及实测证据。本轮所有产物留在本地。生产后台派发默认关闭，仍须通过既有宿主、认证、网络及用户显式启用流程。

候选以 `d03d6b208898` 构建。其 `wmcterm`、`wmctermd` 和 `wmcterm-bwrap` 与完成正式集成验收的 `733c00aafe8f` 产物逐字节一致。最终打包提交补齐精确版本的静态 libcap 版权声明。两种包之间再逐件比对三个执行文件，结果一致。初始 `ab2917e540c7` 产物及校验值保留。

## Ghostty 专项

上游修复使用 `cursorPageReplaced` 重新登记样式和链接，并通过游标迁移 API 处理归位。固定版本缺少该辅助函数，现有 `startHyperlinkOnce` 已持有独立链接对象，`cursorChangePin` 可迁移两个存活页面之间的引用。回移植组合这两条现有路径，在已回收页不释放旧索引，重建存活页引用，并通过页序号与 tracked pin 标记识别池复用。该调用在正常返回和部分滚动失败后均执行。上游 `65ff54c67` 还修复后续版本引入的单行 scrollback 行数上限路径。其通用引用重建责任已在本回移植中适配，独立的行限额路径在固定版本的原生 PageList 中缺失。Rust 侧显示行限制有独立应用逻辑。检查了上游辅助函数、当前 `PageList.grow`、现有 `cursorChangePin` 及链接对象分配和释放代码。

官方提交新增的两个用例移入临时固定源码副本。适配 Zig 0.15.2 的构造器签名与固定版本的字节 scrollback 配置，保留回收前后页身份、引用计数、有效 pin 及新文本关联的原断言。两个官方用例通过。Debug、ReleaseSafe 和 ReleaseFast 各 57 项通过，证据中保留两条具体用例名称。使用的测试命令如下，`MODE` 分别取三种模式。

```bash
zig build test-lib-vt -Demit-lib-vt=true -Demit-xcframework=false -Dapp-runtime=none \
  -Doptimize=MODE '-Dtest-filter=Screen: scrollClear cursor page pruned' \
  --system ZIG_PACKAGE_CACHE --global-cache-dir GLOBAL_CACHE --cache-dir BUILD_CACHE --summary all
```

保留此前两个 99 项滚动专项和 43 项 Rust 终端测试的证据。固定上游完整 ReleaseSafe 套件另有 `PageList.zig` 的 Debug 专用完整性断言编译限制，完整套件没有计作通过。测试目标是 `test-lib-vt`，覆盖原生 VT 的 Zig 和 C API，Ghostty 桌面壳及应用自己的窗口配置不在 wmcterm 链接范围。Zig ReleaseSafe 的检查和同断言 ReleaseFast 结果分别记录。Rust FFI、Zig 版本与渲染源码保持原配置。本轮验收的终端执行文件与初始 rc.2 逐字节一致。实际 Release 构建的 Ghostty checkout 为固定提交，补丁反向校验通过，内嵌静态库由打包构建链接。补丁 SHA-256 为 `2ffed7c13720feab9286d2cc5e8a067326620e985b3681e063002bf6be3d7d42`。

## Bubblewrap 专项

使用 Ubuntu 22.04.5 x86_64、Linux `6.8.0-151-generic`、普通 UID 1000，按 `meson setup --buildtype=release -Dselinux=enabled -Dpython=/usr/bin/python3` 构建后执行 `meson compile` 和 `meson test --print-errorlogs`。补测使用隔离 Ubuntu Base 和发布包内同一运行时。原始输出保留 TAP 用例名、断言、组退出状态及各自 stdout/stderr。

| 官方组及用例 | 初始结果 | 定位及专项结果 |
| --- | --- | --- |
| `test-utils` | 通过 26 项 | 隔离复验退出 0 |
| `test-run.sh` | 宿主 Meson 通过 67 项 | 隔离 Base 的额外尝试缺少 `getpcaps`，提前退出 1。日志中的 FUSE、样本权限及 strace 错误注入跳过源于精简根目录。正式 Launcher 不用该测试所需的宿主 FUSE、整根目录可写挂载、故障注入及 getpcaps 工具，保留宿主完整运行结果 |
| `test-specifying-pidns.sh` 和 `test-specifying-userns.sh` | 各 1 项通过 | 隔离环境补齐测试专用 `/var/tmp` 后，均退出 0 |
| `test-seccomp.py` | 宿主 Meson 跳过，Python 缺少 seccomp 模块 | 从 Ubuntu 签名索引下载 `python3-seccomp`，只解包到隔离测试目录，6 项通过，退出 0 |
| `test-sandbox.py` 完整面板 | 使用发布包运行，63 通过、5 失败、1 跳过，退出 1 | 其余行记录失败和跳过范围，完整面板原结果保留 |
| `test_ro_bind_root_is_recursive` 及 `test_ro_bind_root_is_recursive_fallback` | 宿主 `statvfs` 无法进入 Docker 私有挂载，返回 EACCES | 原测试在干净 Ubuntu 根目录均通过，断言原样保留 |
| `test_tmpfs`、`test_tmpfs_perms`、`test_tmpfs_size` | Python helper 断开。跟踪其中一项显示断言前 SIGSEGV，进程退出 139 | `tests/test-sandbox.py` 的 `_statfs_type` 用 16 字节 ctypes 缓冲区调用需要完整 `struct statfs` 的 libc。x86_64 宿主的该结构为 120 字节。独立 C 检查用系统头文件，为相同发布二进制验证 tmpfs 类型、挂载安全标志、0700、64 KiB 限额和可写性，全部通过。官方 3 项保留框架失败状态 |
| `test_dev_bind_dir` | 直接宿主通过，隔离根目录额外测试失败 | 外层隔离挂载已有 nodev，官方断言要求清除。未调整外层安全标志。正式 Launcher 使用固定 `--dev /dev`，无用户自选设备目录挂载 |
| `test_mqueue` | 上游以 mqueue 在当前 user namespace 不可用为由跳过 | Runner、Reviewer 和 Test Recipe 使用 stdin/stdout、普通 CPU/内存/进程控制和产品 IPC。该资源未纳入产品挂载契约 |
| `test_proc_symlink_escape_blocked`、`test_proc_symlink_escape_blocked_fallback`、`test_bind_to_symlink_dest_fails` 及文件版本 | 通过 | 宿主和干净根目录均使用官方未变更断言复验。包括符号链接越界拒绝、回退路径及宿主合成目录无副作用。与 CVE-2026-87766 的挂载边界直接相关 |

版本来源分两层验证。官方源码归档 SHA-256 与包内原始归档一致。独立临时密钥环验证上游 `v0.13.1` Git 标签签名，有效指纹 `252C6FEA78A69D3BC0AD458A616C5BDC0C29AB04`，指向 `362936aea0d5c6e70f7af75d2d44b5a914cb4ba2`。归档内 58 个 Git 跟踪文件与签名标签逐个 blob 匹配。该签名属于 Git 标签，归档使用发布方公布的 SHA-256 独立校验。运行时的 SHA-256 为 `ad25bd7709c395ff8aee57fd8e1e247d4d26e9a9ca90fc1f65a9b23f6cb4c4b3`，权限 0755，动态依赖为系统 libc 和 libselinux。静态链接的 libcap 来自 Ubuntu `1:2.44-1ubuntu0.22.04.3`，两种候选包均含该版本的原始版权声明、上游 Bubblewrap 源码及许可证。

生产检查拒绝缺失文件、系统运行时替换、符号链接和宽权限。单元测试进一步确认在校验后改写原文件时，密封快照仍为既有已验证字节且写入被拒绝。包内 `wmctermd doctor` 使用密封运行时完成 user、PID、IPC 和网络 namespace 探测。本轮 Linux 6.8 可执行 memfd 通过。执行型 memfd 被宿主禁用或内核不支持时，诊断报告阻塞。

## 最终安装与运行

- `cargo fmt --all -- --check`、Clippy、两个 Release 构建和 Workspace 测试通过。Workspace 为 507 通过、0 失败、4 个默认忽略。既有忽略用例的 2 个本机 Codex 协议及 2 个 cgroup 专项证据保留。
- 正式安装产物使用私有网络、本机 SSE 和带 CPU、Memory、PIDs 委托的用户级单元复验。单 Agent、正向受限审批、凭据和业务数据隔离、多轮、取消、超时、清场、租约恢复及跨单元重启通过。并行写者、只读 Reviewer、Test Recipe、候选工件、人工 Gate、受影响故障矩阵和 GUI 通过。最终包单独复验 Reviewer 挂起，8.22 秒进入 uncertain，清理 3 个活动进程，保留租约，未产生审批。测试不接触真实凭据、项目或在线模型。
- 最终 Debian 候选通过隔离 `dpkg` 安装、摘要、权限、损坏安装恢复、rc.1 至 rc.2 升级、二进制回滚、卸载与数据保留。最终用户归档通过安装、P4 schema 10 读入、备份恢复、二进制回滚和损坏备份拒绝。保持 rc.1 至 rc.2 原用户归档升级证明。
- 原有 P1–P4、UI、Runtime Control、Window State、GPU 渲染与 RC 历史证据适用于未变更的路径。固定性能标准保留。本轮安全代码位于后台启动及诊断路径，终端渲染二进制相同。

| 最终文件 | SHA-256 |
| --- | --- |
| `wmcterm-0.2.0-rc.2-d03d6b208898-linux-x86_64.tar.gz` | `c7998bb5fb986859a7a17613dda32ae406f6488c943d47628e25e80cbf3e3a95` |
| `wmcterm_0.2.0-rc.2-d03d6b208898_amd64.deb` | `debf910a224f8c156d302bb4f51cd925e6874b82205a5e3a478acc1f98ba5cf9` |

剩余事项为 Bubblewrap 上游 Python ABI 修复跟踪、Linux 6.8 以外的宿主资格验证，以及下一次依赖更新的常规审核。数据库迁移 0001 至 0010 按字节与 rc.1 一致。发布标签和历史分支保持原样。

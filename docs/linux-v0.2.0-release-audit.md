# Linux v0.2.0 正式预览版发布审计

本地构建以 `d03d6b208898` 为最终安全候选产品基线，沿用 `2baa490` 的安全验收证据。正式版改动版本、发布文档和安装测试支持。安全机制、业务代码和迁移 0001 至 0010 沿用候选基线。SQLite schema 10、备份格式 1、IPC 1.0。

| 专项 | 正式发布边界 |
| --- | --- |
| Ghostty | 固定 libghostty-vt 源码 `a887df42c56f6de86c0fe6da9c4eeca37931e083`，回移上游 `e257bb45e6d4d61c14eacdc717be89c6110f99ff` 的清屏游标引用修复，Zig 0.15.2。候选的两条上游回归断言在 Debug、ReleaseSafe 和 ReleaseFast 均通过。[安全公告](https://github.com/ghostty-org/ghostty/security/advisories/GHSA-w9q4-5jvv-mcv4) |
| Bubblewrap | 上游 0.13.1，签名标签指向 `362936aea0d5c6e70f7af75d2d44b5a914cb4ba2`，发布源码归档 SHA-256 `0e85c8702248b8dd64144f594147553650cdd0e4c951690345faace79c217c4d`。包内执行文件通过校验后的密封副本运行。官方符号链接越界用例通过。三个 tmpfs Python 框架失败有独立 C 验证通过证据，官方失败保留。[上游发布](https://github.com/containers/bubblewrap/releases/tag/v0.13.1) |
| 支持范围 | Linux 单用户 P0–P4 已完成，P5 Linux 产品化通过。后台默认关闭，显式启用并通过宿主、账户、路由和资源准入。各专用 ChatGPT 账户一个活动 App Server，多 Agent 受 Provider 和账户容量约束。Windows GNU 交叉编译是历史构建记录，Windows/macOS 原生及后台能力待验。Tracker 待实施。 |
| 持久与恢复 | 业务库、工件及 Git 身份和 ref 记录入备份。仓库对象、Worktree 文件、未提交修改由独立存储备份保留。凭据默认排除。恢复后 Scheduler 暂停，生产重新确认。 |

[最终候选安全审计和原始测试范围](linux-v0.2.0-rc.2-release-audit.md)

## 正式版实测

产品提交 `c17767c46d6425656eef35f88b60f4adde118066`。Workspace 16 个项目包均为 `0.2.0`。两个实际 Release 二进制及 Debian 元数据均返回 `0.2.0`。GUI RPC 和终端环境变量沿用同一 Workspace 版本，systemd 模板保持版本无关并指向安装后的 daemon。包内 `BUILD_ID` 为 `0.2.0-c17767c46d64`。两个安装包的三个执行文件逐字节一致。

| 验证 | 实测结果 |
| --- | --- |
| Rust | `cargo fmt --all -- --check`、`cargo clippy --locked --offline --workspace --all-targets -- -D warnings`、`cargo test --locked --offline --workspace` 通过。Workspace 507 通过、0 失败、4 个默认忽略。四个宿主用例沿用 rc.2 已通过证据。Clippy 保留既有 Cargo manifest 未使用依赖警告。 |
| Release | `scripts/package-release.sh --linux` 以固定 Bubblewrap 源码归档、临时 Ubuntu Meson/Ninja/libcap 构建环境及已验证 Zig 0.15.2 缓存构建两个 Release 二进制。包内第三方声明包括 Bubblewrap 对应源码及静态 libcap 版权材料。 |
| 安装与回滚 | `scripts/orchestration-debian-smoke.sh ROOTFS BASELINE.deb RELEASE.deb` 在隔离 Ubuntu Base 中使用真实 dpkg，通过旧版安装、截断包失败恢复、rc.2 至 0.2.0 升级、文件校验、回滚、卸载和数据保留。安装的 Release GUI 在后台 Xvfb 打开。由已安装 systemd 模板派生的临时普通用户服务启动、停止及重启通过。 |
| 用户级归档与业务数据 | `scripts/orchestration-package-smoke.py EXTRACTED --baseline-daemon RC2_WMCTERMD` 通过旧库读取、备份恢复、损坏备份拒绝和 GUI 配置保留。另以两份真实归档执行 rc.2 安装、0.2.0 升级、项目记录查询、rc.2 回滚和保留 SQLite 的卸载。各阶段服务均报告 `agent_execution_enabled=false`。 |
| Ghostty | 实际 Release 缓存中的固定源码提交和补丁反向校验通过。检查二进制采用静态 libghostty-vt，包内补丁与源码一致。正式版 VT dump 通过真实 PTY 的 ANSI 样式和中文文本验证。内存专项沿用 rc.2 的官方断言证据。 |
| Bubblewrap | 两包的 `wmcterm-bwrap` 与最终 rc.2 包逐字节一致，SHA-256 `ad25bd7709c395ff8aee57fd8e1e247d4d26e9a9ca90fc1f65a9b23f6cb4c4b3`。正式 `wmctermd doctor` 通过命名空间探测。实际 `check-production` 拒绝缺失运行时、系统 Bubblewrap 符号链接、系统 Bubblewrap 字节替换和可写权限异常。Workspace 的密封文件测试验证原文件改写不影响已校验的执行副本。 |

两项安全专项和原有 P0–P5 Linux 功能路径沿用 RC 证据。正式版验收使用独立 Git 仓库、Ubuntu 根目录和用户数据目录。保留现有交互式 Codex 凭据、宿主 Bubblewrap 和系统配置。

| 最终产物 | SHA-256 |
| --- | --- |
| `wmcterm-0.2.0-c17767c46d64-linux-x86_64.tar.gz` | `507f42e8ef0dd9c9aaf696ef791123ed57a6cecf518bb0905aad6a22ec8ce715` |
| `wmcterm_0.2.0-c17767c46d64_amd64.deb` | `b6c65fbffa7a92de96239f6269efe5c414234795f3b720658efd1713b80f8abf` |

## 公开发布命令

建议使用指向产品构建提交的注解标签 `v0.2.0`，GitHub Release 标题为 **wmcterm v0.2.0 · Linux 单用户平台预览版**。本地 `target/dist/v0.2.0` 中的 `GitHub-Release-v0.2.0.md` 提供可直接提交的正文。正式执行以下命令前先取得公开发布确认。

```bash
dist="$PWD/target/dist/v0.2.0"
build=c17767c46d64
archive="wmcterm-0.2.0-$build-linux-x86_64.tar.gz"
deb="wmcterm_0.2.0-${build}_amd64.deb"
files="wmcterm-0.2.0-$build-linux-x86_64.files.txt"
evidence="wmcterm-v0.2.0-$build-validation-evidence.tar.gz"

(cd "$dist" && sha256sum -c SHA256SUMS)

git tag -a v0.2.0 c17767c46d6425656eef35f88b60f4adde118066 -m "wmcterm v0.2.0 Linux single-user preview"
git push origin refs/tags/v0.2.0

gh release create v0.2.0 --verify-tag --draft \
  --title "wmcterm v0.2.0 · Linux 单用户平台预览版" \
  --notes-file "$dist/GitHub-Release-v0.2.0.md" \
  "$dist/$archive" "$dist/$archive.sha256" "$dist/$deb" "$dist/$deb.sha256" \
  "$dist/$files" "$dist/SHA256SUMS" "$dist/$evidence" \
  "$dist/$evidence.sha256" "$dist/linux-v0.2.0-release-audit.md" "$dist/CHANGELOG.md" \
  "$dist/GitHub-Release-v0.2.0.md"

# 核对草稿的文件及发布范围后执行公开发布。
gh release edit v0.2.0 --draft=false
```

本轮已完成本地发布准备。远程发布操作等待用户确认。正式的构建审计和执行日志作为外部证据随发布产物提供。

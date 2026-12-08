# Linux v0.2.0-rc.2 安全发布审计

历史候选保留在 [v0.2.0-rc.1 发布审计](linux-v0.2.0-rc.1-release-audit.md)。本候选基于产品提交 `4c4ad135a9fb` 和验收提交 `b5b764d`。数据库保持 schema 10，生产派发默认关闭，每个专用账户仅有一个活动 App Server。

## 修复证据和构建方式

| 问题 | 修复前 | rc.2 |
| --- | --- | --- |
| Ghostty GHSA-w9q4-5jvv-mcv4 | 固定 `a887df42c56f6de86c0fe6da9c4eeca37931e083` 的 `Screen.scrollClear` 在页面回收后继续使用上一页的样式与超链接索引 | 按上游 `e257bb45e6d4d61c14eacdc717be89c6110f99ff` 重建 cursor 的页面引用。回移植适配当前 PageList 的序号、垃圾标记以及滚动失败后的修复，归位时通过现有迁移逻辑处理仍然存活的页。保持 Zig 0.15.2、Ghostty 源码基线及 Rust FFI。[安全公告](https://github.com/ghostty-org/ghostty/security/advisories/GHSA-w9q4-5jvv-mcv4) · [上游修复](https://github.com/ghostty-org/ghostty/commit/e257bb45e6d4d61c14eacdc717be89c6110f99ff) |
| Bubblewrap CVE-2026-87766 | Ubuntu Jammy 软件源及宿主 `0.6.1-1ubuntu0.3` 撤回相关补丁 | 使用上游 `v0.13.1`。源码归档 SHA-256 `0e85c8702248b8dd64144f594147553650cdd0e4c951690345faace79c217c4d` 与官方发布页一致。0.12.0 已纳入该修复，选择 0.13.1 也纳入后续维护修正。[Ubuntu CVE](https://ubuntu.com/security/CVE-2026-87766) · [Ubuntu 回退公告](https://ubuntu.com/security/notices/USN-8779-2) · [上游发布](https://github.com/containers/bubblewrap/releases/tag/v0.13.1) |

配套 Bubblewrap 由上游未修改源码通过 Meson 和 Ninja 构建。Linux 包附实际二进制 SHA-256、对应源码归档及 LGPL 许可。Ubuntu 22.04 构建使用 GCC、系统 libc、libcap 与 libselinux 开发文件。安装路径为与 daemon 相邻的 `wmcterm-bwrap`，文件模式 0755。候选保留宿主系统包和原路径，运行时无 setuid。发行前更新固定版本时，同步核对上游安全公告、源码及二进制摘要，并重跑挂载、权限和恢复验收。

生产检查打开安装文件并验证类型、链接数、属主及权限，复制有界内容到密封的可执行 memfd，校验密封副本的 SHA-256，再运行命名空间探测。Codex Runner、Reviewer 和 Test Recipe 通过文件描述符执行验收过的密封副本。安装文件的路径替换或原地写入均无法改变该副本。Linux 需要支持可执行 memfd 及文件封印。已有 `no_new_privs`、cgroup 与挂载隔离继续生效。运行时缺失、来源不符或探测失败时拒绝生产派发。系统 `/usr/bin/bwrap` 不参与候选派发。上游另有旧 setuid 模式问题 CVE-2026-41163 与 CVE-2020-5291，配套构建的普通用户路径不使用该模式。[上游安全公告列表](https://github.com/containers/bubblewrap/security/advisories)

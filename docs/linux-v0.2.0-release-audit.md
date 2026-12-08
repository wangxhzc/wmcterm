# Linux v0.2.0 正式预览版发布审计

本地构建以 `d03d6b208898` 为最终安全候选产品基线，沿用 `2baa490` 的安全验收证据。正式版改动版本、发布文档和安装测试支持。安全机制、业务代码和迁移 0001 至 0010 沿用候选基线。SQLite schema 10、备份格式 1、IPC 1.0。

| 专项 | 正式发布边界 |
| --- | --- |
| Ghostty | 固定 libghostty-vt 源码 `a887df42c56f6de86c0fe6da9c4eeca37931e083`，回移上游 `e257bb45e6d4d61c14eacdc717be89c6110f99ff` 的清屏游标引用修复，Zig 0.15.2。候选的两条上游回归断言在 Debug、ReleaseSafe 和 ReleaseFast 均通过。[安全公告](https://github.com/ghostty-org/ghostty/security/advisories/GHSA-w9q4-5jvv-mcv4) |
| Bubblewrap | 上游 0.13.1，签名标签指向 `362936aea0d5c6e70f7af75d2d44b5a914cb4ba2`，发布源码归档 SHA-256 `0e85c8702248b8dd64144f594147553650cdd0e4c951690345faace79c217c4d`。包内执行文件通过校验后的密封副本运行。官方符号链接越界用例通过。三个 tmpfs Python 框架失败有独立 C 验证通过证据，官方失败保留。[上游发布](https://github.com/containers/bubblewrap/releases/tag/v0.13.1) |
| 支持范围 | Linux 单用户 P0–P4 已完成，P5 Linux 产品化通过。后台默认关闭，显式启用并通过宿主、账户、路由和资源准入。各专用 ChatGPT 账户一个活动 App Server，多 Agent 受 Provider 和账户容量约束。Windows GNU 交叉编译是历史构建记录，Windows/macOS 原生及后台能力待验。Tracker 待实施。 |
| 持久与恢复 | 业务库、工件及 Git 身份和 ref 记录入备份。仓库对象、Worktree 文件、未提交修改由独立存储备份保留。凭据默认排除。恢复后 Scheduler 暂停，生产重新确认。 |

[最终候选安全审计和原始测试范围](linux-v0.2.0-rc.2-release-audit.md)

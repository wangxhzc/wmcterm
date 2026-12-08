# wmcterm v0.2.0 · Linux 单用户平台预览版

这是 wmcterm AI Agent 工程平台的首个正式预览版本，发布目标为 Linux x86_64，验收环境为 Ubuntu 22.04.5。两个安装包均包含原生 GPU 终端、独立用户级 daemon、桌面入口、用户服务模板、Agent Skill、第三方许可及依赖清单。两个二进制和 Debian 元数据均使用版本 `0.2.0`。

- **项目与运行**：注册项目、创建受管 Git Worktree、后台运行 Codex Task，查看 Transcript、处理请求并协调异常。
- **工作流与审查**：五角色串行工作流、独立 Worktree 并行编排、UTC 周期调度、工件传递、受控 Git 汇合、Test Recipe、冻结 Diff、只读 AI Reviewer 及人工 Gate。
- **生产边界**：后台派发默认关闭。普通用户在能力检查通过后显式启用。每个专用 ChatGPT 账户最多一个活动 App Server。多 Agent 并行受 Provider 能力及账户容量约束。本机 SSE 覆盖独立 Runner 并行。
- **支持范围**：Linux 单用户 P0–P4 已完成，P5 Linux 产品化通过。Windows GNU 有交叉编译记录，Windows 与 macOS 原生运行及后台 Agent 准入尚未验收。外部 Tracker 尚未实现。

## 安全与兼容性

Ghostty 滚动清屏内存安全修复回移至固定的 libghostty-vt。包内 Bubblewrap 0.13.1 来自校验过的上游源码，以普通用户身份运行。daemon 校验并执行密封副本，运行时缺失、替换、权限异常或宿主探测失败时关闭派发。系统 Bubblewrap 保留原有路径。

RC 安全审计保留三个 Bubblewrap 上游 Python tmpfs 框架失败记录。独立 C 验证已经通过。已确认的宿主范围为 Ubuntu 22.04.5、Linux 6.8。生产还需要专用 Codex 0.174.0、systemd 用户服务、控制器委托及受信模型路由。详见包内及仓库的 [安全审计](../../docs/linux-v0.2.0-release-audit.md)。

## 安装、升级和恢复

1. 将包与对应 `.sha256` 放在同一目录，运行 `sha256sum -c` 校验。用户级归档使用 `./manage.sh install`，可选 `./manage.sh install-service`。Debian 使用 `sudo apt install ./<package>.deb`。
2. 运行 `wmctermd doctor`。通过 `systemctl --user start wmctermd.service` 启动服务，使用 `wmcterm service status` 查询。用户私有数据与账户由应用目录保管。
3. 升级前停止服务并备份。用户归档用新版本的 `./manage.sh upgrade BACKUP_DIRECTORY`，Debian 用本地包升级。二进制回滚使用上一兼容版本，必要时恢复匹配的数据库备份。卸载保留用户数据及专用认证目录。
4. 业务备份覆盖 schema 10 的 SQLite、受管工件及 Git 身份和引用记录，备份格式为 1。Git 仓库对象、Worktree 文件与未提交修改需独立备份。普通备份排除认证凭据。恢复要求原数据根与可校验的 Git 身份，结束后 Scheduler 暂停，生产启动需要重新确认。

[完整安装、账户配置和运维说明](../../README.md#linux-release-installation-and-administration)

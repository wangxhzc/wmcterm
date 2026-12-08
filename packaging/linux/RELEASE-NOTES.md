# wmcterm v0.2.0-rc.2 · Linux x86_64

本地发布候选以 Ubuntu 22.04 为验证环境，提供原生 GPU 终端、独立用户级 daemon、项目与 Git Worktree、单 Agent、五角色串行工作流、并行编排、工件、项目 Test Recipe、不可变 Diff、代码审查和人工 Gate。真实生产 ChatGPT 每个专用账户有一个活动 App Server 槽位。本机 SSE 佐证并行 Runner 能力。

| 组件 | 版本或范围 |
| --- | --- |
| Linux 二进制 | `wmcterm 0.2.0-rc.2` 和 `wmctermd 0.2.0-rc.2` |
| Debian 包版本 | `0.2.0~rc.2` |
| 数据与服务协议 | SQLite schema 10，备份格式 1，IPC 1.0 |
| Codex | 固定 0.174.0，独立 `CODEX_HOME`、普通 UID 和 cgroup v2 |
| Windows、macOS | 后台 Agent 生产准入关闭 |

两个包均包含 Release 二进制、桌面资源、用户服务、Agent Skill、变更记录和许可证。外部 `.sha256` 校验下载文件，tar.gz 的 `SHA256SUMS` 校验安装输入，Debian 使用 `dpkg --verify wmcterm` 校验已安装文件。依赖锁文件和第三方许可清单随包提供。运行已安装的程序使用系统 libc、GPU 驱动及桌面会话。Git 支持项目操作，Python 3 用于集成安装辅助脚本。

用户级归档使用 `./manage.sh install` 和可选的 `./manage.sh install-service`。Debian 支持 `apt install ./<package>.deb`。两种方式均由用户显式启动 daemon。升级前停止用户服务并备份。卸载保留应用数据、Git 工作区和专用认证配置。恢复需要原数据路径和可识别的原 Git 仓库，结果包含暂停状态和生产重新准入标记。另备份仓库对象和 Worktree 文件。详见随包 `README.md`。

候选生产派发默认关闭。Ghostty 补丁回移至固定终端源码。两个包附带从已校验上游源码构建的 Bubblewrap 0.13.1、许可、对应源码归档和摘要；诊断检查实际运行时。daemon 对运行时身份、摘要或宿主探测失败封闭处理。发布审核和验收范围见随包审计。诊断日志通过用户 systemd journal 管理，数据保留依照既有 Transcript、工件和未决证据策略。

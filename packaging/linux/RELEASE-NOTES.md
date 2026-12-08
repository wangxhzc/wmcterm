# Linux 发布候选说明

## 验收环境和兼容性

| 组件 | 支持及验证范围 |
| --- | --- |
| Linux x86_64 | Ubuntu 22.04.5 LTS。桌面入口由系统运行，终端采用原生 wgpu。命令行和 daemon 可在无桌面环境运行 |
| daemon 数据 | SQLite schema 1–10 可由当前 daemon 向前迁移。P4 和本候选均写入 schema 10。备份格式 1 |
| daemon IPC | 协议 1.0，同一 Linux UID |
| 后台 Provider | 生产使用固定 Codex 0.174.0、专用账户、bubblewrap、systemd 用户级服务和 cgroup v2 |
| Windows / macOS | 既有终端平台路径保留。P5 后台服务、平台沙箱和原生安装验收分别跟踪 |

## 文件及依赖

发布包提供 `wmcterm`、`wmctermd`、桌面入口、图标、用户服务模板、安装脚本、Agent Skill、依赖锁文件和 `SHA256SUMS`。Ubuntu 22.04 构建使用系统 libc、libgcc、GPU 驱动、桌面会话和字体。Git 是项目与 Worktree 前置依赖。生产后台运行需要 bubblewrap、满足委托条件的 systemd 用户服务和官方 Codex。使用 Skill 安装辅助脚本时需要 Python 3。应用许可为 MIT 或 Apache-2.0，第三方依赖版本以包内 Cargo.lock 为准，第三方组件沿用各自许可。

外部 `.sha256` 用于校验下载内容。包内摘要用于校验安装文件。公开发行和签名由正式发布流程管理。

## 管理变更

- 用户级安装使用版本目录和原子发布指针。升级前备份应用数据库，卸载保留数据、认证、配置和回滚版本。
- 备份记录持久化数据、Git 身份和受管引用信息。原始仓库、Worktree 文件及 Git 对象由用户的存储备份管理。
- 恢复执行数据库、工件和 Git 核查，恢复后 Scheduler 暂停。
- 结构化诊断输出服务版本和数值统计，详细业务查询继续使用对应 CLI。
- 服务日志进入 systemd journal，模板配置速率限制。轮转及保留空间由宿主 journald 策略管理。

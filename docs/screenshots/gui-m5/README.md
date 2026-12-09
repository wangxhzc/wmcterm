# M5 Release 界面截图

截图由源码 `1ce0175e568f` 的原生 Release GUI 生成。项目、审批、工作流、工件和账户连接配置来自隔离 fixture。Xvfb 固定 DPI 用于交互检查，物理 GPU 帧数据另存于基准记录。

![主界面、任务、DAG、并排 Diff 和 Runtime](overview.jpg)

| 页面 | 截图 |
| --- | --- |
| 主窗口和 Project | [Workspace](project/01-workspace-en.png) · [概览](project/02-project-overview-en.png) · [独立命令面板](project/03-project-command-palette-en.png) · [中文 Project](project/12-project-overview-zh-CN.png) |
| 日常管理 | [注册](project/04-registration-en.png) · [设置](project/10-project-settings-en.png) · [任务](project/05-task-list-en.png) · [草稿](project/06-draft-en.png) · [修订冲突](project/22-task-draft-revision-conflict-en.png) · [Worktree](project/07-worktrees-en.png) |
| 执行 | [历史](execution/01-execution-history.png) · [DAG](execution/02-workflow-dag.png) · [节点](execution/03-workflow-node.png) · [Run 与 Transcript](execution/04-run-transcript.png) · [测试报告](execution/15-candidate-test-artifact.png) · [二进制文件工件](execution/17-binary-file-artifact.png) · [Codex 待审批](execution/16-codex-pending-approval.png) |
| 审查 | [Unified](execution/09-unified-patch.png) · [Side-by-side](execution/10-side-by-side-patch.png) · [Review](execution/07-review.png) · [Gate](execution/06-human-gate.png) · [选择性重跑](execution/11-selective-retry-preview.png) |
| 定义与运维 | [Agent](management/01-agent-effective-preview.png) · [Workflow](management/03-workflow-compiled-dag.png) · [Test Recipe](management/05-test-recipe-preview.png) · [Schedule](management/07-schedule-preview.png) · [Runtime](management/12-runtime-control-restored.png) · [Codex 连接](management/11-codex-connection.png) |
| 窄窗、高 DPI 和离线 | [窄窗](project/09-project-narrow-en.png) · [侧栏收起](project/08-project-sidebar-collapsed-en.png) · [离线](project/13-project-offline-zh-CN.png) · [100%](project/18-project-100-percent-en.png) · [125%](project/19-project-125-percent-en.png) · [150%](project/17-project-150-percent-en.png) · [200%](project/20-project-200-percent-en.png) · [Intel Vulkan 实时切换至 150%](project/21-project-live-150-percent-en.png) |

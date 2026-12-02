# Claude Code 与 ACODE 接口矩阵

C 是 ACODE 客户端和项目执行端。Y 是 ASAS 服务端和 Claude Code 引擎宿主。用户在 C 的 VS Code 或未来的 ACODE 桌面版发任务。Y 的 Claude Code 发出工具请求，C 的 ACODE Worker 核验请求、按现有策略向用户请求批准、执行并返回回执。项目路径、终端和 VS Code 均归 C 管理。

## 协议和会话

| 层 | 接口或数据 | 方向 | 用途与实际状态 |
| --- | --- | --- | --- |
| NOVONET | NovoRUDP 优先，经现有认证和选路；仅在策略允许时使用备用载体 | C ↔ Y | ASAS 复用原网络。Tailscale SSH 属于安装和诊断入口。 |
| ASAS 登录 | NOVONET 会话、UCA 用途授权、一次性设备持钥挑战、服务与设备绑定 | C ↔ Y | 保留当前授权、撤销和代次校验。两端注册已获节点预检，仍待原链终局及 C → Y 用途授权。 |
| ASAS 业务流 | `NVASAS01`；`capabilities`、`submit`、`events`、`result`、`cancel` | C ↔ Y | 拉取引擎和模型能力；提交任务、按序追踪事件、返回工具回执及取消。 |
| 会话和请求 | `sessionId`、`taskId`、`projectId`、`workerNodeId`、`model`、`reasoningEffort`、`enginePermissionMode` | C → Y | 以认证客户端和项目绑定 ASAS 会话。Y 记录独立的 Claude 原生会话 ID，支持恢复。 |
| 工具请求 | AOEM Tool Contract v1，其中 `taskId/callId` 关联工具事件和回执 | Y → C → Y | C 保存已执行回执。连接中断或结果不确定时查看原任务，避免重复执行。 |
| 引擎接口 | Claude Agent SDK 调 Y 本机官方 Claude Code，SDK 内注册 `acode` MCP Server | Y 内部 | Claude 调用 `mcp__acode__*`；命名空间由 Y 适配为约定的 ACODE 工具。 |

ASAS 事件包括 `started`、`text`、`tool`、`tool_result`、`completed`、`failed`、`cancelled` 和 `needs_recovery`。桌面版可用同一套事件显示输出、工具结果和任务状态。用户批准和执行结果由 C 确认。

## C 端工具

Claude 看到的工具全名为 `mcp__acode__` 加下表名称。会话只暴露协商过的工具。计划模式只暴露允许的只读工具。
Y 的 SDK 工具许可允许发出协商范围内的请求。文件写入、命令及 IDE 操作的用户批准由 C 的 Worker 在实际执行前收集。

| 分类 | 名称 | 关键输入 | C 端执行与回执 | 权限 | 计划模式 |
| --- | --- | --- | --- | --- | --- |
| 目录 | `workspace_list` | `path` | 返回项目范围内的目录条目 | `project.read` | 可用 |
| 读取 | `file_read` | `path`、`offset`、`limit` | 返回有界 UTF-8 文本及用于后续修改的 SHA-256 | `project.read` | 可用 |
| 搜索 | `text_search` | `text`、`path` | 返回项目范围内的匹配 | `project.read` | 可用 |
| 写文件 | `file_patch` | `path`、`expectedSha256`、`before`、`after` | C 展示差异并请求批准。写入前复查 SHA-256，返回实际修改结果 | `project.write` | 关闭 |
| 终端、编译、测试、Git | `command_run` | `command`、`args`、`path`、`timeoutMs`、`maxBytes` | C 按参数数组执行已批准命令，回传退出码、信号、标准输出、标准错误及截断状态 | `host.execute` | 关闭 |
| VS Code | `ide_execute` | `request` | C 按现有 IDE 工具合同校验并审批，回传实际结果 | `host.ide` | 关闭 |
| 项目 Skills 列表 | `skills_list` | `owner`、`offset`、`limit` | 仅列出 C 明确共享的技能，包括归属和版本摘要 | `project.read` | 可用 |
| 项目 Skill 资源 | `skills_read` | `owner`、`skillId`、`sha256`、`resource` | 读取匹配归属和版本的文本资源。技能附带脚本如需运行，另走 C 的命令审批 | `project.read` | 可用 |

## Claude 功能与 ACODE 桌面映射

| 能力 | 桌面入口 | 当前接线 | 验收或待补 |
| --- | --- | --- | --- |
| 模型、推理强度、计划/开发模式 | 会话参数区 | 从 ASAS 能力和原生 SDK 取得，提交时再校验 | 在双窗口分别设置并续聊，核对每次实际模型和强度 |
| 流式输出、停止、续聊 | 聊天区、停止按钮、会话列表 | 已接原生事件、取消和会话 checkpoint | 验证取消回执、恢复原会话和交错提交隔离 |
| 文件操作、终端和工具批准 | 审批卡、文件差异、终端回执 | 已有 AOEM Tool Contract 与 C 的批准入口 | 用日常 VS Code 写文件并跑测试。覆盖一次拒绝、批准后的实际执行和回执 |
| MCP 管理 | 工具清单、可用状态与授权来源 | 已有按会话协商的 ACODE MCP。Y 使用显式 MCP 配置 | 补清单管理和状态展示。额外 MCP 的启动位置、权限和回执须明确 |
| Hooks | 生命周期和执行日志 | 已接官方 SDK 的 `PreToolUse`，超出会话工具清单则拒绝；Y 真机验证了允许与拒绝。宿主项目和用户设置来源保持隔离 | 其余受控生命周期回调和界面待接。涉及 C 本机操作时，经 C 同一套授权和回执流程 |
| Skills | 项目共享列表、版本与归属 | 已有 `skills_list`、`skills_read` 及归属、摘要校验 | 补界面选择与版本展示，验收不同窗口、项目和客户端的隔离 |
| 子代理 | 子任务树、工具审批与结果 | 尚未开放 Claude 主动派发的原生子代理 | 按官方 SDK 接入，继承当前项目及 C 审批，显示各自的事件和回执 |
| 用量与错误 | 会话用量、失败原因 | 已接 Claude SDK 用量和任务结果 | 核对续聊累计、取消、超时和账号错误；从实际事件展示 |

## 真机验收

2026-12-02，Y 的独立候选 `f710c990` 使用已登录的官方 Claude Code 2.1.330 创建原生会话。官方 SDK 实际调用了一次 `workspace_list` 并返回 Y 预检目录里的随机文件名。该结果覆盖 Y 上的真实引擎与 MCP 回调。跨机执行和 C 用户审批从下列第 2 项开始。

1. Y 使用新版 Worker 和本机官方 Claude Code 完成预检，记录制品来源、CLI 版本、原生会话和工具回调是否通过。
2. 取得 C、Y 的 UCA 终局证据及 C → Y 用途授权，通过 C 日常 VS Code 的 ACODE 实际登录 Y。
3. 在两个独立 ACODE 窗口交错提交。每个窗口分别跑一次写文件和测试，查看 C 端审批和成功或拒绝的工具回执。
4. 切回两边续聊，核对原生会话、模型设置、项目路径、上下文和工具回执互相独立。

仓库接口入口见 [工具协议](../src/protocol.ts)、[原生业务客户端](../src/native-client.ts)、[Claude 适配器](../src/claude.ts) 和 [UCA 登录](UCA-LOGIN.md)。官方能力见 [Claude Agent SDK](https://code.claude.com/docs/en/agent-sdk/overview)。

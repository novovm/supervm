# Claude Code 与 ACODE 接口矩阵

C 是 ACODE 客户端和项目执行端。Y 是 ASAS 服务端和 Claude Code 引擎宿主。用户在 C 的 VS Code 或未来的 ACODE 桌面版发任务。Y 的 Claude Code 发出工具请求，C 的 ACODE Worker 核验请求、按现有策略向用户请求批准、执行并返回回执。项目路径、终端和 VS Code 均归 C 管理。

Y 的最小部署包括 NOVONET 应用通道、ASAS Worker、本机官方 Claude Code 和用途授权只读查询。原生查询客户端负责核验访问资格。部署 ASAS 无需运行验证者、出块或保存完整账本。运营者将来可以单独选择在同一台机器提供 NOVOVM 全节点服务。

C 的请求、Y 的模型事件和工具调用、C 的执行回执都经同一条已认证的 NOVONET 应用会话传递。链上用途授权绑定 C 的 UCA、C 的设备、ASAS 用途与 Y 服务公钥。协议把 Y 服务公钥作为授权范围的一部分，Y 独立申请的 UCA 有自己的注册进度。

## 协议和会话

| 层 | 接口或数据 | 方向 | 用途与实际状态 |
| --- | --- | --- | --- |
| NOVONET | NovoRUDP 优先，经现有认证和选路；仅在策略允许时使用备用载体 | C ↔ Y | ASAS 复用原网络。Tailscale SSH 属于安装和诊断入口。 |
| ASAS 登录 | NOVONET 会话、UCA 用途授权、一次性设备持钥挑战、服务与设备绑定 | C ↔ Y | C 的原签名和成功回执均与原链已认证的 H5 单笔区块匹配。正式登录仍需读取 C → Y 的有效用途授权并完成设备挑战。 |
| ASAS 业务流 | `NVASAS01`；`capabilities`、`submit`、`events`、`result`、`cancel` | C ↔ Y | 拉取引擎和模型能力；提交任务、按序追踪事件、返回工具回执及取消。 |
| 会话和请求 | `sessionId`、`taskId`、`projectId`、`workerNodeId`、`model`、`reasoningEffort`、`enginePermissionMode` | C → Y | 以认证客户端和项目绑定 ASAS 会话。Y 记录独立的 Claude 原生会话 ID，支持恢复。 |
| 工具请求 | AOEM Tool Contract v1，其中 `taskId/callId` 关联工具事件和回执 | Y → C → Y | C 保存已执行回执。连接中断或结果不确定时查看原任务，避免重复执行。 |
| 引擎接口 | Claude Agent SDK 调 Y 本机官方 Claude Code，SDK 内注册 `project` MCP Server | Y 内部 | Claude 调用 `mcp__project__*`；ASAS 的线协议工具名保持不变。 |

ASAS 事件包括 `started`、`text`、`tool`、`tool_result`、`completed`、`failed`、`cancelled` 和 `needs_recovery`。桌面版可用同一套事件显示输出、工具结果和任务状态。用户批准和执行结果由 C 确认。

## C 端工具

Claude 看到的工具全名为 `mcp__project__` 加下表名称。会话只暴露协商过的工具。计划模式只暴露允许的只读工具。Windows 客户端的窗口观察结果携带 JPEG 时，Y 将图片作为独立 MCP 图像内容交给 Claude，同时保留窗口原尺寸和控件描述。
Y 的 SDK 工具许可允许发出协商范围内的请求。文件写入、命令及 IDE 操作的用户批准由 C 的 Worker 在实际执行前收集。

| 分类 | 名称 | 关键输入 | C 端执行与回执 | 权限 | 计划模式 |
| --- | --- | --- | --- | --- | --- |
| 目录 | `workspace_list` | `path` | 返回项目范围内的目录条目 | `project.read` | 可用 |
| 读取 | `file_read` | `path`、`offset`、`limit` | 返回有界 UTF-8 文本及用于后续修改的 SHA-256 | `project.read` | 可用 |
| 搜索 | `text_search` | `text`、`path` | 返回项目范围内的匹配 | `project.read` | 可用 |
| 写文件 | `file_patch` | `path`、`expectedSha256`、`before`、`after` | C 按当前会话编辑权限处理，写入前复查 SHA-256，返回实际修改结果 | `project.write` | 关闭 |
| 删除文件 | `file_delete` | `path`、`expectedSha256` | 能力 `claudeFileDelete` 和当前任务协商通过后，C 按会话编辑权限核验并删除一份项目文件，回执绑定任务和调用 | `project.write` | 关闭 |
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
| MCP 管理 | 能力与连接 → ASAS 工具连接 | C 显示当前会话协商的工具、计划模式限制及审批规则。Y 在放行任务前核验 SDK 的 `acode` 连接状态 | C/Y 登录后核对实时清单与实际审批回执 |
| Hooks | 当前任务的工具审批与执行记录 | `PreToolUse` 验证工具归属。受控的 `SubagentStart`、`SubagentStop` 把子代理的启停送回原任务。Acode 提供的 prompt 与 agent Hooks 由 SDK 回调在同一任务中调度。prompt 无工具，agent 仅能读取当前项目，用量随原任务记录。 | 核对模型型 Hook 的首次执行、跨窗事件归属、额度和回显 |
| Skills | 能力与连接 → 本项目共享技能 | C 显示项目路径和版本摘要，允许用户共享指定版本、重新批准变更或撤回授权。读取端校验归属和摘要 | 在已授权的两个窗口核验隔离 |
| 子代理 | 当前任务的生命周期和工具回执 | Claude 可以启动前台 `project`，也可调用当前任务提供的插件子代理。子代理继承模型及项目工具范围，操作走原任务的 MCP。计划模式保留只读范围 | 内置子代理已有历史预检。插件子代理的 C/Y 运行和按子代理分组的界面待验或待接 |
| 用量与错误 | 会话用量、失败原因 | 已接 Claude SDK 用量和任务结果 | 核对续聊累计、取消、超时和账号错误；从实际事件展示 |

## 真机验收

ASAS 在已认证的能力目录声明 `claudeLifecycleHooks: 1`。支持此能力的 Acode 可为当前 Claude 开发任务订阅压缩、子代理和团队事件。SDK 回调经当前任务的原有工具收发通道投递给项目设备，模型调用不能提交这类回调。事件只带业务所需字段，Y 上的工作目录和对话文件路径留在 Y。订阅任务创建或完成时，允许 Claude 使用按 ASAS 会话隔离的原生任务列表。队友空闲事件仍取决于 Claude 原生团队会话。

2026-12-02，Y 的独立候选 `f710c990` 使用已登录的官方 Claude Code 2.1.330 创建原生会话。官方 SDK 实际调用了一次 `workspace_list` 并返回 Y 预检目录里的随机文件名。该结果覆盖 Y 上的真实引擎与 MCP 回调。跨机执行和 C 用户审批从下列第 2 项开始。

同日，在 Y 上以同一官方 CLI 运行子代理候选。父会话请求前台 `acode-project`，子代理调用一次 `mcp__acode__workspace_list`，父会话返回预检时生成的文件名。任务记录同时包含启动与结束事件。C 的 Windows VSIX 已安装，并核对了扩展入口、Skills、会话模块和原生客户端的安装后摘要。包内 Worker 单独完成了文件修改、命令断言及四次审批回调。真实 C/Y 会话的界面审批仍待下列步骤验证。

1. Y 使用新版 Worker 和本机官方 Claude Code 完成预检，记录制品来源、CLI 版本、原生会话和工具回调是否通过。
2. 核验 C 为本设备签发、指向 Y 服务公钥的当前用途授权，通过 C 日常 VS Code 的 ACODE 完成持钥挑战并登录 Y。Y 自身 UCA 注册单独记录。
3. 在两个独立 ACODE 窗口交错提交。每个窗口分别跑一次写文件和测试，查看 C 端审批和成功或拒绝的工具回执。
4. 切回两边续聊，核对原生会话、模型设置、项目路径、上下文和工具回执互相独立。

仓库接口入口见 [工具协议](../src/protocol.ts)、[原生业务客户端](../src/native-client.ts)、[Claude 适配器](../src/claude.ts) 和 [UCA 登录](UCA-LOGIN.md)。官方能力见 [Claude Agent SDK](https://code.claude.com/docs/en/agent-sdk/overview)。

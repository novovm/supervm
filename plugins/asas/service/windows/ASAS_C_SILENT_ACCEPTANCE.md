# ASAS Windows 托盘与恢复验收

2027-01-02 UTC，在 C 机现用配置验收 SUPERVM `f2f69db7`。桌面回归复用 AOEM-CODE
`92769e66` 的 R45 包及原有配对。启动方式和菜单见[服务说明](../README.md#windows-desktop-tray)。

## 故障与修复

Windows 图形宿主启动 Node broker 及原生授权客户端时，重定向标准流仍会创建控制台。
两个子进程现均以 `CREATE_NO_WINDOW` 启动。托盘负责以无窗口方式启动 PowerShell 7，
使用本次启动独占的管道传递停止请求。停止时等活动任务结束，释放进程锁，撤下就绪状态。

旧记录两次出现 `broker gone` 并遗留对应进程锁。旧监督脚本按只共享读的方式打开
Node 持有写句柄的锁，在运行中无法可靠取得 PID。旧日志中的路由宿主退出码
无法证明 Node 最初的退出原因。修复后只读检查允许写共享，旧锁归档仍要求独占。
持有进程句柄后以实际退出为准，记录可观测的 broker 退出码和管道关闭。

## 实测范围

| 操作 | 结果 |
|---|---|
| 启动及恢复 | 4.241 秒首次就绪。守护进程异常退出后 4.807 秒恢复，空闲 broker 异常退出后 8.922 秒恢复。每次就绪时四个子进程的主窗口句柄均为零 |
| 触发实装托盘菜单处理程序 | 停止、重新启动、退出通过。停止和退出后分别再观察约 5 秒，锁已释放，两份状态均为 stopped，路由就绪为 false |
| 部署后用 R45 的 DesktopWorkbench 恢复原配对 | 两次独立登录，首个已认证健康应答分别为 2295 和 733 毫秒。每轮连续 5 次通过，单轮内连接和对端保持一致 |
| 数据核对 | 两份会话、两份任务、两份设备授权、密钥封装和原配置摘要一致。复测登录仅刷新用量文件中的一项 lastSeenAt。管理管道凭据随进程重新生成 |

服务 TypeScript 测试 54 项通过。两个 PowerShell 定向测试脚本及 Rust 宿主取消类型回归通过。
本轮没有提交注册、运行模型任务、测试异地连接或更改开机启动项。

## C 机验件 SHA-256

| 文件 | SHA-256 |
|---|---|
| AsasTray.exe | `CFAEA69452626349DC4CCDE935F82518C477C7ABA711BDC03E269695EC4C3E3C` |
| novovm-rendezvous-service.exe | `26AA0F6B65D8FFDAB02C880CA62E20FBA285AE3065630BC84EC6087FFC0FC451` |
| Start-AsasNativeRoute.ps1 | `9BEABDDF79490153B0ABCD5F03869BB10FCCA75C37DFBC01B91C37027B48CA5E` |
| controller5.log | `51C31035ACC7DAB5B462A3F8DB1C3F37FB3D02862A35599983F72BE5774EB98C` |
| 首次登录 health.log | `703B0A7C136E53080C50BBA4B2DD0088300C2C848E6E678450EA8B22847FC91C` |
| 再次登录 health.log | `30094625C01F1535E1B421C96B228319546D572E68026413D34032F588DD57AE` |

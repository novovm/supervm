# NOVOVM 源码状态与穿透接线核对

核对基线为 SUPERVM main `4533b662`。本记录区分源码入口、隔离测试与现场运行。曾在联调中报告的独立链 7299669739 和 H17 只用于追溯，本次未查询节点现况。

## 源码入口与交付边界

| 模块 | 本次核对的正式入口 | 能确认的范围 |
| --- | --- | --- |
| 节点、共识和回执 | [节点启动](../crates/novovm-node/src/native_pipeline/service.rs)、[原生共识载体](../crates/novovm-node/src/native_pipeline/consensus/native.rs)、[回执终局](../crates/novovm-node/src/native_pipeline/consensus/statement/receipt_finality.rs) | 节点启动进入 NativeLifecycle，正式验证者路径使用 AuthenticatedUdpIngressV1。原生共识和查询有各自的证据入口。此次未对现场节点重新验根。 |
| V14 和 UCA | [链规与创世配置](../crates/novovm-node/src/native_pipeline/service/config.rs)、[UCA V2 规范](NOVOVM_UCA_V2.md)、[撤销命令](../crates/novovmctl/src/commands/uca_device.rs)、[终局设备授权](../crates/novovm-node/src/native_pipeline/service/network/discovery/join/chain_sync/uca_network_admission.rs) | 主线有 V14 协议承诺、节点准入和撤销入口。创世批准、现场设备授权和已运行节点版本需要独立证据。 |
| AOEM 和持久化 | [同线程 AOEM 存储会话](../crates/aoem-bindings/src/resident/storage.rs)、[现有 I/O 所有者](../crates/novovm-node/src/native_pipeline/persistence/io.rs) | 节点以有界票据提交候选持久化并等候结果，原子写入由现有 AOEM 会话承担。此次没有更换运行库或修改执行及账本。 |
| NOV 私密支付 | [节点业务验真](../crates/novovm-node/src/native_pipeline/business/nov_privacy.rs)、[Wallet SDK](../sdk/mobile/packages/wallet) | 主线有私密支付编解码、证明验真和受保护钱包路径。研究 worktree 的 Halo2/B2 结果须分别核对规则激活、后端和实际付款证据。 |
| SDK 和应用 | [移动工作区](../sdk/mobile/Cargo.toml)、[共享 NOVONET SDK](../sdk/mobile/packages/novonet/src/lib.rs)、[ASAS 插件](../crates/plugins/asas/src/lib.rs) | NOVONET、UCA、Wallet 各有源码入口。Windows/Linux 核心候选构建、Android/iOS 桥接及消费者实际接入需各自验收。 |

本机 AOEM 和 NOVOCHAT checkout 分别为 `38e4861d`、`06e5bc7`，按本地远端跟踪引用分别落后 177、10 个提交，且均含本地改动。这两个 checkout 的源码不能代表对应 GitHub 最新主线，本次未更新它们。

## NovoRUDP 和旧候选逐项核对

| 来源 | 源码行为 | 当前 main 的差异 |
| --- | --- | --- |
| [既有配置 UDP 恢复](../crates/novovm-network/src/novorudp/endpoint/carriers.rs) | 备用载体活跃时重试配置内的对端 UDP 地址，认证成功后提升原生 UDP。 | 保留原握手、路由学习和载体接管。 |
| `01b5650e` | 引入 NativeRecoveryAuthorityV1、已验终局下的 UCA 定位和候选地址复验，另含 Linux 排空、CLI 和发布改动。 | main 的 UDP 恢复仍读取配置源，未包含该授权注入和定位恢复模块。按接线移植，避免搬入无关生命周期和业务改动。 |
| `ca6a0ddf` | 候选控制流写入后等待 `finish`，避免响应方过早析构导致候选丢失。 | 只适用于对应的已认证控制流，当前 main 缺少该流的调用方。 |
| `606e116c` | 通过认证目录取得候选，Iroh Direct 路径仅提供所观察的公网 IP，再结合对端声明的原生端口发起原 UDP 验证。 | main 缺少 `udp_bootstrap.rs` 与 `discovery/recovery.rs`。观察到公网 IP 和声明端口只是探测输入，原 NovoRUDP 认证才决定采用。 |

使用 `git apply --check` 对三笔原补丁逐项检查。 `01b5650e` 与当前 `native_lifecycle.rs` 和 `network.rs` 的接管逻辑冲突。 `ca6a0ddf` 的控制流文件缺失。 `606e116c` 同时涉及已变更的 Driver 和两个尚未接入的文件。检查过程未应用补丁。

## 自有 TLS Relay 与原 Driver

- [正式 Driver](../crates/novovm-node/src/native_pipeline/service/network.rs) 当前持有 Iroh 拨号任务、原共识载体接管和 UDP 回切。应复用同一个选路所有者和 Connected 交接。
- [共享 TLS 打开入口](../crates/novovm-network/src/tls_transport.rs) 已支持获准 Relay 候选、对端设备键和 TLS 端点公钥固定。此入口接通前需要可信自有 Relay 配置、对端 TLS 端点公钥及现有 UCA 授权绑定，以及 UDP 出站被限制时独立可达的冷启动发现路径。Iroh 定位可用性不能证明自有 TLS 的冷启动已接通。
- [独立的 TLS 对象驱动](../crates/novovm-network/src/tls_transport/resident_objects.rs) 的仓库内运行调用来自中继回归，Rust SDK 仍公开此接口。不要将它接为第二套节点选路；处理公开接口前核对消费方锁定版本。
- B/C 验收的冷启动须从清空定位缓存的隔离实例开始，并记录授权身份、独立目录来源和实际出口；热恢复沿原进程和原会话验证。B/C 实机验收记录获准 TCP 443、正式会话的真实载体、Relay 1 失败后 Relay 2 接替、NovoRUDP 认证回切以及同负载吞吐和尾延迟。当前工作未改变 B/C 防火墙、部署或运行状态。

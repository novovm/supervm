# UCA 请求式出证

调用方先在本地固定 UCA 审阅、数字号、终局块哈希和状态根。每项业务请求持有稳定的
`request_id`，重试沿用原 ID 和请求内容。协调端对已授权的 NOVONET 工作节点取数，
从有可用容量的节点领取独立任务。工作端从自己的认证状态缓存读取见证，并使用现有
`InstalledUcaAuthority` 和 AOEM 统一接口出证。查询通道只允许明确授权的协调端
连接工作角色。授权证明文件保留在各自管理的私有工作目录。

协调端持久记录请求和工作租约，按工作节点报告的空闲容量派发。工作失败、断开或超过
租约时，其他可达节点可接管。若工作节点继续计算已超时的任务，允许有两次物理计算。
协调端只写入一份通过独立验真的结果。重启后优先恢复未过期租约，已有结果必须通过
同一独立验真才可复用。工作节点持久保存本地完成凭据，且同一任务在本机执行期间
合并重复提交。

## 运行入口

```text
novovm-native-client <profile> uca-proof-peer-identity <profile-sha256>
novovm-native-client <profile> run-uca-proof-worker <profile-sha256> <worker.json> <worker-sha256>
novovm-native-client <profile> probe-uca-proof-workers <profile-sha256> <dispatch.json> <dispatch-sha256>
novovm-native-client <profile> dispatch-uca-proofs <profile-sha256> <dispatch.json> <dispatch-sha256>
```

worker 配置的 `state` 和 `stop` 为预先审阅的绝对路径，`lease_seconds` 指本地签名
locator 的有效期，`dispatchers` 是允许的 ML-DSA-65 transport 公钥字节数组。
两端省略 `bind` 时，使用 NOVONET 的自动网卡和路径选择。显式配置的本机地址适用于
确需固定接口的场景。工作节点在地址变化时使用原 transport 身份重新签发 locator，
并在没有可用地址时允许旧租约自然到期，保持工作进程等待网络恢复。

允许跨网发现的专用 UCA worker 可在已审阅的配置中启用 `publish_to_discovery`。
该模式使用专用 worker 安装数据根中的 transport custody。目录仅发布当前已连接且经
发行配置批准的中继地址，LAN 地址保留在私有工作目录。工作节点连接配置中的授权引导端，
通过 NOVONET 已有的认证 locator 协议续签。启用该能力需要已批准的中继配置及可达的引导端。
隔离测量使用独立的数据根、授权和工作目录。各工作节点通过启动配置选择本地 AOEM 库。

dispatcher 配置的 `state` 是自己的私有绝对目录。`workers` 每项指定固定
`transport_sha256`。配置经批准的 ML-DSA-65 公钥字节数组 `discovery_transport_key`
后，协调端每次重连都会从授权的 NOVONET 目录按该公钥查询当前签名地址。经私有渠道交接的
本地签名 `locator` 可作为备选入口，也可独立使用。`discovery_transport_key` 和
`locator` 至少配置一项。协调端核对签名、时效、公钥指纹及链域，建连后重新认证，
并继续使用相同的任务 ID 和租约。`deadline_seconds` 是本批总时限，`attempt_seconds`
是单次尝试时限。`jobs` 每项包含 `request_id`、`review`、`number`、`block_hash` 和
`state_root`。`request_id`、`block_hash` 和 `state_root` 使用 32 字节 JSON 数组，
`number` 使用首次授权的 `height` 与 `index` 对象。配置摘要固定整份工作配置。使用
同一工作目录重试可恢复已有状态。

调度报告包括各请求的工作节点、尝试次数、下载与离线验真耗时，以及整批完成吞吐和
P50/P95/P99。
对照测量应让每轮实际出证，单独统计命中已存在证明的重试。同一 H14 样本可在独立
请求中重复运行真实 AOEM 出证并独立验真。输出的 `.proof` 文件可由一个无工作节点
连线的客户端再运行 `verify-uca-origin` 验证。H14 的归档证书和状态根保持原值，
本地必须持有有效且独立审核的检查点配置。

在出证前，可用同一份分派配置运行 `probe-uca-proof-workers`。`jobs` 可省略；
探针使用已有的协调端传输身份和同一认证载体，仅询问工作节点容量。回执给出
QUIC 候选、QUIC 建连、流就绪、对端身份认证和链域选择的阶段时间。
其中 `local_relay_connected` 仅观测本地中继连接，对端可达性以认证后的容量答复为准。

2026-11-30 Windows 传输回归使用两个隔离 NOVONET 引导进程及配置批准的实际 Iroh 中继。
协调端只配置工作端公钥和指纹。工作端以同一 ML-DSA-65 身份换用新端点，签名序号从
1796017976666 增至 1796017987657。两次目录验签分别用时 121 ms 和 109 ms，
随后均通过对端和链域认证，并收到容量答复。测试使用既有隔离传输域 781，只提交容量
探针。原主网节点 UCA 准入、网卡在线迁移及 A/D 的 H14 双机出证各有独立验收。

原始探针回执的 SHA-256 为
`f29d84fb1752cb461e74a4ed9b0dee2b74d2c831a8705f92454bca6889557b56`
和 `66587acbe161e611ab841ef13ea6bc8db79536f3bbf2459e9c64555987fd7d85`。

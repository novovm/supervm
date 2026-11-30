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

## NOVONET 自愿出证与端到端设备授权

公开发现和只读同步支撑首次入网。提供和调度出证的设备使用自己的 UCA 授权本机传输
密钥。以现有链上应用设备授权登记以下 selector。UCA 持有人签署本机授权，保留原身份、
原设备钥和撤销历史。

`novovm-native-client <profile> uca-network-device-selector <profile-sha256> <uca-identity>`
从本机持有的设备钥导出选择器和授权标识。命令只读取已安装的身份和链域。正常首装通过
原有发现或 `uca-proof-peer-identity` 初始化本机传输身份。

- 应用为 `SHA256("NOVOVM/NOVONET/application/v1\\0")`。service 是公共协议作用域
  `SHA256("NOVOVM/NOVONET/self-authorized-device/v1\\0")`，字串末字节是 NUL。
- 设备字段是本机 ML-DSA-65 传输公钥的 SHA-256。授权的签署者和链上记录中的当前
  UCA 所有者必须一致。
- 发布到发现目录的出证 worker 配置 `uca_admission.identity`，调度端配置各自的
  `network_identity`。物理地址可变化，原 UCA 和设备钥仍可复用。
- 会话先完成双向持钥认证，再取得两端在同一原链终局状态的自有设备授权证明。
  调度端在继续前自行核验所需签名头、设备钥、作用域和授权代次。证据生成使用现有
  自适应工作与字节许可。
- 已同步的终局头推进后，工作端触发重连以复核授权与撤销。待办任务沿既有幂等和租约恢复。
  设备是否提供计算由本机选择和能力决定，容量从运行反馈取得。旧 `dispatchers` 只适用于
  显式配置的私有直连工作端，该模式不能用于发布可自动发现的节点。

### 账户历史与当前授权

历史注册和永久号码映射的审核可省略 `max_age_ms`。核验仍绑定原链签名头、状态根、
登记声明及独立信任锚。历史证明可用于查验同一账户原来的登记。默认无年龄的当前设备
审核要求证明对应本机已独立同步的最高终局头，继续检查用途、设备、撤销和授权代次。
持钥确认仍绑定本次会话。旧审核文件中的显式 `max_age_ms` 会继续执行。
NOVONET 自有设备授权按当前已验终局和设备授权记录续用。

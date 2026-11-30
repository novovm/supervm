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

## 受保护的 UCA 出证调度准入

工作节点可使用 `uca_admission` 作为调度入口。配置包含 `credentials` 的私有绝对
目录、`role_issuer_sha256` 的角色授权签发者公钥固定摘要，以及本地策略给出的
`max_finalized_age_ms`。采用此模式时省略 `dispatchers`。公开引导和状态读取无需
此角色凭证，新设备可以先取得和验证原链状态。

工作节点用完成 NOVONET 会话持钥认证得到的设备公钥 SHA-256 查找同名的 `.json`
和 `.proof`。JSON 包含 `selector`、`revision`、`height` 和标准
`NetworkDeviceKeyAuthorizationV1` 对象 `authorization`。证明文件使用原生
`NVUCAP02` 的 `DeviceGrant` 证明。授权入口核对以下绑定。

- 应用为 `SHA256("NOVOVM/NOVONET/application/v1\0")`，其中末字节为 NUL。
- selector 的设备及服务字段分别是已认证设备公钥、配置批准的角色签发者公钥的
  SHA-256。签发者使用网络用途密钥签出 `UcaProofDispatcher` 能力。
- 授权 ID 使用 selector 的 `grant_id` 小写十六进制，授权世代等于终局授权修订号。
  主题承诺使用 `SHA256("NOVOVM/NOVONET/network-grant-commitment/v1\0" || grant_id)`，
  末段使用 32 字节原始摘要。
- 终局验证使用工作节点自己的原链信任配置和已验证头。工作与字节许可由现有自适应
  调度器发放。校验通过后才可使用会话中的受保护查询，会话在角色授权或终局证据的
  有效期先行到达时关闭。

工作节点省略 `credentials` 后启用受保护的会话提交模式。协调端在配置中使用
`network_credential`，其中 `grant` 为本机持久保存的角色签发者已签授权绝对路径，
`max_finalized_age_ms` 为本机证据新鲜度策略。该文件包含 `selector`、`revision`
和 `authorization`。设备先核对文件的 NOVONET 作用域、链域及设备钥，认证目标
工作端后经独立的加密选择器提交授权。工作端使用当前本地已验终局头和状态证明授权，
返回分段的 `NVUCAP02`。协调端在开始受保护查询前独立验真。缺少前置签名头时，先沿
原链固定安装配置自动完成签名头同步，并已经验的进度续传。

省略 `credentials` 的工作端按当前状态出证，不要求事先为各设备安装证明文件。
设备侧仍须先取得由合法角色签发者签署的 NOVONET 授权。工作节点需要持续同步可信头和
状态。切换 IP 或重启协调用途进程时，沿用同一设备钥和 UCA，并在新会话自动重复验真。
授权的持续有效性由当前链上授权状态决定，证据新鲜度决定该份证明能否用作本次准入。


2026-11-30 在同一原主网 91129655606029 上复验 H1–H4 的终局链路，H4 仍使用 V6。
以 H3 的原签名注册申请和 H4 公开状态出具的注册证明由仅保存 H1–H4 签名头的独立进程验真。
归档验真使用单独的 30 天审阅窗口。H4 的执行时间为 UTC 2026-11-06 06:51:30.032，
72 小时窗口实测拒绝，正式登录仍要求更新的终局证据。注册证明 SHA-256 为
`0c3cdd74d3c2db1db717493f23877be72222bf7dc99155f816e57657ee406d9c`。

同一主网链域的本地 worker 实测，传输握手完成、缺少已验 NOVONET 角色凭据时停止提供
受保护查询，安装公钥模式对照返回容量。作用域测试覆盖 ASAS 凭据、错误设备密钥和错误
角色签发者。主网合法 NOVONET 角色凭据，以及新设备自动获证后换网、重启和续传，
等待端到端验收。


### 账户历史与当前授权

历史注册和永久号码映射的审核可省略 `max_age_ms`。核验仍绑定原链签名头、状态根、
登记声明及独立信任锚。历史证明可用于查验同一账户原来的登记。默认无年龄的当前设备
审核要求证明对应本机已独立同步的最高终局头，继续检查用途、设备、撤销和授权代次。
持钥确认仍绑定本次会话。旧审核文件中的显式 `max_age_ms` 会继续执行。出证调度角色
的授权过期和证据新鲜度仍由其角色策略控制。

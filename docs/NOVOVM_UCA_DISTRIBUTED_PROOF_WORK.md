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

worker 配置的 `state` 和 `stop` 为预先审阅的绝对路径，`bind` 为允许对端访问的
具体本地地址，`lease_seconds` 指签名 locator 的有效期，`dispatchers` 是允许的
ML-DSA-65 transport 公钥字节数组。工作目录由运营者限制访问。每个工作节点使用
自己的安装数据根和 transport custody，通过启动配置选择本地 AOEM 库。已有节点
或应用身份的目录不应用于隔离测量。

dispatcher 配置的 `state` 是自己的私有绝对目录。多网卡环境可用可选的
`bind` 固定本次出站的本机地址。`workers` 每项指定经批准的
`locator` 文件和固定 `transport_sha256`。通过已授权通道交接签名 locator，
协调端连接前复核签名、有效期、传输指纹和链域。`deadline_seconds` 是本批总时限，
`attempt_seconds` 是单次尝试时限。`jobs` 每项包含 `request_id`、
`review`、`number`、`block_hash` 和 `state_root`。`request_id`、`block_hash` 和 `state_root` 使用 32 字节 JSON 数组；`number` 使用首次授权的 `height` 与 `index` 对象。
hash 固定整份工作配置。使用同一工作目录重试可恢复已有状态。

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

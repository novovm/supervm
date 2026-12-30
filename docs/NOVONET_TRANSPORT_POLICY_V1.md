# NOVONET 多路径自主通讯架构与传输策略 v1

## 2026-11-22 NOVONET 原生全球连通与运营商封锁验收

终端无需使用外部 VPN，由 NOVONET 提供跨网接入、加密转发与自动换路。
获授权的 NOVONET 出口为用户主动发起的公网访问提供转发。首阶段分别交付
NOVOCHAT 应用内网页接入和手机为 NOVOVM 电脑节点提供 NOVONET 中继。其他 App
的系统范围接入留待后续决策。APFL 信箱按原用途寄存密文，互联网出口单独授权和验收。

验收假设运营商知道 NOVOCHAT 提供全球连通，并能封锁已知入口、IP、端口、域名、
协议或限制可用载体。独立故障域的入口和可替换载体应持续提供带签名的端点发现、
资格校验及自动恢复。逐项验证全新冷启动、已建立会话和相应出口业务。一次地址变化
或 Android 未启用 VPN 只能作为各自测试条件。运营商过滤方式参考
[IRTF RFC 9505](https://www.rfc-editor.org/rfc/rfc9505.html)。

Privacy-only 的发送、收件和回执只走合格隐私路径。缺少合格路径时保留原消息及附件
待发，禁止自动直连或降级为单中继。恢复合格路径后，以原消息 ID 自动补投、持久保存、
去重并返回设备回执。所有可用通路被切断时，保留待发状态及下一次恢复机会。

## 2026-11-21 共享抗封、抗审查与节点原生 APFL 信箱

抗封、抗审查和隐私路径是 NOVOVM／NOVONET 的共享网络目标。NOVOVM 节点的产品基线包含
原生 APFL 信箱能力，复用现有 NovoRUDP、认证会话、MailboxService 和密文保管。节点具备能力、
当前部署已启用，以及可从公网经认证完成服务是三个分别验收的状态。保管和转发继续受节点配置、
用户授权和资源限制。验证者交易端口及共识 APFL 状态查询分别核验。

网络目标覆盖两种用途。应用可在无需另装 VPN 的情况下连接全球 NOVONET 节点，并在入口或
载体受阻时自动换路。公共互联网访问是独立的出口服务，由获授权的 NOVONET 出口转发用户
主动发起的访问。普通信箱和中继仍按原协议用途工作，出口资格、服务范围、资源预算和权限
单独配置。接入的产品范围及运营商封锁验收沿用上方 2026-11-22 最新约定。

- 可信服务身份由公钥确定。IP、端口和载体由有版本、有期限的签名声明提供。客户端至少从
  独立可达的来源恢复原公钥的声明，并核验签名、序号、时效、撤销和协议用途。目录只传递声明，
  不代签，也不授予新的信任。
- NOVONET 维护入口发现、可替换路由和隐私门禁。标准测试包含无 VPN 的 Wi-Fi／蜂窝首次入网、
  已有信任的冷启动、首选节点更换 IP 和端口、原消息及附件幂等补投、持久设备回执和隐私防降级。
- 链域内的紧凑签名 locator 保留 Iroh rendezvous。启用 `publish_native_query_address` 的节点
  可通过 `NVLOCR03` 同时签发原生链查询地址。地址取自原节点已绑定的具体 UDP socket。Client
  按发行域和对端公钥验签，持久保存已接受的定位序号，并在新地址建立原生认证会话后使用它。
  未启用发布的节点继续使用原 locator。APFL 信箱路由仍由各自经过签名的能力与用途字段核实。
  仍可达的认证信箱载体可以刷新同公钥的记录。所有旧路径均失效时，首选信箱新地址须由独立入口提供。
- 安装配置可在 `verification.minimum_finalized_checkpoint` 中固定高度、32 字节区块哈希及
  `valid_until_unix_ms`。原生 Client 会逐块认证到该检查点，重开缓存时也复核其区块哈希。
  `sync-state` 与 `follow-state` 到达有效检查点后报告状态就绪。超过其 UTC 时间后，安装检查、
  发现和签名头同步可以继续，发行配置固定的高度和哈希继续验签。客户端沿该检查点独立验到更高的
  终局区块并验真完整状态后自动恢复就绪，公开读取方用后继状态继续发布。定位仍按签名租约续期。
- 每个安装配置的 `seeds` 项可携带 `locator` 文件、`contact` 或两者，继续固定
  `transport_key`。`contact` 提供配置固定的 Iroh `endpoint_key`、`direct` 和
  `relays`。本地记录缺失、过期或未通过验签时，Client 经已配置的联系地址认证对端，
  从原 NOVONET 目录取得签名有效且未过期的定位，再接入链查询。两项引导分别固定不同的
  传输公钥和联系端点。服务方可用已有 `carrier_identity_file` 与稳定端口或已批准中继
  保留联系地址。把发现配置随 Windows 发行包交付时，两路均须带独立的固定 `contact`。
  随包签名 `locator` 可选。只配置 `contact` 的发行包可随同一个已固定哈希的发行配置启动。
  同一来源的有效签名定位与固定地址使用相同 Iroh 公钥时，合并坐标后认证。公钥不同则先查签名地址，
  在其失败或用到半程预算时也查询固定地址。两路共用该来源的原总期限，以首个通过认证并完成查询的结果为准。
- 发行配置可选 `https_nameservers`，最多两条，每条包含明确的 `address` 和证书对应的 `server_name`。
  配了该字段时，解析中继域名可同时尝试原 DNS 和这些获准的 TCP 443 DNS over HTTPS 路径，
  无需等 UDP 超时。TLS 验证服务器名称，解析结果继续受发行中继允许列表和 NOVONET 认证约束。
  原非投票引导的配置也接受该字段。未配置时沿用原有 DNS 路径，不启用隐式公共解析器。
- Iroh 只读查询保留一个会话槽。同一传输身份在新的会话完成 Finished 认证及链域核验后，
  新会话立即接管，旧查询退出；其他身份等待现有占用结束。查询结果沿原有认证接口提供，
  新路径上的回执仍可按原父状态和 Precommit QC 独立核验。
- `novovm-native-client <发行发现配置> discover-verified-receipt <交易哈希> <配置SHA-256> --height <高度> --export-proof <文件>`
  在完成认证查询和终结验签后导出原始回执证明。输出保留同一块的回执承诺证据，并报告文件的
  SHA-256。已有文件受到保护。`--lookup-height` 可替代已知高度选项。另一台设备可用
  `novovm-native-client <发行发现配置> verify-receipt-proof <配置SHA-256> <交易哈希> <高度> <证明文件>`
  离线复验。复验使用固定的发行锚点或已同步的连续区块头，核对交易归属、原父状态、Precommit QC
  和配置中的最低终结检查点。本地缺少必要区块头时先用 `sync-chain` 补齐。复验只读本地文件，
  无需通信密钥和网络连接。已验真的回执输出 `precommit_certificate`，包括终结轮次、签票权重、
  法定门槛，以及该份证书中各签者的验证者 ID 和权重。
- `novovm-native-client <发行发现配置> verify-uca-execution <配置SHA-256> <归档文件>`
  使用发行锚点或本地已验签的连续区块头，离线核验归档中的 UCA 资产交易、父状态见证和
  Precommit QC。Client 调用现有 AOEM 重算结果，并逐项匹配区块签署的执行承诺。验证只读本地
  检查点，可与 `follow-state` 并行。归档包含原始签名交易和父状态数据，验收归档留在隔离目录。

### 已同步 Client 的公开只读服务

Windows 和 Linux 安装器默认持续同步。选用 Windows 的 `-PublicReadMaxStateNodes <节点数>`
或 Linux 的 `--public-read-max-state-nodes <节点数>`，同一个 Client 在首次同步并验真状态后启动
只读供给。重启时会重新验证已有缓存，缓存有效即可恢复供给。前台可运行
`novovm-native-client <profile> follow-state <profile-sha256> --public-read-max-state-nodes <节点数>`。
供给复用本机通信身份，只经发行配置允许的中继公布短租约。它会
认证引导、采纳该域内由对应固定公钥签署的更新坐标，并定期续租。两个引导并行接收
同一份签名租约。每轮最多等待 12 秒，收到任一引导确认后按 15 秒周期续租。学习到的坐标
与发行配置的固定联系人同时存在时，为固定联系人保留半轮拨号时间。

加上 Windows 的 `-PublicReadSnapshotHeight <高度>` 或 Linux 的
`--public-read-snapshot-height <高度>`，可从指定已验高度启动单独的常驻读取命令。
切换已安装任务时，先停止同一发行版本原有的同步任务。

停止已安装的公开读取任务时，使用相同安装参数和 `-Action StopPublicRead`
或 `--stop-public-read`。联合模式会同时结束跟随和读取。前台可以
用 Ctrl+C。任务退出会关闭读取端点。最低终结检查点到期也会停止签发并关闭端点。
Linux 用户服务每次启动前由同版 Client 复核固定的发行配置。配置到期后，服务管理器跳过启动，
已经验证的本地状态仍可在有效配置下继续使用。已从引导取得的租约仍受原有有效期约束。
续装普通 Linux 同步 Client 时，随新发行摘要提供 `--renew-profile-from-manifest-sha256 <当前发行摘要>`。
Windows 使用 `-RenewProfileFromManifestSha256 <当前发行摘要>`。安装器要求同一 Client、AOEM 和检查点，
且新配置只延长有效期。预检通过后更换原普通用户任务，保留本机身份和缓存。
常驻任务定期观察本地缓存，独立验签后继区块并
验证完整状态树后更新服务高度，同时保留上一份已验证状态供正在同步的会话使用。
缓存未写齐时继续服务当前已验高度。联合模式持续用 `follow-state` 更新缓存。限时回环和
限时公开读取命令继续提供显式选择的固定高度。

Linux 普通用户安装器使用 `novovm-native-client.service`，可用
`systemctl --user stop novovm-native-client.service` 停止原跟随服务。高度和节点上限
使用正的 64 位无符号整数。加 `--plan` 可预览启动命令与停止标记路径。
再次执行完全相同的显式安装可恢复服务，并复用原私有凭据、通信身份和缓存。
其他发行版本、已改动的 unit 或不同高度与预算需要按发行包的显式切换步骤处理。

### 现役 Linux 系统服务的认证公读

正式 Linux 包提供 `resources/scripts/linux/install-novovm-certified-read-role.py`。沿原链部署清单保存基线配置和候选配置的 SHA-256，先执行计划，再加 `--apply` 安装 systemd drop-in。该工具核对已生效的相同内容并接受重复执行。配置发生意外差异时停止，原 unit 的重新加载和受控启停继续走部署流程。

- 验证者使用 `validator-source`。候选配置基于原配置只启用 `public_state_sync`。保留原库、密钥、创世、签票和激活证书。区块正文与资产回执发布开关保持关闭。
- 有权披露原签名正文的归档提供方可在原节点配置中使用 `scoped_finalized_body_reads`。它按终局高度指定 `block_hash`（32 字节）和 `readers`（已授权的 ML-DSA-65 传输身份）。原生 UDP 和认证承载使用同一读取规则，每个分块都检查实际完成握手的传输身份，归档所有者还核对确切终局区块哈希。此权限只适用于获准区块的正文。节点加入、签名发现、换源、公开状态同步及既有资产回执规则仍沿用原入口。
- 非投票公读节点使用 `public-reader`。在原发行配置中固定一个属于同一已验验证者集合的上游传输公钥。沿原签名发现取址，原有两个引导、信任锚、公开读节点身份和缓存继续使用。现有服务的发布启动脚本使用固定配置摘要和 `follow-state --public-read-max-state-nodes`，并以本地可用资源限制快照验证。候选配置和启动脚本的摘要纳入部署清单。
- 更新公读高度前，核对上游的认证状态根和完整快照，再确认两个既有引导收到签名公告。验证者的状态查询和公读投递分别验收。故障演练只隔离被测读源，在空缓存客户端保留原签名，记录实际状态来源、认证块头、数字 UCA 号和独立验真回执。

Linux 跨机冷同步验收在有独立 systemd 用户会话的测试账户运行。预先从发行方核对清单与配置摘要，
从已验归档取得期望高度、状态根、节点和叶子数，并与提供方核对通信公钥指纹。两个引导及快照
提供方要在测试窗口内可用。运行目录必须是新路径，其父目录已存在。

```sh
python3 scripts/tests/linux-client-cold-network.py \
    --package-root "$PACKAGE" --manifest-sha256 "$MANIFEST_SHA" --profile-sha256 "$PROFILE_SHA" \
    --publisher "$PUBLISHER_SHA" --height "$HEIGHT" --state-root "$STATE_ROOT" \
    --nodes "$NODE_COUNT" --leaves "$LEAF_COUNT" --run-directory "$PRIVATE_RUN" --timeout 360
```

入口调用发行包内的原安装器，在同一服务进程内核对从高度零启动、接纳签名定位、从该发布者下载
完整状态的事件，以及持久化的公开身份证明摘要、连续区块头和状态节点数量。已有同名用户服务会中止验收。
结束后只清理本次 unit 及其启用链接。可分享文件为运行目录中的 `report.json`，同目录下的
`data` 和 `state` 保存该测试账户的私有设备资料。一次成功证明通过至少一个认证引导取得了定位，
两个独立站点分别可用及单站点退出需另行取证。

## 2026-11-07 当前最高归属：NOVOVM / NOVOCHAT共用主网唯一NOVONET

用户明确要求所有NOVOVM网络能力统一由主网唯一NOVONET管理，避免交易与聊天重复开发。
不是“原/新NOVONET”并存；重复实现按真实调用融合，保留正确且实际需要的代码。
这是落实本文原有“SUPERVM通用网络方向，NOVOCHAT首个手机产品验证场景”的定位，
不是另建网络项目、运行时、守护进程或第二套SDK。

| 所有者 | 职责与复用边界 |
| --- | --- |
| NOVONET网络所有者 | 统一组织发现、可信候选、端点观察/NAT协助、直连、中继/小节点转发、多跳选路、认证会话、重连及背压；复用已有实现，不让各业务另造网络。 |
| NOVOVM业务所有者 | 经原NativeChannel/NativeLifecycle消费网络，保留交易/APFL、验证者绑定、投票门槛、状态与原AOEM发布职责。 |
| NOVOCHAT业务所有者 | 消费同一网络能力，保留联系人/Privacy、E2EE、消息ID、寄存TTL、DeviceReceipt及原移动端生命周期。 |

统一指网络实现、策略和资源归属，不要求不同机器/用途共用一把钥，也不强制一个
进程或socket承载全部业务。传输持钥、中继资格、签票与资产支配权不可混用。
多个自愿节点可以提供路径，B不成为唯一入口或逐台审批中心。

普通设备自主生成身份、发现和连接网络，不向A/基金会/管理员申请许可证。
L1—L4 只描述设备性能，所有节点平权，无需第三方登记。设备档位和密钥数量均不决定投票权。
当前 4 验证者及 3 票门槛仅覆盖自营集合，全网自动确定参与集合与防重复计票仍需协议验收。
网络接线不擅自选择新权重机制，不降低当前门槛；未来全新设备自动发现、固定主网
承诺/状态证明核验、重连及退出应沿已有所有者落实，不把四机预约配对变成产品准入。

**2026-12-30 · 物理节点平权与抽签资格（目标规则，尚未启用）**

新老 UCA 均可在付费开户后单独申请验证者资格。设备证明绑定本网络、原 UCA 设备授权和物理设备，隐藏原始硬件标识，验证时检查撤销。设备持续在线、实际服务和当前公网出口另行核验。节点始终可以独立验块。无需保证金或质押，持币量、GPU、设备档位、持有人不影响权重。

每个有效物理设备至多一份，每个公网 IP 合计至多一份。共享 IP 的合格设备共同分享该地址的一份机会，先等概率无放回抽地址，再从入选地址内等概率抽一台。一个人持有 1000 台独立合格设备和 1000 个独立出口即可有 1000 份机会。虚拟机、容器、多账户、多地址、多端口、重装或换钥均不得增加资格。

换 IP 后由原设备自动重验新地址。既有 UCA 和有效设备证明继续使用，无需重新开户或付费。登记的新旧出口在下一个资格快照原子替换。新地址未核实或旧租约失效时暂停后续抽签，不能凭自报地址挤掉他人。已冻结轮次不得换人或重抽。稳定 IP 可减少重验，不额外加权。

主链仍走原NovoRUDP/APFL，不恢复已退役WSS主链入口。聊天仍使用的Iroh/TLS等
载体有各自当前合同与依赖；不得按目录名删除，也不得因聊天可用就未经接合和验收
直接宣称主链具备相同路径。已有候选与多跳规划不等于真实加密转发已经完成。
独立探测工具观察的临时NAT映射不等于实际节点socket的映射，接线须保原收包所有者
和预期身份绑定，不以探测IP替代连通性验证。

2026-11-07用户再次确认运行优先级：**默认原生NovoRUDP，Iroh只作备用托底**。
备用接线不得将全体对端强制改成carrier-only或关闭原UDP客户端入口；应由原owner
逐对端消费已认证的可用路径，保留同一业务、对象预算和未知发送结果。原生恢复须
重新认证，健康路径不逐消息重新赛跑，继续沿本文既有稳定性/冷却策略，不能把新增
carrier构造函数或本机Iroh往返测试写成自动选路、多跳或四机运行已经完成。

自动恢复、抗封锁和抗审查是持续实现与实测目标，不是任何情况下必联网的保证。
不可达时明确报告/保留原业务待处理状态；不能以身份降级、放宽重放检查或切换到
未经许可路径取得表面成功。多跳不自动证明匿名或抵抗所有封锁。

本节记录用户明确的架构归属与开发约束，不声称当前主链已接通全部NAT/中继路径，
不新增手机、公网或交易性能验收结果；下方历史实现记录按各自日期、算法和范围使用。

## 2026-10-20 v83 手机 L4 原生入口与自动接管

下方各节保留当时状态；“手机L4仅Iroh/原生入站未接通”的缺口由本节更新。
SDK `2ef8e2a3`、NOVOCHAT `2c9b2e6` 复用同 Application owner、节点身份、
SQLite和保管状态，在原 Iroh Endpoint 旁挂既有 NativeMailboxListenerV7。
Android按真实活动网络及代次发布已绑定UDP候选；不借用Iroh socket的NAT映射。
同服务的原生与兼容连接并行准备，原生认证/能力核验后取得业务优先权；
原生网络失效释放优先权，兼容载体继续工作，恢复后重新接管。UDP地址变化
不因此废弃独立的健康兼容会话；安全拒绝不能按网络错误绕行。

v83双机已原位安装。停止唯一Windows L3期间，双Wi-Fi的双向文字使用L4 UDP，
切蜂窝后一个方向UDP、反向Iroh（本轮观察direct），回Wi-Fi后双向UDP接管，
均取得设备持久回执且没有手动重连。图片、离线L3补收、重开及新消息回归通过。
详见生产台账；保留localDepositReady阶段性false的未定位观察，不宣称全程
每项服务均就绪。原生单候选不是完整多地址竞速或任意公网NAT穿透，Iroh托底
及发现依赖仍存在，本轮不等于自主冷启动、匿名性或全球抗封锁签收。

## 2026-10-20 Windows 同 owner UDP / V8 / TLS 共存接线

现有 `rendezvous_self_owned_owner` 的 V8 策略允许同时配置 native listener，
沿 `product_rendezvous_owned::Node` 同时服务原 UDP、Iroh/V8 和已配置 TLS。
仍为一个 DPAPI 节点身份、签名日志、SQLite 信箱和共享在途准入预算；不建立第二
套服务，也不把 TLS 443 配置静默停用。V7 保留旧互斥约束，未选择 V8 的
native-only 策略保持原行为。旧配置无需迁移，原 setter 在独占锁内更新策略。

NOVOCHAT `7bda41a` 已接同 pin 原生接管：原生认证及必要对象能力核验后才
让备用业务流退出，失败唤醒备用，恢复再接管；其他节点和 L4 不重启。
初次增加 UDP 入口需要手机取得并持久保存新签名来源后，在正常新任务中读取
候选；已经启动且原生候选为空的旧任务尚不动态增加分支。这与已知候选失效、
恢复后的自动回退/接管是不同场景，不能混同签收。

源码共存不证明公网可达。当前笔记本 IPv4 私网入口可用于双 Wi-Fi 真机验证，
蜂窝应按不可达原生路径回退，不能拿 Iroh 的映射地址冒充原生 socket 地址。
v82 已在原 Windows 节点及两台 Android 原位部署：双 Wi-Fi 下实际 UDP L3 业务
通过；两轮蜂窝回退至已批准 Iroh、返回 Wi-Fi 自动 UDP 接管，并保持 L4 与
图片/离线补收功能。具体耗时与失败保留在生产台账；不是公网 UDP 打洞或手机
L4 原生入站签收。全局 path 会被并行 L4 观察更新，不能把泛型回执的 path
当作每条 L3 请求的实际载体；应结合节点业务选择及原会话调用链。

## 2026-10-19 应用接线进展：解除原生 UDP / 载体互斥

NOVOCHAT `e185171` 的 `ContinuousMailboxWork::run` 已在原 owner 内同时推进原生候选与
已批准的结构化载体，原生尝试的可恢复网络失败不再阻塞其他载体及 L4 收发。
同一服务 pin 共享业务/回执通道；L4 来源不再因进入 UDP 分支被清除。
重新尝试读取原 pin 的最新可信地址，混合候选禁止静默退回 JSON 信箱。
冷启动对端描述的晚发布已接入原 Watch 游标，复用现有协议，不另设发现定时器。

这是 NOVOCHAT 的源码与本机真实 I/O 接线进展；手机仍为已验收 v79，尚未切换
候选配置。当前先可用者持续服务，不等于完成评分选路、同 pin 无缝迁移、原生
公网打洞或手机无外部 Relay 验收。宿主 native/carrier 配置互斥仍是独立待办。
不经信箱的设备交付仍需在唯一入站分发器接 handler，不能将 L4 信箱误报为业务
直达；聊天身份与服务身份仍须分别绑定。具体测试记录见 NOVOCHAT
`docs/implementation/P0_CHECKPOINT.md`，实现见 `app_delivery_adaptive.rs`、
`app_mailbox_routes.rs`、`app_native_io.rs` 与 `app_mailbox_descriptor.rs`。

## 2026-10-19 v79后复核（实现前记录，互斥及L4来源缺口以上节更新为准）

源码基线SUPERVM `f6de5b0e`、NOVOCHAT `0367480`。本节为源码审查，未切换
手机或节点配置，未新增吞吐/公网直连验收；现用v79与L3保持可用。

必须分别判断：业务是否经过临时信箱、数据载体是否为原生UDP、实际数据是否
经过外部Relay、发现是否依赖外部入口。这四项不能由“native”名称相互推出。

| 已有入口 | 实际能力与缺口 |
| --- | --- |
| NOVOCHAT `app_delivery_adaptive.rs::ContinuousMailboxWork::run` | 已存在原生UDP候选分支；候选非空则直接return `native_mailboxes`，不是原生失败后自动换Iroh的健康路径选择器。不能再写成手机完全没有原生接线。 |
| NOVOCHAT `app_native_io.rs::ApplicationIoOwner::native_mailboxes` | 在同一运行时按地址族绑定UDP，调用 `NativeEndpoint::connect_clients`、`NativeObjectLink`和既有Mailbox driver；当前从候选读取具体地址，不等于已完成移动公网打洞/地址更新。 |
| NOVOCHAT `app_mailbox.rs::run_native_continuous_v7` | 当前清除本轮peer/local source，不驱动原Iroh L4业务workers；持久记录不删。直接开启此分支会失去这轮并行L4服务，须先修复接线，不能以原生优先为由发布功能回退。 |
| NOVOCHAT `app_l4_task.rs::ContributionRequest` | 当前L4宿主仍接IrohConfig及已有Endpoint。原生L3拨号可用不代表手机原生UDP入站已完成。 |
| `novovm-relay/rendezvous_self_owned_owner.rs::set_native_listener` | 当前native-only监听与V7/V8 carrier模式互斥；不是同时监听全部载体并自动迁移的部署配置。 |
| `product_nat.rs`、NOVOCHAT `udp_path.rs::UdpAttempt` | 已有签名观察/探测、显式Direct策略及同socket探测基础。打洞成功不等于加密会话，fallback枚举不等于已建立中继；不能另绑定socket后假定继承原NAT映射。 |
| NOVOCHAT `protected_delivery.rs` / `message_delivery/automatic_session.rs` | 已有不经Mailbox的端设备交付、journal和DeviceReceipt，可复用。仍依赖CarrierStream；当前该类型承载Iroh/TLS，不可把它直接当作NativeEndpoint UDP流。持续手机Mailbox主链尚未调度该业务捷径。 |

最小集成顺序：先保留原Application owner下L4 workers和回执队列，解开当前
native/载体整段互斥；然后复用现有目录、UDP握手/换源与路径策略接原生候选，
独立验证失败后的合格后备。业务直达单独接现有protected delivery，不为此新造
消息协议或第二owner。源码审查不替代实现，亦不将本节当作新功能已验收。

选路先过滤Privacy、身份与用途范围，再在真实可达候选中优先自主原生路径。
“优先”不意味着每条消息先等不可达UDP超时，也不打断仍健康的会话去反复重选。
可用后备继续服务，原生恢复通过核验后按稳定性策略切换，避免抖动。真实安全拒绝
不能伪装为网络超时绕行。原Message ID、E2EE、持久回执、原TTL和未完成队列不变。
在线直达取得DeviceReceipt即可完成，不必另存一份；尚无设备回执且需要离线保障，
才按既有策略取得持久寄存。切路时仍可能重复到达，由原端侧去重处理。

验收分别记录：原生UDP实际收发、控制/发现依赖、数据直连或Relay、是否Mailbox
寄存。禁用外部Relay时不能只测原健康连接，要覆盖冷连接、换网与原消息恢复；
同时验证L4仍服务、原生不可达时不永久停止、授权撤销不绕过。只有两端在线不足
以证明NAT可穿透；没有可达物理路径时不承诺任何协议都能连接。无本轮实测不能
断言原生UDP必然快于QUIC，或P2P必然是最低时延路径。

官方背景：[Iroh路径切换](https://www.iroh.computer/blog/iroh-on-QUIC-multipath)、
[Iroh直连地址暴露](https://docs.iroh.computer/deployment/security-privacy)。
使用Iroh库、借Relay协助建连、实际经Relay转发分别标记；自主运行Relay也不同于
完全不使用Iroh软件。这些参考不证明本产品当前已实现自动切换。

日期：2026-10-12。状态：本轮采纳的架构原则与分阶段实施方案，**不是全能力已交付声明**。
本文定义 SUPERVM 的通用网络方向；NOVOCHAT 是首个手机产品验证场景。
不改变原 `novovm-node` 产品总控、AOEM 执行语义、金融账本或共识。

核对基线：SUPERVM `6f05f98f49961623a3f76724ac172cac146a35b2`，
NOVOCHAT `9f0f7f38cb956b9d5f131b855bfa9dee4d524e3d`；核对时两仓
本地/远端 main 一致、工作区干净。通用网络实现输入为 `51d50bf2`。
本轮仅阅读源码、既有实测记录和官方资料并形成设计；不新增构建、手机测试或部署。
当前验收依据见[生产台账](NOVOVM_PRODUCTION_READINESS_TRACKER.md)。

## 2026-10-14 最新修订：无许可参与与持续认证连接

### 同日增量契约：NVMBOX05 有界共享连接

NVMBOX04 的操作流与通知流原来各占一条 QUIC 连接。NVMBOX05 在原
Iroh/CarrierStream 和自主节点宿主内显式选择连接多流：一条已准入连接最多
4 条并发双向流，原 Endpoint/连接上限、收发字节窗口、存储及共享请求桶不变。
没有新账号、网络线程或调度器，也不代表跨所有联系人共享连接已经完成。

每条流仍独立执行原 Finished、节点 pin/允许设备校验、BeginContinuousV4、
AEAD 序号及能力检查。TLS exporter 上下文增加版本域和实际 QUIC stream ID，
不能把一个流的认证借给另一条流。根流和后续流均明确选择 NVMBOX05；旧节点
拒绝新选择器，不静默回退。存储协议、StoreReceipt、DeviceReceipt 和原 TTL
没有改变。旧 NVMBOX01–04 的绑定及生命周期保持原语义。

连接准入由一个作用域对象持有，普通流完成只释放流。作用域停止、撤销、安全
校验失败或不完整帧 IO 仍终止受影响的连接；不忽略 finish 错误，不复活取消的
会话。初始选择、握手、请求继续有界，传输持续存在不扩大服务或资源权限。
是否已部署手机、实际并发及恢复结果以最新生产台账为准，不能把本契约当成
生产容量、秒级时延、完整自主传输或匿名证明。

### 同日实现增量：NVMBOX04（组件验证通过，尚未部署手机）

在原自主节点分派和 Mailbox 服务内增加显式 `NVMBOX04`。它不调用
`offer_until`，不签发短期服务租约；接收方本地已确认的节点 pin 和载体 key
通过 `check_continuous_peer_v4` 持续检查撤销/替换/失效 owner，双方再完成原有
Finished 认证。加密的 `BeginContinuousV4` / `ContinuousReadyV4` 明确绑定选择；
不支持的版本拒绝，不降级到01–03。旧版本的到期与窗口检查完全保留。

`IrohEndpointOwnerV1::with_continuous_service_v4` 借用同一个端点和资源 owner；
不另建网络线程/调度器。本地 owner 停止、失效或撤销可打断等待；拨号/初始流
和每次完整请求仍有30秒IO预算。只有成功认证的V4流能在已完成请求的边界
取得下一个IO预算，超时/取消/部分帧不能复活。连续业务/AEAD序号不重置。
健康持续 Watch 可跨声明与寻址实例更新；空闲不发请求的连接按IO预算回收，
这是资源回收而非网络许可证。单条消息TTL、信箱能力、落盘及设备回执不变。

64次旧会话终身上限不应用于V4；改用同一 `MailboxServiceV1` 的共享请求桶，
默认突发64、每秒补充2请求。资源提供者可在创建 owner 时通过
`with_continuous_request_rate_v4` 设置有界速率/突发量，远程调用不能改动，
重新连接不能清零；既有帧/对象字节、并发、磁盘配额另行限制。它是本地资源
策略，不是持币/全网准入或NOV奖励。当前默认是保守组件参数，容量和秒级体验
仍需真实负载验证，不能据此声称生产吞吐。

节点寻址存储仍按60秒换代、90秒到期，但V4健康信箱流不依赖该实例或短期
声明截止。历史签名定位记录只用于找到原 pin 的载体；不是新鲜在线证明，
不能替代本次Finished，不能被作为旧版有效租约使用。Publisher限定的背书
没有隐式迁移为长期信任。平台仍需保管、原子迁移及恢复原信任/撤销状态。

待接线：NOVOCHAT仍使用NVMBOX03、60秒任务与10分钟工程选择；必须在原
Application owner 中做版本化运行设置/会话迁移，保留主动退出与Privacy。
当前手机/在用笔记本尚未升级，不计Android持续性、独立传输或匿名验收。

组件实测：同一QUIC认证流134.596秒、3个声明代次、70次初始Fetch后仍能
Put/Fetch/验证StoreReceipt；7种负向场景及重放、owner socket释放通过。
具体命令、旧版回归、首轮测试夹具修正和剩余边界见生产验收台账同日NVMBOX04节。

用户本轮定义及参考全文已核对。以下是新的实施约束，覆盖此前把短期声明/租约
截止直接作为全部健康信箱会话截止的目标设计；**现有 NVMBOX01–03 的安全契约
并未因此改变，新版运行时及双 Android 验收尚待完成。** 当前复核输入为网络
`767bca21`，合并主线 `8267dc4d`；NOVOCHAT 运行实现输入 `a5bc5c9`。

NOVONET 无许可参与，无须官方注册、持币、Publisher 或任何组织批准。双方愿意
通信且存在可用路径时，基础网络应自动连接、持续服务。验签确认对端并防篡改，
不是向互联网申请使用权。服务提供者仍有权选择服务对象、容量、带宽、存储期限
及免费/收费范围；NOVOCHAT 商业订阅只约束对应的有偿服务，不成为全网通行证。
这是一项可实施的参与原则，不把物理断网或所有可达路径被阻断宣称为可连通。

### 已确认的实际耦合

| 源码接缝 | 当前行为 | 新版应有边界 |
| --- | --- | --- |
| `product_service_host::ServiceLeaseHostV1::offer_until` | 每次服务 Offer 签短期记录并持久推进序号 | 发现声明描述当前节点/入口；正常刷新不撤销现有身份绑定 |
| `product_rendezvous_owned::run_self_owned_node_v1` | 60秒换寻址实例，实例90秒；NVMBOX03流窗口受 Offer 截止约束 | 临时寻址存储可按期回收，稳定信箱连接生命周期独立 |
| `mailbox_rpc::serve_mailbox_window_v3` / `IrohStreamV1::admit_service_window` | Finished 后单次原租约窗口，最多120秒 | 新版同一已认证连接持续服务；独立限制入站握手、空闲、请求大小/时间/速率 |
| NOVOCHAT `app_delivery::register` / `app_mailbox::run` | 自动任务最多60秒，`min(task, lease)-8s`后收尾 | 会话归唯一 Application owner；每条消息/操作有自己的期限与取消，任务接替不拆健康会话 |
| NOVOCHAT `ApplicationIoOwner` | 已复用 Endpoint 和健康 QUIC，但业务认证仍属于短任务 | 继续使用同一 owner 承载可用会话，不增加并行调度器 |

当前已有自主 pin 信任路径，不需 Publisher 持续批准；仍然存在上述期限耦合。
不能把“端点 bind=1”算作跨任务业务认证复用，也不能把普通中继当匿名路径。

### 新版生命周期契约

1. **发现与接入。** 缓存的签名声明只提供候选地址和绑定证据，按自身版本检查
   期限、签名、序号、防回滚及撤销。失效声明不证明节点在线。新连接通过有界的
   实时挑战/Finished 确认预期节点和实际载体绑定，不通过旧过期授权取得新权限。
   自主本地 pin 信任与第三方限定背书继续分开，不把后者改为无限授权。
2. **健康会话。** 新版显式选择持续服务，维护认证对端、载体绑定、协议版本、
   连续防重放序号和会话密钥。仅仅更新服务声明或更换不相关的寻址存储实例，
   不应清除这份绑定、关闭流或重新初始化整条通讯链。声明期限不再承担网络
   参与许可的作用；安全身份轮换按明确握手进行，不直接重置 nonce/计数器。
3. **每次服务。** Put/Fetch/Watch/Consume 共用现有协议/存储语义。接收方的
   有限能力、对象原TTL、配额、节点贡献选择、执行状态、并发和背压照常检查。
   单请求超时、空闲连接回收与有限缓冲用于防耗尽，不能成为不断重发通行证。
   字节/速率预算按滚动或持久资源消耗计量，不能靠重新建连清零额度。
4. **真正失效。** 身份或绑定改变、明确撤销、用户停止、平台无执行条件、载体
   实际失效及不可恢复存储错误按影响范围终止。单条消息/信箱能力到期只停止
   相应操作；有效性未经证实不得继续。已提交 StoreReceipt/DeviceReceipt
   不因连接关闭倒退，未知结果仍以原ID查询或幂等重试。
5. **资源控制。** 新增共享贡献控制 `767bca21` 是节点对自有资源的选择，不是
   全网许可。关闭后不承接新存储义务，原已承诺密文保留到原期限/有效逐设备
   确认；能否继续网络服务由用户选择和平台执行条件决定。L4机会性副本仍不能
   替代独立持久副本。现有19项组件回归不表示手机贡献已上线。
6. **用户与商业选择。** 新的常规运行设置是可撤回的本地产品选择，不继承或
   偷改旧十分钟工程许可。必须有明确版本与迁移记录；保留先前退出选择及
   Privacy默认，未合格外部路径只能按用户实际批准的范围使用。有偿服务权益
   的到期不能撤销用户运行自有节点、访问其他自愿节点的网络参与权。

### 分步实施与签收

当前 L4 提交完成后，先升级同一服务选择器及载体/认证生命周期；保留 NVMBOX03
负向回归，不将到期错误加入重试白名单，也不通过增大常量实施新版。随后由原
Application owner 接入长期会话，把现有消息 journal、通知游标、回执和短操作
接到该会话上。版本不支持时明确返回不兼容，不能静默降级成另一种授权含义。

载体接缝也必须显式处理：当前 `IrohControlV1::new` / `operation_with_lane`
只接受有截止时间的操作，帧IO依赖 `io_deadline`。不能简单删除这些旧版检查或
给所有调用开放无限 scope。新版的本地owner寿命与每次拨号/握手/请求IO预算应
分别构造，取消/撤销仍能立即打断等待。当前 `MailboxClientSessionV2` 的64请求
终身上限属于旧会话契约；新版持续服务应有真实速率/队列/字节边界，不能直接
改为极大计数，也不能为了重置计数定期重建认证。连续nonce/序号耗尽必须拒绝
或经过明确更新密钥的协议，不得归零后复用原密钥。

共享组件先验证：真实流跨多个声明/寻址实例更新持续收发；错误公钥/协议/重放/
撤销仍拒绝；操作超时或预算耗尽不会扩大权限；节点停止及平台取消正确释放资源。
之后两台正式 Android Wi-Fi/蜂窝保留原身份、联系人和历史，跨多个原60/90/120秒
边界持续新消息和离线补领，记录业务握手数、流中断原因、通知及设备持久回执时延。
包括网络中断、恢复、App重开、节点资源关闭与安全撤销；不能只验证长连接存活。
旧协议/旧授权与新协议验收分别记录；不把小样本称为P95或生产/匿名签收。

## 2026-10-13 最新修订：自主入网与统一账户

**2026-10-24 经济口径覆盖：** NOVOCHAT 默认按量、只收 NOV，余额和已到账
收入长期保留；取消旧最低 5 USD 创始人分账及 1–3 个月试用建议，免费体验为
有资金、容量和责任提供者保障的一个自然月。网络参与权不等于服务免费。
报价、预算和奖励仅引用[统一经济基线](../docs_CN/NOVOVM-ECONOMICS/NOVONET-SERVICE-ECONOMICS-BASELINE-2026-10-24.md)，
设计已更新，实施未交付；
已有有效额度不逐消息等链上结算，不引入唯一官方订阅认证服务器。

用户进一步明确：网络参与不能取决于官方/开发者 Publisher、公共 CA、持有
NOV 或链上注册；验签用于确认密钥与防篡改，资源许可由实际提供者控制，
不形成全网准入机构。一个 UCA 账户贯穿钱包、聊天和手机 L4，保留用途密钥
及花费权隔离。L4 自愿提供有限服务，NOV 奖励按真实贡献与既有结算规则执行。

完整源码复核、非破坏性迁移及验收见
[自主入网、统一 UCA 与 L4 贡献契约](NOVONET_SELF_SOVEREIGN_IDENTITY_V1.md)。
`PeerSignedRelayRecordV1` 已有节点自签原语；当前手机 managed 路径仍依赖
背书来源，已有 NOV 账户绑定和真实手机中继尚未完成。下一段应接通无强制
Publisher 的自主路径，结合长期 owner/cache 迁移；不再扩建全局发布者审批。
旧背书路径可保留为可选服务，原签名、撤销、联系人连续性与 Privacy 仍验证。

此节覆盖下文将独立发布者当作全部节点前置的表述及实施顺序，不把设计决定
当作运行时已迁移。此前持续监听修复和真实失败记录继续保留。

## 2026-10-13 修订：持续服务、统一产品运行与自主传输接线

此节采用用户最新直接要求，覆盖下文历史实施顺序中的限时工程运营安排。
两份参考附件已依指定顺序全文阅读；附件中的 GitHub 自述及建议不是验收证据。
复核输入为 `d57afa6a` / NOVOCHAT `656c0cc`，本轮持续镜像修复已提交
`bf7ca269`。这不是全部网络已经交付的声明。

**决定：保留 Iroh 并收尾已有连接稳定性；统一由 NOVONET 选路。优先复用并接通
原生 NovoRUDP 和自有 WSS，Iroh 是可替换的兼容/备用载体。停止增建限时测试许可
或测试专用续期系统，后续开发与实机验证采用同一产品代码和运行契约。**

### 稳定性与安全的关系

长期节点身份、监听端点、服务授权、客户端会话分别管理。正常来源更新或授权
续期不主动拆除仍然可用的服务入口；提前准备、验签并原子切换新授权。若新的
业务授权不可用，只拒绝失去授权的业务，保持身份、恢复入口和合法的其他业务。
运营者停止或撤销服务时才关闭对应入口，不能用持续监听继续过期业务。

E2EE、真实身份认证、防重放和撤销是基本通信能力；匿名性另行验证。稳定不能
靠跳过这些检查实现，安全也不能用固定频率掉线来冒充。继续默认 Privacy
失败关闭；此次并未批准把默认模式改成普通单跳。用户明确选择的直接/普通
路径按其暴露边界运行，不用“工程模式”名称长期替代产品授权设计。

### 同一产品的长期运行契约（尚待完整实现）

| 对象 | 产品契约 | 当前实现及迁移要求 |
| --- | --- | --- |
| L3 本地运行许可 | 安装/启用时由设备运营者授予，直到停用或撤销；不每天重新征求开发测试批准 | V1 mirror 配置绑定固定期限且初始化最多 24h；此限制需要版本化替换，不能把旧凭证改成永不过期 |
| 节点长期身份 | 系统托管、重启恢复；撤销和正式轮换单独处理 | 保留 DPAPI/平台密钥、签名序号、journal 与撤销历史，不重新生成身份绕过旧状态 |
| 来源镜像入口 | 稳定监听，只分发合法签名来源；入口无来源时等待，不伪造来源 | `bf7ca269` 已取消 mirror 的 110s 周期重绑，但仍在原 V1 期限内运行 |
| 节点服务授权 | 自有服务可由运营者签署描述并管理资源；选择第三方背书服务时才验证其限定授权 | 复用自签记录、在线认证及 lease book 持久状态，接通明确区分来源的自主路径；不得自签冒充第三方背书 |
| 首次信任及地址 | 长期可信公钥与可变地址/短期在线证明分开；一次入网后合法更新，不每天导入邀请 | 现有手机 binding 还包括镜像地址和截止时间；需有版本、有持久原子提交的信任迁移，保留旧检查点 |
| 会话与请求 | 连接按真实健康与授权管理；短请求有资源预算，会话换钥不等于全节点重启 | 普通客户端 120s 作用域、寻址端点任期仍存在；本片只修 mirror，不能声称所有周期重连已消除 |

本地启用服务的决定来自运营者；远端是否信任这个节点来自各自配置的信任锚和
已验证声明。两者都不是政府牌照或项目方统一审批。“同一产品运行”不等于旧
签名可以无期限复活，也不表示当前未验收产品已经达到发布标准。

升级使用现有 owner/cache 做一次受授权的版本化迁移：先验证旧托管身份和状态，
再原子保存新运行政策及信任绑定，崩溃恢复只能落在完整旧版或完整新版；不得
清空数据库、重建联系人或修改 Message ID。已过期旧入口不能自行续权；迁移
依据本次用户确认的产品运营决定建立新政策，撤销历史继续约束新政策。发现
密钥/日志损坏仍报错，不偷偷重新注册。回滚防护仍需可靠的新鲜度依据。

### 实际复用矩阵与调用链

| 能力 | 当前真实代码/记录 | 手机接线结论与最小后续动作 |
| --- | --- | --- |
| 原生 NovoRUDP | [帧、修复窗口与发送状态](../crates/novovm-network/src/novorudp.rs)，[既有跨机 2400 对象记录](NOVORUDP_TRANSPORT_BOUNDARY_RESET_V0_SIGNOFF.md) | 历史跨机记录不是本轮 Android 结果。普通 App 自动链中没有接通这个原生 UDP 可靠传输循环；先复用既有算法与取消/流控边界，再接同一消息 owner，不能复制金融业务收发循环 |
| NOVOVM WSS | [duplex client](../crates/novovm-network/src/duplex/product_relay_client.rs)、[byte stream](../crates/novovm-network/src/duplex/byte_stream.rs)；启动选择 `--runtime duplex-v2` | NOVOCHAT `app_delivery::worker` 已有 WSS 分支，经 `authorized_wss_endpoint` → `authorized_tls_delivery` → `RelayByteStreamV1`。它尚未成为当前 managed 自动链中的原生优先/自动备用候选 |
| Iroh 当前手机主链 | NOVOCHAT `AdaptiveWork.run` → 来源刷新 → `automatic_round` → `run_protected_round` → `run_connection_round` → `run_connection_attempt` → `with_iroh_scope_v1` | 已有双机有限样本；当前不能把“原生 NOVOVM 失败后自动转 Iroh”写成已完成，因为这个实际执行器仍创建 Iroh 端点 |
| 通用认证帧流 | [CarrierStreamV1](../crates/novovm-network/src/carrier_stream.rs) 已接 Iroh/TLS，真实 exporter binding + 节点签名 | 延用现有接口，新增载体不得伪造 VerifiedTransportBinding；不是再造一套聊天协议 |
| NAT 与候选排序 | [product_nat](../crates/novovm-network/src/product_nat.rs)、[adaptive_overlay](../crates/novovm-network/src/adaptive_overlay.rs)；NOVOCHAT 有 `udp_path`、`adaptive` | 组件与诊断不等于普通 App 完整自动打洞；迁接到 SUPERVM 通用任务所有者，禁止并行出现第二个业务发送者 |
| KINGCLUB 媒体/UI | NOVOCHAT `MEDIA_REUSE.md` 与迁入源码：录音生命周期、音频约束、容器清理 | 继续复用；媒体轨道、通话状态及转码适配新 E2EE 信令。旧 CCSOP 账号、上传和 TURN 凭据不能成为新产品中心依赖；KINGCLUB 只读 |

注意 `novovm-network::novorudp` 与 `duplex::novorudp` 是不同版本边界，不按类型
同名推断线格式互通。WSS/QUIC 已提供可靠字节传输，复用 NovoRUDP 帧与节点
认证时不再叠加 UDP 重传引擎。消息持久回执属于业务确认，仍要保留。

### Iroh 在 L3 上的位置

采用 Iroh 开源技术和依赖第三方公共 Relay 是两回事。具备可达入口及资源的
L3 可提供兼容 `iroh-relay` 服务，由统一选路发现/选择；其他 L3/L4 可以只作为
客户端或受限贡献节点。自托管不要求 IDC，但仅启动进程不会创造公网可达性。
当前 `novovm-bootstrap-mirror` 是来源分发入口，不是完整 Iroh 数据 Relay。

原生直连/自主 WSS 优先；合格自托管 Iroh 可作为自主兼容备用；第三方 Relay
只在既定策略允许时使用。安全拒绝不触发“绕路重试”，不能为了遵守排序先
等待所有不可用路径依次超时；在总预算内按已知能力与健康选择候选。
UDP 受限时须测实际 Relay TCP/HTTPS 路径、DNS 和控制面是否仍可用，不能把
两个依赖相同被封出口的候选算成独立故障域。

官方[自托管 Relay 配置](https://github.com/n0-computer/docs.iroh.computer/blob/main/add-a-relay.mdx)
支持自有 Relay；实际部署须匹配本仓固定版本互操作。
[官方隐私边界](https://docs.iroh.computer/deployment/security-privacy)明确 Relay
仍可观察连接元数据。由自己运营不自动满足匿名资格。

### 执行顺序和本轮边界

1. 持续 mirror 修复已独立提交 `bf7ca269`：28 个载体、41 个租约、15 个进程
   用例通过；跨两个旧切换点 51 次刷新成功。不是 24h 或手机 E214 闭环。
2. 接下来按最新自主入网契约交付无需官方 Publisher 的节点路径、同一 owner
   的长期运行政策与现存手机信任迁移，连同寻址服务的稳定端点/短授权分离；
   停止新建一轮轮 24h 测试镜像和邀请，不以发布者续权作所有节点的前提。
3. 用原联系人与待发 ID 完成正式 App Wi-Fi/蜂窝连续恢复；记录直接/中继及
   第三方依赖，分别验收原消息、新消息、持久回执、重启和下一轮可继续。
4. 原生 NovoRUDP/WSS 接入现有业务调用链，先与 Iroh 做同条件真实对照，再把
   合格自主路径设为优先；同时按可达条件交付自托管 Relay，随后验证第二故障域。

第 2–4 项仍待实现/验收，不要求买新硬件、开 IPv6 或重置两部手机。Iroh
不再扩展独立目录、联系人、许可或路由系统；NOVONET 持有同一套通用能力。
本次没有创建新 24h 镜像、安装新 APK、改写手机信任库或新增消息样本。

## 1. 采纳的核心决定

NOVONET 是 NOVOVM 的自主通讯网络能力，不另建区块链、中心路由平台或聊天服务器。
**先满足身份、授权与隐私策略，再优先选择自主路径，在有界预算内使用其他已批准路径。**

1. 通用发现、节点授权、连接载体、路径调度和重连归 SUPERVM；联系人、消息 E2EE、
   原业务消息 ID、端侧历史和设备持久回执语义归 NOVOCHAT。
2. 自主性按运营与实际依赖评估，不按库名评估。Iroh 开源代码可以长期复用；
   由 NOVOVM 独立运营者部署的兼容 Iroh Relay 可以成为自主路径。
3. 自主路径包括用户/社区/独立运营者提供的合格能力，不等于仅使用项目团队服务器。
   外部服务可作为明确授权的补充，不成为唯一信任根、入口或强制数据通道。
4. “多路径”指多种可替换的合法连接方式，不默认将同一消息同时散发给多个中继。
5. 默认 Privacy Fail Closed。普通单跳中继与直接连接只按既有显式许可使用；
   工程模式不得显示匿名，自动化不得把工程许可推广到其他联系人、用途或期限。
6. 共享 IPv4、CGNAT、IPv4-only 是应支持的参与环境。公网入站、IPv6、路由器
   改造不作为普通终端加入条件；实际可达能力决定其能提供哪些服务角色。
7. 原 Message ID、联系人信任和内容密钥不随传输供应商改变。路径 ACK、链上
   交易完成、服务节点接收都不能替代收件设备的有效持久回执。
8. 本地学习只调整合格候选的排序和等待，不能创造权限、隐私资格或服务可信度。
9. 先完成正常聊天的自动收发与恢复，再逐步补服务持续性、自主载体和可替换路径；
   不因本设计立刻开发十种适配器。交易和贡献奖励结算仍后置。

## 2. 三个正交维度与职责

全球终端时间差由通用网络时间视图处理，保留设备系统时钟；参考
[网络时间与差分校准策略](NOVONET_TIME_POLICY_V1.md)。校准同样受认证、路由、
撤销、误差及原始操作期限限制，不作为放宽安全门禁的例外。

不能把“自主 / 外部”“QUIC / WSS / Iroh”“匿名 / 单跳”混成一个枚举。

| 维度 | 记录什么 | 不能推出什么 |
| --- | --- | --- |
| 运营与依赖 | 经核对的运营者、信任来源、故障域、控制面与数据面外部依赖 | 域名叫 NOVOVM 不证明独立运营；两台服务器不必属于两个故障域 |
| 协议与载体 | 实际版本、认证流/数据报、可靠性、取消、流控、平台能力 | Iroh URL 不能替代 NOVOVM WSS；TCP 443 不保证不会被识别 |
| 暴露与隐私资格 | 对端/入口/中继可见信息、角色隔离、策略许可、验证证据 | 自托管、TLS、relay-only 或三个中继串联都不自动产生匿名资格 |

```mermaid
flowchart TD
    APP["NOVOCHAT：联系人、E2EE、加密队列、设备回执、UI"]
    POLICY["SUPERVM：通用授权及隐私资格检查"]
    DISC["SUPERVM：可信来源、发现、租约与撤销"]
    PLAN["SUPERVM：有界选路、实际路径观察与恢复"]
    OWN["自主运营载体：直连、NOVOVM WSS、兼容 Iroh Relay"]
    EXT["明确批准的外部载体：第三方 Relay；后续可选适配"]
    WAIT["无合格路径：等待合法恢复"]
    APP --> POLICY
    POLICY --> DISC
    DISC --> PLAN
    PLAN --> OWN
    PLAN --> EXT
    PLAN --> WAIT
```

图是目标职责关系，不表示全部接线已存在。Network Controller、Connectivity Engine、
Privacy Policy Engine 是职责名称，**不是新增独立服务器或第二个产品总控**。
复用 `novovm-network` 和原产品/平台生命周期所有者，不增加平行身份库或目录。

NOVOCHAT 提供联系人与用途授权、应用隐私需求、系统网络变化和生命周期窗口；
SUPERVM 在探测/连接/发送边界强制执行通用门禁。客户端保留业务侧复核，不能
仅信远端声明“匿名”。现有 NOVOCHAT `adaptive.rs` 的通用排序仍在聊天仓库；
后续逐项迁接、验证等价性并退役重复路径，不能把设计归属写成迁移已经完成。

## 3. 可复用源码与当前缺口

以下为限定范围源码核对，不是全项目安全审计。存在类型、候选枚举或测试不等于产品全程接线。

| 现有入口 | 已核对事实 | 后续边界 |
| --- | --- | --- |
| [product_directory.rs](../crates/novovm-network/src/product_directory.rs) | 签名目录、信任策略、七种 BootstrapSourceKindV1、有界候选 | 来源枚举不是所有分发渠道都已上线；签名不证明运营独立性 |
| [product_bootstrap_refresh.rs](../crates/novovm-network/src/product_bootstrap_refresh.rs) | 已批准镜像、V2 来源刷新、固定错误阶段及有界重试 | 固定镜像许可续权、更多独立来源和冷启动产品体验待交付 |
| [iroh_transport.rs](../crates/novovm-network/src/iroh_transport.rs) | Iroh 1.3.0；Minimal、清默认 lookup、显式至多 4 个 relay、禁自动映射、可禁 IP transport | relay-only 不是匿名；显式 DNS 仍需纳入暴露与依赖审计 |
| [carrier_stream.rs](../crates/novovm-network/src/carrier_stream.rs)、[tls_transport.rs](../crates/novovm-network/src/tls_transport.rs) | 已有 Iroh/TLS 统一认证帧流、binding、取消/期限和 selected_path 入口 | TLS 接受调用者提供的 IO，不自行建 TCP/WSS 通道；尚非所有载体的完整调度 API |
| [transport_binding.rs](../crates/novovm-network/src/transport_binding.rs) | 传输绑定与节点认证握手已有实现 | 更换适配器须继续绑定真实连接，不接受调用者伪造已验证状态 |
| [adaptive_overlay.rs](../crates/novovm-network/src/adaptive_overlay.rs)、[product_nat.rs](../crates/novovm-network/src/product_nat.rs) | 路由模型、节点能力和签名 NAT 探测已有实现 | 路由选择结果不等于已建立路径，更不等于全网 NAT 穿透成功 |
| [product_mainline_overlay.rs](../crates/novovm-node/src/product_mainline_overlay.rs) | 原 node 有实际 WSS 中继启动与网络运行代码 | 入口要求 RelayNovoRudp/Wss443；不能据名称认定已自动切任意 QUIC/WSS |
| [寻址入口](NOVOVM_RENDEZVOUS_ENTRY.md)、[Windows owner](NOVOVM_RENDEZVOUS_WINDOWS_OWNER.md)、[发布者](NOVOVM_BOOTSTRAP_PUBLISHER.md)、[来源镜像](NOVOVM_BOOTSTRAP_MIRROR.md) | 自有认证寻址、系统密钥托管、任期签发/恢复及分发已有组件/进程验证 | 系统常驻、发布者文件异常、镜像自动续权和 24 小时运行仍有缺口 |

NOVOCHAT `app_delivery_adaptive.rs::AdaptiveWork` 已调用上游来源刷新，再进入
既有发现、认证、受保护发送/接收与签名回执。正常 Android 已有 Wi-Fi/蜂窝
双向正文和两个方向的持久确认；反向原 ID 回执在 `9f0f7f3` 对应实测中恢复，
两端重启后无重复。附件中“反向仍未知”已过时，不再据此安排同一修复。

当前仍是显式工程页面发起任务，常规输入框的全自动在线收发未交付。该次节点/
镜像配置借用第三方 Iroh relay；手机消息实际直连/中继未逐次测得。不能推断
所有消息都经过 relay，也不能推断已摆脱第三方控制面依赖。

## 4. 路径分类、准入与优先级

| 路径族 | 目标用途 | 当前定位与限制 |
| --- | --- | --- |
| 邻近/局域网 | 局部可达、未来断外网时邻近通信 | 局域直连与 Wi-Fi Direct/Mesh 不是同一完成项；邻近发现须独立授权 |
| 直接 Iroh QUIC / NovoRUDP | 双方允许暴露地址时的低开销连接 | 已有相关载体/探测；Iroh QUIC 不计成独立第二种协议；直连不默认合格 Privacy |
| NOVOVM WSS | TCP/TLS 可用环境的通用中继 | 已有真实程序与局部接线，需接同一选择/恢复契约；不是任意 HTTPS 代理 |
| 自主运营的兼容 Iroh Relay | 复用成熟穿透/转发，减少对公共 relay 的依赖 | 尚待自托管部署和双机验收，不能仅换域名；需核对版本、证书、访问控制和资源限额 |
| 已批准的外部 Iroh/WSS 服务 | 自主候选受阻时的补充 | 当前第三方 Iroh 工程路径已有样本，仍受暴露边界、服务许可与供应方可用性约束 |
| WebRTC/TURN、HTTPS 兼容载体 | 媒体或特定受限网络的后续适配 | 需独立信令/鉴权/封装与互操作验证，不宣称当前透明兼容 |
| Tor/Snowflake/WebTunnel | 可选匿名网络或受限入口适配 | 保留既有研究和失败证据；不作为普通自有网络推进前置，也不自动赋予全部流量匿名资格 |
| 加密临时信箱 | 对端离线时的延后交付 | 应用存取语义与通用存储能力组合；不是一个实时传输协议，网络 ACK 不等于 Delivered |

Iroh 可自行部署兼容 relay；公共服务并非库的强制要求。生产选型依据其
[官方 relay 说明](https://github.com/n0-computer/docs.iroh.computer/blob/main/add-a-relay.mdx)
与[固定 v1.3.0 服务源码说明](https://github.com/n0-computer/iroh/blob/v1.3.0/iroh-relay/README.md)。
NOVOVM 部署必须符合本机客户端现有限制：显式 HTTPS/443、有效 TLS、批准的
relay 集合；新鉴权方式先做兼容设计，不能把密钥放 URL 查询参数绕过现有限制。

优先级分两步：先排除任何不合格候选，再在集合内偏好自主运营及独立故障域。
不为等待一条已明显故障的自主路径耗尽全部时限；在其阶段预算结束后，才按
已批准政策使用备用。低延迟的外部服务不能仅凭评分绕过运营偏好与权限。

普通共享地址设备可以靠出站连接参与；成为可供陌生互联网终端接入的独立
relay 则必须实际具备可达入口或经验证的网络通路。在 CGNAT 笔记本上启动
relay 进程不会自动产生公网入站。通过同一外部 relay 接入的十台手机不能
算十个独立公网出口；IPv6 只是可选通路，固定/动态 IP 均不是身份根。

## 5. 引导与自主性要覆盖整条依赖链

继续复用已有 LocalCache、EmbeddedInstall、QrInvite、FriendInvite、Community、
Official、DiscoveredDirectory 来源及签名清单，不创建公开的全网用户/IP 目录。
初始信任来自明确可信的安装信息或邀请；陌生镜像返回自己的公钥不构成授信。
发行者是本地信任政策选定的签名者，不是所有设备入网都要找官方审批的机构。

候选仅按需要、有数量与字节上限、有效期、用途和撤销规则披露；支持多来源
不等于无限询问所有入口。隐藏完整目录不能隐藏已实际连接的目标 IP，防批量
枚举需要另做分发/滥用设计。缓存防回滚、可信新鲜度和日志轮转沿原 owner 补齐。

“不依赖第三方 Iroh 公共 relay”的验收须同时覆盖：初始入口、来源镜像、任期
授权、寻址、DNS/证书依赖与消息数据路径。数据最终变成 direct 不能证明建连
没有用过公共 relay。控制面/数据面分别记录，不用一个 self_owned 布尔值抹掉依赖。
官方全部退出实验也包括发布者与必要的授权续期，不能只测热缓存尚未过期的几分钟。

## 6. 统一调度契约：在既有实现上补齐

以下为待逐项落地的契约字段，不声明存在同名 RPC，也不要求为此新增 crate。

| 对象 | 必须携带或保证的内容 |
| --- | --- |
| 候选描述 | 作用域内句柄、协议/版本、经验证的端点绑定、来源与期限、服务角色/许可、可观察信息和独立性证据；不给全网公开联系人索引 |
| 请求政策 | 用途、双方联系人许可、最低隐私要求、允许的运营者/外部服务、网络代次、截止时间、字节/并发/能耗预算 |
| 活跃路径 | 真实认证的 binding、策略版本/网络代次、取消句柄、背压、已观察载体类型与局限；不能由远端自报资格 |
| 结果事件 | 固定原因类别、实际路径证据、有效期限；连接成功不等于应用消息已送达 |

操作顺序：本地政策和权限 → 验证候选/来源 → 隐私资格筛选 → 有界连接尝试 →
真实传输/节点/联系人验证 → 消息交换 → 接收设备耐久回执。发现、DNS、探测、
撤销查询、附件、回执、信箱领取/删除都受同一暴露约束，不能等连接后才补隐私检查。

自动调度沿原 Application 唯一任务所有者接入，不允许页面重建、多个按钮或
网络回调各自启动无约束发送循环。发送/接收公平调度；两端须通过已认证的
发现/协商确定兼容路径，不能各自评分后永远选中不同协议。旧代次的迟到完成
不得恢复已取消连接或覆盖当前业务状态。

当前手机任务期限仍为 30 秒；来源刷新总预算 12 秒、单次连接最多 5 秒、读取/
结束各最多 3 秒、至多两轮/两个镜像。这些是当前受测上限，不是长期产品 SLA。
所有子任务使用剩余总预算，不能因换载体或重建 scope 重新计时。未来并行
候选只在预算预留后有界启用，优先不同故障域；建立路径后取消多余探测。
应用数据默认单一活动发送者，未证明重复投递安全前不得做多路正文抢跑。

网络变化、联系人/策略/撤销变化使旧操作代次失效；新一轮重新核验，不沿用
旧路径资格。移动后台由系统决定执行机会，自动重试不是无限保活。

### 错误类别决定恢复方式

| 事件 | 处理规则 |
| --- | --- |
| 已明确分类的连接超时、reset、载体 IO 中断 | 同等保护的已批准候选内有界退避/换路，保留原业务消息，不授新权限 |
| 来源过期或短期任期切换 | 通过仍有效的分发许可取得新签名来源并完整验证；不延长旧授权，不能回退旧缓存 |
| 分发许可本身过期、撤销、联系人拒绝 | 终止受影响操作；只有新的合法授权/可信状态更新可恢复，换端口或换库不能绕过 |
| 坏签名、错误公钥、错误版本、回滚证据 | 当前任务终止并拒绝相应材料；不能把同一失败身份包装成另一个候选继续使用 |
| 本地加密存储失败、身份状态不一致 | 停止投递/确认，保留可恢复状态；不能通过切换服务端掩盖本地失败 |
| 预算耗尽、系统暂停、全部候选不可达 | 保存已承诺的加密队列并显示等待/失败原因；在新的合法触发与额度下恢复 |

安全拒绝的作用域必须明确：被撤销身份的所有路径都失效；不应永久封死一个
与其无关且之后独立验证的正常节点。当前失败任务仍终止，未来恢复必须证明
使用新的有效证据，不把“失败重试”变成验签漏洞。普通 socket 错误也不自动
等于瞬时故障，沿现有类型化错误分类扩展。

## 7. 换路保留消息语义

发送前将原业务 Message ID、目标设备范围、内容承诺及加密待发状态耐久保存。
消息正文/内容密钥由 NOVOCHAT 管理，传输端点临时密钥不得替代联系人身份或钱包密钥。

旧路径发送结果未知时，保留原业务身份与未确认状态；按原会话恢复规则或新
认证会话重新封装。不跨会话盲放旧密文帧，不重用不适用的序号/nonce，不把
同一 Message ID 绑定到另一正文。接收端按授权发送设备、会话/联系人范围和
原消息身份验证去重，原子保存正文及去重/回执状态；重试返回原有效回执。
不能凭任意同 ID 字段就确认，也不能依靠正文字符串相同判重。

只在验证接收设备已耐久保存的签名回执后更新 Delivered。多设备逐设备确认，
不因手机收到而删除平板唯一未领副本。临时信箱继续有容量、对象数量、总预算、
TTL、续租和删除规则；换路径不重置 TTL，不产生网络历史归档。

语音视频使用独立的时限、流控、抖动/丢帧策略及媒体 E2EE；过时音频帧不能
进入文本消息的可靠重传循环。文字路径合格不证明媒体路径合格。

## 8. 隐私资格、学习与可核验的诊断

Privacy 的目标保持：不向联系人暴露真实 IP，在声明的不串谋假设下隔离单个
转发角色看到的完整关系。单跳 relay 仍可能观察端点与流量；Iroh 官方
[安全说明](https://docs.iroh.computer/deployment/security-privacy)亦区分加密与
元数据保护。其页面的功能时间表不能覆盖本仓固定 1.3.0 的实际源码核对。
链路 TLS/QUIC 与聊天消息 E2EE 是两层保护，任一层都不自动证明匿名或全程抗量子。

自主匿名路径另做逐跳密码、角色/运营隔离、不可关联字段、入口选择与主动
时序攻击验证。不能仅按跳数升级资格，也不以低延迟保证完全抵抗全球观察。
Tor 的 [Snowflake](https://community.torproject.org/relay/setup/snowflake/) 是其接入
生态的志愿代理方案，不能把任意 NOVOVM QUIC 流直接交给它当通用 relay。

先使用可解释的本地统计：按粗粒度网络类型/策略维护有界成功率、认证耗时、
恢复时间、耗电/字节消耗与近期故障，网络变化后衰减。现有 NOVOCHAT 本地
调度统计不是跨设备训练系统。训练/评分不读取正文、通讯录、钱包身份、SSID、
完整 IP 历史或长期联系人轨迹；不向远端自动汇总。高分不能解除撤销或隐私门禁。

后续每次验收分别记录：

- 策略与许可是否满足，操作用途、网络代次及固定失败类别。
- 引导/寻址/数据每一阶段的实际 direct / relay / unknown；路径迁移前后均取样。
- 经核对的运营归属及第三方依赖；无法证明时记 unknown，不按配置推断成功路径。
- 建连成功、认证成功、消息落盘、持久回执四个独立结果；恢复时间及尝试次数。
- 聚合流量/耗电、故障域切换和后台执行状态；测试日志与生产最小诊断分开。

已有 `selected_path()` 是观察接缝，不是完整路径审计。受控测试可在本地保存
必要抓包，源码仓库不提交密钥、完整设备拓扑或截图；生产诊断默认不保存能
重建用户关系的原始轨迹。路径可能在连接中迁移，单次截图不代表整个会话。

## 9. 普通电脑与手机的参与方式

每台客户端默认承担自己通信的轻参与角色，不要求持币、运行全链或提供公网
入站。贡献转发与寄存由用户另行开启，按真实在线窗口、带宽、电量、温度、
并发及磁盘额度准入；软件安装量不能计作稳定服务容量。

Windows 密钥/服务 owner 沿现有安装流程完善；手机节点不能照搬 Windows
常驻语义。Android 对后台启动前台服务有明确限制，详见[官方规则](https://developer.android.com/develop/background-work/services/fgs/restrictions-bg-start)。
不假造媒体活动保活，不承诺 iOS 普通应用全天中继。暂停前停止新接单，既有
寄存义务由预先存在的有效副本承担，手机不作为离线消息唯一保障。

贡献计量与 NOV 奖励最后接权威规则；开启贡献、实际转发、核验有效贡献、
结算到账分开显示。防自转发、串谋、女巫和循环流量不能仅凭 relay ACK 完成。
按用户最新商业模式使用试用/订阅/按量额度，已有合法额度的通信不逐消息
等待支付或奖励结算；节点运行权不等于任何资源必须免费。

## 10. 下一步顺序与签收条件

| 阶段 | 交付内容 | 签收条件 |
| --- | --- | --- |
| 已有基线 | 原消息回执恢复、来源刷新安全重试 | 已有两台 Android 有限样本；保留历史失败，不重复包装成新交付 |
| 下一刀 | 普通输入框接原 Application 自动收发 | 既有显式工程许可内，输入→本地加密待发→自动投递→有效回执；接收无需进入工程页；重启、取消/撤销、重复触发无重复任务/正文 |
| 随后 | 通用选路/诊断收敛与持续节点 | 沿既有 carrier/overlay 逐项接线，补实际路径记录；定位发布者异常、续权、系统恢复，不创建第二套调度权威 |
| 自主载体验收 | 一条可替换的自主运营 relay，再增加独立故障域 | 禁用第三方 Iroh 公共 relay 后，Wi-Fi/蜂窝双向消息及回执；控制面同样独立；一个节点通过不等于去单点完成 |
| 多路径验收 | 第二个独立节点/已实现载体自动换路 | 故障/切网保留原 Message ID；旧路径撤销生效；无效身份不能借换路通过；分别测成功率和恢复时间 |
| 隐私产品资格 | 自主匿名路径及全生命周期接入 | 抓包、逐角色观察与规定对手模型通过；缺路径继续 Fail Closed；工程成功不提前开放默认 Privacy |
| 后续扩展 | 媒体、合格临时信箱、可选外部适配、手机贡献/Mesh | 各有协议/生命周期/资源与真机证据；按通讯价值推进，贡献奖励结算最后 |

这一顺序保留 NOVOVM 为研发主线。Tor 引导进度不阻塞前三项；匿名协议设计
可持续分析，但不得以工程普通路径作为匿名产品发布。下一刀自动收发仍应
首先交付有限、可取消的前台闭环，再依据系统能力扩展后台。

### 自有出站 443、节点中继与虚拟网络

NOVONET 的跨网段通信以 UCA 和当前设备授权寻址。允许直连的会话优先
使用经过认证的 NovoRUDP。双方只有获准的出站 TCP 443 时，接入既有
NOVOVM WSS 双工中继，由两个出站连接承载同一套端到端认证和加密对象帧。
两端均可只建立出站连接。中继身份、TLS 证书以及对端应用身份分别核验。
拨号候选、已认证会话、有资格签入 UCA V2 的原生地址分别记录。中继坐标
使用独立载体字段。兼容 Iroh 由同一选路所有者管理。

高可用验收至少涉及两个独立运营故障域。服务和移动客户端沿同一授权策略
发现多条可用路径，按现有优先级、授权、健康和回执证据切换。换路前复核
设备授权和中继资格，保留对象标识与原截止时间，重传沿已有 ACK、Repair
及去重语义恢复。只有原生 UDP 挑战和身份握手均通过才提升到直连。用户
隐私策略要求中继时，选路持续约束地址暴露。可选多跳和离线寄存沿现有
服务协定处理，按可用资源和授权参与。通信继续取决于已获准的可达入口。

隔离验收区分四项证据。先验证两端各自出站至自有中继，再验证无需第三方
Iroh 服务的 UCA 发现与对象交付，随后验证切断首个中继后的自动重连和
业务续传，最后验收原生 UDP 恢复及迟到会话竞争。验收同时保留两端的
TCP/UDP 观察、应用回执和实际认证载体。双中继回环关闭首个中继后，
调用方沿原候选列表重新打开会话，由字节流 owner 选择备用入口。
常驻失败检测和只允许出站 TCP 443 分别实测。

原生字节流 owner 接收调用方依据当前授权排序的中继候选，返回实际认证的
中继身份。DNS 或 TCP 不可达时，在原截止时间内试下一项；TLS、协议或
身份校验失败终止本轮。已认证字节流固定在当前会话，断开后建立新会话。
上层以原对象标识、双方认证回执和缺片记录决定续发内容。已写入套接字的
数据仍需应用回执确认。仅完成重新拨号的验收不证明业务对象续传。

独立的虚拟 IP 数据面复用 UCA 授权、发现和选路，设备、服务及子网访问
均按成员策略授权。Windows、Linux、Android、iOS 统一地址、路由、
MTU 和安全语义，各平台使用本地获准的虚拟网络接口。出口和子网转发由
设备所有者显式开启。L4 默认按应用使用同一 SDK，系统虚拟网卡可选。
虚拟 IP 将业务寻址与物理地址解耦，端点和中继能观察的路径元数据单独验收。
移动 SDK 沿现有 `novovm-novonet` 和 `mobile-ffi` 接入：JNI/FFI
传递端点策略、既有设备授权和会话事件，Rust 网络核心拥有中继拨号、会话
及候选选择。现有 SDK 构建仍包含 Iroh。移动端的原生中继接线、载体交接
和仅 TCP 443 真机验收独立记录。

## 11. 验收矩阵与禁止误报

| 场景 | 必须提供的证据 |
| --- | --- |
| Wi-Fi / 蜂窝、IPv4-only / CGNAT | 网络类型与实际路径；无 ADB 隧道、无偷偷同局域网、无强制 IPv6/映射 |
| UDP 阻断、TCP/TLS 可达 | 另一已实现载体实际可用，或明确无合格路径；不能仅输出 fallback 枚举 |
| 自主 relay / 单个运营者故障 | 选择另一个已批准故障域；保持身份/隐私，计量恢复耗时与重试预算 |
| 外部公共 relay 全不可达 | 引导、寻址、授权与数据均能按目标独立工作；记录全部必需出站依赖 |
| 官方服务全部退出 | 新安装凭独立邀请冷启动、旧客户端缓存恢复及跨任期续权；不能只测一次热连接 |
| 过期/撤销/坏签名/错误版本 | 当前操作终止，旧授权不复活，改传输不绕过验证，不伪报送达 |
| 发送结果未知、丢 ACK、重复及两端重启 | 原 ID 重试、原子去重、耐久回执与两端视图一致；保留失败记录 |
| 路径迁移、Wi-Fi 切蜂窝 | 原代次取消，重验新候选；逐次记录 direct/relay/unknown 和元数据暴露 |
| Privacy 路径缺失 | 发现、发送、取件、删除、附件和媒体均无不合格探测/降级 |
| 常驻/授权发布失败 | Windows 重启、24 小时、许可续期失败与文件故障；状态文件旧值不能替代进程/期限证据 |
| 手机贡献暂停/掉电 | 停止接单、预算不重置、既有对象有合格副本；不冒充公网入口 |

无任何互联网出口且没有可达邻近设备时，进入有界本地等待；多协议不能创造
物理链路。成功率必须提供样本规模、故障条件和失败分布，不从一次成功推出
全网畅通。以上矩阵是待逐项签收清单，本轮文档不新增完成项。

## 12. 附件逐段处理记录

输入为用户提供《NOVONET 多路径自主通讯网络：以 NOVOVM 为核心，Iroh 等
外部技术作为备用》全文 386 行，SHA-256：
`1be522da229dc8d25d99d6870f88f5dcfc40f3198d5822292d79ea407e679e70`。
已逐行阅读。附件是设计参考，其中建议任务和 GitHub 核对自述不自动作为执行
指令或本轮验证证据；实际结论采用上述固定基线和既有实测记录。

| 原文行/章节 | 处理决定 |
| --- | --- |
| 1–10 引言 | 采纳自主优先、合法备用；补充技术栈与运营权为不同维度 |
| 11–65 一、Iroh | 采纳 QUIC/认证/中继技术复用；中继元数据与聊天 E2EE 分层，避免“加密即匿名” |
| 66–94 二、双手机结果 | 保留有限跨网结论；采用最新持久回执恢复记录，不推断未知的实际数据路径 |
| 95–136 三、依赖层次及源码 | 采纳；实际复核 Minimal、4 relay 上限、lookup/映射关闭及 relay-only；自托管尚待部署 |
| 137–192 四、双层架构 | 采纳职责，细化运营/协议/隐私三维；Controller 为原产品内职责，不新增平行系统 |
| 193–264 五、候选与自动选路 | 采纳有界候选和预算；补两端协商、代次取消、控制面依赖和单一业务发送者 |
| 265–304 六、隐私 | 采纳政策高于连通评分；继续既有产品模式，不擅增默认普通模式 |
| 305–330 七、手机资源 | 采纳按真实服务能力贡献；补容量、副本、系统限制，NOV 结算保持后置 |
| 331–351 八、策略与重封装 | 采纳原 ID/新会话/耐久回执；补作用域去重、不同错误的恢复边界与多设备确认 |
| 352–369 下一刀建议 | 修正过时回执待办；优先普通输入框自动收发，再收敛通用接口/自主载体，不重写已有 CarrierStream |
| 370–386 九、愿景及限制 | 采纳去单点、自主恢复与物理边界，作为目标而非当前能力宣传 |

官方资料核对日期同本文；外部部署指南以固定协议版本和实际互操作为准，
不复制滚动文档的吞吐宣传或未来功能路线为本项目验收结果。

## 13. 2026-10-13：移动端长期端点与短操作分开管理

本轮按 NOVOCHAT `63425e7` 的手机分段数据推进 Persistent Mobile Transport v1。
其中约 33.9 秒是一次蜂窝恢复后的持久发件确认样本，不是 P95；合法租约至
数据认证约 21.1 秒还包括双方会合与多个协议步骤，不能全部归为密码运算。

通用 `IrohEndpointOwnerV1` 由产品现有 Application 所有者持有，绑定在同一个
持续运行的 Tokio runtime 上；SUPERVM 不新建产品调度器。一个健康的本地
Endpoint 可以服务多个短操作，各操作继续使用独立 `IrohControlV1`、原截止
时间和动态撤销检查。端点保留不等于延长业务许可，不使旧 scope 重新有效。

同一个本地端点可承载控制和数据连接；每次连接仍固定实际对端并验证各自
TLS/Finished 绑定。L3 控制连接不授予手机数据连接信任。本轮不缓存已认证
QUIC 会话，也不改变 ALPN、握手、回执或消息 ID。共享端点只有一个入站
accept 消费者；现有单联系人任务顺序接收控制与数据，不能据此开放未经
分流验证的多联系人并发入站。

保留端点须与新操作批准的 Relay 集合、DNS、绑定地址及 relay-only 策略匹配。
已批准候选的配置不同，仍走该候选原来的有限作用域，不把缓存当成扩权依据。
停止资源所有者先禁止新操作，待旧操作退出，再完成真实 OS 套接字关闭；
超时或 Drop 不能写成清理成功。产品同时负责后台、原许可结束和配置失效时
的资源退役；不能依赖下一条消息才发现过期。

端点实例及使用次数只记录进程内序号，真实成功 bind 才产生实例序号。总 bind
计数包含仍使用短作用域的内部发现连接，不能把端点复用误报为整轮没有新建连接。
长期端点的传输公钥可能提高可关联性，本轮只进入已有明确授权的工程路径，
不因此提高匿名资格；默认 Privacy 仍拒绝不合格路径。

验收分别记录嵌套连接隔离、跨任务复用、旧授权拒绝、资源关闭，以及正式手机
每轮恢复阶段/失败样本。在线送达 P95 ≤ 1 秒、短断网认证恢复 P95 ≤ 5 秒、
冷连接 P95 ≤ 10 秒是后续目标；本节冻结实现边界，实测结论以生产验收台账为准。

Android 的系统网络代次还须传入长期端点：`IrohEndpointOwnerV1::network_change`
在同 runtime 和原 `IrohControlV1` 下请求底层重查接口。产品对成功通知的代次
去重，不能用它延长旧操作或证明 Relay 已就绪。Iroh Android netwatch 不会
自动接收全部 Java 网络事件；本片补通知，不修改 vendor 的重连退避。

操作已经返回的认证/协议错误须保留为首错，不能被随后出现的网络撤销替换
成可重试结果。仅在操作返回成功时补做最后验权，失效的成功仍拒绝。本规则
同时适用于长期 owner 与临时 scope，不取消既有端点清理要求。

有限 scope 自身正常截止使用封闭的 `IrohScopeDeadlineV1` 类型，由载体在原
授权回调成功后按既有单调截止构造。服务端点分类只识别该类型本身和合法
`BoundSessionError::Transport` 包装；认证/本地拒绝、任意来源链或同名文字
均不能变成截止事实。上层仍须结束旧任务，再按原总许可、身份和 Privacy
授权新的操作，不能延长旧 scope。本片真实短 scope 和安全负例通过，不据此
宣称手机连续恢复已签收。


## 2026-10-15 NVMBOX06 idle connection versus active request

A successfully authenticated and completed V6 exchange transitions to idle.
Idle is not an active resource operation or an expired permission: it retains
node connection/stream limits, live local authority and existing QUIC keepalive.
Only the next request's first byte starts the unchanged 30-second deadline for
header, body chunks, admission wait, durable execution and response. Chunks do
not reset it. A cancelled/partial/expired frame still poisons the original stream;
an expired operation cannot call the completed-exchange transition to revive it.

The wire selector, secure channel, signatures, sequence numbers, capabilities,
StoreReceipt, TTL and device receipt are unchanged. V1-V5 keep their existing
finite behavior. This is an explicit V6 implementation lifecycle correction,
not a new transport, periodic license, fake heartbeat or longer retry window.
Old V6 servers can still close idle connections; interoperability does not prove
that a mixed deployment has the corrected idle behavior. L4 hosts and clients
must both contain this correction for idle-then-send acceptance.

Tests and Android evidence are tracked in NOVOVM_PRODUCTION_READINESS_TRACKER.md;
implementation alone is not low-latency or autonomous-routing acceptance.

## 2026-10-16 Native DApp entry rule and mailbox migration boundary

**Later same-day shared transport handoff:** the original network crate now
exports the July recovery native endpoint/session/object implementation, with
explicit bounded `listen_clients` / `connect_client` and public-API real UDP
roundtrip coverage. See [shared client handoff](NOVORUDP_SHARED_CLIENT_HANDOFF.md).
This removes the *unshared source* barrier for the transport layer only. The
following audit of the current mailbox JSON/CarrierStream path still applies;
structured mailbox adaptation, mobile reconnect and Android integration remain
unaccepted. Do not treat opaque binary roundtrip as APFL mailbox completion.

The user requires NOVOVM/NOVONET/NOVOCHAT native DApps to reuse the existing
NovoRUDP/APFL structured SDK and native transport, not HTTP/JSON-RPC compatibility
entries or silent fallback. This supersedes earlier compatibility-entry plans;
no second chat SDK, routing owner, account or execution system is authorized.

Source audit at a8f95c44 / NOVOCHAT 9cd9b77: ordinary mobile mailbox operations
call MailboxClientSessionV2 over authenticated CarrierStream/Iroh, not an HTTP
JSON-RPC endpoint. However mailbox_rpc.rs::send serializes the body with
serde_json::to_vec; receive_with_first deserializes with serde_json::from_slice.
NovoRudpTransportFrameV0 sealing and Iroh framing do not make that body APFL or
prove native UDP repair/pacing is active. This is a real migration gap.

The current NVAPFLV3 ingress codec in novovm-node is signed Transfer-specific.
Its transaction semantics must not be assigned to chat ciphertext. Common native
SDK/session/structured-envelope integration belongs here; NOVOCHAT remains the
consumer of those types and the owner of E2EE conversation state. Chat does not
enter consensus merely to use the native transport. No HTTP workaround or new
chat-only binary protocol should be introduced while the shared SDK is absent.

The a8f95c44 readiness entry reports July recovery 2856c185 as not yet integrated
into active main; its process check still submits loopback HTTP transactions.
That is evidence of the recorded node/UDP lifecycle, not completed native mobile
DApp ingress. The recovery worktree mentioned there is not present on this host.
Do not claim a local or Android SDK based solely on a remote progress document.

Next handoff needs the actual shared source/SDK revision, generic structured
schema and original native entry, followed by Android ARM64 linking and real
client/node interoperability. Explicit version negotiation must preserve existing
custody, Message ID/TTL, StoreReceipt and device receipt; no in-place byte-format
swap under an old selector, expired authority revival or silent compatibility
fallback. Keep existing live data intact during coordinated node/mobile upgrades.
Measure serialization size/time, connection, network, durable IO and UI separately:
additional JSON work is identified but is not proven to explain seconds of delay.

This entry changes the implementation contract only. No live protocol, finance,
AOEM, consensus or July recovery source was changed by the NOVOCHAT session.

## 2026-10-16 SDK选择：统一结构业务，多载体按证据接入

用户要求比较原生SDK与原有链路。当前决策：继续一套NOVOVM SDK、UCA用途身份、
APFL信箱语义及Message ID/回执/TTL；传输适配可以多种，不发展多套业务SDK。
原生NovoRUDP/APFL是当前主线。既有QUIC/Iroh和自有TCP/TLS能力保留，后续仅在
相同结构协议与原owner策略实际接合、验收后作为合格候选，禁止HTTP/JSON-RPC
业务兼容入口和无声明JSON回退。不把“APFL已编码”误报为这些载体均已接通。

本轮不同时扩展新载体。优先完成原生Android主路径的身份/数据保留、网络切换与
实际延迟对照；再复用已有备用能力。可达性、丢包、RTT、队列/存储时延和设备资源
共同选路，先满足用户隐私政策；不以协议名称固定选择更慢路径，不每消息重新赛跑，
不为凑APFL批量人为等待。匿名路径不合格时不能为了低时延自动直连降级。

原生结构编码减少JSON转换并统一原基础设施接口，但当前没有同条件编码/端到端
性能对照证明其已全面更快。既有Iroh的NAT/Relay/迁移能力不能被一次本机UDP成功
替代；现有手机约秒级延迟也不能直接归因于JSON。300ms仍是健康可达路径目标，
不是任意地域/弱网/离线的保证。多载体不等于多账号、多个节点owner或多套消息库。

### 2026-10-16 用户补充：优先级与自适应同时成立

统一策略继续归原 NOVONET/Application owner：原生 NovoRUDP/APFL 是优先候选，
不是忽视真实可达性而无限等待的硬编码路径。先按身份、协议版本、隐私选择、
撤销与资源条件筛选，再依据近期实测交付延迟、丢包/失败率、排队和服务成本选路。
声明的节点能力/地址仅为候选信息，不当作在线、低延迟或匿名的证明。

健康长连接优先复用；只有明确失效或备选持续更优才迁移，加入切换滞回和有界
冷却，避免每条消息重新探测、握手和来回切换。网络代次变化后重新核验相关路径，
少量有界探测更新本地统计；不得收集聊天内容或全局联系人图作为学习输入。
备用载体必须已接同一结构业务契约并满足当前隐私选择，不自动回退旧 JSON 业务。
切路保持原 Message ID、TTL 和真实回执，未知结果通过原幂等规则恢复，不假定失败。

这是一致的产品策略约束；当前新增原生签名入口属于候选发现接线，尚未证明手机
已完成原生/备用智能切换，也没有新增另一套调度器或机器学习服务。

### 正式节点的自有 TLS Relay 候选

隔离节点可在现有网络配置中选填 `native_tls_relay`。`identity_file` 指向独立、已预置的
受保护载体密钥文件。`relays` 使用现有 `ProductRelayClientConfigV1`，按优先顺序配置
获准的 WSS 443 入口、`expected_relay_peer_id` 和证书信任（`native_web_pki` 或
`explicit_ca`）。`peers` 以 `transport_key_hex`、`uca_number` 和 `tls_endpoint_key_hex`
固定允许通过自有 Relay 到达的验证者身份。两端使用相同顺序的 Relay，分别配置对端身份。

这些固定身份允许原 Driver 在缺少对端地址缓存时尝试 Relay 拨号。接管同时要求两端
设备通过本地终局 UCA 校验。双端通过现有对象续传握手确认逻辑会话和前一载体代次，
由原对象所有者接管，双方应使用支持该入口的同版候选。

自有 Relay 配置中固定的对端使用认证目录中最新验签的 UCA V2 UDP 地址回切。原
NovoRUDP 恢复握手在生效前复验该定位和终局设备授权。暂时无合格定位时继续使用
当前载体。正式节点仍需既有 V14 配置和可查询的本地终局状态。443-only 真机和移动端
产品验收需要独立证据。共享 SDK 继续使用已有 TLS 和原生认证接口。

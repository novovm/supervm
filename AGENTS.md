# Agent Highest Law

## 2026-12-29 机主指令 · 仅通过 Git 交接

禁止 Codex 跨会话打断。不得向其他会话发消息、派单、追问、唤醒或中断，也不得让代理代为联系。此条优先于旧的会话协调方式。

同机在对应仓库直接修改自己负责的文件，先核对工作区、最新 main 和其他未提交改动，禁止覆盖他人工作。需要协调时只通过 Git 提交和仓内交接文档记录范围、基线、验证结果、待办与阻塞。共享接口和部署分工不变，交接不等于验收或授权。

## 2026-12-20 三会话并行开发与统一创世部署（优先于旧的单线切换安排）

三个会话各自开启目标模式，持续推进本线。使用 SUPERVM、AOEM-CODE 各自最新 origin/main。开工和交付前核对远端，安全快进，遇到共享文件冲突先协调。只提交自己负责的变更，禁止覆盖其他会话工作。共享接口变更先通知消费者，复用 NOVONET 和共享 SDK。

- [C] 四机联调C端-V3 负责 NOV 加密支付、AOEM 接线、钱包恢复、创世分配与开户奖励。交付经济配置、规则版本兼容性、真实支付和防重复消费证据。
- [C] UCA开发负责身份协议、共识、全链支付性能与 TPS、四机同步和故障恢复。汇总三方结果，作为唯一统一创世与节点升级部署协调方。
- Acode / ASAS 会话负责桌面端、ASAS、注册与回执、授权登录、SDK 接入、寻址和重连。提供客户端兼容性、安装包与跨机验收证据。不得单独改创世或切换验证节点。

三方分别报告提交号、构建摘要、实测范围、证据路径与缺口。隔离验收可并行，严禁各自重建共用链、删现役库、切换服务或发布不兼容客户端。历史高度、编译通过和单机多进程结果不能代替本轮实网验收。

三方功能齐备并核对通过后，统一固定各仓 main 提交、AOEM 和 SDK 摘要、链域、经济配置、协议激活顺序、验证者及各机角色。由 UCA 开发协调一次正式创世，按同一清单升级 A/B/C/D/G 对应组件和客户端。核实 G 的角色，不擅自改变共识门槛。核对实跑版本、同头同根、终局、支付、注册、登录与重连后再交付。变更候选须重新核验受影响项。

统一切换后按用户授权淘汰旧测试链、旧测试身份及过期构建。新链使用新域和匹配的检查点，旧签名请求不得重放。不得提前清理其他会话仍在使用的数据。

## 2026-12-20 NOV 隐私支付生产优先（P0）

- 按用户最新决定，停止 PSR、K13 十槽扩展、三输出独立交付证明扩展及其性能优化。下文早期研究安排只作历史记录。保留已有代码和证据，不再作为生产交付的前置任务。
- 按[生产复用清单](docs/NOVOVM-ECONOMICS/NOV-PRIVATE-PAYMENT-REUSE.md)核对 `confidential_transfer_v1` 历史能力。只补已证实的生产缺口。新增机制须先向 King 说明必要性、已有能力缺口、性能代价和安全收益，取得批准后方可实施。
- 保留单一 UCA 账户体验和唯一 NOV 资产账本，不降低隐私、抗量子、授权、防双花、原子执行及终局要求。禁止以旧明文或 V3 入口绕行。Genesis III 继续 NO-GO。

## 2026-12-17 最高架构约束 · NOVOVM 只负责业务，所有计算由 AOEM 负责

- NOVOVM 只负责定义业务规则、声明输入输出与状态约束、编排协议流程，并依据经验证的结果决定共识和发布。NOVOVM 不准自行开发或执行计算逻辑。所有计算统一交给 AOEM，覆盖 NUAP、UCA、NOV 隐私支付及其他业务。
- 沿用 `novovm-node -> novovm-exec -> aoem-bindings -> AOEM`。通过 AOEM 统一代数语义表达计算，复用现有算子、执行计划和认证材料。CPU、CUDA、Vulkan 后端由 AOEM 统一调度。AOEM 保持领域无关，业务政策由 NOVOVM 定义。
- 禁止在 NOVOVM、适配层或回调中另写串行或并行计算、独立执行器或本地计算回退。将整批交易封装为一个 AOEM 任务后在 Host 内逐笔计算，或仅调用 AOEM 验签、存储后由 Host 计算状态转换，均违反本规则。
- 发现现有路径不符合时，明确记录缺口并沿原路径迁移。缺少算子时先核实 AOEM 已有能力，遵守内核变更授权，不得在 NOVOVM 补写替代实现。验收须追踪到实际执行的 AOEM 算子或正式计算接口，核对状态根、回执和拒绝语义，保留独立验真、共识安全及原子提交要求。

## 2026-12-05 研发法条 · NOV V10 Halo2 B2 性能主线

- V10 Halo2 B2 已晋级当前 NOV 隐私支付研发基线。冻结当前支付语义、规范交易格式与 B2 证明声明。沿用 SHA-256 原生票据承诺、匿名授权、一次性 ML-DSA-65 节点独立验签、金额守恒和稳定 Nullifier。Vesta MSM 调度、设备驻留、FFT、参数预加载与缓存是等价实现优化。保留当前签名、证明健全性、私密性和状态边界。
- 本轮及后续 V10 B2 性能优化禁止叠加 Bulletproofs+ 承诺转换、重复在证明中完整验签，或切换到 RISC Zero、Groth16 及其他证明体系。其他套件可在单独授权的选型工作中比较。变更研发基线需明确决策、等价安全验收及同口径整笔对照。
- `confidential_transfer_v1` 继续承担唯一的业务语义入口。具体套件、证明版本和可信参数由认证链规或研发验收配置显式固定。AOEM 的 CPU、CUDA 和 Vulkan 只选择数学等价的执行后端。原版 V10 证明与 B2 证明须用各自固定的验真关系。面向生产的套件切换沿原链激活流程办理。
- 优先优化 Vesta MSM 和冷启动。持久化只复用由可信摘要固定的公开参数或经明确验证的电路专用制品。固定套件、几何和指纹。缓存独立统计读取、参数或密钥准备、真实钱包整笔出证及独立 CPU 验真。钱包私密见证和密钥保持在受保护的执行边界。连续十笔及换钥、篡改、落盘重开防双花用正式协议路径复核。
- Halo2 B2 晋级限定于研发。生产激活保留证明健全性、承诺和钱包恢复的抗量子要求，并以正式 FULLMAX、CPU/CUDA/Vulkan 与移动设备实际验收及原链批准为依据。

## NOV 隐私支付的最高项目原则（2026-12-05）

目标是安全、抗量子、低延迟且能持续高吞吐的原生 NOV 隐私支付。已禁用、历史或新实现均可参加离线选型，Halo2、通用证明库、专用构造和 APFL 均无预设优先级。采用最小必要证明：节点直接核验可公开且不会破坏隐私的签名、状态和既有规则，只为隐藏关系生成证明。所有材料须绑定同一张票据、交易和认证父状态。只有达到同一安全契约和性能要求的候选才可进入统一的生产激活流程。

- 节点仅凭公开交易和认证父状态验证隐藏票据的有效授权、花费标识、金额守恒和费用。钱包保护金额、付款身份、收付关联和恢复材料，节点原子持久化防双花。
- 对支出签名、证明健全性与零知识、承诺及花费标识、收款密文与恢复密钥分别说明量子攻击假设和参数。单项达标只记录该项。存在未解决缺口的实现可离线比较，不能宣称整笔抗量子或取得生产资格。
- 在满足同一安全契约的候选中，钱包按实际目标设备的整笔延迟择快，节点按持续验真和原子落盘吞吐、尾延迟及资源消耗择优。分开记录钱包出证、独立验真和终局，保留同输入可复验的制品和结果。共识只接受已激活的套件，设备自适应限于等价计算实现。

## 2026-12-05 最高法条 · NOV 原生隐私支付

- NOV 支付沿 `confidential_transfer_v1` 表达统一意图。UCA 负责身份、密钥和授权管理。支付不得暴露稳定身份或公钥。节点可直接验一次性 ML-DSA-65 签名，前提是验证者能确认同一隐藏票据的花费授权有效，且公开材料不可据此归并付款身份。
- 接手开发或计时前，从钱包和独立节点入口追到实际分派、出证器及验真器，在验收记录中固定源码和随包库摘要。统一接口别名、操作码、缓存命中、CPU/CUDA/Vulkan 设备名均不能证明支付套件已切换。禁止运行时绕过已经激活的套件，禁止转成明文支付。历史出证入口只有经重新实现、验收和激活，才可供新支付使用。
- 同一笔支付须绑定链域、认证父状态、可消费的 NOV 票据、当前有效的 ML-DSA-65 支出授权、收款与找零、费用归属与金额守恒，以及从同一票据派生的稳定花费标识。独立节点验证后原子记录已花费状态，重开后仍拒绝重复消费。公开材料必须隐藏稳定付款身份、收付关联、金额和余额；钱包本地检查不能代替公开可验证的秘密绑定。
- 只有上述关系在同一套件齐备，才给出正式 NOV 整笔耗时。用钱包现场签署、导出交易，再由独立进程验原件并拒绝篡改。钱包单笔延迟、节点持续吞吐和链上终局分别报告。离线未发布票据标明来源；现役切换、激活与广播依各自授权。
- 钱包首次适配依次发现 NVIDIA 独显 CUDA、独显 Vulkan、核显 Vulkan 和 CPU；在相同支付关系下按完整延迟、内存和稳定性选优，缓存设备、驱动、运行库及套件版本。节点按实际持续吞吐择优。普通手机和桌面各自以整笔亚秒为研发目标。缺少合格套件时记录具体缺项并修实现，禁止用局部算子或历史支付成绩代替验收。

## 2026-12-02 最高法条：原生 NOV 转账默认保密

- NOV 正式主网只有一条原生资产转账路径。钱包、SDK、节点和查询采用同一保密交易规则。保密能力随正式产品默认生效，禁止提供明文转账模式或失败时切到明文。
- 验证者和公开读链节点必须能独立验证资金守恒、费用合规、防双花和终局。协议必须保护实际收付关系、转账金额和个人余额。查看权限由所有者明确授权。
- 沿原链认证终局边界启用保密规则，保留创世和历史区块。启用之后，旧明文转账规则仅用于验真和回放历史。迁移应严格守恒并防止重复转换，已被节点保存的历史明文仍有原来的可见性。
- 公开发行前须通过真实保密收付、恢复后再花费、独立验真和最终性验收。公开费用、回执、同步状态、查询和运行日志均须纳入隐私验收。

## 2026-11-30 最高法条：真实主网开发与验收采用同一套生产规则

NOVOVM 当前直接在真实生产主网及现有 `main` 开发。开发、回归、联调、验收和发布一律沿用正式代码、正式入口、同一协议与同一授权规则。始终以原主网的创世、终局历史和正式产品约定为准。

- 禁止为了测试临时增加或放宽正式产品没有的门禁、账户限制、人工白名单、到期条件、绕行入口或特殊状态转换。正式账户授权没有约定的期限，测试同样不得给它附加期限，例如自行给 UCA 账户设置 72 小时到期或替换为另一个临时时限。
- 发现规则不符合正式产品约定时，直接在正式主线修复并通过原入口验收。正式协议的签名、终局、资源所有者授权、撤销、换机代次、持钥与防重放要求贯彻全部运行和验收过程。
- 联调使用与正式产品一致的真实协议输入及可验证证据。测试资料和记录按用户安排管理，避免将自动删除或账户失效作为验收手段。

NOVONET 自主入网与 NOVOCHAT 隐私规则以[统一隐私网络架构](docs/NOVONET_UNIFIED_PRIVACY_ARCHITECTURE.md)为准。旧版自主通信与私密 APFL 在同一 main 上融合，通讯执行按联系人授权和统一隐私要求选择路径。

## 2026-12-07 最高法条 · V14 正式节点以 UCA 为唯一逻辑根

NOVOVM V14 新创世的 L1 至 L4 节点使用同一套 UCA 身份、设备授权和数字寻址规则。正式会话必须把对端持有的 ML-DSA-65 设备公钥绑定到该 UCA 在当前已验终局中的有效授权。授权由 UCA 所有者建立或撤销。IP、端口、Peer ID 和中继坐标随传输变化。撤销后停止该设备的定位、受授权服务和新增奖励申领。已成立的历史义务按对应的终局规则核对。

创世引导只允许取得可信状态所需的发现、公开同步、首批开户和经创世批准的共识传输。正式设备进入服务前核验自身 UCA，恢复和换网沿用同一 UCA，换机以原子授权终局为准。V12/V13 的历史验证和运行规则继续使用各自协议。五台真实机器须分别取得相互发现、持钥会话、换 IP、重启及撤销的证据，详见 [UCA V2 规范](docs/NOVOVM_UCA_V2.md)。

## 2026-12-29 网络升级与平权

网络升级只接受机主签发的版本。机主签发一次，各节点独立验签并自动按公开协议达成共识。禁止以验证者签名、包内公钥、Git 提交或设备权限代替机主签发。日常交易、同步和入网不需要机主逐笔或逐机审批。L1–L4 只描述设备性能。任何档位均可平等参与，不增设节点登记或人工名单。保留已认证状态、权重、去重与终局检查。

## 2026-11-30 最高法条：UCA 平权与无许可入网

所有 UCA 拥有平等的基础设施入网资格。任何 UCA 可自行授权并撤销自己的设备，设备以持钥和正式可验证证明加入原主网。发现、同步、志愿提供公开网络服务和参与公开任务调度沿统一规则运行，禁止将第三方签发者名单、逐设备审批或预置角色票据作为这些操作的前置条件。

设备所有者决定开放功能和投入资源。公开任务按已验证的设备能力、可达性、实际负载和完成情况调度。资源和数据由其所有者授权，公共协议统一执行签名、证明、终局、资源保护和防滥用规则。影响全网状态的提交及投票权由公开协议和已验证链上状态裁定。

## 2026-11-30 最高法条：全栈自适应吞吐与自动负载均衡

用户明确，NOVOVM 网络基础设施按全球大规模并行生产使用设计。本原则覆盖链上全部功能、
NOVOVM 节点和服务、NOVONET，以及 AOEM 的 CPU、CUDA 和 Vulkan 后端。所有实现接入
原正式主线、语义、调度与传输所有者。隔离验收须运行同一正式入口和真实签名、验证链路。

- 不准用固定 TPS、并发数、工作线程数、批大小、批次数或每轮处理量作为自有设备的通用
  性能上限，也不准用测试档位定义生产容量。启动时读取可用 CPU、独显计算能力、显存及
  已获准的执行资源，运行时按真实积压、阶段完成率、尾延迟、内存和传输反馈调节批量及派发。
- 自动均衡负载使用现有调度所有者，根据设备、队列和已认证对端的实际完成能力分派。
  保留健康路径选择、饱和时可重试的背压、公平性和共识任务的资源预留。保持同一交易及
  证明语义、签名、授权、隐私、终局状态根、幂等和原链历史。
- 共识与线协议的格式边界、密码学输入边界、驱动资源限制和防资源耗尽的保护边界须保留。
  单节点可用资源与协议边界共同限定本地工作，不能用未解释的固定业务限流代替反馈策略。
  性能验收分别记录提交、操作完成、终局、证明出具及独立验真，报告饱和点与尾延迟。

## 2026-11-27 NOVOVM Linux 构建分工

2026-11-30 用户在 F 明确纠正 ASAS 联调无需物理 A 参与，并确认继续由 F/C
直接完成：F 可在原 main 本机构建、核验并安装 ASAS ARM64 客户端，C 构建与
部署自己的对应服务。此项替代本轮 ASAS 对 A 集中构建的依赖，不改变其他节点
部署的既有分工；编译客户端不等于允许 F 本机模型替代 C 的共享推理。

A 统一负责 NOVOVM Linux 节点与 Client 的编译和打包，包括正式候选及定向回归用的二进制。A 复用同一套 Cargo 构建缓存，交付提交号、包和校验摘要。C 使用 A 交付的对应版本做包核验、配置签发和隔离运行验收。等待包期间，C 继续推进源码和可用现有包完成的验收。

## 2026-12-12 NOVONET 防火墙穿透范围

本阶段只补现有网络在 NAT、防火墙和受限出站条件下的连通与恢复。沿用 UCA 寻址、原有 NovoRUDP、四层节点调度、Relay、ACK、Repair 及对象交付所有者。优先原生 UDP 直连和打洞；受限时使用站点明确允许的出站 TCP/TLS 443 与 NOVONET 自有 Relay；支持中继故障自动替换和直连恢复后回切。沿用现有平台接口和 SDK，并将同一能力接入产品。隧道网卡、独立 VPN 和虚拟 IP 不属于本阶段。

本阶段的连通性不依赖额外的持久化。已有 Outbox、Checkpoint 和持久 ACK/DONE 代码保留供独立审查，继续以业务所有者主动启用为边界。节点、交易和共识热路径不得改用这些候选入口。应用确需持久化时复用其现有业务存储；不得为 NOVONET 新建数据库或 WAL。

验收使用 B、C 两台不同受限网络的隔离实例，分别验证获准的出站 443、原身份和会话经自有 Relay 连通、主 Relay 故障自动换路、NovoRUDP 恢复后回切。测量有效吞吐、P50/P95/P99、CPU、内存和恢复时间，分别记录实际载体和基线。单机回环只能作为定向回归。现役节点、防火墙策略、账本和 AOEM 的变更各按原授权执行。

## 2026-12-12 NOVONET 核心、SDK 与消费者同步交付

NOVONET 核心、Rust 共享 SDK、Windows/Linux 制品、Android ARM64 JNI/FFI、iOS XCFramework/C Header/Swift Bridge，以及实际消费者，按同一升级单元验收。本条适用于 `bac25ad4` 及后续网络改动。

- 使用可追溯的同一源码基线，记录核心、SDK、各平台制品和消费者接入版本的对应关系，发布逐件 SHA-256 清单。
- 复用正式 UCA、设备授权、身份认证、选路和自动恢复所有者。SDK 与平台桥接提供统一入口。UCA SDK 与 Wallet SDK 保持独立。
- 核对 Rust API 与平台 ABI，实际运行 Android JNI 和 iOS 原生桥接。至少验收 Android 真机通信，并验证 NOVOCHAT 实际使用新版 Direct 和 Relay。逐项记录 NOVOCHAT、ASAS、Acode、NOVOVM 控制台及其他实际消费者的接入或兼容验证结果。
- SDK、平台桥接、制品或消费者验收未齐时，整轮状态最多标记为核心候选。核心回归、桥接编译、真机和正式部署分别取证。

## 2026-11-24 最高法条：唯一 Git 主线、唯一通信架构

NOVONET 和 NOVOCHAT 只在各自原 `main` 开发，禁止 Git 分叉和架构分叉。产品执行同一套隐私规则。私密保护接入原自适应通信执行链，发现、寻址、认证、选路、续签、重连、投递和设备回执均复用同一网络所有者。私密 APFL 的签验与逐跳保护作为统一调度的能力，完成迁接验证后清除独立入口与执行器。传输候选可以动态替换，所有候选共用同一隐私授权。

## 2026-11-21 最高法条：唯一正式产品主线，发布前直接迭代

用户明确：整个开发系统只维护一套正式产品代码和一套实际运行环境，以 `main` 为唯一
开发主线。不得另建实验版、影子环境、平行实现或未经授权的分支；不得采用“先做试验版、
再造测试版、最后替换正式实现”的流程。每次改动都直接落在正式产品的原有模块、入口和
运行链路上，以可作为最终产品交付的实现为标准。发现问题就在同一条线上修正，用 Git
追溯、比较和回退，不靠长期保留多套实现兜底。

在用户本人明确宣布正式发布前，当前环境是内部开发运行，不承担对外服务连续性承诺。
开发需要时，可直接修改正式代码、替换程序、启停服务和调整配置，不为重复试验、全量
回归或逐次停服审批阻塞正常迭代。验证聚焦改动和真实闭环，优先复用现有证据，不重复
已通过项目；不得跳过当前任务明确要求的门禁、削弱原有安全和共识规则，或把未验证写成通过。

内部开发数据默认不需要长期保留；确认归属与用途后，可直接替换或清理无继续价值的
测试状态。若当前任务明确要求保留原库、某笔交易、故障证据或密钥，则按该任务执行，
不得用这条常设规则覆盖。不得把项目外数据或凭据视为可丢弃。

内部账户、金额与交易必须在唯一实际环境中走正式产品的真实流程：使用有效签名、实际
余额与金额，走原生提交、鉴权、执行、共识和持久化回执；不得用模拟结果冒充实际成交或
最终确认。真实内部交易不等于外部资金业务、公开发行或对全球开放。功能全部通畅后，
何时正式发布、向全球开放，只由用户本人决定。

云 APFL 信箱沿实际服务管理器常驻，开机运行并在失败后恢复。沿原产品服务升级、保留
原寄存义务和能核验的签名身份，使用固定信任和真实收件验证新配置。任期和签名声明
可以正常续期，服务本身持续运行。手机直连、L4 保管和 L3 会合继续并行提供合格路径。

## 2026-11-20 手机主线接续状态

C消费85de114d并推送NOVOCHAT151a191：邮箱握手接App原ML-DSA通信owner，6处直接
节点寄存回执绑定slot/完整钥和原对象后验签；chat signer继续E2EE历史用途。core245
通过/1原忽略、隔离29次执行通过（27不同测试）、Clippy通过；Android仍20项编译
错误、无新主APK/双机验收。C继续L4/持久证明/控制身份，不操作四机节点，不等A代修
App；保留身份历史与费用关闭。详见docs/NOVORUDP_SHARED_CLIENT_HANDOFF.md顶部。

## 2026-11-15 ASAS原生L3应用插件（用户确认）

ASAS直接植入NOVOVM，唯一业务源码plugins/asas/service、原生宿主crates/plugins/asas；
不另建外部ASAS目录、仓库镜像或别名。用户目标是安装L3后开启ASAS，A分别运行官方
Codex/Claude原生引擎，B为ACODE并执行本地项目工具。网络/节点身份/加密复用唯一
NOVONET，项目授权、工具审批、模型登录及会话分别隔离；代码/聊天/凭据不上链，
不塞入交易/共识插件ABI，不恢复WSS或另造网络。先接现有owner，ASAS故障不拖停
无关L3服务。源码应定向验证后及时同步main供其它机器开发；不把启停钩子/IPC或推送
当成原生网络路由、真实模型/跨机验收通过，不自动部署或操作其它机器和身份。

## 2026-11-15 C故障诊断与产品发布隔离

用户要求一次性诊断系统与NOVOVM产品明确区分，开源发布前剥离无持续价值的测试。
隔离BASE、新测试身份、数据库、DMP/ETL及诊断构建留在本机隔离目录，不进入产品
依赖、默认启动流程或发布包；公开Git只同步脱敏结论及确有复核价值的诊断源码。
不得把临时CDB/PT/TTD、WER资格程序、插桩标准库或故意崩溃程序并入产品。
当前原库、身份和失败现场仍须保留；本条不授权现在删除证据或重写Git历史。
正式发布前按 docs/NOVOVM_DIAGNOSTIC_RELEASE_BOUNDARY.md 分类清理并核对实际
发布清单；必要安全/协议/回归测试保留，不以“剥离测试”降低验收要求。

## 2026-11-13 C客户端进度：完整服务钥与只读验证器已接线

C已推送NOVOCHAT c5e7b7d，复用SUPERVM213d8de3只读验证器构造；完整服务公钥、
profile/book验证器和slot索引分离，认证后迁移节点配置缓存容量，未改聊天数据库。
实际AOEM组件20、Flutter26、Kotlin168通过，隔离Clippy通过；完整Android仍46项
编译错误（原85），未构建/安装主APK。C继续邮箱/L4、回执及原生调用者，不交给A
逐项代修。必要共享源码可由C核对后修补；不操作四机节点、手机身份历史或正式收费。
具体边界与公开证据见docs/NOVORUDP_SHARED_CLIENT_HANDOFF.md顶部本轮交接。

## 2026-11-12 最新：NOVOCHAT客户端集中在C推进

用户明确C独立连续完成NOVOCHAT SDK迁接、Android持钥/编译和双机验证，不逐项
拆给A。必要共享接口可由C核对本地SUPERVM/AOEM后修补，通过Git协调，避免并行
编辑；优先复用，不复制协议或伪造可信状态。A继续节点实网，不重复开发Android。
本轮NOVOCHAT1389c84为主App通信持钥源码接线，Android整库仍85项错误、无新主
聊天APK。客户端进度不替四机/资产验收，不改变其他会话节点调查/更新的授权范围。
详见docs/NOVORUDP_SHARED_CLIENT_HANDOFF.md顶部客户端交接。

## 2026-11-10 最新：普通同步轻量检查，固定候选集中完整CI

用户明确要求不再每次上传GitHub就全量CI并等待一小时，并批准推进分流修改。
main普通推送只运行源码同步轻量检查，不编译/重跑整套产品；先完成必要本地定向
回归和Clippy再及时推送，不以等待云端为日常开发前置。固定部署候选用原CI的
full入口集中验证，核对实际run headSha；轻量sync/docs/security/recovery结果
都不等于完整候选通过。PR、定时安全与周全量保留，缺失变更历史仍保守全量。
原认证证明host检查复用到full，避免旁路push重复编译；不删原产品断言、平台
门禁或失败记录，不取消既有运行，不用skip标记伪装通过，不创建分支。
这项用户授权更新下方“main每次自动完整检查保持不变”的旧触发约束；不授权
部署、修改生产协议或降低候选验收要求。纯文档回执不产生新的程序制品版本。

## 2026-11-10 最新：正式发布前整个开发系统以功能闭环优先

用户明确：在其本人明确宣布正式版本前，NOVOVM/NOVONET及B的邮箱、Web/nginx、
应用Relay、Docker均属于整体内部开发系统，没有外部使用者或对外服务连续性承诺。
一切围绕尽快完成功能和闭环；开发任务需要时可直接停止、重启、更新、替换这些服务，
不逐次索要停服许可，不因担心服务受影响而阻挡开发，也不为维持旧测试环境而坚持
运行旧包。本条覆盖下方历史的“B既有服务不得停止/更新/切换”限制。
当前任务不需要改动的服务不必无目的重启；服务PID/在线状态记录用于诊断，而非
必须完全不变的验收前提。必要的制品、目标进程、原库和接口兼容核对仍正常执行。

用户随后明确授权Agent判断开发数据价值：确认属于本项目内部开发、没有继续使用
价值的测试数据库、测试密钥、旧包、journal和开发中间产物，可以直接删除、替换或
重新生成，不逐项申请，不为保存无价值测试状态而延误功能闭环。本条覆盖下方旧的
开发数据不可删除、用途钥不可更换、不得重建测试状态等限制，不代表要求每次都清库。
选择能最快实现正确闭环的方式；当前3fa原库升级无须清库或换钥，继续B→A。

删除前核对具体路径、项目归属、当前使用和关联依赖；不误删其他项目、个人资料、
私有知识库或凭据，不用宽泛递归命令清空整盘/工作区。必要的当前故障证据用于定位，
不要求永久保留所有开发产物；已无诊断价值的可清理。换钥或重建状态须同步依赖配置，
新的创世历史使用匹配的新域及签票状态，不把旧账本/journal混入新历史，不假称历史
连续或已验收；不借清库掩盖尚未修复的故障，不降低认证/共识规则。旧包只在有实际
恢复价值时保留，不维持无用旧实现。仅适用尚未正式发布的本项目开发范围；进入正式
发布及外部权益场景后另按当时用户要求处理，不自动沿用开发期可丢弃数据的假设。

## 2026-11-07 最新：及时同步GitHub，源码同步与候选验收分开

用户要求修改及时提交并推送GitHub main，不必每次额外发起完整云端CI；不得再将
等待完整网络任务、整轮候选冻结或云端结果作为长期不推送已完成修改的理由。
先完成当前修改必要的本地检查，及时同步代码和对应交接。推送只表示源码已同步，
不代表完整CI、候选包、部署或业务验收通过；未完成和失败如实记录。
普通同步不额外手动触发完整CI，正式候选仍按其验收范围验证。本条更新下方旧的
集中推送节奏，不授权创建分支、伪报结果或绕过必检。现有main自动触发如实说明，
不得为兑现“不额外发CI”而擅自停用工作流、取消运行或添加skip标记。

## 2026-11-07 最高网络归属：主网唯一NOVONET，业务不得重复造网络

用户明确：NOVOVM及NOVOCHAT的网络能力统一归主网唯一NOVONET，NOVOCHAT是既有能力的
业务消费者与验证场景，不是另一套网络。发现、端点观察/NAT协助、直连、中继、小节点
转发、选路、认证会话、重连及背压优先复用原实现；主节点缺接线应接回原所有者，
不得为NOV交易另写UDP、穿透、中继、发现或平行调度框架，也不新增名为NOVONET的
替代守护程序。统一管理不等于强制全网单进程、单socket或共用私钥。

原NovoRUDP/APFL仍为主链通信主线；复用合格中继/多跳能力不等于恢复已退役WSS
主链入口，也不将聊天的Iroh/TLS/外部Relay依赖未经合同接合与实际认证就移入主链。
用户再次明确：默认优先原生NovoRUDP，Iroh仅为合格备用托底；不能为接备用而把
全部对端改成carrier-only，或丢弃原UDP客户端入口。健康路径复用，原生不可用时
按既有有界策略启用备用，原生恢复经重新认证后按原稳定性策略接管，不逐消息重选。
多载体由唯一NOVONET统一管理，业务消息、共识资格、资产支配权、聊天E2EE/回执及
资源预算分别保留。传输钥不取得签票或花费权，中继不成为官方入网审批中心。

按原策略实现可用路径的自动恢复与抗封锁/抗审查目标，不宣称物理断网、所有路径
被阻断时仍必然连通，不把多跳等同匿名。历史手机通过不替当前ML-DSA主链验收；
候选地址/路径规划/发送入队不等于真实认证交付，独立探测socket的NAT映射不能
冒充节点实际socket映射。见原策略 docs/NOVONET_TRANSPORT_POLICY_V1.md。

普通设备自主发现、持钥认证和热插拔不需要A、基金会、管理员或任何机构批准。
L1—L4 只区分设备性能，不能作为准入、投票资格、权重或升级权限的依据。
所有节点按相同公开协议参与，无需向第三方登记。不得用密钥数量确定独立参与者或票数。
当前四机固定身份/3票只验该自营集合，尚未实现全网自动共识集合交接；不能在网络
接线时擅自改成一钥一票、PoS/PoW/资源权重或降低票数。已完成配对不重跑，当前
先修网络；新的自动入网/共识机制缺口分别记录，不拿人工预约作为公众产品流程。

## 2026-11-06 最新：唯一主链团队自营部署与本次个人控制安排

用户明确要求直接推进唯一NOVOVM主链的首次团队自营运行，不把另建一条长期测试链、
M2全功能、Web/聊天收费、全部节点激励或所有历史问题完结作为首次启动前置。
沿原节点、NovoRUDP/APFL、AOEM、初始化及部署所有者固定程序、准备实际用途材料、
共同初始状态和各机配置；真实SCM安装/启停/服务账户解封/恢复纳入部署实测，
不制造“未安装所以未验、未验所以禁止安装”的循环。不把自营风险接受写成公开
正式发行、第三方资金业务或完整CI/稳定性/性能已通过。

用户随后明确选择：本次自营暂不启用S1锁定及多人共管，七账户由用户个人持有
七把独立控制钥管理，公开运行前另行确定规则。七用途金额仍为1500/500/2000/
3000/2000/500/500万NOV，合计1亿；本次费用仍为20bps、最低0.002/最高50 NOV、
ceil、服务90%/网络10%、余数归服务。不得再以S1尚未实现阻止这个已明确批准的
首次自营安排，也不得声称S1已经实施或将此个人控制安排自动扩大为公众资金治理。
这是最新直接授权，覆盖下方“本次不得生成无S1锁定创世”的旧范围限制；签名、
账户归属、nonce、余额、费用、固定供应、独立用途、原4验证者及3票门槛仍保留。

未启用业务沿原实现明确保持未启用，不默启外部资产充值/跨链释放/第三方收费。
软件原账升级与状态迁移分别记录；不能日常清库重创世、混用旧签票journal与新账本，
必要重创世另作明确决定并使用新的域/历史起点。普通用户无须向A申请入网许可。
B既有邮箱/Relay/Web/Docker不切换；C/D只在当前部署确实需要时接收一次具体操作，
不重复已封存的机器清点或六组认证。继续本地完整受影响作业先验、集中交付，
原CI照常执行、失败照实保留，不删门禁、不伪报通过、不把云端作为本地调试环境。

## 2026-11-06 最高规则：唯一当前架构，退役已弃用主链承载

用户明确要求：当前源码、构建、部署入口和验收只围绕最新获批且实际使用的架构。
被替代且已决定不再交付的旧实现、方法、配置、测试夹具和开发中间产物应按调用关系
移除，不为“以后可能用到”、旧测试仍在运行或保留开发过程而维持平行路线。
历史源码由Git追溯，既有失败和审计记录如实保留；不复制另一套长期兼容工程。
“先进”不是Agent擅自换架构的授权，仍以用户已定主线和真实调用、验证证据为准。

NOVOVM主网节点间通信唯一采用原NovoRUDP/APFL，沿原NativeChannel/NativeLifecycle、
执行、共识和AOEM持久状态所有者。历史WSS/Relay主链承载已由用户明确退役：清理其
专属入口、配置、启动脚本、测试准备和主网CI必过项，不要求先修通旧承载才允许退役，
不保留静默WSS回退。若现用主网入口仍依赖旧承载，沿已有NovoRUDP完成接线，不能
只改名称、隐藏调用或删掉入口后冒称迁移完成。不得另造网络、执行器、账本或身份表。

删除的是弃用实现，不是业务正确性要求。正文完整性、来源隔离、队列去重、签名权限、
nonce/费用/守恒、法定票数、防双签、连续确认、落后追赶及强杀原库恢复，复用现有
NovoRUDP测试和入口继续验证；缺项明确补齐，未执行不得计为通过。仅属于旧WSS
主链的失败保留为该已退役范围的失败，不改写为通过，也不直接当作NovoRUDP实网
故障；共用逻辑按当前调用及对应原生证据判定。当前必需门禁仍应成功才能签收候选。

不得全库按WSS字符串删除：其他仍实际使用的邮箱、Relay、Web、第三方载体或应用
接口有独立产品边界；不操作B既有服务，不删除用户数据、用途钥、签票日志、未审
草稿、私有知识库或唯一审计证据。本次仅授权上述主链依赖退役，不授权部署、启链、
经济激活或正式库替换。小步本地验证，完整工作包集中提交验证；已启动CI让其完成，
不重复播报等待、不取消或改写旧结果。本条覆盖下方要求永久保留旧主链对照/回退、
或无条件将其作为主网交付必过项的历史指令，不撤销现用能力的安全与恢复义务。

## 2026-11-06 A侧内测费用定值与账户分配授权（最新）

用户明确选定本次A侧隔离功能内测参数：普通NOV转账20bps（0.2%），最低
0.002 NOV（2000000最小单位）、最高50 NOV（50000000000最小单位），比例
先ceil再限上下界；服务责任预算9000bps、网络用途1000bps，整数余数归服务预算。
这组值不再列为本次A内测的“待批准候选”，但不是正式主网定价，不套用订阅80/20，
预算入池也不等于具体提供者已赚收入或已付款。

用户授权A直接设计并生成内测账户分配表，以功能和闭环为目的；采用原资产账户、
ML-DSA-65和OS custody，不要求用户逐个指定地址或数量。总额仍严格1亿NOV、
9位小数；准备账户和初始分配输入不等于链上到账。用户后继纠正必须回到原S1七用途
分配，创始人1500万，不采用遗漏创始人的九功能账户表或1000万提议。其余为团队
500万、研发运营2000万、建设采购3000万、项目销售2000万、流动性500万、推广500万。
取消普通账户强制grant不取消创世锁定/用途治理；S1限制和共管候选不得自动登记为
获批或已实现。新七钥仅准备材料，不生成无锁定替代创世。用户允许删除经核验的
11月6日错误新钥/错误输入，保留11月5日原身份及快捷/储蓄钥和审计证据；不清链库。
实际计划、限制参考及清理范围见原经济基准第12节。

本授权仅A侧内部功能材料，不决定正式创始人/国库/用户分配，不改B/C/D，不清库、
不替换正式SDK。5ce45cbc的CI42066085246已失败（历史离线追赶恢复），不得以
本次经济输入已齐或本地通过覆盖该失败并部署/启链；保持原票数、验证和恢复门禁。

## 2026-11-05 后继经济口径：转账比例、资源服务报价和设备收益分开

后继附件的20bps、最低0.002 NOV、封顶50 NOV及原生90/10明确为候选，不是
部署默认。原费用owner支持按明确整数舍入后应用上下限，不将最低费重复相加；
任何实际参数、生效更新和资金激活仍须获批，不在热路径按各节点实时行情自行调价。
完整原文、假设算例与版本实现见经济公式基准第11节；不把该候选覆盖已确认订阅80/20。

用户要求记录：原生NOV转账按金额固定比例收费，`F_NOV=A_NOV*r`；0.1%—0.2%
是当前讨论区间（10—20bps），不是已选定单一生产费率。不要因NOV升值或设备增多
自动反向降低r，也不要把比例收费降为仅可选增值附加费。原生交易提供者分配比例
另定，不套订阅80/20、不默用旧90/10。设备份额按本类合格履约，不按在线总数平分。
地区电价、设备折旧/利用率、存储、带宽、维护用于成本及利润测算，不按自报慢耗时
追加用户账单。初期丰厚回报为建设目标，须由真实收入或有预算合格采购支持，不是
保证收益；经营所得和持币升值分开。现实交易总额不变时不能重复乘币价增长。
聊天/存储/内容/计算等资源服务可随购买力调整后续NOV报价，不追溯修改既有义务。
1美元发行参考及5—10年1000美元期望只作情景，不作兑付或投资承诺。详见经济
公式基准第0节；覆盖旧助手“所有费用固定美元价值”等冲突建议。仅记录方向，
不因此启用收费、选择具体比例/舍入/价格源、生成创世或变更B/C/D及正式服务。

## 2026-11-05 A侧Windows原生节点服务接线

用户明确要求停止重复整理清单，完成原节点SCM接线及本地隔离验证；此范围不等待
尚未批准的经济参数。沿原native tick/管理器/平台适配实现，不另造守护程序；安装与
启动、已有状态恢复与创世严格分开。不安装/切换正式服务，不生成部署钥或创世，
不填分配/费率候选，不启链，不操作B/C/D；完整工作包冻结后再集中交付和原CI。
源码接通、离线合同/单元测试、真实SCM生命周期和运行账户解封分别验收；旧d7包
没有新SCM入口，不因相同包scope就登记为节点服务，正式库继续不替换。

## 2026-11-05 经济设计与公式先读统一基准

用户要求三份ChatGPT经济附件逐字阅读、保存并纳入基准，供后续对外经济、公式和开发。
处理这些任务时，先读首发经济契约、统一服务基线及
`docs/NOVOVM-ECONOMICS/NOV-ECONOMICS-DESIGN-AND-FORMULA-REFERENCE-2026-11-05.md`；
原文只在其references来源页保存一份。已定规则、建议、公式假设、源码事实和实测分别使用。
保存参考不批准新分配/释放/治理门限或费率：0.00001、90/10、一律1%均未冻结；
资源成本、用户报价和收入分配不混为一项，不拿现有三桶约束反推用户必须同意三桶。
不因此生成创世/用途钥、启链、收费或改B服务；本地文档校验不代替产品/云端门禁。

## 2026-11-04 本地验证优先，完成整轮再集中云端CI

用户确认85e96e35完整CI及71d1248b文档检查已收口；不要继续轮询已完成运行，
不要为结束该任务重跑CI或要求C/D重做认证。
小改动先用本地格式、受影响构建、定向测试及必要严格Clippy验证；在main上累计成
完整工作包，冻结后集中推送并执行原完整云端门禁，不为每个计数器、文案或中间点
反复推送触发全量CI。准备中的草案可留本地，完成后统一交付。
这不授权关闭main自动工作流、改变选择规则、跳过必检、取消运行、伪报本地结果为
云端通过，也不授权创建分支。代码/依赖/合同变更仍需对应新SHA的受影响验证与最终门禁。
当前后继仅整理原启链准备；不自动生成部署钥/创世、分配NOV、启链、替换正式库或
改变B既有服务。账户资格不需要管理员审批，与初始供应分配和特殊验证者权限分开。

## 2026-11-03 最高架构：统一语义、原生结构化数据与唯一正式主链

用户明确要求以 AOEM 统一语义作为开发的最高架构约束。沿现有
`novovm-node -> novovm-exec -> aoem-bindings -> AOEM` 接线；复用原 NovoRUDP/APFL、
状态、证明、调度和发布所有者，不另造执行器、密码引擎、隐私引擎、账本或网络。
通用执行优先既有 `aoem_execute_ops_wire_v1`；CPU/GPU 是同一语义的后端，
不是两个产品路径。统一语义不是仅保留函数名、增加包装层或把 Host 串行逻辑藏入回调。

从交易产生、传输、AOEM 到持久化，优先保留二进制/APFL及已验证类型化视图，
减少重复展开、编码、复制和校验。不得把原生热数据改成 APFL→JSON→二进制往返，
或用 NovoRUDP 外壳包 JSON 冒充结构化接通。必要分帧、加密和不同二进制合同不等于
任意重复转换；应说明实际复用与尚存物化，未测不得声称全程最短、零复制或 TPS 改善。
配置/报告 JSON 与热路径区分；既有 canonical 接口规定的版本化载荷不能擅自改写。

AOEM 的 `aoem_privacy_execute_v1` 是其 `privacy-verify` 构建中的 canonical
Production ABI；按既有隐私合同复用，不能降称“只有实验接口”，也不能为强塞一个
C 函数而另造隐私路线。ZK MSM、resident proof/lifecycle、zkVM及非 canonical
RingCT 等保留各自的能力、feature、授权和晋升边界，不用一个内核成功覆盖全部证明。
能力存在、Production ABI 定位、具体包/授权默认可用、实际加载库及 NOVOVM 业务闭环
分别验收。不得靠改 manifest、关闭授权、旧算法回退或未提交源码替实际制品背书。
隐私 feature 许可、具体资产账户支配权、普通网络接入是不同权限；ML-DSA 外签名
不会自动让经典隐私证明具有抗量子资格。Host 的余额、费用、防双花、权限及最终发布
继续由原所有者原子处理，不下沉 NOV 专属政策到 AOEM。

正式产品只承认唯一 NOVOVM 主网。正式发行的主网 chain_id、创世与可信承诺必须来自
获批固定发行配置，不由远端、网页或普通用户任意覆盖；不提供每设备建链流程。
内部工具仍保留显式域参数用于隔离反例，不等于开放正式多链产品。
用户另行批准的四机公测域 `167999907280566` 仅用于本次独立传输用途身份和认证，
不是正式主网值，不授权创世、启链、NOV 分配或 B 既有服务切换。
普通设备本地生成身份、按公开规则加入，不申请 A/官方入网许可证；验证者、资产、
服务等特殊权限仍分别核验。L1—L4 只用于设备性能描述与调度，所有档位遵循同一协议。

首次同步的 ZK 应复用原证明体系，验证客户端预先固定的可信起点/程序、状态与所需
共识证据，并处理新鲜度和防回退；远端不能自选信任根或 ImageID。现有执行 receipt
不自动证明权威父状态或最终性，不得改名冒充完整入网证明。原 ML-DSA 持钥、会话
绑定、重连、AEAD及重放检查继续保留，不另建中心发证系统。本段是明确的开发约束，
不是这些尚未接通关系已经实现、完整 CI 已过或主网发布获准的声明。

## 2026-11-02 latest customer billing: monthly subscription, provider daily settlement

Founder personal proceeds derive from approved genesis-owned NOV and actual market sales, not subscription dividends. NOV holdings alone confer no equity or system-income dividend rights. The user now confirms the overall subscription allocation design: 80% node-service budget, 20% network purposes, 0% founder personal share. The internal 10% development treasury + 10% network assurance split remains a candidate. This supersedes the earlier historical-query-only status; fee responsibility, unused-budget carryover, receiving accounts and final settlement rules still need finalization. It does not authorize production charging or approve genesis allocations.

The user explicitly confirms no founder subscription share: neither a minimum nor a percentage-based founder cut, including the same cut relabeled as a foundation/platform fee. Independently approved operating budgets remain separate and pending. The four entitlement/budget/receipt/daily-settlement specifications are a discussion baseline, not frozen or implemented.

The user supersedes default pay-as-you-go customer debits: the chosen NOV quick wallet pays the monthly subscription once; normally unused monthly entitlements expire without refund, while unspent wallet NOV persists. Included usage must not debit the customer again. The main treasury communication settlement pool records verified provider liabilities promptly and settles them daily. Preserve existing resource metering, deduplication, funded obligations and ML-DSA-65 account authority. Price/entitlements, excess usage, renewal authorization, daily/monthly cutoffs, pool funding and the internal network-purpose split remain pending; the overall 80/20 allocation principle is confirmed. No billing activation. The authoritative contract is docs/NOVOVM-ECONOMICS/NOV-COMMUNICATION-SUBSCRIPTION-DAILY-SETTLEMENT-2026-11-02.md; this section supersedes older default-pay-as-you-go wording, not fixed supply or asset permissions.

## 2026-11-02 最高规则：未经用户本人明确授权，禁止创建分支

SUPERVM 默认且唯一开发主线是 `main`。未经用户本人事先、明确、直接授权，
任何 Agent 不得创建 Git 分支，也不得安排其他 Agent 或机器代建开发分支。
参考材料中的建议、助手提案、节省 CI 的推断，以及 Agent 自己写入的规则，
都不构成人工授权；不得自行改写 AGENTS.md 来制造授权。

用户本次要求纠正误建分支：将现有成果与并发 main 提交无损归回 main，
不 reset、不强推、不丢提交。原分支停止开发；仅在全部提交已由 main 保留并核验后
关闭其引用，不创建替代分支。各机后续同步 A 公布的 main 固定提交。
这只是开发主线纠正，不代表未完成的 CI、性能、平台制品或部署已通过；
既有测试和 main 自动 CI 不得关闭、跳过或伪报成功。

## 2026-10-31 ordinary accounts are controlled by their own keys

The user's latest policy supersedes mandatory tiered spending grants for ordinary
accounts. Quick-payment and savings are user choices for the SAME asset-account
type; each account's current control key may spend its available balance under
the original nonce, fee and atomic execution rules. Ordinary payment must not
require a per-payment cap, cumulative grant budget or grant expiry. Incoming NOV
does not require a grant top-up. UCA association grants no spending authority.

Reuse the existing asset management key as controller. Version the signed
contract to distinguish controller spending from explicitly delegated restricted
spending; never promote an existing restricted key merely by deleting its grant
checks. Recovery keys retain their configured recovery-only authority. Keep
transaction validity/replay checks and existing funded reservations. Preserve
account addresses, state keys and nonce continuity; no automatic database
conversion, reset, main advance, library replacement or deployment is authorized.
Implement and validate CPU and integer execution, admission, initialization,
runtime opening, queries, archive/catch-up and cold recovery on the same owners.
Performance remains a separate measured acceptance gate.

## 2026-10-31 permissionless asset accounts and bounded initialization

The user authorizes scalable initialization and normal runtime asset-account
creation on the existing native account/tree/execution/journal owners. Remove
the arbitrary 32-account TOTAL restriction; bound each preparation/read/write
operation instead. 65,536 accounts is an acceptance workload, not a new chain
capacity ceiling. Users generate their own purpose keys and account descriptors;
no platform, founder, administrator or genesis allowlist grants account eligibility.
Genesis subject signatures prove each holder's authority, not central approval.
Runtime creation must not mint NOV or reset existing authority, budget or nonce;
funding and fees follow the existing signed transfer policy. Retain ordinary
missing-account rejection except for the explicit signed opening contract.
Measure 1,024-payer and 65,536-payer workloads with distinct actual accounts,
keys and declared recipient distributions; do not substitute the 16-account
hotspot or reuse its TPS as the new result. Main, shipped libraries and deployment
remain unchanged. Initialization and runtime account creation are separate gates.

## 2026-10-29 authorized ML-DSA capacity adaptation

The user now authorizes coordinated capacity adaptation on the existing APFL /
NovoRUDP path for up to 1,024 ML-DSA asset transactions per candidate. Use an
8 MiB expanded-body candidate budget as the initial qualification setting,
with corresponding encoded-message, per-peer send/reassembly/delivery and
state-access/persistence budgets. Preserve structural sharing and independent
signatures; this is not signature aggregation or permission for unbounded queues.
Low load must not wait for 1,024 rows. Measure actual APFL bytes, candidate rows,
resource limits, four-node final receipts and recovery. The previous 384 KiB
diagnostic restriction is superseded for this scoped capacity work, not silently
removed to manufacture TPS. Keep the prior CPU regression as a separate
comparison; capacity support alone does not establish 12K or performance closure.
Do not change signature/authority/economic/quorum semantics or production TTLs,
advance main, replace shipped AOEM or deploy this unqualified candidate.

## 2026-10-29 simple implementation and measured throughput

Follow the user's implementation rules for this repository:

- Do not add complexity for speculative attacks or unlikely boundary cases.
  Before expanding scope for such a case, explain the concrete failure path,
  likelihood, code cost and tradeoff, and obtain the user's agreement. This is
  not permission to remove the existing signature, asset-authority, replay,
  quorum, resource or durability contract.
- Validate external shape/length/encoding at the owning ingress boundary; carry
  its typed, validated representation internally instead of repeatedly checking
  unchanged facts. Current-parent authority, revocation, nonce, budget and
  consensus checks are state-dependent obligations, not duplicate parsing.
- Do not extract one-use trivial functions. Extract reused logic, genuinely
  complex logic, or a concept with a clear independent name.
- Keep the main function's normal flow readable; put necessary validation and
  detailed work in focused helpers. Comments explain non-obvious constraints or
  counterintuitive behavior, not what obvious code already says.
- Do not hand-edit generated files; change their source and regenerate.
- Test the real implementation. Do not copy business logic into tests to obtain
  matching answers; minimize mocks and keep independent reference checks where
  they actually test correctness.
- Work inside existing flows. Do not create unused tools, frameworks, queues,
  caches or alternative product paths to manage a hypothetical future need.

For native performance recovery, reuse the original continuous in-flight load
and execution owners that produced the historical ~12K result. A stop-and-wait
256-row correctness workload is not the capacity acceptance workload. Restore
continuous bounded supply and useful dependency-safe execution overlap while
retaining legal validity, actual-account authority, fees and the all-four-node
durable-receipt endpoint. Report generator/signing time separately and preserve
negative samples. Neither a changed measurement boundary nor passing tests is a
performance improvement. ~12K is a recovery objective, not a promised result or
the final ceiling; do not weaken contracts or inflate protocol limits to claim it.

## 2026-10-28 UCA identity is not an asset account

The user's latest correction supersedes any earlier implication that a UCA is
the unique NOV debit/credit account. UCA is the unique NOVONET identity; one UCA
may be associated with many concrete asset accounts. Quick-payment and savings
accounts each have their OWN public/private key pair, balances and account-bound
spending authority. Both retain the approved ML-DSA-65 single-signature suite;
independent keys do not mean a mandatory dual signature or two algorithms.

Native transfers must cryptographically bind the concrete payer and recipient
asset accounts, asset, amount, fee, nonce, chain/signing domain and validity.
UCA lookup may help select an account BEFORE signing; it must not substitute an
unsigned address hint for the signed recipient. Identity possession, common UCA
ownership or identity recovery does not grant cross-account spending authority.
The quick-payment key cannot spend savings. Replay state stays with the concrete
account across its authorized key rotation, not with a UCA-wide shared balance
or a newly generated public key.

Correct the original shared transaction contract and its existing consumers;
do not keep optimizing UCA-as-address as the intended product model. The v1
SignedUcaSpendV1 contract signed UCA identifiers and depended on binding checks;
the explicitly versioned v2 candidate signs concrete asset accounts and rejects
v1 instead of reinterpreting its bytes. Identity suspension/recovery/unbinding
does not automatically freeze or transfer asset authority. Preserve the original pipeline, AOEM owner,
account authorization/revocation/limits, fees, durability and evidence. No second
account system, transfer route, database reset, main advance or deployment is
authorized by this clarification. See the latest section of
docs/NOVOVM_FIRST_RELEASE_SIGNATURE_CONTRACT.md.

## 2026-11-02 correction of the former batch-branch rule

The 2026-10-26 rule incorrectly treated suggested batch-branch development as
explicit human authorization. That exception is withdrawn by the user's direct
correction above. Work on main; no inferred branch authorization. A retains
integration ownership, C consumes shared contracts, and D prepares qualified
platform artifacts. This does not authorize deployment or library replacement.

Run format, affected builds and targeted security/authorization/consensus/
durability tests with each change. Run related regressions and strict Clippy at
feature boundaries. Freeze the final candidate main SHA, then run the existing
full CI and applicable independent checks.
Any later code/dependency/contract change requires renewed affected validation;
old green results do not qualify another SHA. Required checks must succeed before
candidate acceptance or deployment. Preserve main CI; do not cancel or mark it passed.

Main pushes trigger their existing automatic workflows; batching local validation
does not waive those checks or authorize branches. Do not
remove checks, use skip markers, ignore advisories, weaken production limits or
change repository protection merely to promise exactly one run. Multi-host and
platform artifact acceptance remain separate. See `docs/NOVOVM_CI_CHECK_TIERS.md`.

## 2026-10-26 unified ML-DSA-65 identity migration

ML-DSA-65 single-signature is the first-release target for native consensus,
native transport/device authentication, service declarations and mailbox/content
receipts, as well as existing UCA asset authority. Purpose separation remains;
transport possession never grants voting or spending authority. Reuse existing
registration, authorization, custody, reconnect and AOEM signing owners. Do not
retain Ed25519 as a production fallback or optional native authorization route.
Foreign-chain verification and third-party carrier cryptography are different
boundaries: inventory actual callers before removal and do not claim they have
been migrated by renaming fields or wrapping an old carrier.

Internal trial identities need not be preserved indefinitely. First verify new
protected identities and all affected clients/services, then inventory and retire
the exact unused identity/registration files and superseded implementations.
B's running mailbox/Relay/Web identities require verified cutover and separate
cleanup approval; this does not authorize deleting live services or chat data.
Retain downgrade counterexamples and historical evidence, not dead production
APIs. Signing migration does not establish post-quantum key agreement.
See the current source/caller map in the first-release signature contract.

## 2026-10-26 one complete implementation for rehearsal and formal genesis

The user requires the full intended genesis, allocation/restriction, spending,
funded-service settlement and recovery implementation BEFORE launch, not a
reduced test economy followed by a different production product. Rehearse that
SAME implementation and complete approved configuration for about one month;
time elapsed alone does not replace economic, fault, privacy/proof and multi-host
acceptance. Internally bounded commits are allowed, but isolated APIs are not
the end-to-end exit condition. Consensus signing must use the same approved
ML-DSA-65 single-signature owner now, not a later Ed25519-mainnet upgrade.

Latest naming correction: use NOV in asset names, wallets and UI; do not require
a "test NOV" label or create a different test token/economic implementation.
The user currently uses the system privately and intends one reset at formal
launch. Record unreleased/resettable deployment status internally, not as a
different denomination. Formal irreversible issuance requires explicit launch
approval, final allocation/beneficiary/governance
parameters and a fresh chain/signing domain; do not sign again in a cleared old
domain. This instruction does not activate A-D or authorize changes to B services.
The economic inventory at `66e652d2` is a discussion draft to design on A, not
approval of candidate allocation/split/lock numbers. Latest economics are
pay-as-you-go; the old minimum USD 5 founder subscription share is cancelled.
Keep the fixed 100 million NOV / 9 decimals / no later native mint-or-burn rule.
See [complete rehearsal and funded-closure design](docs/NOVOVM-ECONOMICS/NOV-GENESIS-AND-FUNDED-SERVICE-CLOSURE-DESIGN-2026-10-25.md).

## 2026-10-25 explicitly retire old main-chain test state

The user now authorizes deletion, without keeping backups, of obsolete main-chain
test ledgers, genesis/run configurations, balances/nonces, signing journals and
dedicated test-chain keys on A-D. This narrowly supersedes earlier preservation
requirements for that state; it is not blanket permission to erase pre-release
files. Inventory exact resolved targets and active users first; do not delete
mixed parent directories, follow links, or delete unknown-purpose stores.
Preserve source/drafts, audit reports and test evidence, verified build artifacts,
private knowledge, communications/custody, service/device/UCA identities and
NOVOCHAT history. B mailbox/Relay/Web and C phones remain outside cleanup scope.
Delete a chain-only key only after proving it is not a retained service identity.
Retired chain domains must never resume signing with cleared journals. This is
logical filesystem deletion, not a certified physical secure erase.

Preparation of a NEW isolated A-D public-test chain and local purpose identities
is authorized. It does not yet authorize genesis activation, starting validators,
test NOV allocation, asset grants/spending or changing B services/network policy.
Do not require recovery of discarded old test balances as a preparation input;
continue to test restart/catch-up on the new chain after its separate activation.
Record each host's actual cleanup result; A completion is not B/C/D completion.
This supersedes the older blanket no-cleanup/original-database prerequisites in
the multi-host handoff. See the latest [delivery alignment](docs/NOVOVM_DELIVERY_ALIGNMENT.md).

## 2026-10-25 unified full-stack node deployment

The user requires A/B/C/D to deploy ONE NOVOVM/NOVONET system with unified
installation, configuration, service management, monitoring, upgrade and recovery
for communication, content, NOV economics and consensus. Multiple existing
processes and purpose-isolated keys/data are allowed; do not make users assemble
separate products or introduce another runtime, transport, account or ledger.
Full installation does not force equal workloads or change validator membership.
Resource policy remains per owner; the fixed four-validator acceptance set still
requires its original quorum. Two-host connectivity is not two-vote finality.

First audit actual entrypoints, dependencies and evidence as connected/partially
connected/not connected; then extend the ORIGINAL packager and existing platform
service/management adapters. See the current inventory and implementation order
at the top of [delivery alignment](docs/NOVOVM_DELIVERY_ALIGNMENT.md).
Reuse existing mailbox/object custody before extending content services; do not
equate temporary encrypted mailbox storage with general content replication.
NOV service payment must reach a specific authorized UCA from funded verified
work; online status, delivery receipts or pool balances are not earned NOV.
Keep ML-DSA-65 asset signing without downgrade; record remaining transport and
consensus signature migration separately. Preserve current identities, custody,
databases, signing journals and CPU/complete algebraic execution paths. B's
existing mailbox/relay services and C's phone work must not be overwritten by a
validator package. This is public-test deployment work, not launch authorization.

## 2026-10-25 confirmed tiered spending authority

The user approved mobile small-balance spending plus KEY ONE control of savings/high-value assets. The phone cannot raise limits, extend/reissue its grant or replenish indefinitely. Identity/chat recovery cannot acquire asset management authority. Implement trusted caps/revocation/atomic effects in the existing SUPERVM UCA owner; NOVOCHAT owns Android custody and consumer integration. The normative decision and pending numeric/window parameters are in [tiered authority](docs/NOVONET_UCA_TIERED_SPENDING_AUTHORITY_V1.md), handoff `UCA-TIERED-2026-10-25`. No real charging or asset activation. A pushed notice is not a recipient acknowledgment.

## 2026-10-24 no duplicate two-machine implementation (latest)

The user explicitly requires no duplicate development. The SUPERVM/economics computer is the single owner of signature comparison/format/shared implementation, native UCA/spending, settlement, and coordination of Android AOEM runtime production. The NOVOCHAT computer only consumes these interfaces and owns Android/App integration and device acceptance. It does not create a parallel signature protocol, account system, settlement path or AOEM build. Before shared edits, fetch and record file ownership/handoff in section 8 of [the joint sequence](docs/NOVONET_UCA_PQ_IMPLEMENTATION_HANDOFF_2026-10-24.md). The latest direct user instruction supersedes the previous mandatory AND decision and requests a necessity assessment. The resulting engineering baseline is ML-DSA-65 alone; do not implement a mandatory Ed25519 companion or a parallel hybrid track. The assessment and its limits live in the one upstream policy document. Pushing this record does not prove the other computer has read it.

## 2026-10-24 single-signature assessment supersedes mandatory hybrid (latest)

The user explicitly withdrew the earlier mandatory-dual premise in favor of reassessing necessity. Use the resulting ML-DSA-65 single-signature engineering baseline. No Ed25519 fallback or alternate-level negotiation after verification failure. Single algorithm does not merge identity/spending keys or remove governance multi-party approval. SUPERVM owns the one canonical suite/transcript and native UCA/spending integration; NOVOCHAT owns the consumer and Android integration. Approval of the suite does not deliver the wire contract, runtime, custody, or finality. Preserve existing phone identities/history and keep real billing disabled. See [confirmed policy](docs/NOVONET_FIRST_RELEASE_PQ_RECOMMENDATION_2026-10-24.md).

## 2026-10-24 two-machine implementation authorization (latest)

The user now authorizes committing/pushing the confirmed documentation and beginning the necessary UCA/PQ/asset-authority foundations, superseding the earlier documentation-only restriction for this scope. This NOVOCHAT computer owns mobile integration and preservation of existing chat identities/history; the other computer owns NOV economics, native UCA/spending, signature/consensus and settlement in SUPERVM. Shared SDK/protocol changes need a named owner in [the joint sequence](docs/NOVONET_UCA_PQ_IMPLEMENTATION_HANDOFF_2026-10-24.md), not two independent implementations. No real billing, grants, mainnet genesis or destructive identity migration. Do not infer that the other computer has started a task from a pushed document.

## 2026-10-24 shared service economics design baseline

Use [the authoritative baseline](docs_CN/NOVOVM-ECONOMICS/NOVONET-SERVICE-ECONOMICS-BASELINE-2026-10-24.md) and its English synchronization. Target: all 100 million native NOV issued at genesis, no later mint/burn; default pay-as-you-go, persistent balances, no minimum founder monthly share. Preserve M2/custody/clearing rules. Founder necessary consent for new treasury decisions is not unilateral spending or a veto on established debts. Percentages, cash budgets and governance recovery remain pending. Design updated; implementation not delivered. This documentation round authorizes no code/configuration, deployment, asset actions, commit or push.

Confirmed resource-income update: professional operators, multiple devices/accounts and self-funded tests are allowed; self-created orders do not automatically qualify for public subsidies. Public budgets purchase verifiable capacity or previously published tasks, without paying the same obligation twice. 35m NOV and 80/10/10 remain candidates. Income states end at confirmed credit to a specific UCA asset account; service keys cannot spend unrestricted assets. The next development milestone is labeled test-NOV custody/retrieval settlement, not activation now. See baseline sections 11–12 and the [first-release contract](docs/NOVOVM-ECONOMICS/NOVOVM-NOV-FIRST-RELEASE-ECONOMIC-CONTRACT-2026-10-24.md); nine-decimal design is not end-to-end charging acceptance.

## 2026-10-24 first-release NOV economy and signature prerequisites

The NOV economics computer owns monetary and ecosystem closure; mobile/platform work stays
with the NOVOCHAT machine. The approved native supply is 100,000,000 NOV, fully
issued at genesis with 9 decimals: 100,000,000,000,000,000 base units. No subsequent
native NOV mint or burn is permitted. Unlocks change spend conditions on already
issued assets; rewards, trials and staged airdrops spend funded approved budgets.
Do not migrate old mint-on-unlock or fee-burning semantics into the first release.
Founder/foundation proceeds, treasury funds and service payables are distinct;
unapproved splits (including 50%) are not defaults. Default to pay-as-you-go with
persistent balances and no minimum founder monthly share. Calendar-month trial
rules are not a silently substituted 30-day term. Sponsored trial months have no
founder/foundation subscription cut. See the current economic contract in
`docs/NOVOVM-ECONOMICS/NOVOVM-NOV-FIRST-RELEASE-ECONOMIC-CONTRACT-2026-10-24.md`.

The formal first release requires ML-DSA and the existing UCA's actual spending
authority across transaction, consensus and applicable identity/economic/service
signatures. Ed25519 alone remains a development reference, never a mainnet downgrade.
The latest assessed first-release baseline is ML-DSA-65 alone, superseding mandatory hybrid;
the exact canonical encoding and native integration still need delivery.
Reuse AOEM crypto and existing UCA rules; do not create another account authority
or conceal NOV policy inside AOEM. Preserve identity and replay state across key
rotation/recovery. Do not release the old economic/signature contract first and
defer these requirements to a post-launch upgrade. See
`docs/NOVOVM_FIRST_RELEASE_SIGNATURE_CONTRACT.md` for the source map and open gates.
Capacity/cache and historical-query fixes may proceed in parallel, using exact
parent state and bounded caches rather than a chain-wide user-count ceiling.

## 2026-10-21 first release uses one current node protocol

The user confirmed no node version has been formally released. Do not create or
retain old-node compatibility modes for these development builds. Converge the
current node/client implementation and coordinate upgrades of the test fleet.
Resource negotiation between different devices remains necessary; it is not a
reason to keep a permanent legacy four-slot path. Preserve existing identities,
history, custody obligations and verified rollback artifacts. This supersedes
older instructions to retain unreleased wire compatibility for its own sake.

## 2026-10-21 public test deployment and fresh production genesis

All current chain nodes are pre-production public-test nodes, not a released
mainnet. Public testing must use the intended production configuration and
service deployment practices: the same native entry, authentication, quorum,
durable storage, restart/reconnect/catch-up and operational checks. Distinguish
production-grade configuration from production release; do not weaken checks
or create a separate execution path merely because this is a test network.

At the explicitly authorized formal launch, start from a fresh approved genesis
with a distinct chain/signing domain and separate data directory. Public-test
blocks, balances, nonces and consensus state do not automatically carry into
mainnet. This future reset is not permission to clear any current data or signing
history now, reuse a cleared signing journal in the same chain domain, or skip
catch-up/recovery acceptance during public testing. Preserve test evidence and
keep unrelated UCA/device identities, NOVOCHAT history and custody out of chain
reset scope. Exact mainnet genesis/economic configuration and cutover remain
subject to explicit launch authorization; packaging, pushing or green CI alone
does not constitute release.

## 2026-10-21 local storage owner policy

User storage policy defaults to no configured aggregate ceiling. Explicit finite
owner budgets start at 500 MiB. On NOVOCHAT the budget is ONE App-wide total
(history, media, contributed custody and cache), never an independent full budget
per mailbox or database. Generic node limits are local resource policy, not
protocol capacity ceilings. Lowering a limit preserves existing custody and TTL;
reads/receipts must not be confused with admission of new obligations. Capacity
only creates opportunities for funded verified work, never automatic NOV rewards.
The App-wide finite-budget writer integration shipped in NOVOCHAT v90 using
`novovm-storage-budget`; both original Android installations passed quota pause,
limit-increase recovery, independent offline image fetch and L4 regression.
New product-controlled file writers must use the same budget reservation; SQLite
writers must retain the configured shared VFS. Engine/OS-owned writes can be
inventoried, not universally intercepted by this App-level implementation.


## 2026-10-19 keep the active source unambiguous

At each coherent round, remove proven-unused superseded code and its obsolete
configuration after checking callers, feature/platform builds and compatibility
obligations. Do not retain parallel abandoned implementations. Mark still-used
compatibility adapters explicitly, with their callers and removal condition;
mark superseded design guidance with the current source/version. Preserve user
data, required regression tests and the working APK rollback baseline.

## 2026-10-19 reuse-first implementation rule

Before changing a feature, inspect the relevant existing implementations,
interfaces, tests and versions across SUPERVM/NOVONET, AOEM, NOVOCHAT and related
products. State the source locations, reusable capabilities, actual gap, minimal
change and user-facing acceptance briefly, then proceed within authorization.
Prefer reuse, then thin adaptation, then extension; a new implementation needs
a demonstrated gap. Do not duplicate transport, routing, scheduling, crypto,
accounts or storage because a product already has temporary wiring.

Preserving one owner does not require sending files as independent tiny mailbox
RPCs. Reusing AOEM does not mean imposing transaction/chain-state semantics on
chat ciphertext. Fix a real scenario, carrier, payload and timing boundary before
performance changes; after one ineffective targeted round reconsider the layer
and bottleneck instead of endlessly tuning slots. Preserve identity binding,
E2EE, privacy, durability, TTL, revocation and existing data. Distinguish component
throughput, durable custody, device receipt and screen display; retain failures
and the working mobile APK. New foundational protocols/security changes need
an explicit architecture assessment, not a new routine approval bureaucracy.
See [source-linked reuse index](docs/NOVONET_REUSE_INDEX.md).


- 2026-10-16 user explicitly authorizes concurrent agents toward the active
  NOVOVM release goal. Parallelize bounded implementation, source verification
  and validation preparation on the SAME mainline; do not let agents create
  competing execution paths. Assign disjoint file ownership, one integration
  owner and one performance-run slot. Do not run competing benchmarks or heavy
  builds during formal TPS measurements. Preserve the NOVOCHAT machine's scope.

- 2026-10-16 latest user correction — ONE actual execution mainline:
  Use July `4f45526d`'s original NovoRUDP/APFL structural-bulk path as the
  recovery foundation. Reproduce that existing path first, then migrate useful
  later capabilities INTO it through novovm-node -> novovm-exec -> aoem-bindings
  -> AOEM unified semantics. Do not keep extending a replacement pipeline and
  describe its July Git ancestry, directory names or transport wrapper as
  restoration of the original fast execution path.
  This prohibits ARCHITECTURAL forks, not merely Git branches: no new product
  mode, bootstrap early-return, independent controller/executor or authority
  head that bypasses the chosen path. Stop expanding native-resident-udp-v1 as
  an alternative recovery mainline. Preserve its useful code/tests for reviewed
  reuse; query closure alone is not recovery of July throughput.
  Reworking incorrect internals on the chosen mainline is authorized; creating
  another parallel replacement product is not. CPU/GPU backends selected by
  the SAME unified semantic contract are not competing product paths. Keep
  execution and consensus separate, with one authorized publication boundary;
  do not hide Host business loops inside opaque AOEM callbacks.
  The immediate performance objective is demonstrated hundred-thousand-plus
  TPS on the chosen native path, toward the million-TPS mainchain objective,
  not acceptance of roughly 10K as a ceiling. Report transport delivery,
  execution and finalized successful transactions with their actual timing
  boundaries. Historical samples are reusable evidence, not a new measurement
  or guaranteed production capacity. Do not drop signatures, economic rules,
  durability or quorum to manufacture the target; do not use these distinctions
  as an excuse to abandon the original fast mechanisms.
  Before implementation, name the actual entry/call chain being changed and
  the old implementation it replaces. After integration and verification,
  remove superseded ACTIVE wiring through the reviewed replacement map; keep
  unreviewed drafts, evidence, signing logs and runtime data protected. No hard
  reset, force-push or wholesale deletion is authorized by this correction.
  This instruction supersedes conflicting older RPC/replacement-controller
  next steps below. See the latest section of the recovery roadmap.

- 2026-10-16 user work split: NOVOCHAT, Android/iPhone platform bindings,
  app lifecycle and mobile-device validation belong to the other NOVOCHAT
  machine. Share one NovoRUDP/APFL Rust core; do not take over mobile work.
  This machine's priority is NOV genesis, native structured transactions,
  unified AOEM execution, durable consensus/publication, native queries and
  restart closure, plus same-condition finalized TPS/P95/P99 validation.
  Finish the in-flight shared SDK handoff, then return to that mainchain path;
  do not prolong mobile/network work or equate July transport TPS with current
  finalized transaction capacity. See NOVORUDP_SHARED_CLIENT_HANDOFF.md in docs.
- 2026-10-16 user native-DApp rule: NOVOVM, NOVONET and NOVOCHAT must use
  the existing NovoRUDP/APFL structured SDK and native communication entry.
  Do not route native DApp business through HTTP/JSON-RPC compatibility APIs,
  including silent fallback. Reuse original infrastructure, not another app SDK,
  account or transport system. A NovoRUDP outer frame with a JSON body is not
  completed structured-native integration; current mailbox/Iroh deployment must
  retain its honest migration status. Version wire changes, preserve original
  identity, message/custody/receipt/TTL and cryptographic semantics, and do not
  turn chat ciphertext into Transfer/APFL execution or per-message consensus.
  Coordinate with the existing July recovery owner rather than copying its
  unshared working tree. Compatibility tooling is not native acceptance evidence.

- 2026-10-16 first-release client contract: NOVOVM and NOVONET use their
  native SDK/protocol closed loop, not an HTTP/JSON-RPC compatibility product
  entrance. DApps, native apps, CLI and the planned self-developed browser
  consume NovoRUDP/APFL through the NOVOVM SDK. Complete native transaction
  submission, receipts/state queries and result subscriptions on the same
  node/exec/AOEM authority. Historical HTTP comparisons do not satisfy this
  release contract and must not open a release listener. This is a protocol
  boundary, not authorization to introduce developer approval, client-key
  enrollment, a second identity, signer, ledger, or execution engine. Preserve
  existing communications work; audit and retire external compatibility wiring
  through the controlled integration map, not indiscriminate deletion.

- 2026-10-14 latest economic decision supersedes free-service fallback: NOV is
  the native main-chain token and sole NOVONET mainnet asset. New communication
  service obligations require NOV-funded subscription/prepaid resources. Open
  provider participation needs no official approval or prior NOV purchase;
  sharing earns only for verified funded work, never merely being online.
  The earlier minimum USD 5 founder/foundation monthly allocation is cancelled
  by the 2026-10-24 baseline. Default pay-as-you-go balances persist across months;
  candidate splits apply only to defined service events, not topups or carryover.
  Promotion ends April 2027; new globally unique UCA accounts receive one month
  of trial backed by actual sponsor NOV, not unfunded redeemable rewards.
  Reuse one UCA and purpose keys; no second asset/account/admission authority.
  Keep funding/settlement off the per-message hot path; do not alter financial
  runtime here or claim billing already implemented. See service billing v1.

- 2026-10-14 L4 clarification: ordinary mailbox clients must not require a
  developer approval or fixed public-key enrollment list. Use explicit open
  key-possession admission on the existing continuous mailbox protocol, with
  recipient capabilities and node-wide resource bounds. Retain optional pinned
  provider policies and legacy verifiers; an empty allowlist never means open.
  Authenticate each bound secure stream once and reuse it, not a full handshake
  per mailbox request. Contribution choice, current resource readiness and
  retained storage obligations remain distinct. No new license or scheduler.

- 2026-10-14 user clarification: permissionless NOVONET participation, identity
  authentication, node-owned resource limits and paid service entitlements are
  separate concerns. Basic connectivity must not depend on periodic network
  licenses, an official Publisher, registration or NOV balance. Healthy
  authenticated service connections must survive ordinary signed locator/service
  declaration renewal. Do not keep increasing 30/90/120-second lease constants.
  Use an explicit protocol/lifecycle version to separate discovery freshness,
  live peer authentication, local resource admission and bounded operations;
  old expired credentials still fail under the old contract. Preserve replay,
  revocation, identity, privacy and storage TTL checks. Respect a provider's
  voluntary scope/quotas and a recipient's capabilities; commercial NOVOCHAT
  subscriptions are not network-wide admission. Keep the same owner/transport/
  mailbox and verify actual Android continuity; architecture is not acceptance.
  See the latest section of `docs/NOVONET_TRANSPORT_POLICY_V1.md`.

- 2026-10-13 commercial note superseded by the 2026-10-24 service economics
  baseline: no minimum USD 5 founder share or mandatory monthly package; one
  funded calendar-month trial, not the old 1-3 month suggestion. NOV-only App
  payment, bounded funded task rewards, privacy and no per-message chain RPC
  remain. Design only; billing and provider payouts are not delivered.

- 2026-10-13 latest user clarification: NOVONET must have a self-owned join and
  discovery path without mandatory developer/official Publisher, public CA,
  registration, NOV balance or per-message chain lookup. Verify node signatures
  and first-contact key binding; authentication is not global admission.
  Publishers are optional endorsements/scoped service authorities, never a
  compulsory network license. Do not disable existing verifiers or reinterpret
  expired grants; migrate protected policies with explicit provenance and retain
  revocation/history. Reuse one NOVOVM UCA account for NOVOCHAT, wallet and L4,
  with purpose/device keys and separate spend authority; local root ownership
  is not proof of an existing/on-chain UCA binding. Latest user correction makes
  bounded L4 contribution default-enabled for new installs, with clear status,
  disable controls and durable limits; preserve explicit prior user opt-outs and
  platform execution/permission gates. Uninitialized runtime still fails closed.
  NOV reward policy belongs to genesis; proposed weights/prices are not approved
  economic parameters. NOV rewards require actual verified contribution
  and NOVOVM settlement; no invented yield or per-message settlement dependency.
  This supersedes blanket independent-Publisher prerequisites and older next
  steps that would expand them. See `docs/NOVONET_SELF_SOVEREIGN_IDENTITY_V1.md`
  for the source audit, migration contract and outstanding acceptance.

- 2026-10-13 user correction for NOVONET: develop one product runtime, not a
  separate test licensing/renewal system. L3 service identity and listening
  endpoint are long-lived; short signed authorizations and client sessions are
  separate. Do not periodically tear down healthy listeners for lease renewal.
  Replace the legacy 24-hour operator gate through an explicit versioned policy
  and protected-state migration, preserving identity, revocation and history;
  never silently rewrite an expired credential or reset client data. Reuse
  native NovoRUDP/WSS; retain Iroh as a replaceable compatible/fallback carrier,
  including optional self-hosted Relay on capable L3 nodes. Default Privacy,
  E2EE and identity checks remain. Current implementation and exact remaining
  gaps are in `docs/NOVONET_TRANSPORT_POLICY_V1.md` (2026-10-13 revision).

The active development project is the `SUPERVM` Git repository that contains
this file.

Definitions:

- `SUPERVM_ROOT` is the canonical repository root returned by
  `git rev-parse --show-toplevel` from this file's directory.
- `WORKSPACE_ROOT` is the parent directory of `SUPERVM_ROOT`.

Hard rules:

- Only `SUPERVM_ROOT` may be modified for NOVOVM / SUPERVM development tasks.
- The sibling repository `WORKSPACE_ROOT\MEV` is reference-only on this
  machine. Do not edit, commit, push, format, test-generate files, or apply
  patches there unless the user explicitly asks for MEV recovery work.
- Other sibling repositories under `WORKSPACE_ROOT` are reference-only unless
  explicitly named by the user as the active project.
- Before any code edit, resolve the Git repository root and verify that the
  target is inside `SUPERVM_ROOT`.
- If the prompt mentions SUPERVM/NOVOVM/AOEM runtime/NovoRUDP/full async
  pipeline, treat `SUPERVM_ROOT` as the only writable workspace.
- If a tool invocation starts in any other workspace, stop and switch to
  `SUPERVM_ROOT` before modifying files.
- Never require a particular drive letter or workspace parent-directory name.

Shared product and multi-device development contract:

- User clarification 2026-10-03 supersedes the overbroad 2026-10-02 isolation
  rule. Preserve/restore `crates/novovm-node` as the actual product controller
  and `novovm-exec` as the unified AOEM facade, together with existing product
  modules and supporting directories. Isolate faulty execution paths, not the
  entire original product. Follow
  `docs/NOVOVM_ARCHITECTURE_RECOVERY_ROADMAP.md` for scope and acceptance.
  The archive and uncommitted drafts remain protected: do not develop in,
  overwrite, or directly link unreviewed legacy sources. Restore original assets
  by complete Git-tree mapping, not by screening individual modules for value.
  Preserve all post-isolation code, tests, evidence and drafts before integration;
  review their product wiring separately. Do not roll
  back all later fixes or create a second product chain. Root Cargo/CI now
  cover the original product; runtime is a preserved nested component workspace,
  not the default product. Its same-named network package must be tested with
  an explicit `--manifest-path runtime/Cargo.toml`.
  The complete restoration checklist is
  `docs/NOVOVM_ISOLATION_UNDO_CHECKLIST.md`; the user approved that restoration
  on 2026-10-03. Assembly recovery does not sign off execution ownership or
  performance. Legacy Host compute/write paths are default-denied; the explicit
  `NOVOVM_ALLOW_LEGACY_HOST_EXECUTION=1` opt-in is for historical comparison only,
  never a production launcher default. Keep readers, EVM and reviewed AOEM
  Transfer paths available. Follow the roadmap for the next ownership stage.

- Before starting or resuming NOVOVM work, read
  `docs/NOVOVM_ARCHITECTURE_RECOVERY_ROADMAP.md` first, then
  `docs/NOVOVM_UNIFIED_EXECUTION_REBUILD_PLAN.md`,
  `docs/NOVOVM_DELIVERY_ALIGNMENT.md`, and the latest section of
  `docs/NOVOVM_PRODUCTION_READINESS_TRACKER.md`; verify the actual branch,
  working tree, local and remote commit, and current file claims rather than
  relying on an earlier conversation snapshot. The recovery roadmap is the
  current implementation priority; conflicting runtime-only rules and older
  next-step assignments are historical, not active authorization.
- High-performance finalized transactions, cryptographic private assets, and
  post-quantum security remain core product delivery objectives. A runnable
  chain, component benchmark, storage-ownership gate, or green CI does not
  replace these objectives. Do not reduce scope without the user's agreement.
- User correction 2026-10-04: `crates/novovm-node` is the product controller;
  Rust's `main()` is only its executable bootstrap, not a competing product
  architecture. Reuse the existing node -> exec -> bindings -> AOEM semantic
  dispatch, including the dedicated ZK workloads. A function residing inside
  node, or an API re-exported by exec, does not prove semantic integration.
  Do not promote the direct RISC0/portable-receipt diagnostic path into another
  product proof service. The backend-specific RPC service added in `387bf0b7`
  has been retired by user request; its old reports remain historical evidence,
  not the current integration direction. Preserve existing unified ZK/GPU code,
  the measured CPU fast path, reusable proof relations and recovery assets.
  Never substitute a fixed-profile proof for a different business relation or
  claim GPU execution merely from a workload name. Retire incorrect product
  wiring, not AOEM capabilities or the original node.
- User clarification 2026-10-04: integrate the complete, measured `a7db795`
  fast path into the original product on current main. Preserve product
  responsibilities, not the old serial control flow. Reviewed controller,
  pipeline, state, duplex transport and durable consensus mechanisms may be
  reused together as node internals; never create a second active signer,
  authority head or replacement product. Earlier behavior-preserving slices
  do not permanently freeze V3/state/receipt formats; version required changes.
  Establish the shared 65,536-transaction comparison and prove product RPC
  uses the SAME core. The roughly 10K result is a CPU-stage reference, not a
  final target. Retain AOEM unified algebraic/heterogeneous execution and GPU
  proof integration; do not gate CPU fast-path recovery on new GPU work or
  invent a separate CUDA route. Measure execution and proof gains separately.
- User confirmation 2026-10-03: converge consensus responsibilities into
  `crates/novovm-consensus` on the restored main. First move bounded, actually
  used protocol rules without changing behavior; separately integrate a whole
  versioned safety/signing/recovery contract. Do not mix native V3 decisions
  with round-bft votes or equate durable decision with completed publication.
  Preserve R2 and unified AOEM work. After integration and acceptance, remove
  superseded active implementations, entry points and misleading directions
  with a reviewed replacement map. Do not delete August-October work by date,
  unreviewed drafts, signing logs, runtime data or evidence. Follow the roadmap's
  cleanup exit conditions; do not start another wholesale isolation/backup.
- Keep AOEM domain-neutral. Host business-policy ownership does not justify
  treating serial Host computation plus AOEM persistence as completed parallel
  transaction execution. Follow the delivery contract's acceptance boundaries.
- Preserve the original algebraic and heterogeneous execution design without
  restoring old placeholders. Algebraic reordering requires explicit business
  effects and checked preconditions; failed transactions may still consume
  nonce and fees. BFT certificates and local execution readback are not business
  execution validity proofs. Component benchmarks do not sign off mainchain TPS.
- Work on `main`. Creating a branch requires the human user's prior explicit,
  direct authorization; the former 2026-10-26 exception is withdrawn.
  Coordinate overlapping work through the delivery document's lightweight
  claim table. Preserve uncommitted work and other machines' commits; never
  force-push shared history. Push completed authorized changes promptly.
- Use repository-relative documentation links. State exactly which commit,
  product path, and test environment support a completion claim.

Recovery note:

- On 2026-06-24, three transport-hardening commits were mistakenly applied to
  the sibling `MEV` repository and then reverted on MEV main:
  - `935b660`
  - `efa71a2`
  - `77d9ec7`
- The revert commits on MEV are:
  - `bae3b57`
  - `ba61f0f`
  - `f5eea5b`

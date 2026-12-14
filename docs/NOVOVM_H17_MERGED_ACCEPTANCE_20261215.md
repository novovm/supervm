# H17 空闲轮次与合并后验收记录 · 2026-12-15

## 原链只读采样

A、B、C、D 的已签名查询在新西兰时间 11:46 至 11:51 均返回相同 H16 终局根，H17 由 R74 Propose 经 Precommit 到 R75、R76，待处理数为零。未操作节点或重发 H16 交易。原机证据位于 D:/Temp/NOVONET-H17-liveness-20261215/，文件 114653、114723、114835、115122.json。

R76 的提议超时预算按 5+76 为 81 秒。健康提议可以提前推进。若提议者离线，单阶段超时已可能超出 45 秒。不能用空池采样推算有交易时的实际终局延迟。验收计时须从非提议者收到首笔有效交易起到独立核验终局证书为止，保留原轮次、锁和签名日志。

## 合并后运行失败

Linux Debug 测试，AOEM 测试库 f4934ff8，SHA-256 `b92a738643ea04a5b8cfb5d1ab8d55fea3663a0366f950abcd65820cd53dc2e7`，NOVOVM_AOEM_TEST_LIBRARY 和 NOVOVM_AOEM_DLL 指向同一库。未认证为发行制品。

| 用例 | 实际结果 |
| --- | --- |
| actual_economic_founder_first_block_and_receiving_proof | direct NOV genesis retired; manifest approval cannot issue notes |
| native_lifecycle_follower_preparation_cpu | preparation emitted output other than exact initial archive probes |
| native_lifecycle_single_body_three_heights_cpu | H1 超时，四实例停在 Propose，轮次 4/4/4/0 |

三项失败分别保留。未证明它们有同一根因。支付线需要提供合并后合法的创世输入、可通过准入的已授权业务及对应终局查询。旧 native_product_load 的 GenesisAllocation 与 NovBalance 查询不能替代新路径。不得为跑分重开退休接口。Release 同源节点、客户端、AOEM 哈希与后端均须记录，沿用 65536 笔、批次 1024、在途 8192、查询 128 的历史负载对照，核对四端回执、资产守恒及冷恢复。暂无合并版可比 TPS。

## 公网查询

C 到 B 的原客户端通配绑定 8503 ms 超时，物理源绑定 473 ms 返回 H16 R74。证据 H16-QuerySession-source-compare-114758.json。f00bfb03 增加已固定对端的查询握手自动选源重试。上述对照只验证物理路径。仍需 Windows 新制品无手工绑定冷启动、换址、两份独立公网观察和认证 NovoRUDP 回切实测。

## 高轮唤醒

后续四机采样到 R77，池仍为空。main 修正等待条件仅在没有已启动的提议计时器、有效证书、待完成日志、投票及业务需求的提议阶段生效。既有计时器按原规则结束，不回退至 R0。

Linux 单进程四个原生 UDP 端点和四套独立存储。R443 经签名空票推进至 R444，一端冷重开，单调测试时钟前推 3600 秒。非提议者提交 ML-DSA 签名 NUAP 授权交易，提议者收取后由测试显式交给 offer。首轮测得 210 ms 到四库同头。空闲时长为逻辑时间，交易耗时为实际时间。此项未覆盖 RPC 自动入池、独立外部证书验真、原链公网首笔、连续出块及私密支付。

62fa0931 加入严格小于 45 秒的断言后复测 213 ms。Linux 测试程序 SHA-256 为 5f719e8bc9d63f1e3f99fdbc7702907a3ec6356ab0ea7efe5bf3fd2204d5740f。

## H1 首次失败和提议者离线复验

旧三高度第一次 Prepare 返回 `direct NOV transfers retired; require a private payment`，之后才出现故意篡改签名的拒绝。第四端在该用例中主动暂停处理。保留的 Prepare 摘要 SHA-256 为 `6cf20177c1092ef4d14b4b52b2896570328235da2bb8ae4d724748d8524e7fe9`。05b86da6 将三高度输入迁至每高度两笔签名 NUAP，需独立完成运行验收。

594daeb9 使用真实计时观察 45 秒。单进程四库、四个 UDP 端点，一端冷开，逻辑空闲一小时，指定提议者暂停。三名在线参与方均收到交易。下表两项均不达标。测试用例成功只代表复现了故障。

|轮次|提议者索引|观测时长|提议剩余等待|45 秒内终局|
|---|---|---|---|---|
|77|0|45000 ms|约 37 秒|否|
|444|2|45002 ms|约 404 秒|否|

测试程序 SHA-256 为 `bd1e56f27133f69d9602a9c35ec9f8edefc0cb518090fdea62614aa6a12c1296`，来自共享开发目录。未测量超时后的总终局耗时。未调节生产超时。

Windows 修复前自动查询 B 在 12044 ms 超时。636dcac3 修正运维客户端公网未指定源的状态和共识查询入口，保留显式绑定与提交路径。待 Windows 同源候选实测。

主线提交标题以 `[ci full] ` 开头可请求已有完整 CI。仍执行变更范围检查。完整检查增加 NUAP 三高度及高轮次在线唤醒测试，预期失败的离线诊断单独记录。

## Windows 复验与剩余门槛

旧直接转账退出后，05b86da6 的三高度输入已能形成预投票证书，但测试在 native_lifecycle_integration.rs 第 394 行发现 proposed_value 仍为 None。NUAP 按设计没有普通转账 receipt_projection。f553ff7b 将提议查询限定在该已执行候选所绑定的原始交易上按命令 ID 匹配，不将提议视为终局，不给资产增加索引。

- Windows Debug 联合开发工作区，节点测试程序 SHA-256 64b20ca35334e7252240a02d74de6e8fc634cea550a59bf69bf79f90982adddf。运行时由 ci-native-runtime-candidate.ps1 校验，SHA-256 1b764a36c1f782425237d40446d4ea827f56a66fb341b870855d84c15acdce50。
- native_lifecycle_single_body_three_heights_cpu 两次通过，algebraic 一次通过。每高度两笔签名授权，第四端在首高度延迟处理后追赶，四库重开逐高度校验证书及授权回执。单进程测试直接提供提议输入，未覆盖独立主机和 RPC 入池。R444 在线复测 250 ms。
- actual_economic_founder_first_block_and_receiving_proof 与 actual_native_uca_application_publication_and_cold_recovery 均在旧创世入口被拒绝。没有正式隐私支付准入或可比 Release TPS 成绩。
- Windows Debug 客户端 SHA-256 569b578522b2ea5e996d782bbdc42eb956700c62af68a69db2e99b9d41ac5d99。C 通过现有受信对端配置仅将源设为 0.0.0.0:0。B 三次只读状态耗时 2496、1833、1861 ms。旧 peer-0 超时 9522 ms，peer-current-A 耗时 1529 ms，D 耗时 1617 ms。成功响应均为 H16 R88。原机汇总 D:/Temp/NOVONET-H17-liveness-20261215/windows-auto/。没有修改路由。本轮未取得物理网卡抓包、动态寻址、独立双观察或自动回切证据。

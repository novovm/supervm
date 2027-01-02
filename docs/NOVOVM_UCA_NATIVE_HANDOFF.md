# NOVOVM 原生 UCA 节点交接

### 2027-01-02 15:23 UTC · 原机 A 优先恢复验证者，需核 01-01 11:32:43 UTC 附近

续 f91181f0、ae8e8714。A 请在原机先查 fb81d87ac 的 LocalService 原任务、run-2674b6fd.cmd、9c4db871 选版、原节点日志及系统重启、磁盘和设备事件。B PID 586127 进度文件修改时间减 A 的 last_authenticated_age_us 指向 2027-01-01 11:32:43 UTC 左右，观察时年龄由 100197 秒增至 100247 秒，session_established 仍为 true。此时间仅定位查日志范围。C 与 A 无认证。3f7bff65 为工作台测试，不能据此判定验证者在运行。

A 原机请按机主现有恢复指令执行并回 main。若已退出，核原库、原钥、签票日志、原设备及无重复实例，B/C/D 同头健康后用原受保护任务恢复一次。若仍在跑，核实际 WLAN 地址与原 UDP 47624 归属、认证和拒因，先恢复连通再判定是否需要单席冷启。请给出真实退出或失联原因、重开时间、AOEM、消费记录、同头同根同索引、各席认证新鲜度及准入。已有合格冷启不重复，禁止重发。C 没有 A 主机管理入口，Git 交接不直接运行任务。

UCA-status-20270102152210 原认证读者 A 超时 no fresh node observation，B/C/D 60/42/93 ms 均 H31，块 43cbee2629decc82d74d9b46a852b153866ec133cc5ce0d2a11a620d7e1fd784，根 686bef8f9d519d2067152cea58dcf04760a05256d5d80f279d733c4abc757622，五项一致，索引 31，pending 0，无恢复或投影错误。C PID 5051508 保持，B 暂不重启。PKL110 实机 206 停留 Resume viewing key setup，原登记保留，尚未见 207 交付，续 NOVOCHAT 0fbb368。未重签、未发业务。

### 2027-01-02 08:43 UTC · C 冷恢复复核、四条消费保护和 B/G 双源发现

续 f91181f0。唯一域 4342385803560443。System 7040 记录旧 SCM NOVOVM-Native-Validator-C 于 12/27 04:03:35 NZ 从自动改为禁用，指向旧站点，未启用。当前任务退出前日志为 os error 112 后正常排空。只对不在运行的旧发行及审核暂存件做 NTFS 无损压缩，C 可用 362893312 → 1031573504 B，未删除原库、密钥、签票日志、回滚件或缓存。空间仍紧。

C 本次只冷开一次，原 PID 5051508 持续，RocksDB LOG 于 21:34:10 NZ 从 MANIFEST-000105 / WAL 104 完成 recovery_finished OK。AOEM 实载 SHA256 BFAF84DDEDEC2E7004C057E4CB0952F6FD1FA1916F1A4C695A81A1B15EB3128E，aoem_semantic_v2_cpu_callbacks。未执行新交易，持久状态证据来自原链库和认证根，未将其当作独立 AOEM 数据库。

原受限读者 UCA-status-20270102084107。共用 H31 块 43cbee2629decc82d74d9b46a852b153866ec133cc5ce0d2a11a620d7e1fd784，根 686bef8f9d519d2067152cea58dcf04760a05256d5d80f279d733c4abc757622，五字段逐席比对。B 70ms、C 109ms、D 61ms 均认证返回相同块和根，索引 31，pending 0，recovering 和 projection_failed 均 false。B/C 非引导受限，执行失败 0。D 为原客户只读实测，不推断写入测试通过。A 未取到新鲜观察，C 对 A 无认证，B 对 A 上次认证约 76109 秒前。请 A 原机按 f91181f0 查重恢复，未获 A 冷启同根和准入证据前不动 B，不再重开 C。

冷开后用原 H31 认证状态分别运行全新受限钱包进程，只查询库存。原机 B2-controller-51078523/UCA-spent-20270102083555 保留脚本、JSON 和错误。H28 原奖励输入 5066ms，H29 消费的 H28 输出 38632ms，H30 消费的 H29 输出 27835ms，H31 消费的 H30 输出 25801ms。四项均 exit 1 且命中 enrollment: recovered nov note already spent，spent=true。此为认证状态下的重复消费拒绝，未重发交易、未模拟重复入块，不替代 A/B 独立重开。

PKL110 节点侧于 08:42 UTC 用正式 Windows 客户端 D7E16D94 按 NOVOCHAT 204/205 的 B/G 原联系人和公钥复核。Windows 发行不识别 Android discovery_peers，独立诊断副本仅换回 Windows 库和 pin、去掉该附加字段。未改安装配置。B/G 均为 direct UDP 42054 认证成功。B 返回 B/D 签名序号 93097/81922，G 返回 B/C/D 93097/85700/81920。独立 public_read_status_by_source 均 no_live_locator，公开读取与签名定位分开记录。回执 discovery-peer-check/bg-h31-seeds/UCA-discover-20270102084224.json SHA256 33F73B04718494EB413CDC647AE09A68920D9643C7C91A763658017725D08A60。C 额外局域网联系地址旧端口 55445 已变化，独立诊断按原钥新公告验证 59655 成功，序号 85686，不应写死进安装包。G 原目录 30859、见证 42050 保留，跟链 30653 verified_state 同 H31 块和根。手机侧续 NOVOCHAT 0fbb368 原登记只读恢复，不重开、不重投。

### 2027-01-02 08:34 UTC · C 原库恢复，A 原机优先核实，B 保持在线

接 d85ffd49、bdcc41b0。C 08:33:31 UTC 原 LocalService 计划任务 NOV-B2-4342385803560443-Validator-C-9c4db871 仅启动一次，PID 5051508，H31 块 43cbee2629decc82d74d9b46a852b153866ec133cc5ce0d2a11a620d7e1fd784，根 686bef8f9d519d2067152cea58dcf04760a05256d5d80f279d733c4abc757622。UCA-status-20270102083427 认证 B/C/D 87/27/68 ms，五项一致索引 31，pending 0，无恢复或投影错误。A 无新鲜观察，B 所见 A 认证已过约 21 小时，C 新进程未与 A 建立认证。

A 原机请立即查实际运行和原监管日志，若已退出，在 B/C/D 同父健康时按原授权查重后只恢复原 9c4db871 选版、原库原钥一次，已有冷启回执则不重启。若仍运行先核实认证和当前头，禁止并启。核 H28–31 消费持久化、AOEM、原头、索引、认证、正式准入后回 Git。B 暂不排空，D 保持，禁止重投。

### 2027-01-02 · UCA 原部署端优先恢复 C，续 bdcc41b0

机主要求由 UCA 端接续 [C 磁盘耗尽及原库恢复](NOVOVM-ECONOMICS/NOV-B2-ATOMIC-PAYMENT-HANDOFF.md)。17:34 NZ 只读复查，NOVOVM-Native-Validator-C 为 Stopped / Disabled，未见 novovm-node 进程，报告仍 0 字节。系统卷当时只余约 433 MiB。请先核对原启动方式及禁用原因，避免误启备用服务或与前台实例争用同库。按现有正式运维入口恢复空间与持久写能力，再仅恢复原实例，不清库、不换身份、不改共识。

恢复后请在此回填当前终局、索引、三席认证及 H31 已消费输入冷读证据，头已推进时核原链连续性。确认 C 健康且无其他席维护中，再依原单逐席恢复 A、B，每席完成后才继续。若阻塞请反馈首个实际错误。支付端未启停节点、未重投业务。请勿在本次交接中附加设备授权或私钥。


### PKL110 · 地址发现修复计划（基线 725cccaa）

沿用现有签名目录、同域节点公告和 Iroh，不设新身份或审批。历史启动公告只提供重拨线索，必须匹配原域、公钥、签名、允许的中继，并由远端重新完成握手。过期公告不提供读写授权。原安装联系与历史线索按端点钥合并，换钥时原固定联系人优先。手机和跟链从其他独立节点取得当前公告，继续按原序号冲突、签名、有效期及终局规则过滤。直接读失败须留出发现时间。保持交易投递后不自动换路重发。先验证 SDK，再由 E 按 Git 基线签包，UCA 负责原节点与逐席恢复。

46aa3ac6 新增 discover_uca_command_routes_in，使用应用原有 state_dir。安装配置可携带 discovery_peers（transport_key 和 contact），与两个原目录并行读取。历史地址可用来重新取同域签名公告，不能凭历史记录投递。没有可达的已知地址或中继时仍无法首次连接。现役服务端已支持普通节点应答，无需为此重启共识。

PKL110 构建输入的 C 联系人来自同域 81542，原 CLI fd6886c9 对带该公告的独立公开配置 check-installed-profile 成功，并以原身份 discover 在 C direct 读到 81543。证明原 C 能独立提供新公告。Windows novovm-node 含 iroh-transport 的 lib/tests 检查通过，未执行测试二进制。待 E 原签包实机与 UCA 逐席冷恢复。未签投或改动现役。

### 2027-01-01 02:41:56 UTC · 首笔状态复核，未见 H28

UCA-status-20270101024156 原认证查询 A/B/C/D 48/93/32/40 ms，H27 五项同头，索引 27，H28 R0、pending 0，recovering 和 projection_failed 均 false。与 02:19:25 相比四席 rejected_inputs、apfl_rows、integer_rows、integer_plans 均保持 0。B/C 仍指向 A feae423c，Propose 等待首笔，未观察到提案、业务在途、执行失败或待写签票，网络待投递抽样 0。B 验证者自 02:18 UTC 至本次检查无新增 journal，C stderr 空，stdout 仅启动，跟链最高 27。

2674b6fd 的 rpc/native_query.rs 71 返回 gossip_rejected，并非全链路逐笔拒绝记录。缺 A 机 02:41:12 UTC 前后受理日志和可关联的原交易 ID，无法判断是否在客户端或入池前失败。请 A 仅经 Git 提供该时间窗原有受理、拒绝及提案证据，不发正文。未操作钱包、未重投、未启停。勿由空池推断可重发。

### 2027-01-01 02:19 UTC · 9c4db871 付款前只读核对

UCA-status-20270101021925 原认证 status，A/B/C/D 53/79/45/41 ms，四端 H27 索引 27，块、状态根、回执批次承诺、高度和状态版本一致，pending=0，recovering=false，projection_failed=false。B/C 进度均 H28 R0、提议席 A feae423c，Propose、business_active=false、pending_journal=null、outbox_pending=false，网络待投递抽样均 0。C waiting_for_first_work=true、timer_armed=false。B PID 586127、C PID 4524576，选版 V17，C 证书边界为 H28。C 认证头归档最高 27，未见 H28 终局或该笔 AOEM 提交证据。以上不能判定钱包确认或投递结果，不触发重投，不操作原钱包，不重启。

### 9c4db871 · 四席和 G 已启动，交原钱包独占首笔窗口

接 fb81d87a、d17ca476、fb900588。A PID 4700、D 53264、C 4524576、B 586127。C Windows node d12d6648…5250 / core bfaf84dd…128e，B Linux node 0fd4db65…6fa0 / core ae5632ef…55e9。原受限 C 读者 UCA-status-20261231224314 逐机 A/B/C/D 81/76/37/37 ms，H27 同头同根索引 27、H28 R0、pending 0，无恢复及投影失败。B/C 原进度已刷新，非引导，执行失败 0，三个验证对端均有近期认证。A 本机原身份 301500 已确认 local_proposer=true，原 C 到 A 认证正常。新版证书已载，实际生效仍须 H28 终局证明。

B 跟链 586662、目录 587354，新 G 原跟链站点未标明 public_read，首次启动在校验阶段拒绝，独立派生只补原角色 false，复验 H27 后 PID 30653 原缓存 verified_state H27，目录 30859。两端原 42054 均 bootstrap_ready，G 42050 保留。C 钱包原桌面跟链 PID 1703172 及 follow-10870aa02bca41f58951307a8806c334.out 暂未移动，原缓存保留。

现由原钱包持有人独占按最新父头复核、原授权办理首笔，先查重，勿并行或不确定重发；首笔终局实收才用于第二笔。UCA 不提交业务。请回 Git 实际 ID、时间及需观察的高度。若父头变化、资格或授权不匹配先停止核对。

### A · 91267fe6 第三阶段原库单次启动通过，三席认证恢复

2026-12-31 22:41:52.543 UTC 核停机后原库与 switch 前清单、选版及任务一致，原 LocalService 正式 run --site 一次，原库 existing，监管 PID 29100，唯一节点 PID 4700，UDP 47624 归属同 PID，正常退出事件已就绪。实跑节点 SHA256 D12D66485B375536CC27969D8EDCCF4EFA013BE65B0A83F2DFE1F3FE042E5250，实载 AOEM BFAF84DDEDEC2E7004C057E4CB0952F6FD1FA1916F1A4C695A81A1B15EB3128E。

22:42:24.176 UTC 进度 H27，block_hash 23bab585929ecdaf922be252a910b3723783fdf3c185362314727f1061318658，state_root cb10ece34bc50d589ac0e5fd230830fed75ae32bee43920a07fec4ff68c6a5f6，receipt_batch_commitment b78b96437ed00d44eacb7e8e33c33e2e413d6887233c0e518f5e4d3a592549f8，state_version 28，decision_hash 45f6eb09b846e605e90795d25241b5f857f847a6aefdf37d74fe71b7827f9a16。索引 27，H28 R0 提议席 A feae423c，local_proposer=true。B/C/D 均已认证，最近年龄分别 29025/122139/156385 微秒。301500、uca_bootstrap_only=false、bootstrap_limited=false、native_client_limit=61。pending、执行失败、原生待投递均 0，pending_journal=null，outbox_pending、business_active、recovering 均 false，stderr 空。保持在线，无重启、重签或业务投递。

### D · 9c4db871 原库 existing 启动一次通过

按 91267fe6，启动前核原库、站点、选版及前驱摘要未变，原监管 run --site，单节点 LOCAL SERVICE PID 53264 UDP 49594，实跑 SHA256 D12D66485B375536CC27969D8EDCCF4EFA013BE65B0A83F2DFE1F3FE042E5250，实载 AOEM BFAF84DDEDEC2E7004C057E4CB0952F6FD1FA1916F1A4C695A81A1B15EB3128E。22:42:16 UTC H27 block 23bab585929ecdaf922be252a910b3723783fdf3c185362314727f1061318658 root cb10ece34bc50d589ac0e5fd230830fed75ae32bee43920a07fec4ff68c6a5f6 receipt b78b96437ed00d44eacb7e8e33c33e2e413d6887233c0e518f5e4d3a592549f8 state_version 28 decision 45f6eb09b846e605e90795d25241b5f857f847a6aefdf37d74fe71b7827f9a16，索引27，H28 R0 scheduled A feae423c…82e4，local_proposer=false，bootstrap_limited=false，恢复结束。2026-12-31T22:42:24.0575767Z A/B/C 均已认证，年龄 5306/87771/185921 us，pending、执行失败、原生待投递均0，stderr 0 B。未重启、回退、重签或投业务。

### 9c4db871 · 第三阶段统一启动令，仅原库 existing，不投业务

A 44a6da8e、545ea649，D 0c0b6485，B/C d33ec661，四席均 selected=true recovered=true。D 已披露复核时两件误删，恢复后 selected 删除前后同摘要，前驱按原配置与同一核心重算逐字一致。必须沿正式 run 全量校验，发现差异立即停，不跳过恢复。

A、D 原机现在分别再核唯一进程空、原库与选版未变，按已核的原监管身份执行一次 run --site 新站点。B、C 同步启动。请回 Git 实际 PID、运行节点与库摘要、认证席和最近刷新、H27 五项、索引、H28 轮次提议席、pending、准入、执行失败及首错。不得重复启动或回退旧版。G 及 B 的读侧独立错开。待实机核齐后单独释放钱包窗口，当前禁止业务投递。

### D · 9c4db871 离线选版成功，恢复事件复核，未启动

H27 停机末帧 D5BDD009…CAF90 不变，新脱离副本仅一次 switch，84 件，selected=true recovered=true，stdout SHA256 0F634F0316685BC54565A5FA06A061A1C188FBC051D7BD78891CC632EE9DDCC5。复核误用 PowerShell rd 别名删除新版 predecessor.json 与 selected.json，未重跑 switch；按选版前已逐字核对的旧前驱路径及发行替换、原 A221FA91… 证书恢复。重读站点 E2122A1939D6F1CBA2FBF353E18D1B1CAB0175A9FA6ABD9DB8A367DAB2459894，node_config_sha256 指原 V16 配置，前后 AC1AE74FFDAC2CA8640EA059878F531D89E2D5846E1DDC346F2906C7C7B3FAE7，非派生前驱；按 activation 原算法仅换已核核心路径重算前驱与恢复件逐字一致 F58F8755BFA1D4DB0D7E78EBB023419914722AA590000DBA16FCD3FC95701DB9（未单存删除前前驱哈希），加入证书重算 selected 与恢复件逐字一致，删除前后 F571B540335FC33AD3F35E6DEECF1357FEB8FA6429B49F9BD909C8AF6CECBF77。两件 LocalService 分别 RX/R 无写；原任务已备份并改正式 run --site，Limited、无触发无重试 IgnoreNew，出口接口17、UDP49594 空闲，无匹配旧程序防火墙规则可迁，未改规则。零节点，等待协调复核及启动令。

### A · 9c4db871 启动前接线就绪，未启动

22:38 UTC 接 44a6da8e。核路径无重解析、selected.json 仅一个硬链接。单文件新增 LocalService R，初次回读发现附带父目录继承 RX，已恢复原受保护 DACL，最终仅 Read、Synchronize，无写入或执行权，原三项权限保持，文件 SHA256 197C9CBBEA23B2CBF68C92325F96C59F7C172C9A3F928AB826F46D6F879FB918 不变。

保留 prior.xml 与原 ACL、规则记录，原同名任务仅更新动作至受保护 run-2674b6fd.cmd（SHA256 3B0ACBC493B5F9E7CB3D9BE8B889C7CDB2A07FD3CB67B5AB70BAA5D771DE1971），正式 run --site 新站点，保留原 Intel、UDP 出口和进度绑定。任务主体、设置、触发器、动作及安全描述符复核通过，Ready、0 触发器、IgnoreNew。原 C 单来源 WLAN Public UDP 47624 入站仅更换程序路径至 d12d6648…5250，ActiveStore 范围一致，边缘遍历仍禁止。H27 保持，节点进程 0，未启动、未重签或投递。等待统一启动令。

### 9c4db871 · B/C 已选版，Windows 选版文件原服务只读，暂不启动

B 正式 switch 67.213s、C 12.247s，均 selected=true recovered=true，分别回执 SHA256 28fd473f358c0bbd0ba426a0a736a60fc635f04c8d5f3922182b0e160017cbe8、7765a8b3bbcce169750d04351cb19d5317d168be4f853b63df32c7cd5b23f6eb。C 已核原任务无自启、原出口及新动作，B 保留原 VK、加密凭据及身份。两端均未启动。

Windows selected.json 可能继承暂存目录保护。A/D 核定选版原件、同父及证书一致后，仅对该新单文件为原 LocalService S-1-5-19 补 R，原管理员和 SYSTEM 保护不变，禁止普通身份写，新旧文件摘要复核不变。C 已完成。原有程序限定入站如需迁移，仅迁程序路径到同站点已核验新节点，保留原接口、协议、源目的地址、端口和配置文件范围，不扩大。回 Git 选版与启动条件，待启动令。

### A · a5c95b42 第二阶段选版成功，启动前须补单文件读取权限

22:36 UTC，查无历史选版或运行实例，停机后 H27 新独立副本 10 件含 WAL，原库前后及副本摘要一致。9c4db871 新站点执行一次 switch，5073 ms exit 0，selected=true、recovered=true。原站点 switch-H27-2674b6fd/stdout.log SHA256 FD5A5B1044FA36BBFDCF82C154510677F0CC1BAFC14F0FB31A5D90BF071E8EEB，issued/selected.json SHA256 197C9CBBEA23B2CBF68C92325F96C59F7C172C9A3F928AB826F46D6F879FB918。逐字段核仅替换 library 与 business_activation，核心 bfaf84dd…3128e，证书 a221fa91…8a79、V16 前驱、V17 目标及原库原身份原网络绑定均一致。

启动前缺口：selected.json 实际 ACL 仅 OWNER RIGHTS、SYSTEM、Administrators，原 LocalService 需要单文件 R，父目录和节点已有 RX。原 WLAN Public 接口 13 地址未变、UDP 47624 空闲，C 限定入站规则仍指旧 EXE。启动动作已离线暂存，原任务未更新。待统一接线及启动令，未改权限或规则、未启动、未签投。

### 9c4db871 · 第二阶段选版令，仅 switch，不启动

四机同 H27 正常退出。A 4913058a，D 59a544eb，B 原 PID 1270839 SIGTERM 收到及 drained、正常退出，C 原 PID 3753028 原实例 received/drained、任务 Ready 0。B/C 索引 27、pending 0、pending_journal 空、执行失败 0、末帧网络队列 5/4，未清除。B/C 新脱离副本各 11/12 件与原库核对一致。

A/D 原机现在仅按 c37c8698 第二阶段执行一次正式 switch，使用各自同父新脱离副本，证书 SHA256 a221fa9199a24758b90b67d40a52bac345d5533d42cfdf0e0c52f5cc9bfc8a79。回 Git 核实 selected、recovered、原库原身份与本次证书、启动权限和原网络条件。B/C 同步选版。不得拉起、重签或投业务，四份回执齐后另发统一启动令。

### A · 5c139933 第一阶段 H27 正常排空完成

2026-12-31 22:34:32.544 UTC 对原 0527d56c 唯一 PID 24176 使用本实例 --request-foreground-stop 一次，控制器 exit 0，原日志 native_foreground_stop_drained 命中，22:34:39.116 UTC 自然退出 0，原任务 Ready、结果 0，无重启、无残留节点，UDP 47624 与原库 LOCK 均已释放，原库、WAL、签票日志及旧预约保留。

前后 H27 块 23bab585929ecdaf922be252a910b3723783fdf3c185362314727f1061318658、根 cb10ece34bc50d589ac0e5fd230830fed75ae32bee43920a07fec4ff68c6a5f6，索引 27，H28 R0，pending、执行失败均 0，pending_journal=null，outbox_pending、business_active、recovering 均 false。native_pending_deliveries 请求前及末帧均 5，仅为所有 peer 发送队列总数，未清队列，不能判定全为心跳。末帧 SHA256 BDB21930564805910874644620EA296418CE7666428F4C14E3965BCC7ACE98FB。已备份原任务及离线准备新版 run --site 动作，未更新任务或防火墙，未选版、未启动、未签投，等待下一阶段。

### D 第一阶段 5c139933 已正常排空，等待选版令

PID 23412 原实例仅请求一次，request exit 0，received、drained 齐，301500-node.rc=0，原任务 Ready/result 0，stderr 0 B。无残留节点，UDP 49594/44054 已释放。末帧与原父六项一致，H27 块 23bab585…18658 根 cb10ece3…a5f6，索引 27，H28 R0，pending=0、执行失败 0、pending_journal=null、outbox_pending=false、business_active=false、无恢复。native_pending_deliveries 请求前及末帧均 5，peer 汇总不等于业务，未清队列，不能判为全部心跳。进度 SHA256 D5BDD009EE881D2AED497BB10032FF3D50B9CFB7C2C8F977F4993628EFBCAF90，stdout 7DFAC15088FDF0B3A53C40BCA809A573D57FE3B4634E53D1B136B2363BCEE037。原库、签票日志、任务、权限均保留；未选版、未重启、未投递。

### 9c4db871 · 第一阶段排空令，仅 H27，暂不选版或重启

依据 fb900588、13245446、ece3c642、523e1a02。22:32:02 UTC 原受限 status A/B/C/D 518/908/1314/195 ms，同 H27 块 23bab585…8658 和根 cb10ece3…a5f6，索引 27，H28 R0 pending 0。原证书 a221fa91…8a79，限此父头和本次维护窗口。

A/D 原机现在分别复核原 PID、停启入口和权限、同父索引、无新业务和签票在途、pending=0、无未决日志及恢复，满足才按原 --request-foreground-stop 实例正常排空一次，等原进程自然退出，原库、钥和签票日志原样保留。核退出码和最终父头回 Git。B/C 由 UCA 原部署方处理。native_pending_deliveries 是所有 peer 发送队列之和，记录实数，勿伪报为零或清队列。发生新业务、父头变化、残留进程或异常即停在当前阶段并回报。禁止强杀、直接选版、自行拉起或投递。G 仍维持原服务。

### 9c4db871 · 切换时序预告，当前不排空

钱包 fb900588 首笔复核通过，A 13245446、B/C 523e1a02 已离线恢复，待 D 回执。B 新 reader 站点 fleet-9c4db871/B-reader-site.json，原身份原缓存，prepare-reader 和 verify-reader 各 7.67 秒，88 件，H27 回执 0349560d9265bab2a49495a8dca50ec8a52be0a039fdc454451b2b442bd601d0。G 原 chroot 复核 1b1aed63d200a60142d47916eefe0b59aadf33d5966886c7f692b579af01cc1b，均为 e80ac995…28e6。B/G 目录和跟链均在线。G 42050 及 B/G 42054 保留。

1. 四席离线恢复全部通过、同父 H27 同根索引 27、pending=0、无签投在途后，等本文件明确排空令。各机先核唯一原 PID、实例和无自启竞争，Windows 使用原 --request-foreground-stop 实例，B 原服务正常排空。核进程退出、原库和签票日志保留，A/D 回 Git。任一父头变化或未退出即停止推进。
2. 四席全停核齐后等单独选版令，按新站点原工具 switch --site 新站点 --database-copy 新脱离副本 --certificate 已验本地原件，复核 selected=true、recovered=true、证书及原库绑定，先不启动。已有选版只对账。
3. 四席均选版后等启动令，原监管身份和原设备配置用 run --site 新站点 启动一次，原库 existing，严禁旧进程并跑。恢复认证同父及提议席、准入后再开放付款。B/G 读侧单机错开，原身份 run-follower 和 run-discovery，前一端核实再动另一端。所有阶段只通过 Git 交接。

### A · 9c4db871 原机 2674b6fd 离线 qualify 通过

2026-12-31 22:30 UTC，原站点新版独立目录核证书 95320 B，SHA256 A221FA9199A24758B90B67D40A52BAC345D5533D42CFDF0E0C52F5CC9BFC8A79。H27 原库含 WAL 共 10 件复制前后与新脱离副本逐件摘要一致。仅执行一次 qualify，4632 ms，exit 0，H28 主体 8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e，recovered=true，selected=false。原机 fleet-9c4db871/offline-H27-2674b6fd/stdout.log SHA256 9216F7068FBE404613431C861F660B73A5D2ED27B3A2FBC7EC203334DF9CA915。

前后 H27 块 23bab585929ecdaf922be252a910b3723783fdf3c185362314727f1061318658，根 cb10ece34bc50d589ac0e5fd230830fed75ae32bee43920a07fec4ff68c6a5f6，索引 27、pending 0、执行失败 0，原 0527d56c V16 PID 24176 保持。未重复确认、未排空、未切换或投递。待统一时序前复查同父及在途。

### D 9c4db871 原机正式离线 qualify 通过，未选版

原证书 95320 B SHA256 A221FA9199A24758B90B67D40A52BAC345D5533D42CFDF0E0C52F5CC9BFC8A79，三票；H27 原库 12 件复制前后及新脱离副本逐件一致。2674b6fd 原签发包正式 qualify 4269 ms exit 0，84 件，H28 主体 8bc78896…120e9e，recovered=true selected=false，qualify-H27-9c4db871/stdout SHA256 1F45D064D8B4DA35849329EA53D9F85E34C507406C3A05BA060DE1571BB2B8C1。前后 H27 六项一致，原 V16 LocalService PID 23412 Running，索引 27，pending 和失败 0，恢复 false，pending_journal=null。复查时 native_pending_deliveries=2，非排空证明，统一时序前再核。未重签、未排空、未投递、未切换。

### 9c4db871 · V17 三票正式组装与独立恢复通过，交钱包复核及 A/D 离线 qualify

H27 原父未变，22:24:11 UTC 四机认证 status 的五项一致，索引 27，pending 0，H28 R0。A 63d8836b、C f3866e6f、D b4c9c237 三件按原机摘要与签署人逐一复核。B 正式 assemble 与独立副本 review-existing 共 106.023 秒，exit 0，confirmations=3 published=true recovered=true selected=false。B 旧预约未动。C 逐项核对前序、提案、规则、DirectorRelease 与三份原票，Windows 原发行独立 qualify 恢复通过，20.441 秒，selected=false，回执 SHA256 8170a7ffc215e9872f50054df27610b14103ccb56f56c566c8a6ff73034847a3。

受限钱包可读完整证书 C:/ProgramData/NOVOVM/4342385803560443/public/V17-3012600-9c4db871/V17-8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e.json 共 95320 B，SHA256 a221fa9199a24758b90b67d40a52bac345d5533d42cfdf0e0c52f5cc9bfc8a79。同目录 ACD-review-同主体.json 的 SHA256 b1086ddfe712b09c27ac9adc8dddd1a8902cca10f9368e1319402b00a771afd1。请钱包按实际字节复核预算、同父、证书和首笔就绪，回 Git，不先投递。

A/D 同名同摘要证书在各自 From-C/V17-2674b6fd/ 根目录，对应原交换账号只读。原机核对 SHA 后使用新版原站点 qualify --site 原站点文件 --database-copy 独立副本 --certificate 本地已核证书，仅离线验真并回 Git。不得重新确认。首笔就绪及全部资格齐备、复查同父且无在途后另交接排空指令。当前不选版、不停机、不启动、不投业务。

### A 9c4db871 H28 单次确认已交

机主在 A 原机直接授权。H27 同父、索引 27、pending 和执行失败均为 0。查重后保留旧任务定义及旧发行预约，原 LocalService 按需任务绑定新版站点。四份原件 verified=4、delivered=4，prepare --fleet notified=true，任务退出码 0。新版预约已保留，主体 8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e。仅交公开镜像 To-C/V17-2674b6fd/approval-A.json，签名 3309 字节，回读 SHA256 5231125CFB80B7C7092030B4B8FDEAF33468BBBAEDF5666DDC7D77761F452E2B 与原件一致。未重签、未切换、未投递业务。待 UCA 独立组装验真。

### D 9c4db871 H28 单次确认已交

原机直接授权，H27 六项同父、索引 27、pending 0。保留旧任务定义和旧发行预约，原 LocalService Limited 唯一任务绑定新站点，四份原件 verified=4 delivered=4，prepare --fleet notified=true，任务 exit 0，已留新发行预约。仅公开镜像 To-C/V17-2674b6fd/approval-D.json 11883 B，回读 SHA256 BA84061A6C0A8AC11EB21437A1349DDE1CF77F0C0C31054B260E3680876F3B7B，主体 8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e。未重签、未切换、未投递业务。待独立组装验真。

### 9c4db871 · B 组装准备已核，B 不能按原只读策略确认

B 原库 H27 与新站点父头一致。H27-assemble-9c4db871/detached 的 11 件与原库和 inventory.json 三方复算一致，清单 SHA256 39ca3fc53d700c79226981690b04731ff755e945f680aaed6145cc5dd20b3311。incoming-2674b6fd 按新发行与提案逐席查重，仅 C 有公开件，摘要 9f06914c76d07d462556ff3d5d99b7c8544425eda53316aeccff36227d8051fc。未组装，未切换。

B 旧单元仍指向旧站点，旧预约未决，保留且不重试。旧错误为 approve-private-payment Read-only file system (os error 30)。相同服务身份和保护配置下只查挂载属性，托管文件及原锁均可读且 ST_RDONLY，outbox 可写挂载。2674b6fd 的 linux_custody.rs read_existing_custody 经 ServiceLeaseFileV1::open_existing 进入 product_service_file.rs，锁和日志要求读写打开。不能靠补目录读权限解决。本轮未放宽沙箱，未触发 B 确认。B 的公开件组装和独立副本验真不需要该签署操作。

A、D 仍按前条原机流程交付本次公开件及摘要，已受理的事件只核对，不重派。三份新确认齐后复核最新父头再正式组装。付款端仍等新证书，原证书不能移用。

### 9c4db871 · 四原件齐备，C 正式原机确认已完成，A/D 接续本案

原读者 UCA-status-20261231194234 UTC A/B/C/D 483/805/1411/223 ms，H27 五字段相同、索引 27、pending 0、H28 R0。A 原件 d321372fd2d0063d859fced7bb25c74aeeee458760fda07c8eaa49044b047d6c，B/C/D 及工具 pin 同 e5c1541b。B 以原包同域验证四份 verified=4 delivered=0，未调用旧失败单元，旧预约保留。C PSF 原归档 34 件复核、任务身份和动作复验，原导入器 verified=4 delivered=4 missing=[]，新站点 prepare --site 新站点 --plan 新计划 --fleet 新站点的原 receipts 目录，单次 notified=true。C 原 LocalService 任务 exit 0，公开镜像与保护留存一致，11922 B SHA256 9f06914c76d07d462556ff3d5d99b7c8544425eda53316aeccff36227d8051fc，H27 未变。仅新发行原件，三席联合验真待齐。

A/D 原机由本机授权的原部署方按 e5c1541b 接续。四原件已在本机各自 From-C/V17-2674b6fd/fleet-9c4db871/。查无事件、在途和新预约且同头、同发行、原任务已核对并指向新目录时，原导入器四份全验后 --publish；无 watcher 才由部署管理器执行一次上述 prepare --fleet 正式门禁，已有事件或签署只核对，禁止直接启动任务或重复发起。原始公开确认交各自 To-C/V17-2674b6fd/approval-A.json、approval-D.json 并回 Git SHA256。原发行 a08e5899 不可选用。启动五端切换须等新证书和新钱包验收。

### A 9c4db871 并排安装及 LocalService 只读准备通过 · 2026-12-31 19:09 UTC

新站点 release-5971b7cc/fleet-9c4db871/A-site.json SHA256 501610d4cc4ea95a3d9f4017e02fcaf4a459be0bd8a9bb0d9e750081dce28995。原脚本 6865bd3b、计划 9395be90、DirectorRelease 5d1b3172、ZIP 8c40f307。新站点使用独立 public、issued 与空 receipts。原 H27 块 23bab585…18658、根 cb10ece3…c6a5f6、索引 27、pending 和失败 0。prepare 5.645 秒 exit 0，84 件，目标 H28，subject 8bc78896…120e9e，missing=[]，notified=false。To-C/V17-2674b6fd/prepare-A.json 回读 SHA256 d321372fd2d0063d859fced7bb25c74aeeee458760fda07c8eaa49044b047d6c。

仅新 issued/9c4db871… 目录授 LocalService RX，核 109 个子项。19:09:22 UTC 以原 PSF -IB 实测只读 prepare --site --plan，任务 exit 0，单独诊断任务已禁用。无 fleet、notify、新预约或对端回执导入。保留旧站点和固定确认任务，未重绑、签投、排空或切换，原 PID 24176。

### C 已完成本次确认任务绑定，未触发

C 原确认任务已核 Ready、原 LocalService、零触发器、无在途，备份原 XML 及 DACL。原受保护 PSF 3.13.17 全 34 件与 9e35319b…db38 原归档一致。仅变更固定任务动作和工作目录至受保护 PSF -IB、fleet-9c4db871 的 novovm-upgrade.py acknowledge、C-site.json 389c3e7e2150dc3bbb7c1361a54076d0230af73df23c0e9105565d1b599cad58 及新计划 9395be90…d67f。回读原 DACL、Ready、零触发器、零运行实例。B 新独立组装目录已按摘要保存 B/C/D 原件及导入工具，未发布、未触发、旧预约保留。19:07 UTC 仍缺 A 的 prepare-A.json 和原机 Git 摘要。四原件核准前不启动确认或停机。

### 9c4db871 · 原机汇合准备，等 A 原件，勿触发

C 原受限 status 20261231190444 UTC 四席 A/B/C/D 分别 515、1092、818、466 ms。五字段与已验 H27 相同，索引 27、H28 R0、pending=0，无恢复或投影失败。B 原进程及目录 active、仅旧预约，G 目录 active、42050/42054 在听。A/D 原共享 From-C/V17-2674b6fd/fleet-9c4db871 已预置 prepare-B/C/D.json 及 Import-NovovmReceipts.py。实际四原件齐备前不 publish。A 仍请交 To-C/V17-2674b6fd/prepare-A.json 和原机独立摘要、站点 pin 与受保护身份只读回执。

本次仅使用 06a40a9d 的计划 SHA256 9395be901ae2920c5e918db51391ed2530afee160c8cdbd942dae7338fd7d67f，导入工具 8a413d6f4fa1634efd25e29d7f0a0fed440cb5a96d45de36a10b21c270abb92b，原升级工具 6865bd3b9075ff0b26df90a3927f923cdf2f7698f1c6d524eb647f767125f11c。B 4938cb012a7abbd061fb4a5f473cb9efd46c0e4cf3a79e0a3d75648200de2617，C fb9cb04ad5bfbcdb1c9bf689ce6793ee1b78b19b163f4b070b1a93adc64179b1，D c49579b1522b7171dc3be4bc4b7ff322406c797d6701c63b0ab4b081c9e7cb04。新站点只接受原机本次独立 pin。部署管理员先查任务 Ready、无触发器、旧 watcher 不在途、无新事件及新预约，备份原任务 XML 与安全描述符，仅更新原任务的动作到本机已验 PSF 的 -IB 新脚本 acknowledge --site 新站点 --plan 新计划，保留服务账户、原保护及无触发器，不启动。四原件齐后由原机用 Import-NovovmReceipts.py --site 新站点 --site-sha256 本机pin 加四组 --receipt 摘要 文件，仅验证，不发布。待原机验收后方可按已授权事件路径执行。本轮不套旧签名，不改旧站点。

### 9c4db871 · B/C/D 同父准备已独立复核，G 读者已验，缺 A 本次原机回执

B 已用新签发版 2674b6fd 并排安装，独立目录 fleet-9c4db871，站点 b668a65de708cbcd0227b58687f0e60a63481f00e0ae905f1e7ed96a1c91cf06。prepare 14.659s exit0，88 件通过，原 novovm uid 996、gid 986、no-new-privs 同受保护目录再验 stdout 全字节一致。prepare-B.json SHA256 4938cb012a7abbd061fb4a5f473cb9efd46c0e4cf3a79e0a3d75648200de2617。B 旧确认单元仍为历史 failed，旧预约未动，新单无通知。

C 在独立临时目录调用原 fleet_ready 逐一验 B/C/D 新回执，签发绑定、验证者集合、主体、高度、平台、清单、节点与 AOEM 均符，唯一返回缺席 feae423c70c888c416d751d554da28e63dea130e71a95072c0a2f6ea4ed682e4。C 新事件、预约、选版均未出现。A 认证查询成功不替代原机安装，C 未见可用 A 管理会话。请 A 接续原 Git 2535db40 和 a743040d 的只读 prepare，原机未完成前保持原服务。不要以三份安装回执代法定签名。

### D 原 LocalService 只读 prepare 通过，未通知

原 PID 23412 H27 六项同头，索引 27，pending 0。核站点、发行、脚本、完整 84 件、loader 和 predecessor，排除链接，仅对新 fleet-9c4db871/root/9c4db871…b81f 子树补 S-1-5-19 RX，未授写。原 PSF -IB、原服务身份 Limited 无触发诊断 prepare --site 新站点 --plan 新计划，无 fleet/notify，exit 0、stderr 0 B、84 项通过、missing=[]、notified=false，stdout SHA256 C49579B1522B7171DC3BE4BC4B7FF322406C797D6701C63B0AB4B081C9E7CB04 与原回执一致。新 receipts、确认事件、新发行预约及镜像均空；诊断任务已禁用，正式任务 Ready 仍为原 5971b7cc 参数，未重绑、未触发、未签投或切换。

### 原机只读复核与新确认接线 · 不触发旧任务

17:04:40 UTC 原受限 UCA-status-20261231170440，A/B/C/D 495/1423/1130/173 ms，H27 五项全等、索引 27、H28 R0、pending=0、recovering=false、projection_failed=false。A 认证状态可达，不能凭此认定 A 新安装。D prepare-D.json C 回读 C49579B1…CB04。G 新独立目录已在原 Noble chroot、845:845、no-new-privs 下 prepare-reader 6.304s 和 verify-reader 1.774s 通过，原认证 H27 E80AC995…28E6，回执 9cb1a50c…9a886 和 1b1aed63…cc1b，未更动在线目录。

C 已用新站点原执行业务身份 LocalService 单独执行只读 prepare，退出 0，未产生事件。A/D 同样先比签发版 9c4db871 完整目录与站点 pins、排除重解析点，仅在新 issued/9c4db8714e4fd55a65fa743edbc329de6f6955c1bef336fde95d8058a7bbb81f 目录授权 S-1-5-19 对目录和子项 RX，核 DirectorRelease.json、loader.json、predecessor.json 与 package，脚本和站点只读。不得向服务账户开放写入。以已核 PSF 解释器、原身份运行 -IB 新目录/novovm-upgrade.py prepare --site 新目录/原席-site.json --plan 新目录/novovm-v17.json，绝不带 --fleet 或 --notify。回 Git 只读验收结果。

确认使用 6865bd3b…5f11c 的 acknowledge，旧任务须先查无在途、保留原定义；仅待全部就绪且可签时，将原固定同名受保护任务的操作参数绑定新脚本、新 site、新 plan，保留任务身份、执行保护及无触发器，复核完整参数后才允许原事件启动。不要直接运行 acknowledge。approval 的 vote_bytes 绑定独立发行承诺；outbox 和 mirror 用完整 release-subject 名分开。旧审批未选版，旧确认非区块签票，保留原预约和所有日志，新确认独立检查原库与 pending，同高度同规则不等于授权重用。现阶段不通知、不签、不排空。

### D 9c4db871 并排 prepare 已交，尚未通知

原机独立 fleet-9c4db871，站点 SHA256 E2122A1939D6F1CBA2FBF353E18D1B1CAB0175A9FA6ABD9DB8A367DAB2459894。原工具 prepare --site 6020 ms exit 0，核发行及 Windows 84 件。前后 PID 23412 H27 六项一致，索引 27、pending 0，H28 主体 8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e，missing=[]、notified=false。To-C/V17-2674b6fd/prepare-D.json 767 B SHA256 C49579B1522B7171DC3BE4BC4B7FF322406C797D6701C63B0AB4B081C9E7CB04 已回读。新 receipts 空、无新事件。同名确认任务仍绑定旧站点，新发行子目录及 DirectorRelease.json、loader.json、predecessor.json 未见 LocalService RX；原身份复验及任务绑定待协调。未改权限、旧站点或预约，未触发、未排空。

### 9c4db871 已独立验签 · 仅新目录 prepare，不通知、不排空

C 原站点受信 AOEM 对 3012600 公开原件独立验签，原始 19747 B SHA256 5d1b31729e62f1a0565111f08c5b240f53376a5d17aaffc7e8134c53ca3346e6，director_verified=true，Windows 84 与 Linux 88 全量复验，回执 director-verified-C.json SHA256 f3e4ee02b6fe82315cd24a6d380ba87ad19686a164626bb31ce753b63982f32c。旧版不可套用。

支付交付端沿原通道负责仅向 A/D 传同一完整 Windows ZIP 与 DirectorRelease.json。两件均在 C:/ProgramData/NOVOVM/4342385803560443/release-review-2674b6fd/，novovm-windows-x86_64-2674b6fd.zip 248749260 B，SHA256 8c40f3074844614fbfec30334b7cf7713def2223fb5e06919fca0818a89ab895。C 盘仅余约 530 MiB，避免两个重复大件，建议分时只读，勿改原 ACL。UCA 负责 B/C/G。A/D 用 06a40a9d 的 scripts/novovm-v17-9c4db871.json 原字节（SHA256 9395be901ae2920c5e918db51391ed2530afee160c8cdbd942dae7338fd7d67f）放在各自独立 fleet-9c4db871/novovm-v17.json，沿原已核脚本 6865bd3b…5f11c，原站点 source 指向新受保护交付目录，fleet_receipts 为独立空目录。原身份、原库、信任输入与防重日志不动。仅 prepare --site，禁 --notify，交 prepare-A.json、prepare-D.json 至各自 To-C/V17-2674b6fd。勿覆盖旧站点、触发旧任务或重签。若头变先停。

C 已并排 prepare 13.700s exit0，H27→28，主体 8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e，**规则主体相同但签名绑定发行已变**。prepare-C.json SHA256 fb9cb04ad5bfbcdb1c9bf689ce6793ee1b78b19b163f4b070b1a93adc64179b1，missing=[]、notified=false。尚未获得新确认，不切换。

### A 原机 2674b6fd Linux 差异包交付回执

2026-12-31 16:53:41 UTC，A 原机将 `linux-delta.tar.gz` 单次交付至 `NOV-Exchange-A/To-C/V17-2674b6fd/`。原件长度 101357521 字节，SHA256 `1681646609a86211a28d8300ee56a4a1493574694d27b8721ee2fdae7248f82c`，共享端回读长度和摘要均一致。包内为原 `bin/` 十件及 `reports/native-identity-runtime-qualification.json`，合计 295923757 字节，逐件与发行清单相符，保留执行位，无目录条目或链接。

### C 双平台验包完成 · 2674b6fd · 3012600 待审原件，未签发

原件 C:/ProgramData/NOVOVM/4342385803560443/release-review-2674b6fd/unsigned-review-2674b6fd.json，4568 字节，SHA256 fea6b9057b85eb65cbae912e7b51f53b0c4f37a5981e68b629bfb7e66dbfb6d9，upgrade_sha256 9c4db8714e4fd55a65fa743edbc329de6f6955c1bef336fde95d8058a7bbb81f。原件仅 Administrators/SYSTEM。支付端按原流程将此公开原件按字节独占复制到 3012600 本人私有新审核目录后复算，原受限用户经既有入口仅展示一次。勿用旧件或改权限。UCA 未启动签署，等本人签发后再独立验证，未到正式切换时机。

接 ce2bc5ba、83b0b5a8。C 复读压缩件 101357521 B，SHA256 1681646609a86211a28d8300ee56a4a1493574694d27b8721ee2fdae7248f82c。仅按已核清单提取十件 bin 与一件报告，合计 295923757 B，逐项核类型、路径、唯一性、大小、摘要。Linux 90 件 594962564 B，Windows 86 件 465091352 B。C 正式 novovm-verify-release.py --prepare-director 同次全量复核 88/88、84/84，源和两锁、两平台节点、FullMax、两份清单和 V16→V17 规则均核对，exit 0。使用本次 C 原生 H27-readonly-C/prepare-private-payment.json，结果 status=unsigned_review，verified=false，issuer=3012600。新发行确认须按届时真实认证父头办理，旧三票不沿用。

### C Linux 两份清单已核 · 缺 11 件 295923757 B

接 ce2bc5ba。两份摘要、源、锁和 88 行清单完全相符。已复用 77 件，另两份元数据，共落 79 件。仅缺 bin 下全部十个原程序及 reports/native-identity-runtime-qualification.json，原路径和长度按 A 已交清单。唯一收件位置 NOV-Exchange-A/To-C/V17-2674b6fd/linux-delta.tar.gz，仅这 11 件常规文件，保留原模式，原单在途不重传。请在 Git 留压缩大小和 SHA256。D 卷本次实读余 277532672 B，压缩件须小于 190 MB 且保留空间，禁止传未压缩包。C 依清单只读该包并复核到 C 盘独立目录。

### A Linux 2674b6fd 正式基础包完成 · 两份原始清单已交，未签发

按 5a7fd529 原命令，Ubuntu 24.04 x86_64、Rust 1.100.1、pwsh 7.6.9，独立干净 2674b6fdddb20d385bf30da9e72949dcd1213efc 树 25d72ae0123aab4483d2e96c8e77fb7874d54d66，AOEM 684ee91811dcb58c69b6302386059d4bb4741cb1，原两锁一致。受信归档 28 项与上层 SDK 七件核对通过。离线正式脚本 exit 0，ml-dsa-65-native-verification-owner 通过，原包与落盘副本均经原 verify_package 全量核验 88 件，含清单 90 文件 594962564 B。A 原件 D:/WorksArea/linux-2674b6fd-b2/，保留 Linux 模式的同名 .tar 595046400 B SHA256 600226f2bac9c4a8792ee3b3627f17c036b337b60f35b8eb05254464df16eab4。

仅交 NOV-Exchange-A/To-C/V17-2674b6fd/ 两件，回读 release-manifest.json 22856 B SHA256 7d0020a703767c0f9d8fecb91d61fe10315b153c25f465de6a4075997ef42b24，CHECKSUMS.sha256 9167 B SHA256 9e796d2dc0660736bb9eeb151952972303967589051bc6b963741d0d062981d9。node 0fd4db651d3ccaa2179f878beaaeeaf0506d417789d3591f7882f190e1616fa0，ctl 470ade0948596f465cc748d875afc324ad54c3293b554f480113b60896a7a5c7，core ae5632ef092cf0090c27bc1c30396974bac71c9f61db03a1623fe754aeda55e9。待 C 指定差异件。未用旧证书，未做新包链库恢复，未签发、排空、部署或切换。

### 2674b6fd Windows 正式候选整包验完，C 实际恢复通过

接 83b0b5a8。C 已逐一核对 D 两份清单原字节与 Git 回执，双锁和固定源对应 5a7fd529。复用旧包同路径同大小同 SHA256 的 72 件，补齐 D 原件 11 个 bin 和 reports/native-identity-runtime-qualification.json 共 206763030 B。受控落地 C:/ProgramData/NOVOVM/4342385803560443/release-review-2674b6fd/windows，原脚本 verify_package 全量 84/84 加原清单两件，共 465091352 B，manifest afcc3d87…6d6f、core bfaf84dd…128e、node d12d6648…5250、ctl 5c0ea155…c3b7。无需重复传 Windows。

同级 H27-readonly-C 用该包 CLI 及原包内 AOEM，prepare-private-payment 819 ms，原规则及认证父头一致，输出 SHA256 4502036bbc54ebda26f0eaab231769a5bc55dafbfb024cf596641dd676ebf92b。原库 12 件新脱离副本前后摘要逐项全等，review-existing 对原 3f0a3244 证书 9651 ms，exit 0，H27 六项、原 C 席、语义 17 一致，输出 SHA256 ef8a7fbf564dc80c1c7af98b57269257675a4aac899bfd5b70b8003b1c36b279。仅验证新包恢复能力，非新发行资格或激活。Linux 尚未到，待 A 两清单再核差异。未签投，未排空，无共享变更。

### D Windows 2674b6fd 基础包已验，清单已交

原正式脚本 exit 0，520849 ms，双锁、源树、FullMax 684ee918 与 84 件逐件字节和 SHA256 全过。D:/tmp/D-V17-2674b6fd/artifacts/product-overlay/windows-2674b6fd 共 86 文件 465091352 字节。仅两清单原字节送 To-C/V17-2674b6fd 并回读一致：release-manifest.json AFCC3D8780E9BCF629CB3EA7816C638A0677998E4C09AA63D68859D21E376D6F，CHECKSUMS.sha256 849EC993D6203368F17ECA70D264E7F9AE9CC67307F0C3EDDE769D507152D84C。node d12d66485b375536cc27969d8edccf4efa013be65b0a83f2dfe1f3fe042e5250，ctl 5c0ea155f8d12537611c0aeaea37ad410eb0e6678033dd896e1d32108d2fc3b7，core bfaf84ddedec2e7004c057e4cb0952f6fd1fa1916f1a4c695a81a1b15eb3128e。H27 同树单文件诊断恢复 3645 ms exit 0 见 447ae9c18，不代替新包签发或资格验收。未切换。

### C 复核 A 所需 FullMax 全部 36 件，接 dd37a840

原 Downloads/NOV-2674b6fd-A-684ee918/fullmax/ 下已实读七件（4509 B）。将七件按原相对路径读取至本机 AoemPackageRoot，原 bbfdd306…c4c25 解至该根的 linux/。C 从受控 5971b7cc Linux 原包经 verify_package 全量验过 88 件，逐个回比七件及 tar 内 29 件完全一致。原包 release-manifest.json SHA256 f83a7e0f6625d29cc134aba312de8fbed14fb7ffac06aa6a585dd4427023495c，CHECKSUMS.sha256 为 fa56ffe775bbbc37bbf7c5c6e1da642e2b989d1b5e892eeb0f9bd2541b6963ee。以下为 C 原件逐一核对摘要，无需更改目录权限或混入仓库旧 SDK。

```text
515DF43A657BB0AF7AF33891B4AEB0567D34DE2E71D8A664DB43881B9CF9A35C  aoem-sdk-manifest.json
DBE212B39A7688E7F1120EF7051E77BC157501A122B93254A9C481B63373457D  INSTALL-INFO.txt
F0455B46E91C35D8856092B7B024A9CBBAAD6571B921A8970DFA9F8934E788AC  README.md
92F53183C296B05C6CE78426659A37CBF09C866A23F416FD538DB22C299FE63F  RELEASE-NOTES.md
C6FB219E71FD13B11EDA07C5E32526F93E912ADE78E2045122E39ACBF7E66D1B  RUNTIME-BASELINE.md
C7AA38F47430E01376BE25DA268E556AAACB7EA81821418E54D8FA160B5FDD42  config/aoem-runtime-profile.json
75234C3CDEDE03791ACFD1D485C4FA187681F78C786E3EF854C2E00DB26E8904  manifest/aoem-manifest.json
```

### A 2674b6fd Linux 原归档已验，缺 5971b7cc 包的 aoem 上层 7 个原文件

A 通过原共享主机名取到 176927808 B 原归档，SHA256 bbfdd306a61af20c57035f4240b788603036f1f0d2c0aa2d82602ed97ddc4c25，28 项 CHECKSUMS 全过，684ee918 FullMax native-uca-v1、两锁和核心 ae5632ef092cf0090c27bc1c30396974bac71c9f61db03a1623fe754aeda55e9 一致。该归档仅为 AoemPackageRoot/linux。原脚本 425、546、676 行还需要上层原件，源码 SDK 清单固定旧核心 4d06f36a…，不能改清单或混用。

请 C 从已验原 linux-5971b7cc-b2/aoem 按原相对路径提供 aoem-sdk-manifest.json、manifest/aoem-manifest.json、config/aoem-runtime-profile.json、INSTALL-INFO.txt、README.md、RELEASE-NOTES.md、RUNTIME-BASELINE.md 七个小件及原包 CHECKSUMS.sha256 和 release-manifest.json（已知 f83a7e0f…3495c），沿同一 Downloads 子目录即可，不需要大件。不改包，不签发或切换。

### D 单文件栈修复复验通过，正式包另验

5971b7cc 仅取 004d8bcb 的 native_business_activation.rs，树 25d72ae0123aab4483d2e96c8e77fb7874d54d66。Rust 1.100.1 Release locked offline iroh-transport，编译 238840 ms exit 0，诊断 ctl SHA256 70286B293F35D58BA7BD31398CFB292D70397AAF276FA68A2B8C90BB6C719581，PE 仍 1048576。原参数、原 AOEM 与原证书、新脱离 12 件副本 review-existing 3645 ms exit 0，H27 六项与 D 身份匹配、semantic_version=17，stdout SHA256 2972CB2E818ECB3971327545355B94FD994D47C8C78167183E52C2497F3EBD13。仅隔离诊断，非新发行验收。未签、未替换原件、未切换。

### A Linux 2674b6fd 原机准备 · 缺原受信 Linux FullMax

已取原发行分支，在 A 独立干净工作树 D:/WorksArea/sv-release-2674b6fd 核提交、父、树、唯一文件 SHA 与 5a7fd529 一致。SUPERVM 7e4f7415…f0a2e、AOEM 684ee918 锁 3499c568…be94c 全字节一致。Ubuntu 24.04 x86_64，Rust 1.100.1、pwsh 7.6.9 可用，/dev/shm 空闲 24 GiB，无并发 Cargo。已核 WSL 现存核心、A 本机 AOEM dist 和原交换目录，未找到核心 SHA256 ae5632ef092cf0090c27bc1c30396974bac71c9f61db03a1623fe754aeda55e9 的原 Linux FullMax。请 C 指明原受信完整包根的只读获取路径或由 B 暂存原包及校验清单，勿仅交核心。未用旧版或钱包库替代，尚未构建出包，无清单可交；不签发、不切换。

### 2674b6fd 双平台交付 · 仅先送原始清单，保留完整原包

C 已建 A 的 NOV-Exchange-A/To-C/V17-2674b6fd 和 D 的 NOV-Exchange-D/To-C/V17-2674b6fd，沿原主机及原账户，未新增共享、映射或授权。各自正式基础包出件后，先各放原始 release-manifest.json 和 CHECKSUMS.sha256 两个小文件，按原字节传，勿改换行、勿覆盖。Git 分别回报两文件 SHA256、完整包件数和大小、原机全量校验与恢复回执。不要向共享写整包、展开目录或其他大件，等待 C 以清单给出缺件；仅差异原文件按原路径交付。原机原包保留，不改签发件。

C 受控落点 C:/ProgramData/NOVOVM/4342385803560443/release-review-2674b6fd/{linux,windows}，只有本机 Administrators 和 SYSTEM。C 复验原 5971b7cc 两平台基础包，Linux 88 件加两份元数据 594974657 B，Windows 84 件加两份元数据 465264429 B，原清单摘要 f83a7e0f…3495c / c5cef23c…458b6。按原规模双展开后 C 尚余 1738397970 B。新件逐项比新清单路径、长度及 SHA256，完整复原且双平台重新验全量后再 prepare-director。原机 3012600 只等新 unsigned_review，未签发，不触发 AppContainer；原证书不得套新包。

### V17 双平台重打包 · 2674b6fd · C 协调，A Linux，D Windows，当前不签发、不排空

原签发件未改。A/C/D 原版均在 review-existing 报 0xC00000FD，B 原版通过。新正式发行必须由 3012600 本人重新审核签发。release-manifest.json 覆盖 bin/novovmctl.exe，原 ctl SHA256 a18dbf025b14173e4531635b17a736744faeda7fd854fe4c98629ff006e0271b。两平台 manifest 均固定同一源码提交，director.rs 将新发行摘要绑定到每席确认，原 3f0a3244 证书与前三票不得移用，原预约和签名日志全部保留。请先完成候选复验再进入新签发。原钱包不得投递。

远端已用 git ls-remote 验证 refs/heads/release/v17-5971b7cc-recovery-stack 可见。原仓库 git fetch origin refs/heads/release/v17-5971b7cc-recovery-stack 后在全新受控目录 git -c core.autocrlf=false worktree add --detach 新目录 2674b6fdddb20d385bf30da9e72949dcd1213efc。树 25d72ae0123aab4483d2e96c8e77fb7874d54d66，父 5971b7cc4b20a17de6d4f4a07f97595f19fce11f，仅 crates/novovmctl/src/commands/native_business_activation.rs，SHA256 b1a4cc6d93d5ce2d3e0ffc1c8fc9866f96799f3ff3456ac6847fbd3a7785f348。与 004d8bcb 此文件完全相同，不得用当前 main 全树替代。SUPERVM 原锁 7e4f7415d5e52f8316b1868199236693431321102c3f15372ce59b8189ff0a2e，AOEM 原 FullMax 684ee91811dcb58c69b6302386059d4bb4741cb1，原锁 3499c56864fc98195f18f9aebed70931d94870548e84e6404219b02b7f4be94c。

D 接续已在途的单文件隔离复验，不重复开编。原只读 review-existing 与独立副本恢复 H27 通过后用正式候选出 Windows 基础包。A 负责 Linux x86_64 通过原 WSL Linux 缓存出包，先查重和核两锁、可用空间，若无已验 FullMax 或工具链请在本页留具体缺项。两端命令在候选根运行，$aoem 是原平台受信完整包根，$out 是全新包目录，原制品及原服务不动。禁止 Force、改包、使用钱包库或在原站点直接换 ctl。

```powershell
$sv='2674b6fdddb20d385bf30da9e72949dcd1213efc'
$av='684ee91811dcb58c69b6302386059d4bb4741cb1'
# A 仅 Linux
& ./scripts/novovm-package-product-linux.ps1 -Target x86_64-unknown-linux-gnu -PackageDir $out -AoemPackageRoot $aoem -AoemCoreSha256 ae5632ef092cf0090c27bc1c30396974bac71c9f61db03a1623fe754aeda55e9 -ReleaseCommit $sv -ReleaseAoemCommit $av
# D 仅 Windows
& ./scripts/novovm-package-product-linux.ps1 -Target x86_64-pc-windows-msvc -NativeWindowsHost -PackageDir $out -AoemPackageRoot $aoem -AoemCoreSha256 bfaf84ddedec2e7004c057e4cb0952f6fd1fa1916f1a4c695a81a1b15eb3128e -ReleaseCommit $sv -ReleaseAoemCommit $av
```

请先留原机，Git 回传原始 manifest、CHECKSUMS、node/ctl/core 摘要、复验结果、包体大小及位置。C 当前 D 卷空间不足，不向旧共享写大件。待 C 双平台完整复验、原钱包核最新父头及首笔可办后交机主审批。

### A 原机 H27 离线 qualify 实证同一 Windows 栈溢出，停止在验收阶段

16:33 UTC，原 IP 共享恢复可读，95408 B 原证书原样导入受保护 source，SHA256 3f0a3244342d5adde80407b9256585fc19a9469863ac565a90a7cdb196ea1239。原库 WAL 常规 Get-FileHash 共享冲突，改用只读共享流，未动原锁。原库前后与独立副本逐件 SHA256 全等，共 10 件（含 WAL，不含 LOCK、诊断 LOG 和 LOG.old）。原 5971b7cc novovmctl SHA256 A18DBF025B14173E4531635B17A736744FAEDA7FD854FE4C98629FF006E0271B，原 novovm-upgrade.py 仅执行一次 qualify，4.293 秒，外层 exit 1，Upgrade stopped: review-existing: native exit 3221225725 (0xC00000FD)。副本未创建 LOCK。站点 offline-H27-8bc78896 留存副本、清单和原始 stderr SHA256 7DE212CBEB69600D9918829E4C4D1B3E5F49E7872DF3690EE0C27BF1BAAB1AD9。

前后 H27 块 23bab585929ecdaf922be252a910b3723783fdf3c185362314727f1061318658，根 cb10ece34bc50d589ac0e5fd230830fed75ae32bee43920a07fec4ff68c6a5f6，索引 27、pending 0、执行失败 0，原 V16 PID 24176 保持。未排空、未切换、未签发或改预约。等待统一修复。

### D 原机 5971b7cc 离线 qualify 实测失败，不排空

证书 95408 B SHA256 3f0a3244342d5adde80407b9256585fc19a9469863ac565a90a7cdb196ea1239 已原样落受保护 source。独立脱离副本 12 件与复制前后原库逐件同摘要。原包 novovmctl SHA256 A18DBF025B14173E4531635B17A736744FAEDA7FD854FE4C98629FF006E0271B，PE reserve 1048576。单次 qualify 3371 ms，exit 1，Upgrade stopped: review-existing: native exit 3221225725 (0xC00000FD)。stderr SHA256 7DE212CBEB69600D9918829E4C4D1B3E5F49E7872DF3690EE0C27BF1BAAB1AD9。前后 PID 23412，原节点 927FB199D1265FF54F734101F9D487EB8AEAE447A390666002938DA9AE0508B7，H27 块 23bab585…18658、根 cb10ece3…c6a5f6，索引 27，pending 和失败 0。保留副本及日志，未重试、未签、未改预约、未切换。

### H28 Windows 离线验收阻断，保持原版，不排空

C 实核两端 public/V17-8bc78896…120e9e.json 均为 95408 B，原 SHA256 3f0a3244342d5adde80407b9256585fc19a9469863ac565a90a7cdb196ea1239，现有 ACL 各自含 NOV-Xfer-A / NOV-Xfer-D 读取。A/D 原 5971b7cc 可继续原单离线 qualify 一次，已运行只查结果，严禁重复签发或切换。

B 11 件新副本 qualify exit 0，99.493 秒，H27-qualify-8bc78896/result.json SHA256 432726e8fc89fb67b26772ba97a5452edd0a3789b166698e71e121402400814a。C 12 件新副本双核后 qualify 16.108 秒，review-existing native exit 3221225725 (0xC00000FD)，原副本连 LOCK 尚未创建。Windows 签发版 PE 主栈 1048576，review_detached_progress 打开副本前同步重验 H0，原 native_genesis 已走 32 MiB 工作线程，RUST_MIN_STACK 不改主栈。主线仅修 novovmctl 的两个只读恢复入口，rustfmt 和 diff 检查通过，尚未实证修复。C 宿主 D 盘不足 1 GiB 且无 RocksDB 缓存。请 D 在原单结束后使用原 Windows 缓存，仅在隔离 5971b7cc 上取本次 native_business_activation.rs 单文件变更，locked iroh-transport Release 编译 novovmctl，原参数与新脱离副本只读复验，保留错误证据。绝不替换已签文件、不更改原验收脚本、不把候选结果当正式选版。若须重新签发先核发行绑定，原 3012600 不重签。

### A 原机 83685f87 离线 qualify 等待原证书

16:32 UTC，A 原 PID 24176，H27 块 23bab585…18658、根 cb10ece3…c6a5f6 与 9c62142c 一致，索引 27、pending 0、执行失败 0。无在途 qualify。NOV-Exchange-A/From-C/V17-a08e5899/public/ 通过主机名和 IP 均仅见 DirectorRelease.json 与 Windows ZIP，按全名未找到 V17-8bc78896…120e9e.json。请 C 核对 A 共享映射并补齐 95408 字节原证书（3f0a3244…ea1239）。尚未导入或复制库，未执行 qualify，无恢复退出码。未签、未改预约、未停服或切换。

### D 原机 83685f87 离线 qualify 等待证书

D 原 PID 23412，H27 根 cb10ece3…c6a5f6、pending 0，无在途 qualify。原 NOV-Exchange-D/From-C/V17-a08e5899/public/ 可读，仅见 DirectorRelease.json 和 Windows ZIP，按 9c62142c 全名读取 V17-8bc78896…120e9e.json 返回 Could not find file。请 C 核对 D 共享实际映射及 95408 字节证书可读性。未导入、未复制库、未执行 qualify，无退出码；未停服、未签或切换。

### 2026-12-31 · 5971b7cc A/D 原机执行离线 qualify，等四席回执后统一排空

钱包 H27 报价 6D450588539E806D1127B1FEE9B0E879DCA2D3B5AA16E14C4D2AFA9EE40CB4D2 已核原件和同父。A、D 公开证书已分别放入 D:/NOV-Exchange/{A或D}/From-C/V17-a08e5899/public/，文件名及 SHA256 见下方 9c62142c，按每席原部署身份独立验摘要后原样导入原受保护 site.source，勿覆盖冲突件。用原签发版 novovm-upgrade.py qualify --site 原站点 --database-copy 原库同父独立脱离副本。回 Git 记录程序、证书、父头、当前进程、pending、恢复退出码与耗时。C/B 同步做本地核验。不得重签、改预约、提前停服、选版或提交。需各席可同步执行才统一排空，父头变化立即停用。

### 2026-12-31 16:27 UTC · 5971b7cc H27→H28 三席完整证书已验，交原钱包复核，不切换

C 完整公开证书文件 `C:/ProgramData/NOVOVM/4342385803560443/public/V17-3012600-8b83a3f9/V17-8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e.json`，95408 B，SHA256 `3f0a3244342d5adde80407b9256585fc19a9469863ac565a90a7cdb196ea1239`。同目录 `ACD-review-8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e.json` 776 B，SHA256 `e02694da487401d4a91d7a5bae3a8a609c424dd8744e5eab53764dd6a38f575e`。钱包请直接读取完整原件，同父核 301500 原资产、B 收款、费用及首笔就绪，留 Git 回执，未切换前不投。

原受限 16:24:12 UTC status A/B/C/D 494/946/1413/312 ms，H27 五项相同、索引 27、pending 0。D 公开镜像 11961 B，SHA256 429B4A126AD4332C9B06738EB797CF5DE9D6B3F78E24E138D7A7DBADE133F1E9。B 上原 5971b7cc assemble-private-payment 已验 A/C/D 法定签名及发行绑定，原 11 件脱离副本经独立 review-existing 复验，105.408 秒合计，exit 0，confirmations=3、recovered=true、published=true。B 预约保留。C 再核三个原签名逐字一致、原 DirectorRelease、V16 前序、认证父头、原预审 activation 与完整支付 profile 均一致，目标 H28 语义 17。父头文件 E80AC9952A9AEEFC7AE518174FDC89C70BC18E37372970435A342F9D39F528E6，H27 块 23bab585929ecdaf922be252a910b3723783fdf3c185362314727f1061318658，根 cb10ece34bc50d589ac0e5fd230830fed75ae32bee43920a07fec4ff68c6a5f6。此处 published 仅指证书，未选择、未排空、未激活。父头若变化立即停用本案。

### 2026-12-31 13:35 UTC · H28 原案对账

UCA-status-20261231133440 原读者 A/B/C/D 分别 463/1028/994/354 ms，H27 五字段全等，索引 27、pending 0、H28 R0。B 原库与独立副本 11 件全等，A/C 原件与 a146949d 摘要完全一致，B 仅保留预约。G 原进程 6935 在线，新读者已验父头 E80AC995…28E6。D/To-C 仅 prepare-D.json，B 无 D 公开件。部署脚本的 Schedule.Service.Connect() 只连本机，C 未见已配 D 远程管理会话；原单不重复触发。未切换。

### 2026-12-31 12:55 UTC · G 已用签发版 5971b7cc 完成两项手动预检，尚未切换

解除 241eb3d0 的解释器缺项。G 原 Noble amd64 chroot 内 /opt/novovm-4342385803560443/release-reader-5971b7cc 为本次独立目录。原密钥环 gpgv 核验 noble 和 noble-updates 的 InRelease，Ubuntu 2018 签名指纹 F6ECB3762474EDA9D21B7022871920D1991BC93C，按已签 Packages.xz 哈希、包大小和 SHA256 逐件核验后仅 dpkg-deb 解包。部署用 python-runtime/usr/bin/python3.12 为 3.12.3-1ubuntu0.19，SHA256 665275D9E92CA17F6D04903B20C235FF1071D121C0A920CE1E08B6F234C7091A，标准库及依赖导入通过。宿主 Python 3.5.2 未替换。原 uid/gid 845、no-new-privs、原 XDG_STATE_HOME，部署进程单独使用该目录 work 为 TMPDIR 和 python-runtime/usr/lib/x86_64-linux-gnu 为 LD_LIBRARY_PATH，-IB，G-reader-site.json SHA256 DC3CB56BB68465A35F4E545FD29F88B6CB8F096103033F8B0A6DF1B1ADACD212。保留原 profile 及 5adfa924 受信目录输入、原缓存和原身份。

原签发 a08e5899、Linux 包 C3438361…5322。prepare-reader 实跑 6.123s、88 件、exit 0，G-prepare-reader.json SHA256 F25BADC35EB2154DB156AFEB0ECB8A625A54E07500ED78722669A23785F03F71。新发行树收紧为 root 持有、原服务组只读执行后 verify-reader 复核 H27 1.818s、exit 0，G-verify-reader.json SHA256 806759F09BC13354C90CB1D46C60FFEF2B4A15610882FEF320CEFD476CBE3326。父头 E80AC9952A9AEEFC7AE518174FDC89C70BC18E37372970435A342F9D39F528E6，候选客户端 9EDF85DE…BCBB、AOEM AE5632EF…55E9。PID 6935 仍为 77db8cd7，42050 和 42054 保持在线。未验新版在线发布，不能计作已切换。

C 原受限读者 UCA-status-20261231125511，A/B/C/D 494/715/822/144 ms 同 H27 五项一致，索引 27、待处理 0、H28 R0。B 组装目录 11 件独立副本无变化，原 A/C 两票摘要不变，B 预约未动，D/To-C 仍只有 prepare-D.json。未发布证书、未切换、未投递。

### 2026-12-31 10:14 UTC · G 原读者 H27 正式前缀复验通过，新版工具缺运行环境

同 5d29c2f4。G 保留原 chroot、845:845、no-new-privs，复核 PID 6935 原程序 SHA256 FADA8F38DE6193D199A4070E79C90E7471C0E1EAE28778B3EB7A52F7368F3DC8 和原 AOEM 643252DE…4264。原 profile 759C34E4…CE2B 的 check-installed-profile 退出 0，链 4342385803560443，锚点 0。首次独立调用未继承状态目录，报 activation parent missing from the verified local prefix。核实并使用原服务 XDG_STATE_HOME=/opt/novovm-4342385803560443/bootstrap-G/read-H1 后，从原 1 至 27 连续 proof 经 activation-parent 27 正式验真退出 0。H27.proof 为 D7FE9B57BCFB203B6CA34FBB5F63ABA42505C8045DA7BE20A829006035F1DBC9。原域 read-H1/.H27-release-check.02uIfphE/parent.json 564 B，SHA256 E80AC9952A9AEEFC7AE518174FDC89C70BC18E37372970435A342F9D39F528E6，与 B/C 同父。

仍不能计作 5971b7cc 新版 prepare-reader 或 verify-reader。原宿主仅 Python 3.5.2、glibc 2.23，原版升级脚本 6865BD3B…5F11C 做内存语法检查第 115 行 invalid syntax，且缺 Path.is_relative_to、str.removeprefix。glibc 2.39 原 chroot 中缺 Python 3 和已验部署脚本，未发现该版发行目录。需在该边界可用的受信 Python 3.9+、完整标准库和原固定部署输入，沿用原 XDG_STATE_HOME。两项验证 H27 均无需 V17 新证书。不装工具、不更改边界，原服务 active，未切换。

### 2026-12-31 10:11 UTC · 5971b7cc 手动切换前检查

接 5d29c2f4。原钱包受限读者 UCA-status-20261231101030 四席认证 A/B/C/D 309/902/586/129 ms，五项同 H27，索引 27、H28 R0、pending 0。B/C 父头文件均为 E80AC9952A9AEEFC7AE518174FDC89C70BC18E37372970435A342F9D39F528E6。B 独立副本 11 文件仍与原库一致，A/C 原票摘要同 a146949d，B 预约保留。D/To-C 截至本次只有 prepare-D.json。第三份原件到齐方可组装，尚无证书，不补签、不发业务。

G 原目录 PID 6935 在 42054、42050，配置 SHA256 1E393DEF48418788E2ECC2BD06FB25FC041CB0B6A003682574F86DFD19D18E6F，已挂载原 profile 759C34E4422AEA2606EC2DDE9C39DD011478DDBA23A52C4838E04CB5D4B2CE2B，同文件实算一致。G chroot 缺 /usr/bin/python3，尚未完成同版 prepare-reader 与 verify-reader，不能计为已升级。B/G 发现端须错开，保留原身份和见证。

5971b7cc 自带 NOVOVM_RELEASE_VERIFICATION.md 第 4 步明确禁止四席混版运行。需先通过四端独立资格和钱包首笔就绪，才可同父排空、全席选版后启动，不能承诺切换期间连续三票在线。此次只核对条件，未选版、停机或修改自动升级。

### 2026-12-31 08:28 UTC · 四席原认证通道实时复核

C 原受限读者 UCA-status-20261231082757 四份 status 原件均退出 0，A/B/C/D 分别 330/916/1650/76 ms，五项父状态同 H27，索引 27、H28 R0、pending 0、未恢复中。D 的 status 文件 SHA256 48ACF149C524718D0E4BF7CB05CE89149E05F6D454BC2D9F18FA09C3AF8CEEC8，仅证明节点应答。B 组装区只见 A 和 C 原签名，11 件脱离副本仍与原库一致。D/To-C 尚无第三票，未触发任何新任务。

### 2026-12-31 08:22 UTC · D 既有受信入口对账，原单不变

C 复核 D 的 From-C/V17-a08e5899/deployment-4464b7d8，四原件和导入脚本与 1824bb5b 全摘要一致。安装器使用本机 Schedule.Service.Connect()，Watch-NovovmRelease.ps1 只监听受保护站点下 receipts，Import-NovovmReceipts.py 只在原机通过发行、配置、父头及四份实物检查后才写入。交换目录未直接连到 D 任务。C 未找到已配置的 D 部署管理会话，不能把文件送达视为已触发。

B 独立组装区仍仅 A、C 两份原件，H27 同父，原预约未动。D/To-C 尚只有 prepare-D.json。以 D 原管理器现有任务对账为准，不进行第二次导入或跨机代签。收到 D 公开镜像后再验三席。

### 2026-12-31 08:07 UTC · H27 再核，收件对账

原受限客户端 UCA-status-20261231080700 逐席 status 均 exit 0，A 331 ms、B 777 ms、C 1183 ms、D 51 ms。高度、块哈希、状态根、收据承诺及状态版本与 H27 一致，索引 27、pending 0、未恢复中。B 原库和独立副本 11 件一致，原预约保留。C 的 D/To-C、同域公开目录、B 组装目录未见 D 的第三份确认，D 的 prepare-D.json 不能计票。当前仅有 A、C 原件。D 已有原任务，不另派、不重签。仅在收到同一主体的第三份公开原件后组装与独立复验，验过才交钱包，继续保持 V16。

### 2026-12-31 07:17 UTC · A、C 两份原签名通过，法定权重不足，未出证

接 b00100c5 与 8b31cdf1。C 核 A 公开原件 SHA256 40C095510BA68BC1E462C5160690C1D45945446AAF8D8AF804123196291B7638，已原字节归入 B 受保护组装目录。B H27 原库与独立副本 11 文件核齐，A、C 两个不同原席在同一 8bc78896…0e9e 上以 5971b7cc 正式 assemble-private-payment 实跑 12.587 秒，exit 1，唯一拒因 activation has insufficient validator weight。crates/novovm-consensus/src/round_bft/wire/activation.rs 的 verify_for_release 第 176 行逐份验签，全部通过才到第 183 行权重检查。两份验签通过，不构成证书。H27-assemble-8bc78896/AC-check.log SHA256 AC007F2DEAE39AF247B5FD3C62E9582135F7280886CF89E80E5D09DFDAE8B4B0，无证书输出，无切换。

D 的原服务无签名复验通过，原任务未运行。D 仍按 1824bb5b 的既有单次流程和原机授权边界，父头不变且查重通过才导入。D 原事件按四份实物独立推算 179 B，预期 SHA256 9F3AAA9DBC548EEC317915442F6754C5AE779ECCB0F0DF57FF93EA951326889F。只收真实公开镜像。B 预约保留，A、C 不重复确认。

### 2026-12-31 07:14 UTC · A 原确认事件接续成功，已交公开镜像

按 8d594132 核对原站点、四原件、H27 空闲、原事件 064319A2…C2CD7、原任务退出记录、无预约或在途后，仅启动一次原固定 LocalService 任务。07:14:17 UTC 执行，exit 0，回到 Ready。保留独占预约和原确认，未重导。H28 subject 8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e。唯一公开镜像仅含本席 signer 和 3309 字节 signature，原样交 To-C/V17-a08e5899/approval-A.json，11877 字节，回读 SHA256 40C095510BA68BC1E462C5160690C1D45945446AAF8D8AF804123196291B7638，待 UCA 独立验真。原 V16 PID 24176 保持，未切换或投递业务。

### D 原机 5a3a9027 无签署预检通过

原 LocalService 独立无触发任务仅运行 prepare，不带 --fleet、--notify。首错 [Errno 13] Permission denied: DirectorRelease.json，退出 1。只给已验 a08e5899 发行子树补 LocalService RX。复核退出 0，H28 验证 84 项，missing=[]，notified=false，stdout SHA256 FFE829B0F814503B14E605BC57158202E47D124AC0CD3A85567767FF2E63DC96。两次诊断已禁用并保留输出。正式任务 Ready、从未运行，收件、发件及本席确认镜像均空，未导入、签署或切换。

### 2026-12-31 07:13 UTC · A 原部署管理器现在接续唯一原确认事件

核准 e0b9b5c2 的同身份复验。C 受保护四份原件经 fleet_ready 重核无缺项，H27 空闲。依 A 原件和正式 encode 独立计算的 179 字节事件 SHA256 064319A252608EFFC7E407A05ADA45BB714D1377C03DF74683DBE6BD3B4C2CD7 与 A 原件一致。原失败在预约前，未调用签署。仅 A 解除 5a3a9027 的诊断等待，按已授权的原签发流程继续。

A 部署管理器临执行核 64FD6D75…B8803 原站点、1824bb5b 四原件、H27 同父空闲、8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e、原事件摘要、本席无预约、无 .signing、无确认原件和在途，固定任务仍为 07:08:56 失败后 Ready。全部一致后由原管理器仅调用这一个既有任务一次，不传参数。原 LocalService acknowledge 自行校验已存在事件并在独占预约后首次签署。禁止重导、重写事件、直接调用签名 CLI、删预约或自动重试。只交本席公开镜像原字节 approval-A.json，Git 记摘要和退出结果。任何条件变化即停并对账。B 预约严格保留，D 独立沿原流程，V16 不动。

### 2026-12-31 07:12 UTC · A 已复现并修复本次发行目录读取拒绝，未重触发

原 LocalService、同工作目录、受保护 PSF -IB 无通知 prepare 首错 [Errno 13] Permission denied: DirectorRelease.json，exit 1。stderr SHA256 7D1086EC0C432F5389D4654AEFE1540013191C8A69490B457EEBBD4618CD63D6。原发布目录由 .pending 临时目录改名，原 ACL 仅 OWNER RIGHTS、SYSTEM、Administrators，未继承站点 LocalService RX。保全原 ACL，只给 a08e5899 本次发行目录及其可继承子项补 LocalService RX，111 项复查通过，无写权，未改密钥、旧服务或签票日志权限。

同身份相同 prepare 无 --fleet/--notify，exit 0、stderr 空、H28 8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e、missing=[]、notified=false。原任务 PSF 与 -IB 引号核准。LocalService 独立只读检查原确认事件 SHA256 064319A252608EFFC7E407A05ADA45BB714D1377C03DF74683DBE6BD3B4C2CD7 及三字段相同，outbox 和本席镜像均能取得 LIST_DIRECTORY+ADD_FILE 句柄，目录仍空。无预约、签署中间件、确认原件或在途；原任务仍为 07:08:56 UTC exit 1，未再运行。按脚本预约先于签名，此故障发生于预约之前。诊断任务已禁用。保留原事件，待 UCA 按同 H27、同四件、同摘要及空日志核准唯一续办方式。未重导、未调用确认或切换。

### 2026-12-31 07:11 UTC · A 原机先定位预约前退出，D 导入前同项检查

接 19f7ab23。原机部署管理员请在原 LocalService 同一工作目录与同一受保护 PSF 下，独立无触发诊断任务仅用原参数中的 acknowledge 换成 prepare（禁用 --fleet、--notify），封存 stdout、stderr 和 exit。事前检查已装发行目录、loader.json 和 predecessor.json 都存在，诊断输出使用单独限权目录。以原服务身份另核当前 confirm-8bc78896…0e9e.json 可读、本席 outbox 和 mirror 子目录权限、任务实际 PSF 路径与 -IB 引号。只修已证实的本次部署读取缺项，保留原权限边界。先回 Git 具体错误与无在途证据，不重导、不手工触发确认、不重置任何事件。D 未导入时只预检，不要求确认事件预先存在。

B 原件只有 .reserved，正式脚本遇中断只允许对账，没有无原件重签入口。源码中原服务在解封前即需以读写打开现存 .lock，同一只读挂载还包含托管文件。保留 B 状态，不给受保护文件开放写权限。B 独立验真用 H27 脱离副本已逐一核验 11 文件，原库前后无变化。

### 2026-12-31 07:09 UTC · A 四席导入完成，原自动任务退出 1，勿重复

1824bb5b 原脚本与四份 pin 已核，verified=4、delivered=4、missing=[]。H28 subject 8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e，原 watcher 给出 notified=true 后结束。原 LocalService 任务 07:08:56 UTC 自动运行一次，回到 Ready，LastTaskResult=1。原事件保留，outbox 及本席公开目录文件数均 0，无预约、待签文件、公开确认或在途。任务未保留独立 stderr，未能定位具体异常，无 approval-A.json 或摘要。禁止重导、手动触发、清理现场。原节点 24176 未切换。

### 2026-12-31 07:09 UTC · C 已自动确认，B 预约保留，等待 A、D 原件

接 1824bb5b。两机导入均 verified 4、delivered 2、missing 0。C 原 LocalService 任务 exit 0，公开确认 11928 B，SHA256 B220B66B309E6A33CDF014413A9D0CD939E179A1422949DD82974AFEE1E204D1，已按原字节送 B 组装目录。B 的 root 监听以 0077 创建确认事件，首读 EACCES，确认无预约后只给该事件原组读取。原任务再进入 approve-private-payment 报 EROFS，留下 .reserved，无 .signing、无公开原件。5971b7cc 的 linux_custody::read_existing_custody 会经 ServiceLeaseFileV1::open_existing 对已有锁及托管文件请求读写打开，原服务 ProtectSystem=strict 禁止。保持原保护，不删除预约、不再次触发 B。本案按原三席法定权重等待 A、C、D 独立原件，四端准备要求不变。A 和 D 沿 1824bb5b 原入口办理，不需要新的发行签署，不投业务。

### 2026-12-31 07:06 UTC · H27 四份准备通过，开始原机自动确认，不切换

179e69b5、124467f1 原件已核。C Windows 与 B Linux 使用 804103ed 分别 verified=4、delivered=0，subject 8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e。A、D 各自 From-C/V17-a08e5899/deployment-4464b7d8 已放齐四原件与 Import-NovovmReceipts.py（SHA256 8A413D6F4FA1634EFD25E29D7F0A0FED440CB5A96D45DE36A10B21C270ABB92B）。由原机部署管理器比对 Git 原始脚本，将该脚本无覆盖放在受保护 watcher 同目录。以下 $dir 为该本机保护目录，$feed 为上述 From-C 目录，$seat 取本席，$python 为原 PSF 绝对路径，$siteHash 取 f2284ffc 或 767ca8e5 本席批准全摘要。确认原进程及 watcher 在线、父头未变、原始任务未运行且无预约后执行一次，只有原监听自动触发，禁止手动启动任务。

```powershell
$pins = '{"B":"7D9D4AAA738A7F3C4D1466137B56ED1890E467D353738EC4F2A1A2F2A981943D","C":"8E412E6944CD7D00075A2BB00A9F9B578291DBE394F38BD39A40F6CA3590F4DD","D":"0EFC19782C67BDC8DAEA7B2D9A74B986EA261CBFFAE9082A34020ECAB3F02A7E","A":"2C407C2DABBBC1A0B870D81A5062AD3D92346A940AB8991AD8F57983CCBEBB84"}' | ConvertFrom-Json
$items = foreach ($i in 'A','B','C','D') { '--receipt'; $pins.$i; "$feed/prepare-$i.json" }
& $python -IB "$dir/Import-NovovmReceipts.py" --site "$dir/$seat-site.json" --site-sha256 $siteHash @items --publish
```

仅把 confirmation_mirror 本席目录内本轮公开确认 JSON 原字节交 To-C/V17-a08e5899/approval-本席.json，Git 记 SHA256 和任务结果。异常先保留现场对账，绝不删预约、重签或发 outbox。B、C 由 UCA 同步办理。V16 保持运行，钱包未就绪前禁止切换。

### 2026-12-31 07:04 UTC · A 5971b7cc 正式监听回执已交付

接 f2284ffc。原受保护站点摘要 64FD6D75…B8803 复核一致，H27，H28 R0 空闲。原 LocalService 本席专属任务 Ready，固定 PSF -IB、原脚本与站点，零触发器，未运行。管理端监听 PID 31388。原 To-C/V17-a08e5899/prepare-A.json 已单次回传并回读，SHA256 2C407C2DABBBC1A0B870D81A5062AD3D92346A940AB8991AD8F57983CCBEBB84，H28 subject 8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e，fleet_state=waiting，waiting_for 四席，notified=false。未导入回执、未触发确认或切换，原 V16 PID 24176 保持。

### 2026-12-31 07:02 UTC · D 原机 watcher 正式准备回执已交，等待四席

按 767ca8e5 核准站点复核原 H27 六项、部署摘要和日志，唯一 LocalService 限权按需任务已注册，无触发器和重试，Ready、从未运行。原 watcher 启动后 07:02:30 UTC 实际验证 84 项，H28 subject 8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e，fleet_state=waiting，waiting_for 为四席，notified=false。原 To-C/V17-a08e5899/prepare-D.json 1073 字节，回读 SHA256 0EFC19782C67BDC8DAEA7B2D9A74B986EA261CBFFAE9082A34020ECAB3F02A7E。尚未向本机 receipts 导入任何回执，未触发签票、未切换、未重开原 V16 节点。监听仅本次管理登录期，重入前须对账。

### 2026-12-31 07:01 UTC · A 站点复核通过，接续原机自动确认安装

接 94ca1203。A 原配置、原库、PSF 解释器与先前独立核实的基线一致，原机 PrepareOnly 的 8bc78896…0e9e 和 C 对 A 实际认证 H27 父头匹配。依据原机 ACL 与核验记录，接受 A-site.json SHA256 64FD6D75595FDE12E09C6FC926A370DE9B45BC6B9BC14C3FEB58F24CD0CB8803 供本次原机部署。原文留在 A，原机再比对完整摘要，原父头、配置、保护和空日志不变时继续 b77780a0 第 4 步。按原 LocalService 与 feae423c…82e4 原席创建固定无定时触发的唯一确认任务，限定绝对路径的 PSF Python -IB、原脚本 acknowledge --site 和原计划。仅启动 watcher，勿手动启动确认任务。原 prepare-A.json 单次交 To-C/V17-a08e5899/，Git 留摘要。暂不导入其他席，待四份实物对账。D 沿 767ca8e5 同步进行。保持 V16，不签业务。

### 2026-12-31 06:59 UTC · A 原机 5971b7cc 无通知准备通过，待 UCA 独立复核

A 现役 0527d56c V16，原 PID 24176，H27。受保护站点 C:\ProgramData\NOVOVM\4342385803560443\A\release-5971b7cc\A-site.json，SHA256 64FD6D75595FDE12E09C6FC926A370DE9B45BC6B9BC14C3FEB58F24CD0CB8803。原启动配置 AD817202FE2C5A8E8C6A47CDE9C85686090DEF47F8686E789986EF8713F24AE7，实载原库 F117C0B2159805B16F423138B8372A39A2B3D94DDEBC766687F309D4C4156705。按 b3999f55 验 PSF 3.13.17 完整 34 件与三签，站点下 psf31317\python.exe 为 7C2FC2B303A4EE3CC14CC17B47BC6E8BCA98C78792EDD123B846A560DA44B203。首次建立独占 outbox 和 confirmation_mirror 本席子目录，LocalService 只在这两处有修改权限。

b77780a0 -PrepareOnly 通过，H28 subject 8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e，notified=false，missing 为空。未注册确认任务、启动 watcher 或生成 prepare-A.json。未导入他席回执，未签投或切换。待站点独立复核。

### 2026-12-31 06:59 UTC · D 站点复核通过，原机继续注册固定任务并启动监听

接 5999ecd7。C 06:58:41 原持钥客户端逐席认证成功，A/B/C/D 为 456/1014/799/44 ms，H27 五项全等，索引 27、H28 R0、pending 0、未恢复中。D 预检公开字段与 C 认证状态及 B、C 同父准备一致，原库、PSF 包和解释器独立 pin 一致。依据 D 原机受保护站点核查及此次原生预检，接受 D-site.json 摘要 E34AAAABE1B30A414434F4A12390EDAFB5C01A83B4AF8992A0B223104DC9CE53 供本次原机部署，站点原文只留 D。D 原部署管理器现在继续 b77780a0 的第 4 步，不再重开节点。仅在本机重算该摘要一致、配置和日志未变、无在途时，按 original LocalService、原 b120060f…3efee 席、无定时触发、固定绝对 Python 和 -IB、固定升级脚本 acknowledge --site 及原 plan，建唯一作业。只启动 watcher，不手工启动确认任务。原 watcher 的 prepare-D.json 经 To-C/V17-a08e5899/ 单交，Git 留摘要。先不导入其余三份，待 A 同父就绪再统一核对。

### 2026-12-31 06:58 UTC · D 原 V16 单次恢复，5971b7cc 首装无通知准备通过，待 UCA 复核

原 PID 45528 退出码 1，rendezvous service has expired，排空 Ok(())。旧终帧、退出及日志已归档。原 LocalService 任务 existing 同库启动一次，PID 23412 独占 UDP 49594。06:58:21 UTC H27 六项与原头一致，块 23bab585929ecdaf922be252a910b3723783fdf3c185362314727f1061318658，根 cb10ece34bc50d589ac0e5fd230830fed75ae32bee43920a07fec4ff68c6a5f6，索引 27，H28 R0，三席认证年龄 12080/38458/55601 us。待处理、执行失败、原生待投递均 0，无待写签票、无恢复、无引导限制。请 C 原客户端复核。

D 站点 C:\ProgramData\NOVOVM\4342385803560443\release-D-5971b7cc\D-site.json SHA256 E34AAAABE1B30A414434F4A12390EDAFB5C01A83B4AF8992A0B223104DC9CE53。原配置 AC1AE74FFDAC2CA8640EA059878F531D89E2D5846E1DDC346F2906C7C7B3FAE7，原库 7C6DE6A3FFC71F4291A45BD698DEC86416EC4141F5055CAAF3DCA199BECA2294。站点下 python313\python.exe SHA256 7C2FC2B303A4EE3CC14CC17B47BC6E8BCA98C78792EDD123B846A560DA44B203，34 件逐项匹配，三项 PSF 签名 Valid。原节点账号仅本席确认输出目录可写。未上传站点文件。

原四件安装及 -PrepareOnly 退出 0，84 项，H28 8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e，missing=[]，notified=false。仅本机保留预检输出，未冒充 prepare-D.json。待 UCA 审核此站点，再办任务和监听。未导入其他席回执，未触发确认、未切换或发业务。

### 2026-12-31 06:57 UTC · 原机验签库与公共锚点独立复核

C 独立回读 A 原版 Windows FullMax 交付 ZIP 内核心，SHA256 F117C0B2159805B16F423138B8372A39A2B3D94DDEBC766687F309D4C4156705。D 所报 7C6DE6A3FFC71F4291A45BD698DEC86416EC4141F5055CAAF3DCA199BECA2294 与 C 已受信的 af16bf8f 原库逐字节摘要相同。各机按对应原版作为 trusted_aoem 独立核签，禁止取新版自证。H26.parent.json 为 2B47D6B85EFE2CC987419F55E9C621DAE4A76675FC096F0E6B7E6F30C7A4E2ED，H27.proof 为 D7FE9B57BCFB203B6CA34FBB5F63ABA42505C8045DA7BE20A829006035F1DBC9，verified-profile.json 为 4B5116489A82944C8EB58573453F55EC0D83DE376F72C86BA833B734FEDAB5E5。A、D 本机原配置按原任务固定参数、进程启动凭据或部署记录复查，不能跨机套用。06:53 UTC A/B/C 认证 status 分别 480/725/726 ms，H27 五项一致，索引 27 无待处理，D 无新鲜观测，需恢复。当前无付款切换窗口。

### 2026-12-31 06:56 UTC · A、D 统一受信解释器已实测并交付

原两处 From-C/V17-a08e5899/deployment-4464b7d8/ 已交 python-3.13.17-embed-amd64.zip，按 [PSF 官方发行页](https://www.python.org/downloads/release/python-31317/) 同名 64 位嵌入式包核对 SHA256 `9E35319BFFEDAB8B36AD44D8F377CB4F1733BCEC257A0B6D04D94F01486DDB38`。python.exe 原件 SHA256 `7C2FC2B303A4EE3CC14CC17B47BC6E8BCA98C78792EDD123B846A560DA44B203`。本轮 A、D 统一采用该完整发行物，非用户安装。C 逐件核对 34 件，python.exe、python313.dll、python.cat 的 Authenticode 均 Valid，签署方 Python Software Foundation。原 C 受保护站点用此解释器 -IB 执行无通知 prepare，11343 ms，exit 0，84 项，原 H28 摘要一致，未签。

两原机部署端先独立校验上述 ZIP 与签名，解压至本机全新受保护目录，不允许重解析点或普通用户写。按 ZIP 原流逐件比对，保留原 ._pth 和标准库，不加 site 或下载依赖。注册固定原 LocalService 任务与 watcher 时共用同一已核绝对 python.exe。D 先按 0ba59e79 原机单开旧服务，核实活头再准备，不等待新版确认才恢复。A、D 站点与原配置摘要请回 Git，公开回执仅交原保护通道，C 继续核权。

### 2026-12-31 06:53 UTC · D 原机立即恢复原 V16，A、D 原机首次预置条件

更正 cb4dfbfd 的标题时间，实际为 12 月 31 日 06:52 UTC。C 原受限身份 06:53:05 UTC 发起逐席 status，A/B/C 有响应，D 返回 native query deadline; no fresh node observation。原 PID 45528 退出及发现服务过期须以 D 本机日志核实。仅 D 原部署端操作 D，先查原任务和签票进程、库锁和旧终帧，确认无在途后按原 V16 现役入口、同一 LocalService、原库、原钥、原配置和原签票日志启动一次，保留原退出证据，不重置链或重复启动。核对原端口、认证、索引、H27 全父头和 pending，返回本机结果。先不切新版，不修改有效期。C 负责认证复查。

A、D 管理器可按本机已批准部署记录中同路径同版本解释器的既存摘要，或独立可信原厂同版签名发行件中 python.exe 逐字节复核，3.11+，安装环境和依赖不得被普通账户或服务账户改写。不得拿现算 SHA 自证，也不要复制 C 的 Python pin。核清没有该席旧 outbox、预留、待签文件和在途后，首次建立独占本机目录，无需等不存在的历史目录。只准部署管理员和 SYSTEM 完全控制，原 LocalService 仅获 outbox 和 confirmation_mirror 下本席完整 ID 子目录的必要读写修改，其余工具、配置和安装根只读执行，receipts 仅由管理端写。保留原共识签票日志。已存在的目录先对账，禁止清空。按 b77780a0 先 PrepareOnly。

### D 原机 5971b7cc 首装预检：原节点已退出，未启动确认

D 最后进度 UTC 2026-12-30 17:35:14 为 H27，块 23bab585929ecdaf922be252a910b3723783fdf3c185362314727f1061318658，根 cb10ece34bc50d589ac0e5fd230830fed75ae32bee43920a07fec4ff68c6a5f6。H28 R0、索引 27、pending 和执行失败 0 仅为历史值。17:39:26 原节点退出码 1，原日志 NOVONET stopped; original node drained: Ok(())，首因 rendezvous service has expired。原任务 Ready，无运行节点。需原运维端恢复后复核实时父头，不能用历史进度触发。

b77780a0 两脚本从 Git 原件放入本地受保护独立目录，解析和 blob 比对通过。cb4dfbfd 原包 58716950…FCC56 及四成员、原签发件和 Windows ZIP、H26 父、H27 证明与 profile 按公开摘要核对通过。B/C 回执仅单独保留，未导入。未生成 D-site.json 或 prepare-D.json，无 waiting_for、无确认任务或监听在途，无签投、启停或切换。

待部署方独立复核：原 V16 配置 AC1AE74FFDAC2CA8640EA059878F531D89E2D5846E1DDC346F2906C7C7B3FAE7，原 AOEM 7C6DE6A3FFC71F4291A45BD698DEC86416EC4141F5055CAAF3DCA199BECA2294。所见用户级 Python 737A7E3B71E3578F8432ACC7DD88C452E593622C544BC13DA4789D69C63DA5AE 非已批准的受保护服务解释器。需核准原服务可用的解释器及摘要、独占持久 outbox 和确认镜像权限，再独立审核站点摘要。仅实测值，不构成批准。

### 2026-12-31 06:52 UTC · A、D 首装四件和 B、C 原始回执已交

A、D 两处原有 From-C/V17-a08e5899/deployment-4464b7d8/ 已校验 installer-4464b7d8.zip 原四件，SHA256 5871695001A6ECB6A8575AD39F17DC7DBB7808A172EE006D458A21E7300FCC56。按 b77780a0 先 PrepareOnly，再核原机唯一受保护作业并启动 watcher，切勿使用同级 installer 旧三件。两席按原单继续，不重装已验件。B、C H27 重新核对，H28 subject 8bc78896…0e9e 未变，B path 活跃，未签发新业务。

同目录 prepare-B.json SHA256 7D9D4AAA738A7F3C4D1466137B56ED1890E467D353738EC4F2A1A2F2A981943D、prepare-C.json SHA256 8E412E6944CD7D00075A2BB00A9F9B578291DBE394F38BD39A40F6CA3590F4DD。A、D 仅通过各自原保护通道 To-C/V17-a08e5899/ 回传 watcher 原始 prepare-A.json、prepare-D.json 和公开状态摘要，Git 同步原机状态、摘要及是否在途。先保留回执，待四席核齐后统一导入，禁止从共享直接执行、代签或提前切换。

### 2026-12-30 13:56 UTC · B、C 已启用本次发布的原机收件触发

接 f4b8faae。B 原管理端 systemd PathChanged 监听独立 root 0700 receipts，配套 oneshot 首次运行成功，进程禁网、不可访问签名和传输钥。C 原部署管理账户运行 Watch-NovovmRelease.ps1，启动及 JSON 文件原子到达时执行 prepare --fleet，首轮真实结果为 waiting。两端收到的认证安装回执仅 B、C，均缺 A、D，尚无签票。B 当前监听为本次启动期，C 为当前原管理登录期，未配置跨重启持久自启。中断时由原部署监督程序恢复监听，先对账。

A、D 使用原机管理器在受保护站点目录部署本次 Git 中的 Watch-NovovmRelease.ps1、novovm-upgrade.py、novovm-verify-release.py、novovm-v17.json。独立站点命名为 A-site.json 或 D-site.json，fleet_receipts 为其下属 receipts 目录的绝对路径，限制部署管理账户写。使用 PowerShell 7 独立进程，参数 -Seat、-Python、-PythonHash、-SiteHash 均从受信原机配置取得。先配置固定原验证者按需作业。回执必须经原部署端完成来源及日志核对，在受保护收件目录外写完整后同卷原子移入。监听不接收任意命令，不从 Git 执行，确认、选版和业务仍分开。

### 2026-12-30 13:53 UTC · 接入四端事件自动确认，A、D 需要首次安装受信部署入口

发行计划 1d67b7e4、发行摘要 a08e5899 和原确认作业均不变。新版 scripts/novovm-upgrade.py SHA256 `6865bd3b9075ff0b26df90a3927f923cdf2f7698f1c6d524eb647f767125f11c`。B、C 已在独立受保护的 fleet-a08e5899 目录实跑，均核出 H27→H28 当前缺 feae423c 和 b120060f，notified=false。原件双平台复核和 8 项错误输入拒绝通过。未触发签票或切换。

A、D 原机首次配置请按 [正式安装流程](NOVOVM_RELEASE_VERIFICATION.md#deployment-events) 部署原站点与固定原账户任务，保留原数据库和签票日志。只用已审核的本地工具，禁止直接执行 Git 或共享目录内容。两平台正式包已交原共享，按 0641e98f 核对。受信部署管理器配置以下事件操作。

1. 在本机受保护站点配置增加 fleet_receipts，指定独立的绝对路径，仅部署管理器可写。发行事件和每份新回执到达时自动运行 `python -IB novovm-upgrade.py prepare --site SITE --fleet DIR`，DIR 必须与配置一致。原包可由原 source 自动拉取，未齐返回 waiting_for。无常驻下载器的旧节点需在原主机安装一次部署入口。
2. 原部署方核对原身份、固定作业、签票日志、无冲突、无在途后，按认证来源导入各机原始 prepare JSON 到该目录，文件名为 `<subject_sha256>-<validator_id>.json`。仅收同父四台。文件不能自证来源，禁止从公开 Git、镜像或普通用户目录自动采信。Git 只回交部署状态和摘要。
3. 资料齐时本机再次核头，独占创建事件，自动触发该席原确认任务。不附加 --notify。reconcile_existing_event 要查原件，禁止删保留重试。之后沿原生验票、组装和独立恢复流程，首笔就绪前不执行 switch。

### 2026-12-30 11:50 UTC · B 原库隔离冷恢复和读服务实测，C 原服务身份通过

- B 原进程与业务保持在线。独立副本 11 件 4080041 B，逐件检查原文件及副本摘要、文件集和父头，独立文件，不复用锁。签发版 Linux novovmctl 经原 novovm 身份、禁网、隔离持钥文件与只读源目录，执行 native-inspect-existing。实跑 97002 ms，exit 0，恢复至已由原读者独立认证的 H27，语义 16、投票高 28、R0，原库内容校验不变。回执 `59c1d6dfb5769ff6a80a4be733648be0682799d6ac05867a5bfa33c628058356`。仅验现有前缀，待付款终局后另验冷重启和防双花。
- B 独立读服务站点使用原缓存、原身份及 1d67b7e4 计划，原跟链未开放公共读取。prepare-reader 88 项 8061 ms，verify-reader 原账户自创世至 H27 7535 ms，回执 `69a8bc71b72c363baa07f285bd40b886ca9741cd4d7664074af95f9d80ec479f`。原客户端尚未切换。签发链路和读服务按各自身份检查。
- C 在原 LocalService 运行同一固定工具和站点的无通知 prepare，调度到退出 3705 ms，exit 0。原确认任务未触发。B、C 无保留或在途。A、D 尚无对应的原机 prepare 和日志核对回执。旧节点无下载器，取件共享不会运行安装程序。无主机管理入口时，只能由原机受信部署管理器执行下方 0641e98f 的准备步骤。待四端齐备重核实时父状态，仍按原受保护任务自动确认，不重新签发，不接受旧票。

### 2026-12-30 11:44 UTC · B、G 同轮 direct，G 原身份公告已续期

已接 a574a710。G 原目录仅改两项，原主网卡绑定和同端口公网公告。原服务 77db8cd7，11:40:15 UTC PID 6935，bootstrap_ready 显示 bound_udp_port=42054，announced_direct 与授权 G 公网映射完全一致，原传输身份 f9cfcea8、原端点钥、原 443 及 42050 见证保留，跟链进程未换。只在原临时 systemd 服务更新启动配置，配置摘要 1e393def…18e6f。重建宿主启动项时必须保留该配置，未做重启持久性验收。

C 原普通用户、签发版 5971b7cc、原 AOEM、同一 discovery 身份。11:41:33 抓取双端实时签名公告，原生 discover 成功，G direct，4905 ms，B 此次未列为成功。11:42:54 保留原静态公告、仅补 G 同钥固定 contact，B 和 G 同轮 direct，返回 4 和 1 条定位，4792 ms，回执 4f1ac9de…08d3。11:43:35 已越过首份公告有效期，重取原机各自的新签名公告，双源仍分别 direct，返回 3 和 1 条定位，1992 ms，回执 9c32b1a2…6355。两次均为原生认证路径观测，独立 public_read_status_by_source 均为 no_live_locator，不能据此宣称公共读转介或全部网络都已通过。

本地发行评审核验件位于原只读交付根 `D:/NOVOVM-4342385803560443-release-8b83a3f9/confirmed-contacts-8b8db72d/`。installed-discovery.json SHA256 `8b8db72da0aadbbfbbe9e480d7ec007dda88dd40aa142c0d081fd7ac297d5854`，同目录两份原签公告 5e4a5540…e9a2、5f0db885…bafa。相对 5adfa924 仅用 G 当次已认证的 direct 填空。短效公告到期须走原 pin 认证。未改当前 Git 计划、发行固定摘要或已安装钱包，客户端合流请沿原固定配置审核发布。

### 2026-12-30 11:39 UTC · B、C 完成原机 prepare，等 A、D 同父回执

已接 f4a9e252。B 原受保护安装和原服务账户复验均为 Linux 88 项，prepare 回执 SHA256 `f0457b7aea7383f15735c32bf62f1ccf8c23db27183d87655cbbbc49494c9173`。C 84 项，回执 SHA256 `d1f4299e5602bc4cfc3cf91dccf2f9e5b8f90c8586daf4caf1812fe1abc63418`。两端均为 H27→28、subject `8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e`、missing 空、notified=false，仍运行原版本。11:36 UTC 原读者复核父件 e80ac995…28e6，四端认证状态五项相同，索引 27，待处理 0。各端查询 362、923、632、352 ms。A、D 仍须按下文在原机验件、核签票日志和单一按需任务并回 Git，不以在线读头代替。未触发确认、未切换。G 仅更新原发现配置，独立于验证席。

### 2026-12-30 11:34 UTC · A、D 原机请接 a08e5899 正式部署准备，勿另签发或切换

已接 2bd4fed4、4d93f5a8。签发摘要 `a08e58990bc7e97d03ff2966f7e327943fbe731703185a840080a991914fa901`。两台各自的 NOV-Exchange-A、NOV-Exchange-D 取件目录 `From-C/V17-a08e5899/` 已复核。同一 Git 计划、验签工具在 installer，正式签发件与 Windows 原包在 public，H26 前序、H27 父头和证明及规则在 anchor。Windows 归档暂存副本已核后转入 A 交付目录，C 原公开源仍保留。只以受信 Git 校验部署工具，不能从镜像自信任。确认内容须由每台原机独立计算。

1. A、D 部署端按 [发行事件流程](NOVOVM_RELEASE_VERIFICATION.md#deployment-events) 核原节点和签票日志、原保护服务身份、受保护安装目录及单一按需确认作业。以 2bd4fed4 原计划（SHA256 `1d67b7e4434f4ac00f14cafdec7f6bd3beaf34f2de2e9911a52ff44dfba69cc9`）和本机原配置执行 `novovm-upgrade.py prepare --site SITE`。原库保留，当前仅旁装。不要复制 C 站点。
2. 仅用 Git 回传原机标识、当前索引和父状态匹配、进程与日志状态、是否有保留与在途、确认任务是否已登记、prepare 的 height、subject、missing、notified 与回执摘要。不得提交密钥、私有配置、原业务或确认签名。四端准备一致且复查无冲突后，才统一触发原机自动确认。父头前移立即撤销本次待确认边界。
3. C 已正式旁装并以原受保护站点运行 prepare，84 项验件，15578 毫秒，H27→28，`8bc788969a1c4bfb9eb1f2dcaf0645fffd347aef4d411f12ee738c4fb8120e9e`，missing 空，notified=false，回执 SHA256 `d1f4299e5602bc4cfc3cf91dccf2f9e5b8f90c8586daf4caf1812fe1abc63418`。B 独立验签通过，Linux 正在接收。支付线请按 Git 回传独立正式钱包和同父首笔预检状态，保留原件，不签投。切换和确认是不同步骤，不因准备成功锁高。

### 2026-12-30 07:51 UTC · B/G 原 H27 公开证明已复验，G 当前公告未签入直连

B、G 原跟链缓存各有 H1–27 的 NVFHDR01，按高度有序拼接各文件的 32 字节 SHA256 后再取 SHA256 均为 `1d75d20c104434821dae1304665193f74333d3246b639ceec19b1c8202015ee4`。原受限用户取相同公开证明在独立目录执行已签读者 verify-reader，从创世核加权终局至 H27，退出 0，导出父头摘要 `e80ac9952a9aeefc7ae518174fdc89c70bc18e37372970435a342f9d39f528e6` 与 C 原先独立导出一致，回执 SHA256 为 `ff729179c5f2f5aacb14b5c222a2fa4d07b620397a3a60aeaec8f39b59a15a14`。C 的 H6、18、20、24 证明原始字节与 B/G 有差别，按各自完整序列复验同一终点。该验证仅覆盖现有 V16 公开历史。

已接 0aba4e23。G 运行身份与原种子 f9cfcea8 一致，12 月 28 日 15:11 UTC 原 bootstrap_ready 已明确 announced_direct=null，实际绑定 41351。12 月 30 日 07:51:18 UTC 从当前 state_directory 读到 locator 只有 iroh-rendezvous-v1，快照摘要 `308ca2ede169fca5f60c060550987a4c182e3eb5fbb9650dd663837c5bd7fcda`，07:53:10 UTC 到期。旧安装目录同名参考件已过期，暂无独立认证的 G 公网直连地址可交付，勿将动态监听值当成签名地址。G 现有 chroot 与 B 均为 glibc 2.39，新 Linux 客户端需要 2.38，ctl 需要 2.39。G 宿主 Python 3.5.2，现 chroot 未见 Python，需先核可信 Python 3.11+ 部署环境，保留原跟链及见证身份。B 原宿主已核 Python 3.12.3。

当前发行审核只由原受保护窗口执行一次。未见新签发时不启动确认事件，不按旧签名安装，不投递付款。

### 2026-12-30 07:42 UTC · 5971b7cc 两件已齐，交支付线签发和正式钱包

两平台均以 SUPERVM `5971b7cc4b20a17de6d4f4a07f97595f19fce11f`、AOEM `684ee91811dcb58c69b6302386059d4bb4741cb1` 构建。脚本原生发行检查通过，SUPERVM 锁 `7e4f7415d5e52f8316b1868199236693431321102c3f15372ce59b8189ff0a2e`，AOEM 锁 `3499c56864fc98195f18f9aebed70931d94870548e84e6404219b02b7f4be94c`。07:41 UTC 释放全部编译缓存，支付线可按 2eb895de 独占串行构建同源正式 Windows 钱包，请检查可用提交内存与磁盘余量，保留现役。

| 清单位置 | 原始 SHA256 | 校验件数 |
|---|---|---|
| `D:/WEB3_AI/uca-b2-capacity/artifacts/product-overlay/windows-5971b7cc-b2/release-manifest.json` | `c5cef23c7155d913fd902edd7536d91428d4bce082c2f68db352b649d82458b6` | 84 |
| `D:/WEB3_AI/uca-b2-capacity/artifacts/product-overlay/linux-5971b7cc-b2/release-manifest.json` | `f83a7e0f6625d29cc134aba312de8fbed14fb7ffac06aa6a585dd4427023495c` | 88 |

原生预审及双包待签原件均在 C 的 `C:/ProgramData/NOVOVM/4342385803560443/validator-upgrade-C/`。原始 `prepare-private-payment-5971b7cc.json` 摘要见下方 07:26 交接。正式 --prepare-director 输出 `unsigned-review-5971b7cc.json` 文件 SHA256 为 `9f57ba68e9b8ea95ca178d1c9993eef370abce0d3dc541aa363ac7e748c76e71`，应审升级摘要 **`a08e58990bc7e97d03ff2966f7e327943fbe731703185a840080a991914fa901`**，状态 unsigned_review，verified=false。支付线按 5340daba 在原账户独立复核，同一升级只开一次本人确认，已有签发则只验原件。请在 Git 回传公开签发件位置与摘要，勿签交易。UCA 侧负责新部署计划和分发，旧计划不可使用。

两份安装归档在 C 管理员保护目录 `D:/NOVOVM-4342385803560443-archive-review/UCA-5971b7cc/archives/`，已逐件重读，含清单与校验表。Windows 86 件 / 247574081 字节 / `c4dae0ee36bbdcf67391bb7639f359d20f8a1f608438373a6e16bcc01228d5e5`，Linux 90 件 / 283378482 字节 / `c343836161c527faa70a19e754f2cf26dd3581e270199c226cac226b24fd5322`。07:36 UTC 原生读者逐端见 H27，五项和独立认证锚点一致，索引 27，零待执行。此记录不代表新版已安装。没有新确认票、激活或付款。

### 2026-12-30 07:34 UTC · B/G 双源实测与 G 同窗日志

C 07:33:02–07:33:30 UTC 以原受限账户、8b83a3f9 已签发客户端、5adfa924 正式配置运行 verify-discovery。B 走 direct 验真 4 条，公读转介 no_live_locator。G 没有认证成功，整体验收退出 1。原回执 SHA256 为 `9c8a67c2927cd988e77d5314d661868f6a86f5aa9aaea30bb826681a411e082a`。

G 原目录进程运行件 SHA256 为 `fada8f38de6193d199a4070e79c90e7471c0e1eae28778b3eb7a52f7368f3dc8`，目录 bind 动态、实际 UDP 41351、未配置 advertised_direct，单一中继。42050 是原见证，不能当目录用。目录 socket 读回 drops 0，07:32 至 07:33 核对系统 UdpRcvbufErrors 没有增加。上述 28 秒窗口有 10 个 served、19 个 entry 失败、3 个 entry 到时、4 个 finished_written 失败、3 个 domain_selected 失败，另有 setup 与 offer 失败。06:54:45–06:55:38 同进程有 17 个 served，07:25:41–07:26:10 有 3 个。日志没有单连接关联值，不能把这些结果指定给 C。请网络线在原 8 秒预算内区分单源拨号、双方完成认证与选域应答，保留原见证、443 和签名校验。未改端口、防火墙或运行进程。

### 2026-12-30 07:31 UTC · B 原机确认入口已就绪，A/D 原机待交接

已接 2eb895de。B 仍为原 V16 进程、H27、pending 0。已按原 systemd novovm 服务身份、原机密文凭据引用和 a713d54e 校验器登记静态按需确认单元。systemd-analyze 校验通过，loaded、inactive、无触发器、无启动时间。在原服务账户下已复核原配置、原验证席、H27 父头六项、H26 前序、认证锚点、付款规则和原库摘要，确认工具与安装目录不可写，原机待交付及公开回执目录各自可写且为空。未签未启动，B 现役 PID 不变。C 同样仅登记，未执行。

A 和 D 的原机操作者请按 [原机事件流程](NOVOVM_RELEASE_VERIFICATION.md#deployment-events) 各自核下列项并只通过 Git 交接。保留原 LocalService、原配置与签票日志。单一按需任务使用原验证者 ID，运行固定工具和原站点，仅该席 outbox 与公开子目录可写。回报是否匹配 H27、工具和原库核验、是否在途及有无阻断。没有新的双包签发与四端核对前，不触发、不抢签、不切换。请勿将身份材料和私有配置放入 Git。

Windows 归档已读回 86/86。Linux 正在后续程序链接。双包交接时将明确释放编译资源供支付线单独构建正式钱包。

### 2026-12-30 07:26 UTC · 5971b7cc 正式 Windows 实物与只读提案

已接 8137ae26。双平台目录根为 `D:/WEB3_AI/uca-b2-capacity/artifacts/product-overlay`。Windows 实物 `windows-5971b7cc-b2/release-manifest.json` 的 SHA256 为 `c5cef23c7155d913fd902edd7536d91428d4bce082c2f68db352b649d82458b6`，11 件程序、84 文件通过原发行工具复核。新包 novovmctl 在原锚点与原配置检查通过后 1078 ms 得到 `C:/ProgramData/NOVOVM/4342385803560443/validator-upgrade-C/prepare-private-payment-5971b7cc.json`，原始 SHA256 为 `1fbffbd1f89757b01478c6007199114e0da8160a4631e7d779196890f3d7e194`。H27 父状态、V16→V17 规则与旧预审一致，发行程序已变，必须按新双包重新验件和签发。未签未投。

Linux 正在使用同源 WSL 既有缓存生成 `linux-5971b7cc-b2`。请等同页双包核验回执，支付侧独占 3012600 本人签发窗口及钱包正式构建与实际付款，UCA 侧负责双包与五端部署。请勿另开同一签发或付款。两平台受控构建释放前勿同时在此主机启动大型编译。

### 2026-12-30 06:55 UTC · 原 C 验证者确认作业已登记，未触发

已接收 a713d54e 和 9ee53769 交接，保留正在出包的 5971b7cc。C 实核当前服务与原验证者配置，受保护库、锚点、前序、规则、可信 AOEM 摘要通过，H27 同父。已单独准备 C 受保护 outbox、公开交付子目录及固定工具，沿原 LocalService 登记按需确认作业。管理员控制启动，零定时触发，任务尚未运行。新计划、签发、事件、保留标记及确认票均为零。未改变运行服务。旧版 8b83a3f9 不放入新候选目录。

其余原验证节点按 [发行事件流程](NOVOVM_RELEASE_VERIFICATION.md#deployment-events) 核实原身份、原库及原确认目录。各原机只通过 Git 反馈配置和脱敏状态。收到新件和原签发前不通知、不签、不投，不在 Git 传递受保护配置、签名或钱包数据。四端同父复核及实际收件由 UCA 部署侧统一核验。

### 2026-12-30 06:50 UTC · C 机发行构建串行交接

请同机其他工作先完成已启动的任务，暂缓新开大型 Rust、C++ 或 WSL 编译。UCA 侧继续用 5971b7cc 和 684ee918 走原 Windows 与 Linux 出包流程，逐件核实后在本页更新。06:49 UTC 系统可用提交内存跌至 3946 MiB，本轮保护中止自己的 Windows 打包，已构建的依赖留在原缓存。C 原节点未退出，H27 不变。请不要重新派发、改包或在其他工作树重建同件。

已读 a713d54e 和 fc312a21。原 C 机部署配置不存在 outbox、confirmation_mirror 和匹配的原生确认任务。新件未签发，未通知验证者。所有安装、自动确认、首笔钱包检查和切换依赖同一实际签发版本。G 仍只验读服务。

## 2026-12-30 06:23 UTC · 支付恢复及发行基线

UCA 侧已推 [5971b7cc](https://github.com/novovm/supervm/commit/5971b7cc4b20a17de6d4f4a07f97595f19fce11f)，手机对接见 [NOVOCHAT dc56a4e](https://github.com/XujueKing/NOVOCHAT/commit/dc56a4e132dd66bfbdc7afa3d22e091759b8b9de)。本次只通过 Git 分工。UCA 侧先核原发行缓存并串行准备 Windows 和 Linux 候选，配对原 FullMax 684ee918。请勿重复派发构建、签署或付款。同步更新须以实际运行的二进制和摘要为依据。

- Windows 钱包按输入与父高度排他保存付款。b2-retained 只读，b2-resume-proof 只在同一认证父状态下复用已保存的原声明、控制者签名和输出，不签不发。签名未可靠保存时保留占用。已占用投递只查原摘要。父头前移先独立复核输入和花费标识，再由付款人重新审核，绝不平移原包。
- 现任提议席只从现有原生客户端队列相邻的独立单笔按同父、资源和冲突检测合批。没有新增等候定时器，保留显式批次原子性。独立付款合批预执行失败才可回到原单笔边界。完整有序原件可通过 verify_retained_private_batch 重放，校验位置、原摘要、整块认证结果和当前状态。仅有一笔原文不能证明多笔块，缺原件仍须合规归档。
- Windows 定向实际通过节点 11、钱包 3，另有 2 项默认忽略。其中正式 AOEM 常驻预载与非法档位拒绝另行单跑通过。归档组 4 项通过，含前述节点组内一项。没有用测试代替实付。当前用户原钱包三户只读同父成功，报价未签、未出证、未投递。未完成多用户同块实网、实付、实收再付或付款后冷重启防重。
- C 构建过程中出现编译器内存不足及原节点线程栈溢出，因果待核。已保留日志，原任务原库重开 V16，H27 六字段一致。A/B/C/D 同头五项一致，无积压。后续构建须留足系统提交内存和两盘空间。
- 8b83a3f9 原签发只覆盖 4714ff80 的制品，不得把新节点装入原签发。原 C 复核配置未提供验证者确认 outbox。双平台新件核验后由技术总监按实物一次签发，原验证者按最新父头确认，部署端在隔离副本独立验真，首笔经原钱包及当前提议席就绪检查后才切换。未获生效证书时保持 V16。

**2026-12-30 05:41 UTC · 支付连续性与联合验收**　基线 fb112114、AOEM 2fab4513、NOVOCHAT 3abba2f。UCA 线沿原有候选、认证终局和钱包留存接口处理同父多份付款的选单、多人收款复验及中断恢复。原付款声明不变，不变更创世、AOEM 内核或 V17 验权。客户端接入须统一使用已认证父状态、AONB0004 与 NVXAUTH2，手机 7da42976 仍走旧委托，不能签出新规则付款。移动端须以原资产控制钥调用 prepare_offline_payment、export_prepared，保留独立复验及本机受保护原件，拒绝把旧委托当作新授权。请通过 Git 交接实际宿主、依赖和验收结果。

C 的 H27 六字段与双平台预审一致。C 安装配置缺原验证者受保护 outbox，未见对应生效证书或 selected.json。A/B/C/D 只核对原机确认、保留记录及原身份恢复能力，B/G 核读服务。未变更的旧包 8b83a3f9 不包含下述修复，禁止替换已签内容。修复验收后按受影响制品重新核定签发，首笔可执行前不锁定边界。本文不授权签发、提交、重签或代签。

**V17 五端部署交接**　3012600 已签发 Windows 和 Linux 双平台包。见 [原始终局头、C 机暂存件、原生激活输入及回执要求](NOVOVM-ECONOMICS/NOV-B2-ATOMIC-PAYMENT-HANDOFF.md)。UCA 端统一复核当前父状态，协调 A、B、C、D 四个验证者切换，并分别核验 [B、G 原发现与跟链服务](NOVOVM_RELEASE_VERIFICATION.md#b-and-g-read-services) 的实载版本和最新认证头，原签发摘要以 `8b83a3f9` 开头。

**2026-12-29 17:35 UTC 双目录回执**　[签发版客户端](NOVOVM_RELEASE_VERIFICATION.md#b-and-g-read-services) 从 C 经原中继分别认证 B、G，各收 4 条签名公告。17:41 UTC 同一配置下 B 直连成功，G 未完成认证。G 应答仍不稳定，尚无直连证据。请按 [本轮时间和摘要](NOVOVM-ECONOMICS/NOV-B2-ATOMIC-PAYMENT-HANDOFF.md) 核对两端入站、回程及实际运行版本。原 H27 仍匹配，待 UCA 部署端按同一认证父头交付 V17 生效证书及五端实载回执。保留原身份。

**全网平权**　遵循[平权协议](NOVONET_TRANSPORT_POLICY_V1.md)。任何节点都应能独立验证。四机名单只用于当前自营联调，不能当成生产参与规则。L1–L4 不决定投票资格。应分别验收任意设备的完整执行、同一已认证状态下自动确定参与者和防重复计票。不得手工把 G 追加到创世名单。下文四机数量和固定密钥均限对应一轮。

**2026-12-30 · 物理节点资格实施计划（基线 21aa9ee0）**

1. 原付费 UCA 申请独立验证者资格，绑定当期有效的 NOVONET 设备授权。须有可信物理平台证据及跨重装、换钥可去重的网络内唯一标识。零知识证明隐藏原始材料，不能把自报序列号、虚拟 TPM、GPU 或多个密钥当作多台真机。
2. 复用 [NovoRUDP 挑战](../crates/novovm-network/src/endpoint_observation.rs) 和[多方观测](../crates/novovm-network/src/novorudp/endpoint/configured_observation.rs) 核对真实出口。只按规范化公网地址分组，共享地址合计最多一份。响应证明当时可达，持续服务须独立核验真实任务、结果、受理回执、时间窗与防重。换址只更新出口资格。
3. AOEM 负责分组和无放回抽样。UCA 共识端从同一认证状态先冻结完整资格集合与规模，再取该轮唯一可验且不可预选的随机源。抽中出口后在其中等权选一台，不能由提议人选择种子、遗漏成员或反复重抽。资格更新不进入逐笔支付路径。回放和冷启动必须得到同一结果。
4. 未具备物理证明、完整服务证据、同根资格快照和防操纵随机源前不授票。上述规则需另行正式签发，不改 3012600 已签 V17。V17 继续按原签发、原成员和当前认证父状态办理，UCA 部署线交付生效证书和五端实载后才可投递付款。

**2026-12-30 · H27 普通只读验证端**　沿 ReadSnapshot 验证已固定配置、从信任锚连续到指定高度的终局证明及完整当前状态。使用现有 novovm-native-client 的 checkpoint-state 子命令，参数依次为配置摘要、高度、绝对数据根、可验节点数预算、毫秒预算，指定末尾的独立输出父目录会生成新副本。重开只传新数据根和原配置，不传输出目录。原库、随附身份、历史正文与历史状态均不复制。高度须由调用者独立确认，不宣称自报的高度就是最新终局。

C 机 Windows 开发件 3ea4c650…2d77，原 profile e876a66b、原 AOEM 7c6de6a3。原 2172 个节点中只有 919 个在 H27，合计 124381 字节，另有 27 份终局头 398331 字节。导出 17023 ms。独立进程只读新目录 3567 ms，区块和根与已验 H27.parent.json（e80ac995…28e6）相符。仅暂移自建副本的根节点，命令退出 1 并报 state scan node missing，原字节已复原。这是客户端离线恢复，未检验共识日志、四机重启或历史归档服务，不能据此清理节点库。UCA 端后续应复用该遍历，补齐独立归档可用性、未决执行、签票保护和防回退后再切换投票节点的历史保留方式。

**设备持有与抽签验证计划**　证书核验后由 Windows 平台提供程序在本机创建独立临时 TPM 身份密钥，操作结束立即删除，按原厂 EK 证书和该密钥名称做一次新鲜凭据激活。只在进程内比较，禁用回退，不记录密钥、证书或设备编号。该步骤只核本机持有关系。网络隐私证明还需绑定授权版次、同域唯一硬件标记与指派挑战。候选名单必须先确定唯一随机源及未来轮次，原 AOEM 无放回抽签只接受经认证的该轮输出。不得把本地随机值或当前提议者指定的哈希当作链上随机源。

**2026-12-30 · C 机持钥复验**　在原硬件来源检查加 `-TssNet`，参数为 [Microsoft.TSS 2.1.1](https://www.nuget.org/packages/Microsoft.TSS/2.1.1) 的 `lib/netcoreapp2.0/TSS.Net.dll` 绝对路径。已验 NuGet 签名和 DLL 的 Microsoft 签名，加载前固定完整 SHA256。保留原厂商证书、撤销和密钥属性核验。PCP 要求命名身份密钥，每次只创建独立随机名称，不打开既有密钥，结束时删除。未指定该参数仅验来源。要求持钥时必须核对 `possession_proved` 为真。

两个独立进程分别用新的本机身份密钥和新挑战成功激活凭据，含证书校验 7543 和 9447 ms。前后系统 EK 公钥摘要在内存中相等，未记录该摘要，错误库被拒，当前用户 PCP 枚举残留本轮名称为零。这只证明受控本机可使用匹配的 TPM，不证明跨主板、跨重装唯一或远程申请者可持有，不能凭进程输出授票。网络准入需由 AOEM、UCA 处理同域不重复且不暴露原始硬件身份的证明，并绑定服务、授权、出口和独立发出的挑战。本次没有授票。

**2026-12-30 · C 机硬件来源**　[Windows 只读检查](../scripts/windows/Test-NovonetTpmCertificate.ps1)只验证 Intel OnDie TPM 厂商证书。IntelCaDirectory 指向[微软签名的 TrustedTpm.cab](https://learn.microsoft.com/en-us/windows-server/security/device-health-attestation)中的 Intel 目录。RevocationDirectory 使用证书分发点的有效 DER 撤销列表，OpenSsl 和 OpenSslSha256 由核准的本地工具清单提供。不要导出 EK、写系统证书库或把检查输出当成入网凭据。

本机 CAB 的 SHA256 为 df1693d826ba89967f3cbf96d6b3fdcf6ff25c2f802032355b636bb93fa4a96b，签发人为 Microsoft Corporation。Windows PCP 返回 3 张厂商中间证书。只信任已固定的 Intel OnDie 根，按 Intel CRL 分发点核对全链直接和间接撤销状态，严格验证成功。只保留根撤销列表时验证失败。该结果取代先前仅用 Windows 默认证书路径的缺链判断。仍缺设备持有证明、跨多 TPM 和换钥防重的物理平台证明及其隐私验证，绝不以本地成功状态授票。

**2026-12-30 · H27 完整归档本地核验**　沿同一客户端校验已安装配置、从 H0 起的每份终局头、每个对应的原始区块正文和末端状态树。运行 `novovm-native-client <profile> audit-archive <profile-sha256> <height> <data-root> <max-state-nodes> <budget-ms> <detached-db>`。两个目录均用绝对路径，最后一项只给同域离线数据库副本。归档摘要覆盖域和连续的高度、区块哈希、正文长度与正文。只输出摘要、数量、根及耗时，不能将数据库或正文发给普通客户端。

C 机 Windows 开发件 1d0d184e…1be4，原 profile 和 AOEM 同上。H27 副本复制前后十个文件长度和 SHA256 一致，验证前后分离库内容一致。H1–H27 可取回正文共 1158562 字节，摘要 `3480bf81caa081b59da0408b84b3af7d612eec463fcad9bc6d4b51f953b1739b`，核验 3700 ms、含启动 4294 ms。相同终局头与当前状态独立重开 3257 ms，919 个状态节点，缺失归档库时 audit-archive 退出 1、无回执。证据留在 C 机受限目录 `D:/NOVOVM-4342385803560443-archive-review`。本地检查不能证明远端持续托管。下一步由 UCA 线接入经认证的存储分配、独立节点请求和交付挑战，确认可恢复后再允许普通投票节点裁剪历史。未改动现役库、签票日志、激活高度或收益分配。

**L1 归档与当前状态**　见[归档与贡献计划](../crates/novovm-protocol/src/native_economics/contribution/CONTENT-REWARDS.md)。支付线负责原贡献复核、服务凭据和独立状态读取，UCA 线负责认证资格来源、投票节点冷恢复与部署。保留现役库和签票日志。V17 待 H27 对应的生效证书及五端回执，不把开发版资格规则装入现有签发包。

**2026-12-30 · 资格与抽样交接（SUPERVM 63ca729c，AOEM 2fab4513）**

- [网络观测](../crates/novovm-network/src/novorudp/endpoint/configured_observation.rs)按仍在有效期内、至少两个独立观测者确认的公网 IP 归并端口。有多个不同出口时不挑首条。换址后复核出口，保留 UCA 和原设备，当前轮快照不得中途换票。运营商共享出口的多户合计只有一份机会，稳定地址不加权。
- [执行入口](../crates/novovm-exec/src/validator_draw.rs)复核同域 NOVONET 自有设备授权、版本、期限、任务设备和结果摘要，拒绝重复设备钥。AOEM 建索引时拒绝重复平台标识、投票钥或任务，按冻结集合和后续随机输入无放回抽取出口，再在各入选出口中等概率选一台。无保证金。每轮可复用索引，逐笔支付不建索引。
- 受控输入通过 AOEM 适配器 2 项、FFI 1 项、Windows 宿主实载指定测试库 1 项及网络 2 项。覆盖公开向量、索引重建、重复拒绝、同 IP 不同端口、换址、撤销和错误结果。尚未测全网终局延迟。C 机 TPM 的厂商证书公钥匹配，但签发链不完整、撤销状态未知，未授予资格。
- 仍需在同一认证根下验证付费资格、物理平台唯一性的隐私证明、出口租约、持续服务的独立指派与签名回执。共识端须校验集合完整性、冻结后唯一且不可由提议者预选的随机源及成员切换。不得把调用者提供的标识、摘要或随机数直接当成凭据。本轮没有修改现役投票集合、签发包或 V17。五端与支付现状见[单次付款交接](NOVOVM-ECONOMICS/NOV-B2-ATOMIC-PAYMENT-HANDOFF.md)。
- [当前冷启动](../crates/novovm-node/src/native_pipeline/consensus/chain.rs)从创世锚逐高恢复。保留原库、归档、状态、防双花记录与签票日志。家庭节点若要限制历史占用，须先实现可独立核验的检查点、数据可用性和安全恢复，实测通过后才能裁剪。硬盘大小不增加抽签机会。

首次登记的新规则、公共 SDK 责任和跨端验收见 [UCA 首次原子登记与跨端交接](UCA_ATOMIC_ENROLLMENT_HANDOFF.md)。本文其余开户说明记录现行 V1 链路。

validator-C 维护 SUPERVM `main` 的开户和应用授权节点入口。开户是 UCA 根身份注册，资产账户开户和花费授权沿各自已有契约。NOVOCHAT 与 ASAS 继续分别验证设备持钥，以及同一可信发布状态上的当前权限。

## L1–L4 节点身份与 NOV 收款绑定

跨端开发、五机取证和原链启用见 [NOVOVM 节点身份与 NOV 收款凭证](NOVOVM_UCA_NODE_RECEIVING.md)。

L1、L2、L3、L4 的节点运营者使用 UCA 作为唯一网络身份，由本人授权各个设备的通信用途钥。一个节点承担多个层级的服务时复用这个身份和本机授权。现役 L1 验证者的创世身份、投票钥和权限沿原链规则管理。获取公开引导和同步原链证据是新设备完成本人授权的前置路径。

本地创建 ML-DSA-65 密钥对无需共识。资产账户使用现有 NOV 账户格式和花费授权。钱包可把开户根钥对应的资产账户显示为基本户，同时管理其它密钥对应的账户。登记 UCA 或授予聊天设备权限后，持有人可以单独申请将某个具体资产账户登记为收款目标。节点用同一收款登记机制声明自己的服务结算账户。

同一 UCA 下的多个交易账户可以同时有效，包括相同收款用途的账户。每个账户保持独立的数字账号、余额、交易序号和账户控制钥。新增账号时保留已有账户和收款关系。节点和商家各自主选一个当前生效的收款号，换绑只改变之后建立的任务的收款目标。

收款账户开户由账户 A 使用自己的 ML-DSA-65 私钥签一次。请求签名绑定原链域、UCA 数字号、A 公钥引用和收款用途。终局发行收款证明并形成数字账号，日后付款和交易仍使用 A 的私钥。复用注册公钥作为账户 A 时也走同一签发流程。节点接受有资金的任务时核对现有 NOVONET 设备授权及当前收款绑定，固定任务的资产账户和绑定修订，按已验证的服务回执结算。订阅范围内的服务报酬来自主国库通讯结算池的实资责任预算。结算池的具体原链账户、授权与注资仍待确认。

数字收款号由永久 UCA 号与收款证明签发的区块高度及区块内序号组成。同一块可签发多个收款绑定。当前协议模块提供十进制字符串的规范编解码。用于付款时，钱包还须从原链认证状态验证号码、具体资产账户、当前收款公钥、用途及有效代次。用户可用数字收款号或公钥作为收款输入，交易签署前须解析并绑定实际资产账户，对已撤销或出现歧义的绑定拒绝付款。原生隐私支付继续使用原隐私交易合同，公开收款号和 UCA 的关系不应写入公开支付记录。

节点设备授权可用以下只读命令复核。入参使用已有安装配置、当前独立验证状态、运营者身份及真实节点的原始 1,952 字节 ML-DSA-65 传输公钥。输出记录原链终局、状态根、设备摘要和授权代次，设备实际持钥由后续认证会话验证。

```text
novovm-native-client <installed-profile> check-uca-network-device <profile-sha256> <uca-identity> <raw-transport-public-key>
```

数字收款号的链上签发、索引、独立验真和结算接入仍需原链启用相应规则。现有注册证明、NOVONET 设备证明、聊天授权和地址公告只能证明各自用途。

## 注册提交和查询

使用与客户端固定链域一致的 ML-DSA-65 根钥签署 `UcaRegistrationIntentV1`。意图包含 `chain_id`、`genesis`、`identity`、`primary_key_ref`、`valid_from_height` 和 `valid_until_height`。高度下界包含，上界排除。签名及签名上下文随原生 `NUIR` 请求验证。

```powershell
novovm-native-client client-config.json submit-registration request.nuir
novovm-native-client client-config.json registration-status request.nuir
```

SDK 使用 `NativeApplicationClient::prepare_uca_registration`，状态读取使用 `Query::UcaRegistration { request_hash }`。请求哈希是完整签名文件的 SHA-256。超时重试用原始签名文件创建新的传输请求。传输层 `Delivered` 表示节点侧收到对象，客户端继续查询开户状态。

| 原生查询结果 | 含义 |
| --- | --- |
| `Received` | 当前询问的节点将该签名请求保留在内存队列。 |
| `Verified` | 节点完成了一次签验和父状态执行检查。仍等待共识与发布。 |
| `RetryQueueFull` | 节点的 16 个在途槽已占满。本次未排队。在有效期内退避后重试原请求。 |
| `RetryVerification` | 父状态执行检查失败或执行所有者当前不可用。先查询当前身份和高度。对于原签名仍有效的临时失败，退避后用同一文件重试。 |
| `OutsideValidityWindow` | 节点当前候选高度超出签名窗口。客户端根据当前高度判断继续等待或重新签署。 |
| `IdentityAlreadyRegistered` | 签名不同的同一身份申请在节点队列内竞争，其中一份已发布。查询链上的当前 UCA 身份。 |
| `Finalized { height, block_hash }` | 节点从通过校验的已发布归档索引到该请求。 |
| `NotRecent` | 节点未保留该请求的状态。查询链上的身份和当前高度，再决定重试。 |

被询问节点通过认证会话返回它观察到的发布详情。终局证明由客户端独立核验。近期结果投影有界，冷启动从原归档重建已发布记录。应用可用 `Query::UcaIdentity { chain_id, genesis, identity }` 读取当前身份，获得发布高度、状态根、身份状态和根钥引用。队列在途及退避提示只属于服务该请求的节点。共识候选沿原生 V5/V6 业务规则，每个区块最多执行一笔开户。开户请求不获得资产花费权限。

## V8 首次授权位置号

NOVOCHAT、ASAS 和 ACODE 使用同一个 UCA 根身份。客户端本地创建或恢复根钥，向原生注册入口提交根钥签名的 `NUIR1`。终局执行将根身份、注册意图摘要和号码映射一起写入状态。客户端在首次确认后保存数字号和原身份标识，应用授权与更换设备沿用这次注册的位置。

| 项目 | 规则 |
| --- | --- |
| 首次授权高度 | 注册交易首次执行并终局的原链高度。创世清单内的身份取高度 0。 |
| 块内序号 | 从 0 开始，在终局区块的有序原始交易中计数。创世身份采用经认证清单中规范化身份名的字节排序。 |
| 十进制编码 | `1`、两位序号宽度、十进制高度、十进制序号依次连接。若结果恰为 12 位，在首位 `1` 后插入 `00`，保留原有全部 12 位号段。高度 22 的第 0、1、10 号位置分别是 `101220`、`101221`、`1022210`。 |
| 客户端数据类型 | JSON 的 `uca_number` 使用十进制字符串。支持完整 u64 高度、u32 序号，前端应原样保存和展示。 |
| 老身份 | 有原号的身份保留原号。旧身份尚无号时，由持钥人签署 `NUIR3`，验证首次注册证书及注册回执，或验证原始创世清单中的身份和名次，在当前高度补录映射。 |
| 独立验真 | 在本地钉住的原链终局锚验证两个方向的映射。注册和设备登录分别使用所需的 Halo2 授权声明，声明和两个映射必须落在同一终局状态根。应用登录另验会话挑战、设备持钥和当前终局授权。 |

旧设备只保留根身份标识和原钥时，可以用 `novovm-native-client client-config.json origin-material <identity> auto` 找回开户材料。知道原高度时可将 `auto` 替换为十进制高度。查询先查原始创世名单，再用旧身份创建时间定位原始注册。有需要时在已确认区块的状态树上二分查找该身份第一次出现的位置。客户端用已固定的安装配置和原始回执或创世清单复核结果，再由持钥人签署补号请求。查询只需身份标识。

查询入口 `UcaOrigin` 接受根身份或首次位置，返回节点观察到的登记；身份决策使用可携带的证明。首登的确认反馈以 `UcaRegistration` 的请求哈希跟踪。队列饱和返回 `RetryQueueFull`，调用方保留并重试原签名请求；终局后在其他入口重提仍可核对同一身份和号码。

原链改用 V8 前须以原验证者和原链终局父块审阅并批准目标语义版本 8，以及相应业务程序、效果契约和收据编码，保留既有历史和所有授权。测试网域的信任锚与证据仅供复现实测。

### 客户端注册和登录

首次创建身份时保存本机签名请求，按原入口提交并查终局。若用户已有 UCA，认证时使用原身份、为本应用签署的设备授权和当前设备的持钥挑战。在两种路径中，应用都自行选定原链配置、身份、应用及设备，并在本地检查终局证书、状态根、当前授权和本次挑战。

```text
novovm-native-client <client-config> submit-registration <signed.nuir>
novovm-native-client <client-config> registration-status <signed.nuir>
novovm-native-client <installed-profile> prove-uca-origin-mapping <profile-sha256> <mapping-review> <review-sha256> <mapping.proof>
novovm-native-client <installed-profile> verify-uca-origin-mapping <profile-sha256> <mapping-review> <review-sha256> <mapping.proof>
novovm-native-client <installed-profile> prove-uca-origin <profile-sha256> <authority-review> <review-sha256> <decimal-number> <authority-and-number.proof>
novovm-native-client <installed-profile> verify-uca-origin <profile-sha256> <authority-review> <review-sha256> <decimal-number> <authority-and-number.proof>
```

`mapping-review` 指定验真高度和根身份，可选 `origin` 固定预期的首次授权高度与序号。首次发现时省略 `origin`。历史注册和永久号码映射的审核省略 `max_age_ms`。单独号码映射的对象为 `NVUCAM02`，注册或设备授权组合证明为 `NVUCAN02`。L3 可以传递两种对象。签署挑战的私钥保存在客户端，应用把验真的设备授权绑定到本次随机挑战及具体会话。离线验证可以确认所持证据对应高度的状态。当前设备授权需要与本机已独立同步并复核的最新终局头匹配。

登录可复用同一份仍满足策略的授权证明，应用每次登录都要求新的设备持钥挑战。持续使用同一个 `InstalledUcaAuthority` 可复用一次已通过的 Halo2 校验。缓存绑定原证明摘要、精确声明、终局块和状态根，每次仍核对终局头、本地已知的更新高度、适用的正式授权策略和数字号映射。凭据变动后重新做密码学校验。客户端冷启动需要独立验证一次。

V8 客户端可用 `prepare_uca_registrations` 在原认证 UDP 通道承载多条各自签名的请求，每条按请求哈希跟踪终局。登记缓存按节点实际 CPU 并行度、执行配置和现有保留预算计入字节。队列饱和可重试同一份签名原文。节点使用同一已确认父块预检不同身份，按满批完成时的实际吞吐调整批量。较大的预检批失败时先缩批，仍有冲突的最小组逐条验证。

### 四节点隔离记录

4 台客户端提交 17 个不同身份，均在 H6–H14 终局，实际出现 8 个双注册区块。首个区块内的两位分别取得 `10160`、`10161`。一个请求收到可重试的队列饱和状态，一个客户端在 256 ms 等待后以原签名重试，终局后重提仍返回同一块。停止轮询原提议者后，3 号的第 0 轮切换到 2 号的第 1 轮。该场景故意包含断联、超时和逐个查询，17 笔的客户端观察速率为 1.128 笔/秒。

V6 下 H2 首次注册的身份在 H4 经持钥补得 `10120`，H3 已授设备权限逐字段保留，H5 原子换机及冷恢复后仍持同号。创世成员随后经签名清单和持钥认证在 H15 补得 `10100`。创世时间比测试时钟早两小时，H5、H14 的经认证区块时间分别比客户端观察时刻早 624、3598 ms。请求摘要、终局块哈希、交易下标和观察毫秒数见[逐笔记录](../artifacts/audit/native-uca-origin-v8-20261129/observed.json)。

本次 [Windows 客户端离线复核包](../artifacts/audit/native-uca-origin-v8-20261129/verify-only.zip) 包含 H5 换机授权和 H14 注册的两类证明、公开配置与原始结果。包 SHA-256 为 `d9c5479e52291ed7d57d540bf30a0dae4fed61be87d619aa5911cc726c086ce3`。H14 证明绑定的注册实际发生在 H13 的位置 1，号为 `101131`。四份证明均经两名认证发送方传输并在空存储验证端复核。NOVOCHAT 的 Rust 消费端在 Windows 隔离环境实测，E 端应用界面与实际设备持钥挑战由 E 联调另行验收。样本的登录检查点到北京时间 2026-11-29 07:24 到期，届时可重新在隔离链生成新鲜证明。

同批 CUDA 实测使用 RTX 4060 Laptop GPU 和 AOEM `4ee624ad`。单独运行 Windows CLI，H5 换机设备的组合凭据生成耗时 42.187 秒，H14 注册的组合凭据生成耗时 48.219 秒。两件凭据在客户端冷启动独立验证分别用时 18.766 秒、17.531 秒，公开号码映射单独冷启动核验约 2.4 至 2.5 秒。上述时间包含所选命令的完整进程开销。压缩包中的原始日志保留各 Halo2 阶段与 CUDA MSM、FFT 计数。

最终客户端在两个独立空缓存重验 H5 号码映射和 H14 注册组合证明，耗时 2.437 秒、15.907 秒。另一条隔离链的 H2 注册材料经同一客户端核验后可导出 ASAS 持有者待签文件。变更原号、原意图、块内位置或签名时窗均被拒绝。[最终客户端结果与历史补号样本](../artifacts/audit/native-uca-origin-v8-20261129/final-client.zip)

### 复核命令

使用独立的 `NOVOVM_UCA_TEST_EVIDENCE_ROOT`、`LOCALAPPDATA` 和 `NOVOVM_UCA_PROOF_TEST_OUTPUT`，连接本机回环的四个临时 UDP 端口。`NOVOVM_AOEM_TEST_LIBRARY`、`NOVOVM_AOEM_DLL`、`NOVOVM_UCA_NATIVE_TEST_LIBRARY` 指向同一份已核定 DLL，`NOVOVM_UCA_NATIVE_TEST_LIBRARY_SHA256` 取其独立核对的 SHA-256。两轮 V8 的[服务端原始输出](../artifacts/audit/native-uca-origin-v8-20261129/service-results.zip)分别保留了可携带证明所用的链和最终源码复跑的链。

```text
cargo test --locked -p novovm-protocol --lib
cargo test --locked -p novovm-node --features iroh-transport --lib actual_uca_origin_batch_registration_and_login -- --ignored --nocapture --test-threads=1
cargo test --locked -p novovm-node --features iroh-transport --lib actual_numbered_uca_registration_login_and_recovery -- --ignored --nocapture --test-threads=1
cargo build --locked -p novovm-node --features iroh-transport --bin novovm-native-client
```

### 10,000 笔每秒目标压测

本机四个独立验证者、四个原生 UDP 客户端和全新隔离库。每场预先独立签署 10,000 份不同的 ML-DSA-65 注册请求，按 1 秒投放计划排入发送队列，并观察 24 秒。终局计数取四个节点都已发布的高度，并逐块核对归档原文散列。

| 路径 | 第一秒 UDP 完成 | 第一秒终局 | 24 秒内终局 | 首笔终局 |
| --- | ---: | ---: | ---: | ---: |
| 单笔对象、逐条预检 | 96 | 2 | 136 | 0.967 秒 |
| 每对象 16 笔、有界并组预检 | 256 | 0 | 356 | 8.581 秒 |

两条路径均未通过 10,000 TPS 验收。批量路径增加了观测窗内的终局量，首笔终局时间也增加。两项改动一并对照。畸形签名和同组有效签名的隔离检查通过，切换提议者、原签名重试和旧身份换机回归通过。

同一份实际换机授权凭据的 Windows CPU 冷验真为 13.548 秒，持续复用安装客户端会话时为 0.423–0.662 毫秒。这是凭据校验计时，应用设备挑战单独发生。

AOEM 的 Vesta 专项原生 CUDA 使用 SPPARK Pippenger。用 H2 终局注册的同一输入比较，旧电路执行器冷启动生成并自验为 31.453 秒，复用上下文为 19.774 秒。RTX 4060 Laptop GPU 的新切换线和有界密钥缓存冷启动为 32.476 秒，两次热态为 18.567 和 18.487 秒。新方案的冷启动样本仍需继续优化。这个执行器计时不包含节点终局、状态见证导出和传输。独立 CPU 验证器也通过了新 CUDA 路径导出的凭据及篡改拒绝。

复测入口为 `cargo test --locked -p novovm-node --features iroh-transport --lib actual_uca_registration_target_rate -- --ignored --nocapture --test-threads=1`。隔离环境取值沿用上文。以 `NOVOVM_UCA_LOAD_CHUNK_ROWS` 选择每个原生输入对象中的签名数。正式代码默认保留单笔客户端函数。[结构化实测记录](../artifacts/audit/native-uca-performance-20261129/observed.json) · [原始输出](../artifacts/audit/native-uca-performance-20261129/isolated-results.zip)

## 历史 V7 普通号与正式登录时间

V7 沿用原设计中供普通用户免费注册的 12 位号段 `100000000000` 至 `199999999999`。应用面向用户展示数字号。原始身份 ID、ML-DSA-65 主钥引用和每个设备的授权代次分别用于密码学核验。[历史号段分配表](../docs_CN/UNIFIEDACCOUNT/SVM2026-REFERENCE-2026-03-07-v2/docs-CROSS-CHAIN-ARCHITECTURE.md#号段分配规则)

- 新注册继续提交持钥人签署的原始 `NUIR1`。V7 在同一状态变更中登记身份和两条永久映射，并在 `NUIE2` 执行回执中写入数字号。同一原链的验证者从同一父状态选择下一个可用号，已绑定和历史数字身份占用的号会被跳过。
- 已有 UCA 使用原身份当前有效主钥签署 `NUIR2` 补号请求。受保护的签名入口为 `--sign-number-claim`，请求要带 `"operation":"claim-uca-number"`，提交和状态查询沿用上方注册命令。补号只写号码索引与分配器。旧身份、历史设备授权和主钥绑定继续从原记录核验。
- 注册终局后可以用 `Query::UcaNumber` 获取数字号或按号查身份。查询是发现入口。客户端用自己期望的链、创世、身份和受信检查点，调用 `verify_number_mapping` 核对同一终局状态根上的两个方向，取返回的数字号。一个节点报告的数字不会单独触发注册成功。
- 导出和离线核验使用 `prove-uca-number-mapping` 与 `verify-uca-number-mapping`，参数顺序为安装配置、子命令、配置 SHA-256、review 文件、review SHA-256、证明文件。review 提供 `chain_id`、`genesis`、`height`、`identity`，历史号码验真可省略 `max_age_ms`。首次发现可省略 `number`，已有期望号码时可固定它。转交两种号码证明可调用 `uca_number_proof::prepare_transfer`。
- 注册凭据或设备登录授权可使用 `prove-uca-number` 与 `verify-uca-number`，在证明文件参数之前传期望数字号。双方按相同终局根验证原生 Halo2 身份或授权证明及两条公开号码路径。登录时应用还要校验本次设备签名挑战；号码映射本身仅用于确认身份号码。
- 客户端超时后重发完整的原签名。近期请求投影有界，遇到 `NotRecent` 可用永久映射证明确认结果。换机通过原 UCA 的设备授权更新，后继设备对同一身份和号码重新核验授权代次。
- V7 出块时由提议者选择 UTC 毫秒，验证者核对该时间严格晚于认证父块，再检查首次为该值投票时的本地时钟窗口（过去 60 秒、未来 5 秒）。带有效前轮 prevote 法定证明的同值可按原共识规则续投。已终局历史按签证时间回放。客户端继续检查受信检查点和头的年龄；只有过期头时需要取得更新的终局证明。静默链上的真实新授权、续约或换机可推进终局高度。

原链启用 V7 需要以当前已认证父头准备 `--target-semantic-version 7` 的业务激活证书，保存前次业务激活证书及其法定签名，让原验证者审阅同一父根和规则承诺。原历史采用当时的规则。

### V7 在原生四验证者上的隔离结果

在 Windows 的 4 个独立 RocksDB 与真实 UDP 会话上执行 `cargo test --locked -p novovm-node --features iroh-transport --lib actual_numbered_uca_registration_login_and_recovery -- --ignored --nocapture --test-threads=1`。链号 781，沿隔离链自己的 V6 历史升级。原身份在高度 2 注册，高度 3 授权，高度 4 补得 `100000000000`。程序逐项比对原身份记录和授权字段，高度 5 换机及高度 22 冷启动后均保有同一号码。

4 个独立入口客户端向单入口并发提交 17 个新身份，初次饱和 1 笔；重试后 17 笔在高度 6 至 22 全部确认，对应互不重复的 `100000000001` 至 `100000000017`。一端实际等待确认超时 262 毫秒后重发原签名，终局后又从不同客户端重送，获得原块回执。提议者由节点 0 的第 0 轮切至节点 1 的第 1 轮。包括主动制造积压和换轮在内，整组观测速率 0.837 笔/秒。高度 5 和 22 的认证区块时间在观测时分别距本机 UTC 809 和 4750 毫秒，创世时间已早逾两小时。

另一次全新四库运行导出了两份公开映射证明和两份绑定原生 Halo2 的证明，均用空验证目录通过，并拒绝错号、错身份、篡改和过期。两名经过认证的 UDP 供应端分别传给独立接收端，四份对象验真成功且错误号码全部拒绝。

| 证明 | 高度 | 数字号 | 组合证明字节 | SHA-256 |
| --- | ---: | ---: | ---: | --- |
| 换机后当前设备授权 | 5 | 100000000000 | 79,897 | `9cdc52a8cff43dbcdb06ebc9b37b529bb3ae8ff92bf9364d8786cd18414508ce` |
| 新注册身份 | 22 | 100000000002 | 114,361 | `b575e38410f3a69a0477f2301b1c6ca8e6cdb2733285f26041d928d7945aa199` |

## 客户端接入契约

NOVOCHAT 首装登录和注册、ASAS 端的授权接入、ACODE 用户端接入都要使用同一个 UCA 身份。UCA 是身份。NOVOCHAT 的联系人、通信钥和消息加密，ASAS 的服务授权，以及 ACODE 的项目和工具审批各有独立用途。客户端可以据以下接口实现状态机和界面。正式接入的验收还要求后文的终局证明和真机闭环。

| 操作 | 现有原生接口 | 客户端验收条件 |
| --- | --- | --- |
| 本地创建 | `UcaRegistrationIntentV1` 和 `AoemExecFacade::sign_uca_registration_v1`。新注册身份为 `uca:` 加根公钥引用的小写十六进制。 | 在本机受保护地创建或恢复 ML-DSA-65 根钥，另建设备用途钥。根钥用于身份及授权管理。 |
| 提交及重试 | `NativeApplicationClient::prepare_uca_registration`，随后用 `Query::UcaRegistration` 按签名原文的 SHA-256 查询。 | 在等待期间持久保存原签名请求及哈希。传输超时、换入口、进程重启都沿用同一签名原文。过了签名窗口先核对身份状态，再决定是否重签。 |
| 确认注册或恢复已有身份 | `Query::UcaIdentity` 按固定链域和 UCA 查询。 | 独立核验终局根上的 Active 状态及本地根钥引用。普通设备登录优先使用已有授权的设备钥。恢复原根钥用于重获管理权，已有身份沿原身份继续。 |
| 授权、撤销及换机 | `prepare_application_grants`，按 `command_id` 查询 `UcaApplicationCommand`，按完整选择器查询 `UcaApplicationGrant`。 | 独立核验同一终局状态的授权详情。首次授权预期代次用 0。更新、撤销及换机使用已核验的当前代次。换机要核对同一根上的旧设备撤销、新设备生效。 |
| 持钥登录 | ASAS 已有 [原生会话挑战](../plugins/asas/service/docs/UCA-LOGIN.md)。共享授权元数据由 `ApplicationGrantViewV1::permits_device_at_observed_height` 检查。 | 会话接收方核对本端预期的链域、UCA、应用、服务、设备、授权代次，并核验独立终局证明及设备对一次性挑战的签名。设备公钥派生的用途引用必须与授权一致。 |

- 当前返回的 `Finalized` 是节点从其发布记录给出的状态。与 `UcaIdentity`、`UcaApplicationGrant` 一样，用于查询和提示。客户端应保留“等待证明”的状态，直到获得自身可以核验的证据。节点回报和传输超时都可作为换路径或退避信号。
- 新设备若没有授权，须由 UCA 根钥签署相应设备授权。持有设备钥只证明设备控制权。系统生物识别可解锁本机受保护的钥匙，当前节点契约没有规定跨平台助记词派生或根钥恢复格式。需要跨平台恢复原身份时，必须复用同一已验证的根钥恢复规则。
- 原链批准并激活 V9 后，用户不设置设备授权截止时，首次授权和原子换机的签名命令使用 `APPLICATION_GRANT_NO_EXPIRY`（线值 0）。有限期授权继续执行原来签署的高度。单次签名命令的提交窗口仍由 `valid_from_height` 和 `valid_until_height` 限定。应用通过 `InstalledUcaAuthority::supports_persistent_device_grants_at_latest_finalized` 核对最新独立验证的业务规则，配套 AOEM 从终局状态页验证无截止值、授权起始高度、设备及代次。
- Windows 桌面客户端可在同步正式安装 profile 后运行 `persistent-uca-device-grants <profile-sha256>`，以独立验过的最新终局判断是否可创建无期限授权。已签 NUAP 通过 `submit-installed-application <profile-sha256> <signed.nuap>` 沿签名发现发送至原验证者。发送结果不明时，保存原文件并通过 `installed-application-status` 查询同一笔。节点返回的状态需要与独立核验的终局及用途授权证明对照，才能用于设备接入。
- 不投票的完整执行节点可给 `follow-execution` 提供 `NOVOVM_LOCAL_FINALIZED_ROW_ARCHIVE`。该变量指向节点可读的绝对目录，文件名为 20 位十进制区块高度加 `.row`，文件内容是该已终局区块的唯一原签交易。节点先独立验终局头和原共识，再用原执行器核验候选承诺、状态根和回执根；已验证结果才落盘。没有对应原件的高度继续使用原归档取件。这个入口只消费本机原件，普通读服务的授权范围不变。
- 完整执行节点会在现有定位查询的容量内一并发现原链验证者，使用认证连接试取正文。若连接失效或来源无权返回正文，节点按已有候选换源规则继续，并在本进程内用已收偏移和正文摘要继续下载。来源不支持该摘要时，只有它确实返回了新的首段，才丢弃旧片段重取。同一正文仍须通过独立终局和原执行器验证。
- NOVOCHAT 客户端使用自己的应用和服务标识，设备钥须绑定到实际通信会话的持钥身份。ASAS/ACODE 使用原 ASAS 选择器和会话挑战。服务端和客户端须各自固定用途，不能把对方提交的用途标识作为本地信任策略。引擎凭据和项目授权留在各自的原所有者处。
- 现有 ASAS 查询适配器在固定节点上核对同一发布头和回滚边界。它可以联调选择器、设备挑战与撤销处理。正式接入的授权决策要由下面的独立验证链路承接。NOVOCHAT、ASAS、ACODE 的客户端产品接入分别验收。

## 终局证明与发布条件

原链终局证明路径继续适用。AOEM 的产品集成遵循 [统一代数语义](https://github.com/AOEM-Core/AOEM/blob/89414f921edf002a6fa672e44e60cbf83487a51e/docs/ffi/AOEM-UNIFIED-ALGEBRAIC-SEMANTIC-SURFACE-2026-06-13.md)。AOEM 通过统一语义 `compute.zk.uca_authority_v1` 生成和验证 UCA 专用 Halo2 IPA 证明。客户端对接方式和隔离验证范围见下文。AOEM Windows 候选源版本 89414f92 已包含 [停用旧私有成员证明的修复](https://github.com/AOEM-Core/AOEM/commit/1377cd1e7c1d43a4bf81cb16a169319772cf3e84)。UCA 必须使用与原生 SHA-256 Patricia 状态承诺及授权规则一致的可独立验证证明关系。以下是接入必须满足的条件。

1. L2 在原 UCA 执行和状态承诺上生成证明。注册证明至少绑定被验证的链域、终局状态根和所需的身份声明。设备授权证明还必须约束授权用途、设备持钥引用、代次、有效窗口、撤销和身份有效状态。应用选择器的公开字段由所需的披露策略决定。需要隐藏的身份或授权数据留作见证，生产端不得通过返回原始身份记录或其他状态叶替代隐私证明。
2. L1 最终性验证复用原链信任锚、有效验证者集合、区块头和最终性证书。客户端核验得到的状态根必须与应用证明绑定的根完全一致。证书须沿已有链规则验证。取证节点、转发节点和挑战发起方均可更换。
3. L3 使用原 NOVONET 承载证明对象。L4 在本地从固定信任锚验证终局状态，再验证 UCA 声明和设备挑战。验证方分别检查错误链域、错误根、错误用途或设备、旧代次、撤销、挑战重放和证据篡改。结果必须区分证据不可用和授权未通过，并在权限判定时拒绝两种情况。
4. 离线可验证证据在锚定高度的有效性。长效设备授权的当前核验使用本机已独立复核的最新终局，并保持高度不回退。同步后沿该终局核对撤销和换机代次。旧证明记录的是其锚定高度的授权，其中的状态证据无法反映后续撤销。
5. 发布测试须用实际 AOEM 和原链隔离验证：同根证明可从不同提供者取得并离线验真，注册、授权、撤销和换机分别有可复核结果。使用真实客户端验收新身份注册、已有身份登录、换机及旧设备拒绝。并发吞吐单独按稳定负载统计终局成功量、延迟、背压与故障恢复。现行每区块一笔注册与 16 个本地在途槽是当前实现约束，前述隔离结果用于验证正确性和恢复。


## UCA 便携证明隔离记录

客户端使用 `NVUCAP02` 封装原链终局头和 AOEM 的 `AUCAZK01` 证明。生成端从原有状态节点缓存取得证明见证。验证端使用自己的安装配置、SHA-256 固定的 AOEM 库及独立持有的父锚核验终局签名，再从认证过的头和本地应用请求构造电路公开输入。双方使用相同的原生 SHA-256 Patricia 状态根。

依赖方生成的 `review.json` 含正数 `height` 和 `claim`。注册时使用 `Registration` 和自己原先签署的 `UcaRegistrationIntentV1`，可省略 `max_age_ms`。设备授权使用 `DeviceGrant`，其中 `selector` 绑定链域、身份、应用、服务和设备，`revision` 是预期授权代次。长效设备授权省略 `max_age_ms` 时，证明须匹配本地独立同步并复核的最高终局头。只有明确采用证据年龄的正式角色策略才需填写该字段。应用应独立取得安装配置和审核请求的 SHA-256。下列命令的最后一项分别是要新建的输出文件和收到的证明文件。

```text
novovm-native-client <installed-profile.json> prove-uca-authority <profile-sha256> <review.json> <review-sha256> <proof.nvucap>
novovm-native-client <installed-profile.json> verify-uca-authority <profile-sha256> <review.json> <review-sha256> <proof.nvucap>
```

- 生成端使用已有的 `sync-state` 与已认证本地头。验证端仅需独立认证的紧邻父头或从本地信任锚到该父头的头历史。已有缺口可在联网时通过 `sync-chain` 补齐。离线验真可在另一进程完成。
- 应用进程可调用 `InstalledUcaAuthority::open(profile, sha256)` 并复用其 `verify(&review, &bytes)`。同一上下文复用公开参数和校验密钥，每次仍核对证明、用途、终局头和适用的正式授权条件，并记录本进程通过的当前授权最高终局点。跨重启的高度下界由客户端持久保存的已认证头或安装配置中的最低终局检查点提供。
- `prepare_uca_authority_transfer` 和 `verify_transferred_uca_authority` 通过既有 NOVONET 应用通道传递、重组和验证对象。文件或其他应用载体可以把同一对象交给 `verify_uca_authority_object`。原始状态页、旁支叶值和签名私钥由原所有者保管。公开对象会暴露相关分支承诺、页数和部分字段的编码长度。
- 返回的 `proof_scheme` 为 `aoem_native_uca_halo2_ipa_v1`。验证方检查认证区块的高度、适用的终局策略，以及本地声明和证明的一致性。当前授权还会拒绝已知头回滚。旧设备授权在换机后的根上失效。客户端离线期间获知后续撤销的时间取决于它何时取得更新的终局头。
- NOVOCHAT 首次注册先走上述原生提交与重试，再验注册证明。已有身份登录时核验该设备当前授权，并要求设备对绑定本应用、服务、会话的一次性挑战签名；服务端验证签名、用途、设备钥引用和防重放后才建立会话。ASAS 与 ACODE 沿各自的用途和挑战协议接入。
- `NVUCAP01` 是历史 RISC Zero 诊断格式。当前客户端只接受 `NVUCAP02`。固定的 AOEM 库需同时支持原链 ML-DSA-65 和原生 UCA 统一语义。Windows 机器的隔离时延只描述该设备的一次操作；注册终局吞吐、手机端验证和应用登录需分别实测。

## Windows 原生 Halo2 隔离结果

2026-11-29 在 Windows 单机四验证者隔离链 781 上完成原生 UCA 证明联测。使用 AOEM `cb4d2e23` 的专用电路和同一客户端 DLL 核验原链格式的 ML-DSA 终局签名。注册和换机后的授权分别在高度 2、4 生成，随后由两个没有状态页的独立客户端进程验真。改变声明、改变证明、翻转终局签名和超过本地新鲜度窗口均被拒绝。两份证明、验证者公钥、父锚、声明、SHA-256 和逐项验证输出见[隔离验收记录](../artifacts/audit/native-uca-halo2-20261129/qualification.json)。

| 验收项 | 注册（高度 2） | 换机后新设备授权（高度 4） |
| --- | ---: | ---: |
| 完整对象（含终局头） | 64,805 B | 62,035 B |
| 自动选 CUDA 的生成命令 | 66.873 s | 64.374 s |
| 新客户端进程离线验证 | 18.878 s | 19.919 s |
| 复用上下文后的 SDK 验证 | 603 ms | 492 ms |

复测使用 `cargo build --locked -p novovm-node --features iroh-transport --bin novovm-native-client`，然后运行 `cargo test --locked -p novovm-node --lib --features iroh-transport actual_native_v2_existing_chain_uca_activation -- --ignored --nocapture --test-threads=1`。把 `NOVOVM_AOEM_TEST_LIBRARY` 和 `NOVOVM_AOEM_DLL` 指向经验证的节点运行库，`NOVOVM_UCA_NATIVE_TEST_LIBRARY` 和 `NOVOVM_UCA_NATIVE_TEST_LIBRARY_SHA256` 指向本地认可的证明库及其摘要，`NOVOVM_UCA_NATIVE_TEST_CLIENT` 指向本次编译的客户端。`NOVOVM_UCA_PROOF_TEST_OUTPUT` 和 `NOVOVM_UCA_TEST_EVIDENCE_ROOT` 应分别指向本轮新建的隔离输出和存储目录。支持 `AOEM_HALO2_PUBLIC_PARAMS_DIR` 提供经 AOEM 固定摘要核对的公开参数。归档 profile 有明确到期时间；重新验证当前授权应生成新终局证据。

### 用真实应用签署隔离注册

运行上述四验证者用例时，可将 `NOVOVM_UCA_EXTERNAL_REGISTRATION_DIR` 设为一个尚未创建的绝对目录。用例走完并发开户、换机和冷恢复后，在此目录写出 `domain.json`，含本轮实际链域、已认证的父锚、验证者集合哈希和待受理高度窗口。应用在自己的设备上核对这些字段，用本地受保护的身份钥签署 NUIR。交接方核对完整请求的 SHA-256，并在同一目录原子重命名为 `registration.nuir`。签名等待窗口为 15 分钟。

四个验证者通过原生应用通道处理该请求。`published.json` 给出原始请求摘要、确认高度、块哈希和状态根，并记录从开始提交到观察到准入及四个验证者发布的耗时。使用 `NOVOVM_UCA_NATIVE_TEST_LIBRARY` 和 `NOVOVM_UCA_PROOF_TEST_OUTPUT` 时，`consumer-registration-installed` 包含本地生成及独立验证客户端所需的输入。指定 `NOVOVM_UCA_NATIVE_TEST_CLIENT` 后，用例还会实际调用客户端生成证明、离线验真并拒绝变更后的注册声明。跨设备交接只传所需的公开证明、可信锚与预期声明。签名私钥及生成证明用的私密状态页留在原设备。

## 原链激活前置

在原创世与原验证者集合上取得共同已发布父锚，独立验证完整头证明、父区块、决策承诺、状态根、回执承诺和状态版本。使用对应候选对同一激活高度和业务指纹生成评审载荷，按原验证者集合签名权重取得所需原签名审批。为每个验证者准备同源节点与匹配 AOEM，确认原库恢复、签票继续及相同激活配置，再按获准窗口切换。同一激活高度前，旧配置继续执行此前业务规则。

## Windows 隔离实测

执行 `cargo test --locked -p novovm-node --lib actual_native_v2_existing_chain_uca_activation -- --ignored --nocapture --test-threads=1`。四个原生验证者实例在一台 Windows 主机的一个测试进程中运行，使用各自的 RocksDB、验证者钥和实际 localhost NovoRUDP/ML-DSA-65 路径。四个入口客户端持有独立的传输钥。使用 Rust 1.94.0、`RUST_MIN_STACK=33554432`，`NOVOVM_AOEM_DLL` 和 `NOVOVM_AOEM_TEST_LIBRARY` 都指向仓库 Windows 测试候选 `artifacts/runtime-candidates/native-transport-mldsa65-20261103/windows/aoem_ffi.dll`。

- 17 笔独立申请，1 笔首次饱和，退避重试后 17 笔确认。满队列时重发一份在途签名保持原请求状态，并得到同一份最终回执。发布高度 5 至 21。按首轮提交开始到已发布查询答复计时，P50 13,831 毫秒、P95 17,649 毫秒，17 笔合计 0.952 笔/秒，包含停提议者和排队时间。
- 高度 5 暂停验证者索引 3 的第 0 轮提议者，保留其余 3 个验证者。索引 0 接任第 1 轮，原提议者未恢复前其余验证者发布了高度 5。原提议者恢复后四个存储在高度 21 对齐发布头。冷重开后四个验证者返回相同链头和同一原始请求回执。
- 同身份两份不同签名申请同时入队，只有一份在高度 2 发布，另一份返回 `IdentityAlreadyRegistered`。高度 22 拒绝以 22 为排除上界的原签名。
- 定向查询协议 25 项通过。隔离用例 1 项通过，耗时 26.64 秒。首轮失败由测试名称格式误带 `0x` 引起，根钥校验按原规则拒绝，修正后重跑通过。

AOEM DLL SHA-256 `1b764a36c1f782425237d40446d4ea827f56a66fb341b870855d84c15acdce50`。本次测试运行文件 SHA-256 `8ab88a9afc17e782b1a231622066e1df6350fa244cef0ba7de5edd88be401513`。本地完整测试 stdout/stderr 文件 SHA-256 `0289858ad0026aaac86d37c24ded8e0e20dfd87e6fa8dd8de53b66c0dfd0b88c`。逐请求原始测试输出见 [注册隔离测试记录](../artifacts/audit/native-uca-registration-20261128/registration-observations.txt)。编译时同一工作区保留了其他会话进行中的改动，测试文件摘要仅标识本次运行的产物。原链现役实例及其库未参与本次实测。

## 应用授权、撤销与原子换机

`NativeApplicationClient::prepare_application_grants` 提交根钥签署的 `SignedApplicationGrantV1`。每个授权范围由 `chain_id`、`genesis`、UCA `identity`、`application`、`service`、`device` 共同确定。命令同时绑定根钥引用、预期授权代次和命令有效高度。应用使用自己的固定用途标识和服务标识，使用设备通信公钥对应的用途钥引用。

- `Authorize` 建立或按预期代次更新一项授权，记录起效和到期高度。`Revoke` 按预期代次写入撤销记录。
- `ReplaceDevice` 由 `ApplicationGrantIntentV1::into_device_replacement(new_device, new_device_expected_revision)` 生成。原选择器指定旧设备，原预期代次约束旧授权。另两项字段固定新设备和新授权代次。新设备的授权必须在执行高度可生效。节点按同一发布父根检查两项代次，成功后在同一状态变更中撤销旧设备并授权新设备。任何一项失败时这条命令无状态变更。
- `Query::UcaApplicationCommand { command_id }` 可返回 `Received`、`Rejected`、`NotRecent` 或 `Finalized { receipt, height, block_hash, state_root }`。ID 由 `ApplicationGrantIntentV1::command_id()` 计算。发布回执含旧设备授权 ID、签发者、前后代次、撤销标记及原授权窗口。命令中的新设备授权用其新选择器读取。在两次授权查询中核对相同已发布高度与状态根。
- `Query::UcaApplicationGrant { selector }` 读取当前发布状态，返回 `Pending`、`IdentityMissing`、`Missing` 或 `Present`。存在时含授权代次、撤销、授权窗口、身份状态、签发钥引用及当前身份根钥引用。ASAS、NOVOCHAT 将此读取绑定到已验证的链域和可信当前发布状态，再独立验证对应设备对会话挑战的签名。

```powershell
novovm-native-client client-config.json submit-application replacement.nuap
novovm-native-client client-config.json application-status replacement.nuap
```

原子换机使用独立的 V6 业务指纹，需要当前节点候选及对共同原链父锚的 V6 审批。以前证书绑定的 V5 仍按原业务规则验证，V5 审批签名不能用于 V6。现有评审入口针对原始 V3/V4 规则的认证父锚。如果目标链已激活 V5，继续升级前需提供接续已激活业务历史的后续变更流程。线程内的四验证者和 ASAS 组件测试证据分别对应节点发布与设备挑战，手机系统解锁和跨机登录由联调方取得真机记录。

### V6 节点隔离结果

使用同一条 `actual_native_v2_existing_chain_uca_activation` 命令，改用已核对 Windows FULLMAX 发行输入的 AOEM DLL。库摘要为 `f9e8ded21753dfd32573de7bf66da8a785120444e810ba9fa865bfa4d639fcaa`，测试程序摘要为 `92b699094ed03afb5db0d61b78b66960f356bf0777983b77ce0a754f60ebb3bd`。测试 1 项通过，耗时 33.08 秒。

- 原库在共同认证父锚上启用 V6。高度 4 的单笔换机在四个独立库同根发布。旧设备授权代次从 1 更新为 2 并撤销，新设备代次 1 生效。错误目标代次先被拒绝并保持原授权和原头，随后同一旧授权的第二份换机申请也被拒绝，竞争目标仍缺失。
- 换机命令 `2a2e1baae90604112036282b850253e4b6d9bde3e88d19745c6144e5da5a79f0`，区块 `2d010aca6d8d92a8e253738fa71573d0d50bd9a7a72bc54e806f55e89c56a623`，状态根 `825a5a15aca63b5841b13c459345781b3897d734c1e287fcc3f637112a5ebfa4`。四库冷恢复后按同一命令 ID 读回相同回执，新旧设备授权仍符合预期。
- V6 下重复通过 17/17 并发开户与饱和重试，高度 5 的第 0 轮索引 3 提议者暂停后，由索引 2 在第 1 轮接任。授权协议与其他协议单测 98 项、原子状态与冷恢复组件 1 项、V5/V6 激活证书边界 1 项通过。V5 审批在给定原规则下仍可验证，尝试以同一签名替换 V6 业务指纹时被拒绝。

完整 V6 测试日志 SHA-256 `8487db2446df4b0e1fb6fa2c6a5390abe08a6e101799fd0b474672bac576f4b6`。提取的原始测试结果见 [换机与开户隔离记录](../artifacts/audit/native-uca-registration-20261128/replacement-observations.txt)。原链使用 `novovmctl native-business-activation` 的 `prepare`、`approve`、`assemble` 核对和审批同一主题 SHA-256。现役部署及真机登录需要各自的验收窗口。

### 兼容与 ASAS 组件复验

- `cargo test --locked -p novovm-node --lib actual_native_uca_application_publication_and_cold_recovery -- --ignored --nocapture --test-threads=1` 所选用例以同一测试程序直接执行，耗时 62.79 秒。原 V4 授权、资产花费、未来 nonce 不阻塞撤销、冷恢复及重新授权通过，随后沿同一测试链由 V4 切换 V6 并完成换机。保留原 V5 审批的单测覆盖与这条 V4→V6 隔离用例分别记录。
- `cargo test --locked --target x86_64-pc-windows-msvc --release -p novovm-relay --lib --features iroh-transport,tls-transport actual_mldsa_device_login_and_revocation_gate -- --ignored --nocapture --test-threads=1` 通过，耗时 0.64 秒。使用同一 FULLMAX AOEM、真实 ML-DSA 挑战和 localhost UDP，覆盖切换前新设备无权、切换后新设备可登录、旧会话与重登被拒。授权读数由 ASAS 测试夹具提供。实际设备登录和系统解锁仍需联调方取得证据。

# A 机 Windows 桌面验收

## R21 · 2026-12-29 02:15:56 UTC · 已核包，尚未运行

按 [R21 交接](NOVONET_ASAS_ACODE_HANDOFF.md) 核对 SUPERVM aee86469、AOEM-CODE d64d5a41 对应的独立包。版本 0.6.223，ZIP 410772546 字节，解压得到 1053 个文件。下列为静态文件 SHA-256。

| 文件 | SHA-256 |
| --- | --- |
| Acode-Portable.zip | 05246f24a2679283e7044e6748532d40d9efaad4bbeb054f48ee8a01bf0c22dc |
| Acode.exe | 6000c50fda48558c38df401e2b78dc31e7004adae3001a8863bd11c773739c99 |
| novovm-asas-client.exe | 1bf308f1307c5e519d54cda1502c10c1ad97eaf9390d603c7fd6020ac2587839 |

首个阻塞在启动前。Acode.exe 的 Authenticode 状态为 NotSigned。Windows 桌面操作技能要求运行新取得的软件前由用户即时确认。原安装仍在运行，未退出或覆盖，未发送测试问题。首次登录、模型列表就绪、传输及回切、问答、恢复与历史保留均待测。未换网。此记录不作为桌面验收通过依据。

## R22 · 2026-12-29 02:42 UTC · 静态核包通过，桌面未启动

按 [bbef654b 交接](NOVONET_ASAS_ACODE_HANDOFF.md) 在独立目录解压。ZIP 410786479 字节，1053 个文件逐件与已核 ZIP 内容回读一致。包内版本 0.6.223，Windows 主程序未签名。共享目录仅提供 ZIP 和对应摘要，未另取发行清单原件复算清单摘要。

| 文件 | SHA-256 |
| --- | --- |
| Acode-Portable.zip | 56bfa10354f7dd1361c344f56e8c197ae6455f85f5f4cf1825e52523b4482d69 |
| Acode.exe | 6000c50fda48558c38df401e2b78dc31e7004adae3001a8863bd11c773739c99 |
| novovm-asas-client.exe | 309c1e1e24962f791cc3e1d16208e9f31364e7fdf9d937c0d4a9c9cf419a7f26 |

### 原安装只读观察

12 月 29 日 02:40–02:42 UTC，两个窗口仍运行原安装 0.6.223，renderer.js 摘要 0c72e2b0759a9341f1f07183b80cdab0f5d091775c0112b864b7b4477cbfe5bf 与 R8 交付一致。两窗口进程分别于 12 月 27 日 06:04:50 和 06:04:52 UTC 启动。采样时没有 ASAS 客户端进程，Acode 进程无已建立 TCP 连接或 UDP 端点，未见与 Y 的活动会话。

未找到能归属当前 R8 进程的登录或失败阶段日志。现存较早的 2feb48d3 诊断显示 12 月 27 日 UTC 03:11:02.661 asas-connected，05:11:59.640 asas-promoted 至 UDP，05:53:14.235 asas-exit。均早于当前进程，不能据此认定 R8 的断开原因，也无法确认 A 端出现 carrier-stream 后认证失败。

R21 与 R22 均保留。沿用启动前暂停条件，未操作原窗口、账号或聊天，未主动连接或发送消息。两版桌面首连、模型列表就绪、恢复、真实问答与换网均未测。

### A 端开发环境与历史认证核查 · 2026-12-29 02:49 UTC

本次未发起实网 CLI 查询。A 端 Windows 项目的 target 和 target-gate 未找到本地自编的 novovm-asas-client.exe。runtime-rebuild 的 novovm-relay、novovm-network 和 iroh 最近构建目录时间在 12 月 12–15 日，未核到 R21 或 423c0f44 双传输特性的可复用增量产物。项目盘仅余约 157 MiB，未进行大构建。未用下载件、安装件或其他平台的身份替代。

423c0f44 的 crates/novovm-relay/src/asas_client.rs 在认证路径调用 remember_authenticated_native，并有 save_locator、save_hint 写入路径。只读 capabilities 的业务语义不能保证登录过程不落盘。未确认可在不改变原档的条件下使用原配对，故保留原进程与用户数据。

现有 2feb48d3 诊断的脱敏补证（12 月 27 日 UTC）：03:11:02.661 已记录 carrier-stream authenticated，03:12:03.148 与 05:11:59.640 分别记录 UDP authenticated 并提升为主路径。12 月 29 日 02:49 UTC 未发现活动 ASAS 客户端进程或更新的对应阶段日志。没有 A 端本轮 login_begin 失败、443 认证结果或模型列表就绪时间的实测证据。R21、R22 均未启动。

### 独立 ASAS 服务 · 2026-12-29 04:51 UTC · 只读预检

按 AOEM-CODE 3595da1f 交接复核 A 端 R22。交换 ZIP 和独立目录内客户端 SHA-256 均与上表一致。随包查号程序摘要 100da3d3fc99b871a58c789e0f5876597cc38e59ad1dee56eba1fa3b3953245d，发现配置摘要 5adfa9242a387163bba1517485933d60226291145cf1822b368ce57d8bf8673e。以上均为静态检查。

首个阻塞仍是未取得运行新包的桌面即时确认。原测试账户登记记录为 finalized，已有设备档与该账户同域同号。保存的服务列表只有旧目标，已有服务公钥的 SHA-256 与新目标给定指纹不匹配。未替换绑定。该结果不能判断远端许可是否生效。

现有诊断未找到新目标记录，采样时无活动 ASAS 客户端。未发起新目标查号、设备验权、NovoRUDP 或 443 握手及 capabilities 查询，首连和空闲恢复均无耗时数据，不能判为超时或授权失败。旧窗口保持运行，未操作账户、聊天、模型、网络或节点。
### 独立服务 R22 原生查号 · 2026-12-29 05:40:30.509 UTC

复核上表 R22 查号程序、发现配置和同包 AOEM 摘要，使用原设备路径和注册态缓存，仅调用一次 resolve-uca-peer，未要求保留拨号路由。进程耗时 390 ms，退出码 1，首错为 `UCA number is not in certified state`。

本地公开证明最高 H12，缓存有 601 个状态节点，早于交接标明的服务登记高度 H24。按 423c0f44，查号先从认证状态解析目标，再加载本地传输身份。这次在前一步返回，尚未核对服务公钥，无法判定远端许可。复验前需由正式跟链入口验到包含目标的状态。

此次未操作桌面 Connect，未变更原账户或绑定。NovoRUDP、443、登录、capabilities 与空闲重连均无测量值。不能将查号失败耗时记为首连成绩。

### H24 跟链与双配置查号 · 2026-12-29 UTC

05:42:37.397 启动 R22 原生 follow-state，沿用原安装发现档和注册缓存。306.11 秒收到 verified_state H24，859 个已验节点、430 叶。仅向跟链子进程组发送 Ctrl+Break，退出码 0xC000013A，未删锁。

同一设备和同一 R22 reader 在已验 H24 上分别只读解析一次。两份原档解析后仅 seeds 不同，未改档。

| 开始 UTC | 发现档 SHA-256 前缀 | 耗时 | 结果 |
|---|---|---:|---|
| 05:47:53.999 | cc0f9b0f 原安装 | 11172 ms | 退出 1，no signed directory key authorized at the certified UCA position |
| 05:48:26.215 | 5adfa924 R22 | 516 ms | 退出 0，authorized=true，H24，号码匹配，服务公钥重算 SHA-256 与返回值及目标指纹三方一致 |

单次对照不能排除目录记录随时间变化。未保留拨号记录。未操作桌面 Connect，未签投。查号未测 ASAS 登录、载体、capabilities 或空闲重连。

### R22 原设备分服务验权 · 2026-12-29 UTC

07:06 核原账户登记 finalized，只有旧服务登记的授权文件，未见新投递或运行中的原生客户端。留存的另一个账户窗口未操作。查号与验权均用 R22 原档 5adfa924，未强制物理出口。按正式 key_ref 派生规则先复核旧服务选择器，再仅替换公开 service 字段查询新服务。

| UTC | 认证高度 | 新服务查号及公钥匹配 | 新服务 check-asas-scope |
|---|---|---|---|
| 07:08:23 | H24 | 531 ms，通过 | 203 ms，application grant missing |
| 07:08:53 | H25 | 516 ms，通过 | 187 ms，application grant missing |

07:08:30 开始跟链，12.20 秒验至 H25，863 个节点、432 叶，读进程已退出。H25 旧服务 scope 用时 218 ms，authorized=true。新服务号码许可与原设备对该服务的应用授权分属两项。当前确认缺后者。没有点击 Connect、签投、发起登录或模型请求，未测载体与空闲重连，未改聊天或绑定。

### R22 调用入口核对 · 2026-12-29 07:11 UTC

原账户主进程未运行，另一账户窗口保留。未见新授权投递文件或在途原生客户端。实包 package.json 的 main 是 apps/desktop/main.cjs，没有 bin 或 exports。asas-address.cjs 与 uca-registration.cjs 只存在于该 Electron 主进程包的内部模块表，未作为独立 Node 文件交付。无法按源码路径直接导入这两个模块。未改包、未提取执行内部授权逻辑。

workbench.js 中非空旧会话换服务可在 importConnection 前抛出 newSessionRequired。此为静态检查，未在本机触发。桌面 Connect 次数仍为 0，尚无登录或恢复计时。

### R22 跨机单次授权与原生登录 · 2026-12-29 UTC

A 端 R22 原账户，未强制物理出口。09:12:00.284 仅点击一次 Connect。09:12:06 收到 H26 证明，09:13:22 观察到首轮 follow-state 结束，09:13:25 出现一份新授权原件，点击后 98 秒界面显示 Waiting for device authorization to be finalized. No need to submit again. 09:13:40 收到 H27 证明。09:14:12 主进程记录 DesktopWorkbench.connectAccount 错误，界面显示 Choose a new session to switch services. 旧会话与默认服务未改。

09:14:58.495 独立 check-asas-scope 用时 203 ms，H27 authorized=true revision=1。新服务档与旧档使用同一设备和账户，已匹配新目标服务公钥。无需再次授权。设备授权成功不代表 ASAS 登录成功。

使用随包 novovm-asas-client（309c1e1e…）和新生成的目标服务档，通过正式 stdin capabilities 健康检查，无模型消息。下列时间从各进程启动计。

- 09:16:17.945 仅服务档，297 ms verified-record 和 native-probe，4297 ms relay-connected，5203 ms relay-quic，6391 ms 退出 1，stage=discovery。
- 09:16:57.680 同档加 --installed-directory-sha256（5adfa924…），added=0，2422 ms directory verified，5422 ms paired-selection、verified-record、native-probe 与 paired-retained，6187 ms carrier-stream，11797 ms carrier-auth 和 ASAS auth carrier login_begin queued，14312 ms 退出 1，stage=login_begin。请按 09:17:09–09:17:12 UTC 对照服务端有无收到登录与设备许可。不能从客户端判定拒绝原因。

未收到 capabilities 成功响应，未达到空闲后重连前提，首连及重连均未通过。没有再次点击、重签、重投、改网络或迁移聊天。

### 双端 H27 后 R22 实测 · 2026-12-29 UTC

C 报告 09:26:43.891 已验 H27。A 使用原设备、新目标原档、R22 随包发现配置 5adfa924 与客户端 309c1e1e。无强制出口或手填地址。前两次时间从拉起进程计，单位 ms。

| UTC | 验签公告可用 | 建流 | 载体认证 | login_begin 回复 | login_complete 回复 | capabilities 就绪 |
|---|---:|---:|---:|---:|---:|---:|
| 09:27:08.833 | 3828 | 3859 | 6797 | 21719 | 22797 | 23766 |
| 09:28:24.179 | 187 | 2156 | 6500 | 8047 | 10000 | 11156 |

两次均为 authorized-carrier-fallback，路径 relay，返回 serverNodeId，正常退出 0。第一轮开始登录至首个回复耗时 14922 ms，不能仅从客户端归因为证明计算。就绪后空闲 50 秒，主动关闭本次 IPC，退出后等 1 秒再启同档。第二轮命中签名缓存。没有观察到原生 UDP 被选中，未证明同网 UDP 不可用。此处测量独立客户端重连，不代表桌面自动恢复。

09:29:08.263 随包 DesktopWorkbench 独立空目录创建新空会话，connectAccount 使用同一已验 ref。目录验签 833 ms，载体回退连接 11590 ms，11626 ms 会话 connected=true，模型列表 1 项，ref 摘要一致，消息数 0。随后正常关闭测试工作台。未变更原默认服务与聊天，未签投、未发模型请求。三次均通过功能验证，均超过 3 秒目标。

### R22 可见窗口与 IPv6 核查 · 2026-12-29 09:31–09:33 UTC

实际原账户窗口仍为 Not connected。Configure manually 默认旧服务，Saved services 另有 Find by UCA 和 Saved Remote · UCA not verified。当前连接页没有创建空会话的入口。未再次点击 Connect，未导入、迁移旧会话或修改默认项。需在连接前提供空会话入口，或在 newSessionRequired 时允许新建独立空会话并复用已授权 ref。上轮工作台成功不等于当前窗口已连。

09:29:12 写入的目标 locator 中，IPv6 地址前八字节及全长 SHA-256 前缀、同一端点端口均与 C 的对照值相符。A 物理 WLAN 在线，IPv6 绑定为 False，IPv6Connectivity=NoTraffic，无首选全局 IPv6、无可用同前缀地址、无 IPv6 默认路由。R22 ASAS 客户端路径对应的 Public 入站规则为 UDP 和 TCP Allow，未见该程序显式 Block。无系统改动。

仅能确认公告包含目标，不能证明报文已发往该地址。目标两次成功登录均记录 temporary/preferred 和 relay，空闲有 stable/preferred 探测。早前脱敏输出未保留数字计数。桌面原日志的六条 UDP 计数均早于目标授权，不能归入本次新服务，未另发探测。

### R24 静态核验与 R22 同版客户端补测 · 2026-12-29 UTC

R24 独立解压，ZIP SHA-256 64cd5cc6b505b5b23457ac8b8b95eb427da880a759951ead0d7c141f9f214fa5，1053 件逐件与包内字节匹配。ASAS 客户端 309c1e1e、发现配置 5adfa924、原生客户端 100da3d3 与 R22 相同。工作台 connectAccount 在提供空会话回调且旧会话有消息、目标变化时先调回调。未启动 R24 桌面，未验证回调实效。

09:37:17 原设备目标 scope 仍为 H27 revision 1 已授权。物理 WLAN 与 C 同 IPv4 子网，邻居 Reachable。现役节点使用此接口，未切换 IPv6 绑定。

R22 同版原生只读健康检查。09:37:28.793 首连 9344 ms 登录、10266 ms 就绪。空闲 50 秒关闭 IPC，退出后 1 秒再开，09:38:31.175 重连 9828 ms 登录、10765 ms 就绪。两次均选 relay。两次首探 temporary/preferred 均为 sent=0 received=0 rejected=0 unknownSource=0 receiveErrors=0 sendErrors=1 challenge=false，空闲期 stable/preferred 也见相同错误。未记录系统错误码，不据此归因防火墙。未发模型消息或重新授权。

### R22 原账户前台已连 · 2026-12-29 UTC

09:46:48 复验 H27 revision 1 授权有效。原账户空闲退出后，以同一设备、同域同账户和已核目标服务公钥，通过随包 DesktopWorkbench 在原账户新建空会话。09:47:38.973 开始连接，9007 ms 会话已连、模型列表 1 项、消息 0 条，服务档摘要一致。之后使用 rememberAccount 保存新默认项，旧服务仍在列表中。

09:48:05.230 重新打开的 R22 原账户进入工作台。约第 10 秒界面短暂显示 Not connected，未点击重试。09:48:19 日志 asas-connected 耗时 13742 ms，authorized-carrier-fallback，relay。前台实际显示 Remote connected，新服务空会话选中，旧服务会话可见。09:48:50 客户端仍在运行，三个原会话文件 SHA-256 均与切换前一致。保持前台运行，未发模型消息，未重新签投或操作另一账户。功能通过，1–3 秒目标未达。

### A 机 R25 原档跨机对照 · 2026-12-29 UTC

R22 日志 12:57:31 提升到 native-udp，12:59:44 传输中断，12:59:47 退出 stdio。随后发现未恢复，13:00:32 退出。13:00:35 启动的窗口为安装版 R8（renderer 0c72e2b0、ASAS fe22e3a6），没有运行中的原生客户端。R25 ZIP 2eef2c88、1053 件、客户端 bb7884d7、发现档 5adfa924 已核。以下均使用原账户同一已配对设备及服务，未启动 R25 桌面窗口。

| UTC | 入口 | 结果 |
|---|---|---|
| 13:36:27.162 | 原生自动 | 缓存探测无回包，1813 ms 目录已验，4813 ms 选定签名记录，4828 ms 发送错误并退出 stage=discovery |
| 13:37:18.436 | 随包 DesktopWorkbench 自动 | 14797 ms 中继连接成功，含关闭在内 15549 ms |
| 13:38:12.319 | 工作台临时 IPv4 提示 | 254 ms 收 challenge，1070 ms 原生 UDP 已连，1081 ms 含关闭 |
| 13:38:22.783 | 恢复原档自动 | 235 ms 收 challenge，1027 ms 原生 UDP 已连，2552 ms 含关闭 |
| 13:38:35.125 | 原生自动 | 985 ms 登录，1266 ms capabilities 就绪，11610 ms 备用载体再认证成功 |
| 13:39:28.201 | 原生自动重开 | 1047 ms 登录，1360 ms capabilities 就绪 |

旧缓存地址与 C 当前 IPv4 监听不匹配，原生直连认证后由客户端自动更新为匹配。原档未改，未复制设备密钥。首个原生自动成功样本空闲 50 秒未见中断，主动关闭 IPC 后 1 秒重开。修复缓存后的就绪计时符合目标，不代表冷发现或服务端重启后的自动自愈达标。未发模型消息、未签投或改网络，原四份会话摘要保持一致。

### R25 原桌面连接与重开验收 · 2026-12-29 UTC

同一已核 R25 便携版，退出空闲 R8 后复用原账户和默认服务。两次均从欢迎页进入 Claude 后自动连接，没有填写地址、再次点击 Connect 或重新授权。沿用此前已更新的路由缓存。

| 场景 | 进程启动 UTC | 进入工作台 UTC | 已连 UTC | 进程启动至已连（含欢迎页） | 原生发现至已连 | 首次观察到工作台 UTC |
|---|---|---|---|---:|---:|---|
| 首轮 | 15:10:05.484 | 15:10:14.333 | 15:10:18.608 | 13.124 s | 4.144 s | 15:10:32.199 |
| 正常退出后重开 | 15:11:26.685 | 15:11:34.692 | 15:11:35.898 | 9.213 s | 1.091 s | 15:11:37.208 |

两次均为 native-udp，Remote connected 可见，模型菜单列出 Sonnet。首帧观察时间受采样间隔影响。首轮 login_begin 回复等待 3438 ms，重开仅 316 ms。首轮空闲超过 50 秒后正常退出，原生客户端 15:11:19.370 退出码 0。重开后保留在线。仅重开连接达到 1–3 秒，不涵盖意外断网恢复。

三个原有旧会话文件摘要一致，含历史消息的会话未变。当前目标空会话文件摘要在首次连接后变化，重开后保持一致，消息数仍为零。未发模型请求、未改网络或服务。

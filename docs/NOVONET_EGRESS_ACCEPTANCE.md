# NOVONET 出口选择与回切验收

## 2027-01-02 11:18 UTC · R44 内部整包交接 A，iOS 按机主决定暂缓

- C 原 3012400 的 ASAS 已从本仓 5cc3171c 启动，服务进程 SHA256 为 97f5eec21ad3821f400725f244478afc9d658ebf64a00a004211e073090b4375。与 6881111c 的 Rust 差异只有端点投递测试。原服务签名入口和授权文件启动前验过，未操作 Y 和客户。
- A 从原只读交换区 From-C/Acode-R44-internal-57c299df 取 Acode-Portable.zip、同名 .sha256 和 acode-build.json。ZIP SHA256 57c299df353e8088d30002d8c62c8b8a244820d67b1517079913ee6866d63fbd，清单文件 4993c60213f99f943f6ca1c8974cc03daf541a31fab9a1ea18c7507b7db7b709。核对 1050 项及打包后客户端 09a32859403dfb3d30707e03d8d3a9c55b94129418a1d5232488b4e077c985ff，桌面 92769e66，客户端 6881111c。仅供内部验证，未作 Windows 代码签名。
- A 沿用原 3011000 指向 C 3012400 的已配对会话副本，默认出口启动包内工作台，自动选路。仅检查已认证 health、端口所属进程、路由变化及同一会话消息摘要。首次认证、重开及稳定窗口分别保留 UTC、实际路径、耗时与失败阶段。不得改原档、手填地址、注册、申请授权、发模型消息或改防火墙。C 可配合切换 ASAS 自身的配对 IPv4 监听，双方按时间对照，不能以 443 套接字存在代替中继接管。
- NOVOCHAT 75c3b8b 补齐 uca-application 依赖。请在原 ARM64 NDK 环境重跑 cargo check --locked -p novochat-core --lib --target aarch64-linux-android --features uca-application 和正式组合，重核两份 Release 库和 JNI 导出。仅构建，禁止替换现役 APK。回执只通过 Git 记录，不含私有日志、配置和客户内容。
- 本段仅为交接，尚未取得 A 端 R44 验收结果。

统一源码为 SUPERVM `6881111c705f9fb59db8d798e7a4b442de62ed85`，NOVOCHAT `2238ef71bc8987983b09b9c6b3ed266b8ad15b91`，AOEM-CODE `92769e661cac9f5d7df2d7c4ae19cb89ecbda041`。实际运行和构建必须注明各自的提交及平台，不能把旧版真机回执并入本轮。只提交脱敏摘要和制品哈希，原始日志及二进制留在构建机。全程使用原配对和会话，禁止更换身份、重放应用请求或改动系统网络安全策略。

## 2027-01-02 UTC · 6881111c 的 Windows 和 Android 实测

- C 在 6881111c 上用 AOEM-CODE 92769e66 构建 Windows x64 Release 客户端，耗时 152 秒。程序 SHA256 b482ac5951aec872b149ca6f56ed5540c7793d1a3d2b58d6b2c41caca06ffc53，清单 17f9222d646759fcce0da43f86ec00cbaab1612531071019c41345a79561c32b。核对 30 项源码输入和 37 项历史摘要，原桌面升级与文件校验均通过。验件回执 51bbedcdf980d882330ba98fae87736f06bce36491089b1c131b78fb79e2f7a8。只构建了原生客户端，未制作或发布新整包。
- 09:19:33 C 用上述客户端和既有验收配置副本，通过 DesktopWorkbench 自动连接 Y。7 次 UDP 观测均未见挑战。目录 2 两次打开，记录 3 次 missing，目录 1、2 均有超时。25.437 秒结束时仍未认证。维护通道显示 Y 最后在线 08:40 UTC，无法据此区分目标停机、网络丢包或地址未续登。未发送业务请求，启动前后原会话、配置及副本摘要一致。原始日志 SHA256 fbef819a6bf6d618e3b77502aab5715bd83631c5a50b2d85c759d7bd821270bf，文件比对回执 357ad5c40f0ea65ec5152e0b3e729361f86bb6d91df9623b673fd567f8b07946。
- C 在 3a439a18 的 Windows x64 缓存锁定构建共享 SDK，相关生产源码与 6881111c 一致，差异仅端点测试和 Apple 验收脚本。dev 版 libnovovm_novonet.rlib SHA256 5b78d51afb17f2d891dabd3fd7e060b53fb9e8640553f207b0098ebd009503d3。桥接与失效状态回归 1/1 通过。
- A 以原 Windows NDK 增量构建 6881111c 的 Android ARM64 Release AAR，SHA256 f11094d8ade5ff16220a2ae2ee52a61eec041d27d8cc43e55e0716e5fa0174bc。09:26:53 C 独立核验并在 Android 15 API 35 真机执行 ART，包内动态库 SHA256 1723821b8f97353adff6ea8e0946c8b65fd87e57a1ebb21e0c841d4dd3212d3a。网络类型、重试、心跳时效断言通过，临时文件清理成功。回执 SHA256 b448ba38c548706ce75919e0cc5a9f37f686069267a1110abff273ec9ae05208。
- NOVOCHAT bd47f68eadce52e64fec02d1e380791388bbfbd8 为文档更新，记录手机已装 206。对应 4256681 的构建回执仍指向 SUPERVM 46aa3ac6。上面的 JNI 检查没有升级应用，未验证新版应用跨网通信。

- C 同缓存对 novovm-node --lib --features iroh-transport 执行锁定离线检查，51.02 秒通过，库有 37 条警告。未切换节点或运行控制台。
- A 在 Windows 上复验 NOVOCHAT 2238ef71，原 build.rs 与锁检查均保留。默认 novochat-novovm-interop --lib 9.04 秒通过，原 E0433 未再出现。novochat-core --lib --features uca-application 39.03 秒通过，12 条警告。仍需完整应用验收。

## 2027-01-02 UTC · 当前候选

- NOVOCHAT 6be1475 的两处构建输入校验及 Windows 核心库检查已通过。默认互操作库因原生投递回调直接引用 Iroh 可选依赖而失败。SUPERVM 6881111c 用等价的标准库异步类型替换该引用，保持回调签名及授权检查。C 用原依赖分别验证无该引用的模块和新旧类型双向赋值。8cc776d3 只调整测试，原生授权、撤销和容量 3/3 在 C 独立模块实跑通过，RPC 两项保留在提供该入口的 Iroh 特性下。完整库验收另见 [A 平台回执](NOVONET_ASAS_ACODE_HANDOFF.md)。
- NOVOCHAT 2238ef7 同步到 6881111c。工作区 Cargo.toml 和 Cargo.lock 的 LF 摘要依次为 635bb4a0ee7e4a6d36f5f627fd191b1bd01ee370d0eea617ddab12f4105010f4、e91bceee17f1c4ac3121f6f5d6d92d1bf5e26a7e5e946f68225f99c498c8821b。C 完成不展开依赖的锁定元数据检查和 iOS 交接脚本回归。A 的互操作库与核心库检查见上。需复核同签名移动应用及真机 Direct/Relay。
- AOEM-CODE 92769e66 的构建脚本以锁定模式读取元数据。C 确认 30 个输入与 6881111c 对应，原 27 个输入与 200f35d2 客户端记录相同，新增 Cargo.lock、网络库清单和 endpoint_delivery.rs。Acode 本地连接、登录、会话与换路回归 93/93 通过。未据此认定已重新构建 Windows 整包。
- C 到 Y 的验收配置只有一个中继。下一轮应分别核实运行中直连中断后的 443 接管、已认证 UDP 恢复、另一个已批准的中继接管和会话连续性。两条发现目录记录不能充当两个中继。不得沿用已执行完的历史单流中断授权。

## 2027-01-02 UTC · A Linux 8cc776d3 端点投递回归与 6881111c 发行构建

Ubuntu 24.04 WSL x86_64，Rust 1.100.1，离线锁定。临时目录和 Cargo metadata 实际 target_directory 均在 tmpfs。Git 归档采用 Windows CRLF，按 LF 核对根锁 0f29aec3…、移动锁 17a43ad3… 跟前版一致。

- 测试提交 8cc776d37785f5367c940b71db2c4af8df3cbb53，novovm-network --lib endpoint_delivery 默认特性 3/3，显式 iroh-transport 5/5。默认组重复执行一次，未重复计数。新增原生撤销后其他授权仍可用的用例两组均命中。
- 发行提交 6881111c705f9fb59db8d798e7a4b442de62ed85，tree 48c6a324a01049431fa00e3618fb579f7b183b58。Release novovm-asas-client（iroh-transport，ELF x86-64）68 s，SHA256 ddf7ccb522f4b840dd878f4aa79763dfc64f2e1f1551977306c58aa9639062fa。sdk/mobile 默认 libnovovm_novonet.rlib 37.93 s，SHA256 db6d4eaac0da4c63962fe3a51c901265b2f0de500e6edee053ac9c4b14cd4323。仅内存盘验证，未持久交付二进制。
- WSL 未找到 NOVOCHAT Linux 仓和 SUPERVM Cargo Git 检出，未执行 2238ef71 的 interop 检查。未登录或操作网络、设备，仅交摘要。

## E 机 macOS

在 E 机的 SUPERVM 仓库打开终端，先用 Xcode 启动一台 iPhone 模拟器。使用原有 Xcode、Python 3 和 Rust 1.100.1 工具链。需要已安装 `aarch64-apple-ios`、`aarch64-apple-ios-sim` 和 `x86_64-apple-ios` 三个 Rust 目标。先用 `git status --short --branch` 确认当前是 main，若有未提交改动或无法快进，请保留现场。工作区干净时执行下面一行。

```bash
git pull --ff-only origin main && bash sdk/mobile/apple/qualify-novonet.sh --save-receipt
```

脚本通过 Git 导出固定源码，不切换 E 的工作区。构建 NOVONET XCFramework，分别链接真机和两个模拟器架构，在已启动的模拟器运行本机架构的 Swift 调用。只有三次链接和实际调用都通过才会打印回执位置。若失败，保留首条原始错误，不把仅生成静态库报成通过。

看到 `Saved` 后，脚本已将脱敏回执复制到仓内，未提交、未推送，也不会覆盖已有回执。核对内容后只提交这一份文件。

```bash
cat docs/receipts/E-novonet-6881111c.txt
git add -- docs/receipts/E-novonet-6881111c.txt
git commit -m "Record E NOVONET iOS build and Swift simulator verification" -- docs/receipts/E-novonet-6881111c.txt && git push origin main
```

请核对回执首行的源码提交号。若已有早期回执，按原基线保留，不改名当作新版。禁止提交证书、账号、模拟器标识、客户资料、项目原件或私钥。此项不替代 iOS 设备的跨网通信验收。

## A 和 C

- A 以原环境构建 Linux 客户端和共享 SDK，回传同一源码摘要、平台、运行回归及产物 SHA-256。
- C 核对 Windows 客户端、Android ARM64 AAR、JNI 接口和 NOVOCHAT 依赖。单独记录本机与设备上实际运行的版本。
- 双端核对原身份、联系人和会话。分别记录首次寻址、UDP 直连、中继承载业务、恢复认证、回切、切换后查询结果和会话完整性。不能把备用连接存在当作切换成功。更换中继、运行中丢包、整机换网和初始中继登录分开记录。
- 只有允许的传输才能参与选路。VPN 标志与物理出口分开记录。手机保留原系统网络约束。连接耗时只记录，无固定秒数门槛。

## 2027-01-02 UTC · Windows 与 Linux 复核

核心与 SDK 基线为 200f35d2，Acode 构建脚本为 AOEM-CODE d7df1396，NOVOCHAT 使用 a1ef9e5。A 机 Linux、Windows 和 Android 的构建与首轮验收详情见 [A 的构建回执](NOVONET_ASAS_ACODE_HANDOFF.md)。平台构建摘要独立核对。两台 Windows 原生程序来自同一提交，二进制摘要不同，未宣称可重现构建。

- C 在 127567d7 默认模式复现两次传输失败。第二次目录验签成功，两个本地端口累计发送 11 次 UDP 握手、收到 0 个返回包。原有进程级物理网卡选项可登录并回切。仅凭这组对照不能判断具体丢包位置。修复将已配对、已验签同一公网 IPv4 地址的备用出口选择提前到登录前重试，也让外层计时器超时保留已发出且无挑战的观测。主动换路、发送错误和拒绝不能当成这个信号。原有密钥、授权、DNS 约束、证书检查和用户显式绑定保持。
- C 用 200f35d2 正式脚本生成 release 客户端 SHA256 61f906e92f7f3c82effbe61b0190d1006dcccd3e7ee0fcacb8067e3f4461da77，核对 27 份源文件摘要。沿用 R43 DesktopWorkbench 的隔离副本，未生成新的安装包。Windows 核心 43 项及载体反馈 14 项通过。ASAS 59 项通过、5 项按条件忽略，其中一项指定有线网卡与 WLAN 的真实本地地址单独通过。静默超时用例重复 60 次通过。SDK 桥接 1 项、Acode 桌面相关 52 项通过。novovm-node 带 iroh-transport 的库检查通过，有 37 条警告，未验证控制台实跑。
- 08:33 C 原配对在默认模式登录 Y，客户端计时 9262 ms。已认证中继、同进程 TCP 443 及活动 relay 路径均有记录。启动后 18923 ms 同进程提升到已认证的原生 UDP，11 次只读检查通过。启动回切判据通过，原始日志 SHA256 9966cf16218e2c60b95373fbf2e87c871a723ddbd97501eb12f8cd88839dbc34。此轮走已配对邀请，未证明新的登录前同址重试分支在现场命中。
- 08:34 C 再开原会话，缓存 UDP 认证 3127 ms。只停止已核对路径、摘要和空闲状态的本轮验收子进程，3475 ms 后桌面自动恢复到新的 UDP 进程。12 次只读检查通过。原始日志 SHA256 de5d56e93c8328c402c56cc6d2ffadb1f6391a7e34e12489c93599e171c86fb8。两轮会话编号、消息摘要及原始三份文件均未变动。没有发送模型请求。没有做运行中 UDP 单流阻断、整机换网或多中继替换。

## Android 真机验证

在仅连接一台已授权的 ARM64 Android 测试机时运行 `sdk/mobile/android/qualify-novonet.ps1`。传入 `-Aar`、`-Sha256`、`-AndroidSdk`、`-JdkRoot` 和一个不存在的 `-OutputDir`。摘要使用构建机独立回执。脚本只提取包内 classes.jar 和 ARM64 动态库，在设备临时目录核对文件摘要，用系统 ART 调用 JNI，随后清理本次文件。不会安装或打开聊天应用。只在生成 receipt.json 并核对成功后记录 JNI 通过。NOVOCHAT 真机通信需另验。

## 2027-01-02 UTC · C 复测及 A 交付的 Android 包

- 08:54:42 C 复测 Y 的只读观察在 10.18 秒结束，登录未成功。日志有 4 次目录 opened、8 次 missing，缓存 UDP 未见挑战。Y 的维护通道同时显示离线，最后在线为 08:40 UTC。未证实 Y 关机或具体丢包点，不将此轮计入成功时长。原始日志 SHA256 f710c64c1fa54355d1d5d7b9c00f708cac2b995a5207bbf33d3d0e436472b5ba。C 原会话文件和配置摘要未变。
- 08:56:04 核对 A 交付的 ARM64 AAR SHA256 ceed2a3bac9fdd2ee45b727d1b450e140c40f359495537c7ef123b8a50a6e74b。C 连接的 Android 15 API 35 真机 ART 成功加载包内原生库，SHA256 1f8991ecbbe2d5c0c28a7c10e36e971859dfc3835ffd471fbc4e8dee865a251e。网络类型、重试和心跳时效的 JNI 断言通过，设备临时文件已移除。回执 SHA256 97e29d883b6dcf2a7b7486578a85a2f25e1331f7379a39013d1399c1f620c903。
- 08:59:17 只读核对已装 NOVOCHAT 正式包 SHA256 与 205 原回执完全一致，仍为 SUPERVM 46aa3ac6。未覆盖或打开原应用。NOVOCHAT 6be1475 已同步 Rust、iOS 三项固定输入，原有摘要和 Git 源检查仍启用。C 在 Git Bash 运行 iOS 交接脚本的输入核对、参数和拒绝用例通过，未运行 Xcode 或新版手机通信。

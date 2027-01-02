# NOVONET 出口选择与回切验收

统一源码为 SUPERVM `6881111c705f9fb59db8d798e7a4b442de62ed85`，NOVOCHAT `2238ef71bc8987983b09b9c6b3ed266b8ad15b91`，AOEM-CODE `92769e661cac9f5d7df2d7c4ae19cb89ecbda041`。实际运行和构建必须注明各自的提交及平台，不能把旧版真机回执并入本轮。只提交脱敏摘要和制品哈希，原始日志及二进制留在构建机。全程使用原配对和会话，禁止更换身份、重放应用请求或改动系统网络安全策略。

## 2027-01-02 UTC · 当前候选

- NOVOCHAT 6be1475 的两处构建输入校验及 Windows 核心库检查已通过。默认互操作库因原生投递回调直接引用 Iroh 可选依赖而失败。SUPERVM 6881111c 用等价的标准库异步类型替换该引用，保持回调签名及授权检查。C 用原依赖分别验证无该引用的模块和新旧类型双向赋值。8cc776d3 只调整测试，原生授权、撤销和容量 3/3 在 C 独立模块实跑通过，RPC 两项保留在提供该入口的 Iroh 特性下。完整库验收另见 [A 平台回执](NOVONET_ASAS_ACODE_HANDOFF.md)。
- NOVOCHAT 2238ef7 同步到 6881111c。工作区 Cargo.toml 和 Cargo.lock 的 LF 摘要依次为 635bb4a0ee7e4a6d36f5f627fd191b1bd01ee370d0eea617ddab12f4105010f4、e91bceee17f1c4ac3121f6f5d6d92d1bf5e26a7e5e946f68225f99c498c8821b。C 完成不展开依赖的锁定元数据检查和 iOS 交接脚本回归。需复核整库、默认互操作库、同签名移动应用及真机 Direct/Relay。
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

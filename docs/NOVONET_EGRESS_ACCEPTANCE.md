# NOVONET 出口选择与回切验收

统一源码为 SUPERVM `200f35d2410260f5c6c26f6f0ab6c14e9dd22940`。实际运行和构建必须注明各自的提交及平台，不能把旧版真机回执并入本轮。只提交脱敏摘要和制品哈希，原始日志及二进制留在构建机。全程使用原配对和会话，禁止更换身份、重放应用请求或改动系统网络安全策略。

## E 机 macOS

在 E 机的 SUPERVM 仓库打开终端，先用 Xcode 启动一台 iPhone 模拟器。使用原有 Xcode、Python 3 和 Rust 1.100.1 工具链。需要已安装 `aarch64-apple-ios`、`aarch64-apple-ios-sim` 和 `x86_64-apple-ios` 三个 Rust 目标。

```bash
git fetch origin main && git show origin/main:sdk/mobile/apple/qualify-novonet.sh | bash
```

脚本通过 Git 导出固定源码，不切换 E 的工作区。构建 NOVONET XCFramework，分别链接真机和两个模拟器架构，在已启动的模拟器运行本机架构的 Swift 调用。只有三次链接和实际调用都通过才会打印回执位置。若失败，保留首条原始错误，不把仅生成静态库报成通过。

将生成的 E-novonet-receipt.txt 核对后放在仓内 `docs/receipts/E-novonet-200f35d2.txt`，只提交这一份文件。要求在 main 上快进，若当前工作区有其他修改或无法快进，保留回执并先报告情况。

```bash
git status --short --branch
git pull --ff-only origin main
mkdir -p docs/receipts
cp "$HOME/novonet-200f35d2.XXXXXX/E-novonet-receipt.txt" docs/receipts/E-novonet-200f35d2.txt
git add -- docs/receipts/E-novonet-200f35d2.txt
git commit -m "Record E NOVONET iOS build and Swift simulator verification" -- docs/receipts/E-novonet-200f35d2.txt
git push origin HEAD:main
```

将 XXXXXX 换成脚本最终打印的实际后缀。禁止提交证书、账号、模拟器标识、客户资料、项目原件或私钥。此项不替代 iOS 设备的跨网通信验收。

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

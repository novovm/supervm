# NOVONET 出口选择与回切验收

统一源码为 SUPERVM `127567d7263ef15563968c5571b307ef68efab56`。实际运行和构建必须注明各自的提交及平台，不能把旧版真机回执并入本轮。只提交脱敏摘要和制品哈希，原始日志及二进制留在构建机。全程使用原配对和会话，禁止更换身份、重放应用请求或改动系统网络安全策略。

## E 机 macOS

在 E 机的 SUPERVM 仓库打开终端，先用 Xcode 启动一台 iPhone 模拟器。使用原有 Xcode、Python 3 和 Rust 1.100.1 工具链。需要已安装 `aarch64-apple-ios`、`aarch64-apple-ios-sim` 和 `x86_64-apple-ios` 三个 Rust 目标。

```bash
git fetch origin main && git show origin/main:sdk/mobile/apple/qualify-novonet.sh | bash
```

脚本通过 Git 导出固定源码，不切换 E 的工作区。构建 NOVONET XCFramework，分别链接真机和两个模拟器架构，在已启动的模拟器运行本机架构的 Swift 调用。只有三次链接和实际调用都通过才会打印回执位置。若失败，保留首条原始错误，不把仅生成静态库报成通过。

将生成的 E-novonet-receipt.txt 核对后放在仓内 `docs/receipts/E-novonet-127567d7.txt`，只提交这一份文件。要求在 main 上快进，若当前工作区有其他修改或无法快进，保留回执并先报告情况。

```bash
git status --short --branch
git pull --ff-only origin main
mkdir -p docs/receipts
cp "$HOME/novonet-127567d7.XXXXXX/E-novonet-receipt.txt" docs/receipts/E-novonet-127567d7.txt
git add -- docs/receipts/E-novonet-127567d7.txt
git commit -m "Record E NOVONET iOS build and Swift simulator verification" -- docs/receipts/E-novonet-127567d7.txt
git push origin HEAD:main
```

将 XXXXXX 换成脚本最终打印的实际后缀。禁止提交证书、账号、模拟器标识、客户资料、项目原件或私钥。此项不替代 iOS 设备的跨网通信验收。

## A 和 C

- A 以原环境构建 Linux 客户端和共享 SDK，回传同一源码摘要、平台、运行回归及产物 SHA-256。
- C 核对 Windows 客户端、Android ARM64 AAR、JNI 接口和 NOVOCHAT 依赖。单独记录本机与设备上实际运行的版本。
- 双端核对原身份、联系人和会话。分别记录首次寻址、UDP 直连、中继承载业务、恢复认证、回切、切换后查询结果和会话完整性。不能把备用连接存在当作切换成功。更换中继、运行中丢包、整机换网和初始中继登录分开记录。
- 只有允许的传输才能参与选路。VPN 标志与物理出口分开记录。手机保留原系统网络约束。连接耗时只记录，无固定秒数门槛。

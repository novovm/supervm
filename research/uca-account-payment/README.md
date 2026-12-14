# NOV UCA 公开付款伪名隔离原型

本原型公开稳定付款号，按最新隐私要求退出候选，仅保留历史研究证据。当前方向及两笔离线复验见 [隐藏资产状态连续性](../../docs/research/NOV-HIDDEN-ASSET-CONTINUITY.md)。

输入是独立实验账本上的 100 NOV 余额承诺。样本支付 60 NOV，输出 39 NOV 找零和 1 NOV 费用票据，余额更新为新的零余额承诺。为了保持三输出可对照，这笔找零只计入输出。实验交易格式以 `NOVACT01` 为域，未接入主网解码、共识或钱包。

钱包验证对象为付款伪名、已验证父状态摘要、账户版本、nonce、授权代次、旧新余额承诺及三份原生 B2 格式输出。一次 ML-DSA-65 签名覆盖这些公开交易效果。节点从实验状态取当前公钥，独立验签并验一份掩蔽 BaseFold 联合证明。余额承诺使用域分离 SHA3-512 和 256 位随机盐。积分守恒校验 128 位进位和范围。三份输出沿用 NOV B2 的票据承诺、ML-KEM-768、HKDF、ChaCha20-Poly1305 密文格式及电路，私下验证密文对应票据开口。收款端持有解密密钥，付款端只从其收款卡取得公开材料。

节点在 SQLite 事务外验真，随后在 `BEGIN IMMEDIATE` 事务中重查原状态摘要，原子推进余额承诺、版本、nonce、三份输出和效果记录。资产控制钥轮换和撤销由当前钥签署，轮换保留余额、版本和消费 nonce。实验数据库只允许显式初始化新路径，普通交易入口无法凭账号创建余额。

## 构建和运行

使用另一个构建目录，通过 `NOV_BASEFOLD_SRC` 指向已冻结的 APFL 源码。构建脚本按 `basefold.sha256` 校验并复制到构建目录，基线工作区不写入。

```powershell
$env:NOV_BASEFOLD_SRC = 'D:/NOV-AIR-BASEFOLD/APFL-RECOVERY-SLOT/src'
$env:CARGO_TARGET_DIR = 'D:/NOV-AIR-BASEFOLD/uca-account-prototype-target'
cargo build --release --locked
$exe = Join-Path $env:CARGO_TARGET_DIR 'release/nov-uca-account-payment.exe'
& $exe wallet (Join-Path $env:CARGO_TARGET_DIR 'new-wallet-run')
& $exe node-submit (Join-Path $env:CARGO_TARGET_DIR 'new-wallet-run/ledger.sqlite') (Join-Path $env:CARGO_TARGET_DIR 'new-wallet-run/payment.nvacct')
& $exe qualify (Join-Path $env:CARGO_TARGET_DIR 'new-security-run')
```

`wallet` 计时从读取已备的承诺状态后的交易准备到导出，恢复检查另行执行。独立 `node-submit` 只读取公开包和本地认证状态。其阶段日志区分密码学验真及原子写入。 `qualify` 构造两份各自有效、余额盐和输出独立的支付，共用同一旧状态和 nonce，分别交给独立节点进程并发提交。重开后的进程分别复查两份交易。实验目录仅保存公开支付工件和实验状态。

OPPO 的 ARM64 构建需要 Android NDK 与 `aarch64-linux-android` Rust 目标。仅在确认目标 CPU 支持 AES/PMULL 后可加 `-C target-feature=+aes`，启用冻结 BaseFold 的 PMULL 实现。使用 `AOEM_NOV_GRAPH_SHA3_BATCH=1` 保持四路 SHA3 路径，`AOEM_BASEFOLD_PROFILE=1` 可输出阶段分项。两种构建的性能分别记录。

## 仍缺少的验收

- 隔离 SQLite 是独立执行与持久化证据。尚未接入 SUPERVM 的 UCA V2 终局账户和密钥解析、原生状态更新、正式随包库或共识。
- 输出使用真实密码学和 NOV B2 密文格式。此版本绑定钱包取得的收款卡与密文、票据开口，未在证明中核验 UCA 终局查看键证书。候选尚未验收恢复后的票据复花、新账户余额开口换机恢复或资金迁移。
- 本版本实验 nonce、轮换与撤销只覆盖独立账户状态，不赋予生产资格。完整协议后量子可靠性、联合零知识和 Android 侧信道审查仍待完成。
- 现有 Halo2 B2 与 BaseFold B2 使用不同的资产输入与认证范围。三条线需先接上等价、同一笔三输出的认证状态，再进行 10 组正式 OPPO 配对。单独的候选真机结果不计为三臂对照。

[架构审查](../../docs/research/NOV-UCA-PSEUDONYMOUS-ACCOUNT-PAYMENT.md)

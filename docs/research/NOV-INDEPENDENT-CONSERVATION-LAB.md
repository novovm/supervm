# 独立资产守恒门禁最小原型验收

2026-12-08 · 仅离线研究

后续已将真实 Rep4 算术接入参考账本的准入和原子写入，见 [联合门禁实测](NOV-JOINT-CONSERVATION-LAB.md)。

## 参考门禁和故障注入

独立 SQLite 账本保存资金初始化后的票据开口和消费状态。钱包的私有请求只提供用于定位的前序 commitment、待付金额、收款与输出角色、授权凭据，以及用于负例的自报旧金额。验收器重算账本父根和旧余额开口，按同一私有资产重算 Nullifier，并使用其实际控制公钥验证独立的短期授权。ML-DSA-65 一次性支付签名绑定链域、父状态、费用策略、Nullifier、有序输出和原始恢复密文。参考门禁从自己的账本取旧额，重新计算隐藏找零和费用；复用 NOV B2 密文、开口及承诺绑定实现，解密并逐项核对恢复输出。公共声明没有前序指针、稳定账号或金额。当前私有旧状态查询直接在可信测试进程内执行。

测试代码故意把证明验证的返回值固定为“通过”，原件和负例均走相同的独立检查。没有构造真实可通过的 Halo2 伪证，也没有在真实验证路径增加绕过。独立检查不依赖此布尔值以外的证明输出。公开声明和私有请求由测试数据驱动，未接入真实 UCA 或共识。门禁和故障注入均仅编入 `cfg(test)`。

- 两次支付在独立账本完成 `100 → 39 → 18`。第一笔 60 NOV 收款、39 NOV 找零、1 NOV 费用；第二笔使用恢复的 39 NOV 找零，生成 20 NOV 收款、18 NOV 找零、1 NOV 费用。最终未消费余额与票据合计 100 NOV。
- 合法一次性签名配假旧金额 1,000 NOV、余额超额、未知前序、替换为另一张存在的票据、错误父根、未授权公钥、错误密文、重新加密的超额输出、独立检查缺席全部被拒绝，前后状态根、票据数与效果数相同。
- 不同授权钥对同一旧票据生成同一个 Nullifier。两个独立连接并发验签与提交，仅一笔写入。重开后，首笔、竞争花费和第二笔三个原件均拒绝重放。
- 在已写入效果并标记旧票据消费后模拟输出写入失败，SQLite 回滚整笔交易，根、票据数和效果数完全一致。

这里的恢复核对由测试进程持有接收端解密能力。门限版本需要替换为在 MPC 内共同核验原生恢复加密或绑定关系。单进程参考结果不能作为验证节点隐私证据。 [测试代码](../../research/uca-account-payment/src/hidden_asset_gate_tests.rs) · [完整回归日志](D:/NOV-AIR-BASEFOLD/uca-account-prototype-target/hidden-asset-gate-final.log)

## 四进程 Rep4 算术

在 WSL 本机用 MP-SPDZ v0.4.4 的 `rep4-ring-party.x` 运行四个协议参与进程。使用官方发布资产，归档 SHA-256 为 `73d6473526101b4433999fc4f7521fdfdc53ddf018e5f64480518d6293f62760`。离线配给程序把每个秘密量的四个 32 位字拆成四个模 (2^{64}) 的加法份额，各进程读取相应份额。两个合法转换在同一 MPC 会话内把第一次找零的秘密份额直接交给第二次使用。外部只获得七个结果位。输入配给程序与主机管理员处在实验边界内。 [MP-SPDZ 运行手册](https://mp-spdz.readthedocs.io/en/latest/readme.html) · [四方主动恶意安全研究](https://www.usenix.org/conference/usenixsecurity21/presentation/dalskov)

| 运算输入 | Rep4 结果 |
| --- | --- |
| 100 → 39，60 收款与 1 费用 | 接受 |
| 39 → 18，20 收款与 1 费用 | 接受 |
| 与已输入旧余额不符的 1,000 | 拒绝 |
| 超额支付 | 拒绝 |
| 错误找零 | 拒绝 |
| 单字超出 32 位 | 拒绝 |
| 128 位整数回绕 | 拒绝 |

七个案例合计 **0.209 秒**，包括预处理，四端累计通信 **1.243 MB**。这是 WSL 回环上的算术组件成绩，默认统计安全参数为 40。尚无跨节点网络、认证秘密状态查询、完整授权和恢复绑定、终局或后量子资格数据。 [MPC 程序](../../research/uca-account-payment/mpc/hidden_conservation.mpc) · [WSL 运行日志](D:/NOV-AIR-BASEFOLD/hidden-asset-mpc-lab/rep4-conservation.log)

## 尚需完成的联合门禁

真正的四方门禁需要从经认证的共享状态取得旧输入，在私有查询和授权绑定后完成计算。上述 Rust 参考门禁及上述 Rep4 算术是两个可独立复验的实验，尚未互相接线。需要用同一摘要绑定分布式检查结果、旧状态、重算的 Nullifier 以及新的承诺和恢复密文。并发验收需要在共识状态机上单次消费，并测试串通、节点离线与份额轮换。最终安全边界是只要独立门禁和共识的假设成立，单独攻破 Halo2 可靠性无法发行或超额消费 NOV。

未生成新的联合 Halo2/MPC 完整证明，未测 OPPO 整笔时延。现役与正式出证门禁未改动，未激活 V10，未广播。

## 复现

Rust 测试在 `research/uca-account-payment` 下运行，沿用冻结的 `NOV_BASEFOLD_SRC` 和独立 Cargo 目标目录。

```powershell
cargo test --locked --offline --release --lib hidden_asset_gate_tests::two_payments_and_proof_verdict_fault_injection -- --exact --nocapture
```

MP-SPDZ 使用独立的发布目录，放入 `Programs/Source/hidden_conservation.mpc` 和 fixture 脚本。在空的 `Player-Data` 目录生成四份隔离输入，使用本机回环启动 Rep4。

```bash
python3 compile.py -E rep4-ring -R 64 hidden_conservation
python3 fixture_shares.py Player-Data
bash Scripts/setup-ssl.sh 4
bash Scripts/rep4-ring.sh hidden_conservation
```

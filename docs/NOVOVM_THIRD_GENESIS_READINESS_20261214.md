# NOVOVM 第三次创世前主线核查 · 2026-12-14

审阅基线 7d5dc77e。以下是源码可达路径和缺失证据，不是创世授权。以下相对路径以 crates/novovm-node/src/native_pipeline 为根。

## 本窗口负责的网络与链

- service/network.rs:431–437、810、1105–1124 按既有通信键安排拨号。global_auto_discovery 固定为 false。service/network/discovery/join.rs:176–215、289 起验证安装信任配置和引导入口。开机组网应从授权引导入口取得签名推荐，再由终局状态核验同域设备，逐步更新可达邻居。测试需覆盖空缓存、入口离线、换网、撤销和伪造推荐。发现邻居不授予共识投票权。
- service/network/discovery/recovery.rs:343 无 Iroh 时不启动独立种子遍历。discovery.rs:969–1048 仍可从已认证 TLS 对端取得提示并核对签名定位，但仅可信种子允许发布，普通对端不能获知其他查询键。须验证没有已有业务连接时仍能取得独立来源，不能把自报定位直接当作公网资格。
- recovery.rs:83–123、299–314 按终局头、时效、不同 UCA 和不同公网 IP 选择。crates/novovm-network/src/novorudp/endpoint/carriers.rs:281–326 需要新握手和定位复验。保留原 Socket 和 Relay 备用。现场仍缺双观察及自动回切证据。
- crates/novovm-consensus/src/round_bft/wire.rs:157、collector.rs:336–376 按权重验证同轮证书。四个等权席位至少三份有效同轮票。历史 B/C 两端 H18 不同轮次不能构成验收。新隔离链需验证连续出块、掉线恢复、重启防双签及各端独立根一致。
- service.rs:335、637 打开 AoemExecFacade。persistence/io.rs:208 和 consensus/statement/receipt_finality.rs:170–218 是复核入口。验收应从同域真实输入开始，记录执行、持久提交、证书及独立回执校验。终局 TPS 按同时间段内通过独立核验的唯一交易数除以实测秒数，另报失败、重复和 P50/P95/P99。service/rpc.rs:1624 的高度和批数不能代替交易数。双机 gate 只验未封印候选。未测得第三次创世版本的终局 TPS。

## 交给 C 支付线的合入条件

service/config/uca_genesis.rs:698–727、business/uca_registration/paid_enrollment.rs:321–325、425 和 business/nov_transfer_batch/execution.rs:716 仍可见直接余额写入。business/nov_privacy.rs:530 已有隐私消费验真，不能证明所有发行来源统一。须逐条证明旧路径不再产生可消费余额，核对创世、H1 零增发、开户、代付、国库、贡献发行、Nullifier 和隐私输出原子提交，重启后拒绝重复消费。service/config/uca_genesis.rs:381–402 和 service/node_admission.rs:144–168 约束创始设备与 H1 准入，需与新清单共同验证。

C 负责隐私支付、经济规则、MPC 和第三次创世集成。四席原生通信需独立获准实验域与各自身份，不能复用 H17 或将 SSH 转发当原生直连。E 负责 NOVOCHAT。本轮不签署 H0，不改变 45 秒门槛。

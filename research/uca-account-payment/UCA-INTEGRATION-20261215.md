# UCA 联合验收记录 · 2026-12-15

本次仅核对候选接口和隔离测试。SUPERVM 研究提交 a70e7b60，AOEM 只读提交 bced3b0d。未部署，未改变授权。

## 主线预检

- 远端 main a8543ae3，本地 main 6681cbd4，另有未提交的 Cargo.lock 排序改动。
- 研究分支与本地 main 分叉于 daf0bc27。git rev-list --left-right --count main...a70e7b60 返回 10 和 145。研究侧差异涉及 218 个文件。
- git merge-tree --write-tree 仅做合并预演。远端主线与研究提交的树为 ed9d1bb0f9b2236ac484b06a9a8bfe31db529f90，本地主线与研究提交的树为 531b6d24c1cb53f349bb72acf31516acf1db23d6。均无文本冲突，未测试合并后的树。
- uca_genesis.rs 的 compile_for_version 在核验清单后主动拒绝旧创世签发。paid_enrollment.rs 的 declarations 也拒绝旧扣款路径。两处均须接入经审核的原生隐私执行才能恢复相应功能。单凭清单签名或终局根不能代替证明。

## E 端接口核对

1. UCA SDK 的 native_client::review_existing_novochat 以既有受保护身份和设备为输入，核对 UCA 数字号、默认资产账户定位、NOVONET 与 NOVOCHAT 两项设备授权的高度和状态根。它不签署交易。读不到授权不得自动开户。
2. Wallet SDK 的 ExistingAccountView 必须使用同链域、同根和同一资产账户。recover_existing_issuance 读取有认证来源的发行恢复体，recover_existing_archive_slot 读取归档交易输出。只有实际可恢复且未消费的票据才可进入支付准备。
3. prepare_recipient 需要有效收款凭证。export_with_signers 需要核准的付款意图及受保护控制器、一次性签名接口。不得把 UCA 登录签名送作资产支出签名。
4. AAR 的 verifyK13OfflineProof 只做离线验证。旧 exportK13OfflineCheck 已删除。核对 Rust 宿主、两个 SDK 的构建提交、参数与随包库摘要、APK 身份和本机授权槽。不得传送用户密钥、查看种子、票据开口或完整账户映射。

## H0 接收边界

创始人与国库使用同一种 UCA 资产账户、票据、加密和金额证明。H0 分配每张一亿 NOV。用途限制单独执行。国库当前没有已批准的非 M1 出口。

Wallet SDK 的 private_recovery.rs 已实现 HPKE。NVNREC01 封装使用 X25519、HKDF-SHA256 和 ChaCha20-Poly1305，链标识和创世摘要作为附加认证数据。收款人用查看密钥解出账户标识、金额和盲化材料，再复核票据承诺。查看权不能签发或支出。

公开验真器可核对接收凭证摘要、金额、所有者引用、密文摘要和状态根。若构造者一开始就承诺了错误密文，摘要仍可匹配，但接收人无法恢复。仅当要求无秘密的第三方也能排除这种情况时，才需要进一步证明密文与同一开口的关系。接收人本地成功解密只证明本次样本可恢复。未引入第二套证明，未改变签名域或控制规则。

本轮使用已存公开向量和固定库摘要复跑 verify_h0_pair.py 成功。公开声明摘要 01EADBEBD499B3D1EDE15D5663A48C037CA54A74DDCFA1D5AD3B786870304C5B，证明摘要 0272dd26e772e86e0df57738e64ed6ca9e4a189039d52f1143963ad1f77f3b3e。该 Python 命令未验证 HPKE 正确性、重新执行节点根重建或核准正式发行。

## UCA 启动和重开专项

测试配置沿用 uca_native_tests.rs 的回环引导方式，限制在测试目录，读取公开配置时保留 novonet_config_file。未更改正式节点和既有断言。

- novovm-node --lib，特性 iroh-transport,genesis-pair-qualification，--locked --offline --include-ignored。运行库 native-transport-mldsa65-20261103/windows/aoem_ffi.dll SHA-256 1B764A36C1F782425237D40446D4EA827F56A66FB341B870855D84C15ACDCE50。
- real_resident_startup_reopen_preserves_genesis_and_refuses_recreate、actual_uca_startup_protected_windows_keys_and_cold_reopen、actual_uca_startup_three_pins_reopen_and_legacy_asset_rejection 均从缺失引导配置推进至 uca_genesis.rs 的拒绝分支。三项均失败，未到重开断言。
- 共同错误为 direct NOV genesis retired; manifest approval cannot issue notes。D:/Temp/g3-uca-transport-final3.log SHA-256 B9CDB6A49668CFFB656A9E5A6D67E5CA8FB2013ABD8F2238EFFBB79FB277C5F3。中间一次链接失败不计测试结果。
- 下一步由支付线交付经独立核验的 H0 隐私初始写集和根，节点初始化与重开使用同一验证入口。不得恢复直接余额分配。其余 11 项旧批次和 1 项开户代付本轮未复跑。E 端尚无本轮联合验收数据。

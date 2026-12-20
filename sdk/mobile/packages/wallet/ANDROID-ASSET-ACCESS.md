# NOVOCHAT 安卓资产权限接线

使用已有 UCA 和已认证的原生客户端。身份登录、设备授权由 UCA SDK 处理。每个资产账户独立保管查看密钥与支付密钥。不得把登录凭据、查看密钥或解密成功当作支付许可。

## 查看和收款

- Rust 宿主启用 novovm-wallet 的 native-client 和 k13-uca32。由本地保护模块打开对应查看槽，在原生内存构造 ExistingAccountView。禁止把查看种子、票据开口、Nullifier 或支付私钥放入 Java 字符串、Flutter 通道、RPC、备份日志或错误回执。
- 使用 native::funding::view_existing_inventory 检查本地选出的未消费票据。只传本账户待核验的密文和输出。返回高度、状态根、数量和已验证金额。同步未完成时标明范围，不能当作账户总额。缺材料或失败显示不可用，拒绝回退到公开余额。切换账户、撤销或更换授权后清掉旧视图。
- H2 发送方使用 enrollment_reward::PreparedEnrollmentReward，收款方预先签发查看凭据。身份费缴纳时国库无需在线。正式从父树取得当前授权仍待验收。

## 支付

- 复用 native::certified_k13::prepare_offline_payment 和 export_prepared。手机应从同一份已核实意图显示收款人、金额、手续费和付款账户。用户明确确认后由受保护的资产支付槽授权本次意图，另用一次性签名器。查看槽只负责解密、见证及消费标识材料。不得复用身份授权或把查看成功升级为支付权限。
- 取消、验身失败、重放、换交易、换根或换钥均停止导出。丢失设备时单独恢复资产控制，禁止静默重新生成密钥。不启用广播。

## E 端验收

使用已有 NOVOCHAT 和原有账户。只读查询时记录支付签名次数为零。锁住支付槽后查看仍可用，付款应拒绝。锁住查看槽后不能展示缓存金额。检查撤销、无授权、取消和篡改意图，确认没有签名或交易导出。正确确认后独立验签验真。仅交付脱敏版本、制品摘要和结果，禁止提供用户标识和密钥。

本文件对应 Rust 宿主接口。通用 WalletSdk.call 不接收私钥。APK、设备、链上支付与恢复需分项验收。

## C 端本轮证据

Windows novovm-wallet --lib，native-client,k13-uca32。使用 NOV_K13_EVIDENCE=D:/nov-k13-profile-03 执行 --include-ignored，8/8 通过，包括旧包拒绝、过期付款无法进入签名器、重复 Nullifier 及加法溢出拒绝。此项尚未使用手机真实认证状态测试完整票据清单。

## NOVOCHAT Android 资产状态接入

在 UI 线程上每个可见账户维护一个 org.novovm.wallet.AssetDisplay 实例。查看槽解锁后调用 beginRead()，本次读取的回调携带返回的 Read。切换账户、锁定、授权撤销或注销立即 lock() 并重绘。认证头变化必须重新读取。过期回调不能刷新其他账户。金额为十进制原子单位，界面按 10^9 换算 NOV，不使用浮点数。

| 状态 | 触发条件 | 界面 |
|---|---|---|
| LOCKED | 初始或 lock() | 资产已锁定 |
| SYNCING | beginRead 或 partial | 正在同步，有小计时显示已验证金额 |
| UNAVAILABLE | failed 或非法金额 | 暂时无法获取资产 |
| BALANCE | 有完整覆盖证据后 complete | 资产余额 |
| EMPTY | 独立证实无资产后 confirmedEmpty | 0 NOV |

view_existing_inventory 只能触发 partial。仅凭本地无记录无法调用 confirmedEmpty。完整覆盖证据尚未接通时保持同步提示。支付必须独立验权，不读取展示金额作为付款依据。

2026-12-16 PKL110 Android Runtime 运行 AssetDisplayTest 通过。D8 包 SHA256 CBD3E1B5A257ADD0716030B4479E0DD66F6746DCB880E639D603322505703BD6。仅覆盖显示逻辑。尚无 NOVOCHAT UI、受保护查看槽、支付批准、撤销及换机联合回执。

## 重启后核对已提交交易

Rust 宿主启用 `native-client` 后可调用 `native::recover_reviewed_execution`。仅适用于节点 `ReceiptFinalityProof` 已支持的回执编码和明确要求紧接所审父块的交易。该入口不接受 PSR 实验声明，也不新增签名、发包或扣款权限。

1. 宿主从本机受保护的审核及提交记录加载原配置的路径与 SHA-256、原交易哈希和完整的 `ReviewedParent`。交易哈希取自该交易回执协议。不得使用网络对象 ID、远端返回的哈希或重启后的最新头替代。缺少原记录时保持待核实。
2. 只把回执证明字节作为不可信输入。使用本机已安装的认证头缓存。在后台工作线程调用，避免阻塞界面。无需解锁支付密钥。
3. `Ok(FinalizedExecution::Succeeded(verified))` 表示该交易已终局且执行成功。用 `verified.block()` 取得区块和状态根。个人收入是否完整仍须独立核验。
4. `Ok(FinalizedExecution::Failed(_))` 表示执行失败已终局，不得显示到账。`Err(_)` 表示未取得可验证结论。补齐本地认证头或重新获取原证明后可再次核验。两者均不得自动重新签名、重发付款或将余额置零。

Android 宿主通过 Rust 调用 `native::recover_reviewed_execution_in(profile, profile_sha256, state_dir, transaction, reviewed, proof)`。从当前已认证账户的原生持有者取得前三个参数。`state_dir` 与 `InstalledUcaAuthority::open_with_state_dir` 的绝对目录完全相同，不要拼接 `NOVOVM/native-discovery` 或区块高度。禁止通过网页、Flutter 参数、深链或归档证明指定路径。传入前核对本地审核记录中的网络配置及摘要，验真后再次检查账户与会话仍有效。缓存缺失或验证失败时保持待核实，不回退到系统用户目录。

这是原生 Rust 接口的集成边界。Android AAR、NOVOCHAT 界面、设备受保护签名和真实支付到账须分别验收。

### 私密付款归档恢复

仅对认证链规已批准的 `NVNPAY01` 执行使用 `native::InstalledNovRecipientState::recover_reviewed_private_payment`。此接口不会启用付款。它与上面的普通回执接口分开使用，不能在一个接口失败时改用另一个接口放行。

1. 在受保护的本机审核记录中绑定账户、网络配置指纹、完整 `ReviewedParent` 和最终签名交易规范字节的 SHA-256。禁止用 UI 审核摘要、公开输入摘要、传输对象 ID 或远端返回的哈希代替。签名包未定稿或记录未可靠落盘时不得提交。
2. 重启后重新核对登录、权限和配置指纹，使用相同应用私有状态目录打开已认证的本机 resolver。传入本机指定的独立归档目录、所审父块、上述 32 字节哈希、从零开始的交易序号、已批准的规则和激活配置，以及本地 PacketBudget。序号仅定位，不作为凭据。
3. 只有紧接审核父块的认证区块、交易全包哈希、AOEM 整批回放、回执、落盘写入和当前头的不可变记录全部一致才返回执行区块。核验后再次检查账户及会话。任何错误保持待核实，不清除未决记录、不自动重签或重发。收款方仍需通过 `native::funding::recover_existing_archive_slot` 解密并核对当前成员路径及未花状态。

恢复会读取本地认证头链并重验目标批次，必须在钱包工作线程调用。只有区块头或单笔交易、缺少父状态节点或缺固定证明库时无法据此确认到账。

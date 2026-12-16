> Historical qualification at or before 65fd220f. The payment share adapter and
> Rep4 runner have been removed from the node and protocol. These commands
> and worker requirements do not apply to current ordinary NOV payments.

# 六槽离线包与 U32Q 独立材料核对

仅用于隔离验收。运行 Python 3.11 或更高版本，使用本机受保护路径。
独立工具的源码为 sdk/mobile/android/verify-six-vector.rs。核对程序固定
C 端调试版可执行文件、AOEM 运行库和参数的 SHA-256，调用只读命令。
重编译后必须重新核对指纹，不要把自报摘要作为信任输入。

    python -B scripts/diagnostics/check-six-qualification.py read EXE DLL PARAMS DIR
    python -B scripts/diagnostics/check-six-qualification.py read-respend EXE DLL PARAMS DIR

EXE、DLL、PARAMS 用绝对路径。DIR 中仅读取 header.bin 与
offline-only.nvnpay。read 对应离线首笔，read-respend 对应离线后续支出。
独立验签验真与本地字节复核可以并行，全部完成后再复查文件。运行期间不允许其他进程改动
验真器、依赖、参数或输入。脚本无组包、填写份额或启动网络功能。

另有独立材料时可同时提供以下选项，缺一拒绝。

    --chain CHAIN --parent PARENT --rules RULES --statement STATEMENT --pin PIN
    --binding BINDING --mirror MIRROR --party INDEX --session SESSION

按 U32Q 启动器 1c9fc6f3 的顺序，链配置 52 字节、父块与状态根 64 字节、
父状态规则 72 字节，声明 340 字节。单席复核记录 404 字节，独立绑定
384 字节，邻席提案摘要 32 字节。INDEX 为 0 到 3，SESSION 是本地独立确认
的 64 位小写十六进制字符串。核对程序只做公开字段一致性比较，不接收秘密
份额，不构造这些文件。保护本地访问权限，不将关联数据写到日志或提交仓库。

既有测试包固定在 OFFLINE ONLY / UCA32 SIX / NO LEDGER 域。
其签名证明一次性签名钥认可本包。缺少经独立认证的父状态、支出控制器授权、
工作席位及状态份额来源、同见证核验和未消费证明时，不能从包本身推导补齐，
也不能移用到其他链域。即使字段相符，脚本也不会作出准入判断或执行 MPC。
从同一包反推 pin、规则或受益授权会破坏独立性。生产交易不可使用此脚本。

## C 端已封存离线数据复核

mobile-six-183 的 qualification.sha256 自身摘要为
47B7B1D5D99BC2AD1E146A7DF87C902345EBFF97D51C65A9A2A2EAA0C88C1B83。
11 组 pkl-0 至 pkl-10 的公开头和包逐份与该清单一致，均经调试版验真器
只读重验。11/11 签名和证明通过，88 项包级拒绝测试通过。纯验真中位约
65.47 ms，解析、验签及验真中位约 65.67 ms，不计进程启动或验真器准备。
offline-vector-pair 的 read 与 respend/read 分别按相应模式验签验真通过，
另有 16 项包级拒绝测试通过。将后续支出按首笔模式读取时拒绝。
没有独立会话材料，字段核对未取得真实正例。未运行 MPC 或对接终局状态。


## U32Q 的最小依赖与计时边界

- 钱包 certified_k13::prepare_offline_payment 可在确认前准备整条票据路径、
  控制器和费用。export_prepared 在两次签名及导出阶段重查认证头。
  单票据三输出仅限定本套件，不截断其他路径。
- 节点 review_uca32_export 从认证头读取当前资产控制器。底层
  review_k13_uca32_authorizations 同时验证控制器签名及一次性签名。
  Parent::review_statement 读取真实票据、未花费状态和输出空位。
  当前节点封装丢弃返回的 96 字节声明，未接入独立份额分发。
- Parent::rep4_qualification_pins 需要另行完成双签验真。rep4::bind
  把完整交易包摘要、声明、会话及各席状态和支付摘要纳入 effect。
  因此可预备本地状态，不能提前确定最终 effect 或跳过双签。
  同一包导出后可让独立验真与只读字段检查并行，合流前不可交付结果。
  本工具额外拒绝零代次、空白或重复的席位摘要。摘要不同不保证席位独立。
- local_field_checks_ms 覆盖独立复算公开输入摘要、三个密文摘要、
  一次性公钥引用及可选本席核对。joint_diagnostic_wall_ms 从输入快照
  完成后计至合流及复读，包含子进程启动、初始化与八项负例，排除首次
  文件读取和工具哈希校验。不可用作支付或 MPC 耗时。文件须保持只读，
  前后复核无法保证期间没有短暂更改。
- python -B scripts/diagnostics/test_six_wire.py DIR，其中 DIR 指向
  mobile-six-183。11 份原始包字节复核通过，440 次字段替换拒绝。
  单独重跑 pkl-0 的独立验签、证明验真及八项负例均通过。此次未提供
  真实 U32Q 会话或受保护资料，未执行 MPC、状态写入或签发。


## 只读核对重复支付键

    python -B scripts/diagnostics/check_six_replays.py DIR1 DIR2 ...

每项指向一个六槽封存目录。退出码 0 仅说明这批字节没有重复键，1 表示
存在重用，2 表示输入缺失、格式有误或链域不一致。工具拒绝混合链域。
同链比较时按 private_nov.rs 的 private_state_key 规则分开统计 Nullifier
与票据承诺，不以父根、会话号、整包摘要或证明字节作为去重键。一次性公钥
复用另记为钱包隐私冲突，不新增共识规则。只输出总数，不保存索引。

本地实跑 mobile-six-183 下 pkl-0 到 pkl-10 得到 11 个不同包摘要，但仅
1 个公开输入摘要、1 个 Nullifier、3 个不同输出承诺和 1 个一次性公钥。
以独立付款批次检查时退出 1。这些记录保留为同一组输入的性能样本，不能
统计为 11 笔独立付款。重复传入同一个 pkl-0 也退出 1。缺失目录退出 2。

offline-vector-pair 的 read 与 respend/read 得到 2 个 Nullifier、6 个不同
输出承诺和 2 个一次性公钥，退出 0。此处未验证父状态连续性、输入所有权或
复花关系，不能由公开包推断谁花了哪个输出。依然需要认证状态读取、
两种授权签名、独立证明验证、资产门禁和同一原子状态提交。

# 六槽离线包与 U32Q 独立材料核对

仅用于隔离验收。运行 Python 3.11 或更高版本，使用本机受保护路径。
独立工具的源码为 sdk/mobile/android/verify-six-vector.rs。核对程序固定
C 端调试版可执行文件、AOEM 运行库和参数的 SHA-256，调用只读命令。
重编译后必须重新核对指纹，不要把自报摘要作为信任输入。

    python -B scripts/diagnostics/check-six-qualification.py read EXE DLL PARAMS DIR
    python -B scripts/diagnostics/check-six-qualification.py read-respend EXE DLL PARAMS DIR

EXE、DLL、PARAMS 用绝对路径。DIR 中仅读取 header.bin 与
offline-only.nvnpay。read 对应离线首笔，read-respend 对应离线后续支出。
先独立验签和验真，再核对 137 字节恢复封装。运行期间不允许其他进程改动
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

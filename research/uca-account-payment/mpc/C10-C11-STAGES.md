# Rep4 播放器计时与四机链路对照

2026-12-14 北京时间。A/P0、C/P1、D/P2、B/P3 各持本席临时实验凭证。C10 用 apfl_carry，C11 用 apfl_cmp4。两轮按同一算术关系生成不同的一次性测试输入，只执行 valid。固定八行工作表、单笔支付、一个输入和三个输出。无用户资产、签名、准入、链写入或终局。两轮共享相同网络拓扑，B 经 C 的专用 SSH 转发，A/C/D 之间走受限局域网和各自的 WSL 入口。

## 如何复核

- 在 mpc 目录运行 `python3 -B compare_stages.py stage-pair 10@1797185075 11@1797185205`，再运行 `python3 -B -m unittest test_stages test_round_pair test_compare_arithmetic_logs`。归档仅含脱敏计时和公开结果，去除行末空格。各席校验四证书固定集、本人密钥匹配、播放器及字节码清单。公开结果哈希只证实同轮一致性。
- prepare_stages.py 复用原准备器，传入全新私有目录、apfl_carry 和 apfl_cmp4 的制品根。各席单独分发，不可复用旧输入。测试台记录的 MP-SPDZ v0.4.4 文件摘要同 C8/C9。对照时不更换播放器、统计安全参数和认证方式。
- stage_links.py 为独立的定长回声，分别计到 TCP 入口、完成双向 TLS 并匹配对端固定证书、发送请求并收到匹配响应的时间。TCP 可能仅连接到本地转发器。首个回声也可能含服务端剩余认证。各方向只测一次。跨 B 的时延同时受地理距离、线路和转发影响，不可直接减去局域网时间推算转发开销。
- MP-SPDZ Protocols/Rep4Share.h 把 Direct_MC 定义为 MAC_Check 的别名。Processor/Online-Thread.hpp 中的 -d 不会切换 SSH 或网络路由。未把该选项用作物理直连对照。

## 时钟

播放器启动到退出用单调时钟。lab_timing.py 在读取 stderr 时记录公开行时间，存在管道及进程调度误差。Processor/Machine.hpp 的 prepare 完成后打印 Setup took，随后启动 timer[0]，运行主程序、停止线程、输出统计、调用 print_timers，再做全局发送量汇总。Time 包含在线和实时预处理。不得把它们再加到 Time 上。Setup took 与启动至 setup_end 也重叠。额外时间按启动至 setup_end、计时边界残差、time 至 global、global 至退出分解。

Networking/CryptoPlayer.cpp 每个实例建立两套连接并对对端逐个完成双向加密连接。机器和工作线程都建立通信上下文。不能把整个 setup 归因于单个 TLS 握手。Networking/Player.cpp 的 NamedCommStats::print 跳过发送零字节的项目，故 P3 可能有未单列的计数。报告中的计数不等于实测 RTT。

## 实际测量

|版本/席|启动至准备完 s|在线 s|实时预处理 s|内部 Time s|全局统计 s|末尾退出 s|墙钟 s|
|---|---:|---:|---:|---:|---:|---:|---:|
|C10 A|13.611|8.436|4.711|13.467|0.316|0.004|27.397|
|C10 C|12.782|8.168|4.366|12.842|0.300|0.005|25.929|
|C10 D|13.839|8.522|4.621|13.466|0.317|0.004|27.626|
|C10 B|13.826|8.384|4.702|13.464|0.160|0.033|27.484|
|C11 A|13.509|7.769|0.577|8.667|0.316|0.015|22.506|
|C11 C|13.028|7.717|0.300|8.329|0.300|0.003|21.660|
|C11 D|13.641|7.799|0.320|8.438|0.323|0.314|22.715|
|C11 B|13.743|7.711|0.574|8.667|0.048|0.014|22.474|

C10 D 的 14.160 s 额外时间中 13.839 s 位于准备结束前，0.317 s 在全局统计，0.004 s 退出。C11 D 的 14.277 s 中上述三段分别为 13.641、0.322、0.314 s。内部 Time 与管道边界有亚毫秒级差异。两次均未消除准备开销。B 端 bridge.log 为实验转发器的连接时间与本地 Unix 管道就绪时间。每轮 B 主动连向另三席共两批、每批六条连接，C10 分别在预约时刻后约 0.078、4.948 s，C11 为 0.060、4.845 s。它们与准备窗口重叠，不能将两批的间隔全部归为握手。另有四条属于中间 TLS 补测。

四席逐轮公开输出一致。总计数 81 → 53，在线 50 → 49，预处理 30 → 3，发送合计 11.2281 → 0.485166 MB。仅一对跨机正例。另行提交的 apfl_bin 未用于本次四机。独立安全验收仍缺恶意协议实现、预处理污染、真实授权、独立认证供应和最终状态提交。

## 路径控制的失败与限制

北京时间 02:04:10 的首次探针 C 未满足启动时间检查，整组作废。02:06:12 另做独立 TLS 探针，stage-pair 的 links 文件只保留这次，未合并两次结果。10/12 个方向有有效回声，严格完整性检查拒绝。局域网 A、C、D 之间六方向的首个认证回声中位数 5.455 ms，经 C 映射涉及 B 的四方向 313.433 ms。两者未控制地理距离，不能作为同路径转发增量。A→B 和 D→B 报 Errno 113，B 等入站超时。复查时 C 的 B 映射地址所在 WLAN 为 Disconnected，地址状态 Deprecated，以太网仍可用。B 主动向三席建立的算术通道不以 A、D 反向主动连接 WLAN 成功为前提。

缺独立 B 直连、四席原生 NOVONET 数据会话和身份。未借用 H17 或现役凭证，未放开公网监听。原始记录的 SHA256 如下。

    a05231365b7767e83cb22a32a12eecef19aa6a7ee6f8161c46754895e371ae0d  P0-10.log
    439113a2570ed1f93ba121497885c58f87e1286c5a050f4537f893f1a570b3b8  P0-11.log
    82d95b29b9d21fc5636ae54dd770e7156c7c904ccfcc6a472d8d9ef5ae321b27  P0-links-b.log
    b17d5aece0bf050ab1c5e7c10601772665bfaf1ee6a34713f03c4e320a65cafd  P0-links.log
    3781f6479f45e202176469963510956fc4b4040330e6f211e1007c770666ca12  P1-10.log
    aa7d261c3ee574f6d631fa1cc7e0ae91c9ae6d5da81fca3a0c1436511b2e1b2b  P1-11.log
    5b354cb5d755a1322ae83e7e7fe4c9cfb000209cad5077989a0d6af07ccab599  P1-links-b.log
    e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  P1-links.log
    69877d56e37e57df7bf5a601acc85ccc1bbdac12904eba53d612eaddd1986841  P2-10.log
    6a35a5f8ec65a91a8354508a93f3b15489681bbcdef486e3d7a9ea560ef601b9  P2-11.log
    ce96312729fd3d877b73016575ba7675c8e01b3c280138d6ad204a355e0d32c5  P2-links-b.log
    b3ce02083f6e26d712d1e8528b2924f48df99fee80c00d870d73ea2f14bfb02d  P2-links.log
    80ce04c3f349eb442a97fbe8ed40e79b88e33e67af5c496334b82f35e25f62fc  P3-10.log
    a43bfff2344a62774d7b7bac938b13353c33909c6f791ce3357a21c7b8faf4bd  P3-11.log
    5e456c714f233c254106b55928deb76ed218d7b9b2b0dd57c1a56202496b1c83  P3-links-b.log
    37de9c638dab202cc266fbab7b9a51850642d3e6c379ef237a8807d24d1b3090  P3-links.log
    692e280c1af049fc300ff86526bf6dc5d33c085827256db0666801b62dbf292d  io10.log
    637035cfbe16c8cc2ceeb11880e78bf0e1dac69f5d12c119258122d0068914e6  stages.json

# Windows 存储与节点退出核查

2026-12-14，新西兰当地时间。基于 d3ee35ff。原始对照见 [元数据计时](NOVOVM_METADATA_TIMING_20261214.md)。未运行新一轮大负载，未打开 C 隔离节点数据库，未部署。

## 设备和异常

系统仅识别 Disk 0，SAMSUNG MZVL21T0HCLR-00BL2 NVMe。C、D 为其分区，剩余约 4.12、6.74 GiB。系统报告 Healthy，49 °C，Wear 字段为 0，不可纠正读写错误字段为空。可靠性计数器 FlushLatencyMax 200 ms、WriteLatencyMax 123 ms，不能定位发生时刻。近三天筛查未见 Disk 7/51/153/157、存储重置 129、NTFS 55 或 WHEA 17/18/19。不能排除间歇性故障。

系统 6008 报告两次异常关机，时间为 15:44:18 和 16:08:04。两次后续 Kernel-Power 41 的 BugcheckCode 为 0。未发现节点应用崩溃记录。C 的 qual37.stderr 有 676 条进度写入空间不足错误。首条出现在第 177 行，此前已有 8 次目录超时和 18 次逻辑流停止。52 次到达关闭阶段，观察 25/26、UCA 查询 24/26 已超过 8 秒。不能将目录失败全部归因于磁盘。最后快照 H17 链头与前次一致，H18 R318 Precommit，待交付 10 条，未完成原库恢复和防双签状态验证。

## 小规模 ETW 核查

使用与前轮相同的 Windows Release 测试程序及 AOEM DLL 96f3271bf052bfeeae14c86c3d7e2d047008d7770bf8109122d31efee3b465e7。运行 persistence::metadata::tests::real_ 的五个隔离测试，串行执行。仅本次测试期间打开独立的 32 MiB 上限循环跟踪，会话已关闭。Kernel-File 掩码 0x60，Kernel-Disk 掩码 0x8000000000000000。按进程和 FileObject 关联 Create/Close 与数字编号 .log 文件，按 IRP 配对 Flush 21 和 OperationEnd 24。129 次文件刷新全部配对，状态均成功。包括库创建和重开，不能视作共识每次写入的纯同步成本。

|范围|次数|均值 ms|P50 ms|P95 ms|最大 ms|
|---|---:|---:|---:|---:|---:|
|测试进程 WAL 文件刷新|31|1.750|1.806|2.109|5.831|
|物理盘全部刷新|168|1.653|1.708|1.882|5.745|
|物理盘全部写请求|495|0.057|0.023|0.067|14.480|

磁盘事件 10/11/14 按 HighResResponseTime 除以 QPC 频率 10 MHz。以完成时刻回推起点，读写及刷新区间同时在途峰值约 5，包含系统其他进程，不能代表控制器硬件队列深度。文件与设备层 IRP 未直接匹配，不能相减估算引擎开销。缺少原大负载同时段 ETW 与函数时间戳，无法判定高度推进 10.09 ms 的剩余成本。

4 项通过。real_oversized_metadata_is_rejected_and_cannot_be_repaired_by_transition 在注入 MAX_VALUE_BYTES + 1 时即被 storage_wire.rs 拒绝，未执行读取损坏值、冻结和禁止修复断言。未放宽限制。原四轮 LOG.old 中各四次 compaction_finished，单次用时范围依次为 356–715、535–726、166–602、454–690 ms，无单调增长。不能推断是否阻塞关键提交。

## 复测条件

需要同机独立健康存储或先释放足够空间。固定旧节点、AOEM 和负载，在新建隔离库同时采集写入边界、WAL 刷新、设备事件、压实与阻塞。用独立时钟关联证据区分 Decision 和 AdvanceHeight。保留两次耐久确认、防双签和冷恢复。没有证据支持修改协议或取消同步。

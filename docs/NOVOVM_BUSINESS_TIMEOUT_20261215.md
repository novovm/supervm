# NOVOVM 业务计时与高轮接管 | 2026-12-15

## 范围

基于 915c2095 审阅，合入时父版本见 Git。旧版 R77、R444 的 45 秒超时记录保留在 NOVOVM_H17_MERGED_ACCEPTANCE_20261215.md。以下只覆盖 Windows 单机四端组件，未改现役 H17、AOEM、签名格式、验证者权重或正式 H0。

生产计时使用本地业务失败次数 k。提议等待 5+5k 秒，两个投票阶段各 5+k 秒，按原资格首次启动，已启动的计时不重算。真实轮次仍用于提议者、锁定、签名及证书。当前高度业务锁存后，每次实际参加且未决的换轮最多增加一次 k，随原日志条件写入，持久 ACK 后可见。新高度归零。新增 34 字节本地记录和 32 字节校验值，未增加同步批次。旧库两项全无按旧版迁移，单项缺失或校验失败拒绝。两项同时被删除无法单靠本地记录与旧库区分，不能防整库回滚。

换轮确认后清理旧轮选池游标，复用原池、原字节和缺失位图补送新提议者。未把通道接纳当成终局。旧的仅提议者持有正文测试单独保留，不用于报告接管时长。

## 计时与验真

Windows test profile，四套 AOEM 存储、四个本地 UDP 所有者，同进程驱动。高轮通过测试签名证据建立，空闲一小时使用移位时钟。暂停指定提议者轮询，入口同时避开下一任提议者。以唯一一次 DeferredRpcHandler::start 前为起点，RpcLifecycle 自动传播、选池、提议。在线端逐库核对归档提案、QC、原 NUAP 字节和唯一授权回执。恢复落后端到四库同头，关库后独立子进程使用预先选定的验证者公钥、上下文、父块和原输入冷开一库，调用 verify_with_decision 并核对恢复候选及回执，篡改证书必须拒绝。总时间包括追赶、关库和子进程退出。每轮候选可重新执行，最终归档只允许一笔。

真实 AOEM 生成 ML-DSA-65 应用授权，验证者使用测试签名器与 FixtureVerifier。未经过独立客户端原生网络提交、生产共识密钥、远程 FinalizedHeader 查询或独立重放全部状态。子进程重新读取同一数据库，无法代替独立信任域。未证明四台独立主机 Release 达标。


## 实测

round_bft 101 项通过。节点定向 15 项通过。原始日志 handoff45g.log SHA-256 37EE616CF25072221F72ABD082D852E2E9E81B54A999C5ED5FEA4752206AE2A1。阶段采样与回执标识见同名 JSONL，按测试顺序分组，单调计时均以本次提交前为零点。

| R | 指定提议者离线 | 第三票延后 | QC 轮次 | 各端换轮 ms | 在线端持久完成 ms | 含子进程总计 μs |
|---:|---|---|---:|---|---:|---:|
| 444 | false | false | 444 |  | 554 | 748372 |
| 0 | true | false | 1 | 10247/10225/10228 | 10420 | 10793374 |
| 100000 | true | false | 100001 | 10235/10226/10228 | 10411 | 10773301 |
| 444 | true | false | 445 | 10221/10211/10214 | 10404 | 10780947 |
| 77 | true | false | 78 | 10237/10227/10236 | 10401 | 10743810 |
| 88 | true | false | 89 | 10223/10214/10220 | 10392 | 10719749 |
| 444 | true | true | 445 | 17089/17086/17086 | 17267 | 17598458 |

## 故障与边界

- 首次测试在归档读取阶段耗尽时限。持续轮询 RPC 投影后，原有有界读取通道可以释放。换轮可能执行两轮候选，分别检查执行数与归档单次生效。在线 RPC 四端均有完整正文，原先要求至少三次取回正文的断言在专门的 leader-only 用例中保留。
- 旧日志与计时器测试先因 direct NOV transfers retired 拒绝，换 NUAP 后旧请求构造器仍报 expected native NNX1 V3 Transfer。改用现有 from_application 并保留两笔输入的状态版本断言。另行运行的 real_three_heights_different_qc_subsets_lost_ack_recovery_and_corruption_rejection 仍因旧转账入口退役失败，不计入通过集。两种后端的签名 NUAP 三高度独立运行。
- 两名投票者七秒内无终局，恢复第三名后才允许完成。网络恢复后至少需三个诚实节点在同轮有重叠可用窗口，提议等待须覆盖进入时差、取回交易、准备、传播和本地验证，投票等待须覆盖相应阶段的传播与处理开销。尚未证明持续多轮弱网、不同 k、长分区、目标提议者冷启动丢池后补送和真实进程断电矩阵。没有把定向用例当作全部产品验收或 TPS。
- 独立于本次计时，Y-rounds.txt 仍记录 no-native 和 eligible=0，未据此认定公网双观察或 NovoRUDP 回切已完成。

## 复现

Windows x86_64，AOEM SHA-256 1b764a36c1f782425237d40446d4ea827f56a66fb341b870855d84c15acdce50。节点测试 EXE SHA-256 8f349312c65759240f891429957ddcedd0e7f0c8f699abc48ca0c44e976457be。使用 runtime-rebuild、CARGO_PROFILE_TEST_DEBUG=0、CARGO_INCREMENTAL=0。按 scripts/ci-native-runtime-candidate.ps1 -Platform windows-x86_64 的 library 设 NOVOVM_AOEM_TEST_LIBRARY 和 NOVOVM_AOEM_DLL，runtime_manifest 设 NOVOVM_AOEM_TEST_MANIFEST、NOVOVM_AOEM_MANIFEST 和 AOEM_DLL_MANIFEST。

```text
cargo test --locked --offline -p novovm-consensus --lib round_bft -- --test-threads=1
cargo test --locked --offline -p novovm-node --lib --features iroh-transport,novovm-exec/k13-uca32 --no-run
<node-test-exe> --list
<node-test-exe> --include-ignored --nocapture --test-threads=1 resident_idle_ native_lifecycle_single_body_three_heights_ real_aoem_pacemaker_quorum_timers_ack_and_locked_catchup_recovery real_four_validator_journals_persist_before_emit_recover_and_reject_stale real_lost_signing_ack_recovers_exact_vote_without_second_prevote native_nil_precommit_recovery_requires_quorum_and_advances_only_after_ack
```

# 旧 NOV 执行入口退役后的持久化复验

Windows 隔离环境，SUPERVM 源码基于 a88faba7。先对原有测试二进制加 `--include-ignored` 复跑，34/62 通过。23 项在 `packet/tests.rs:157` 创建已退役的转账计划时失败，5 项在 V4/V5 夹具声明余额键或 nonce 键时失败。两处都发生在各项本来要检查的断言之前。旧运行结果保留。

本轮使用仓库 Windows AOEM 动态库和共享编译目录，重新编译后按同一过滤条件复跑。62 项通过，0 失败，0 忽略。独立执行计划和隐私经济的 34 项、父块回执恢复的 2 项、真实应用授权原子失败与重开、原生转账入口退役检查也通过。这里没有执行 PSR 转账。

```powershell
$env:NOVOVM_AOEM_TEST_LIBRARY=(Resolve-Path 'aoem/windows/core/bin/aoem_ffi.dll').Path
$env:CARGO_TARGET_DIR='D:/WEB3_AI/SUPERVM/target/runtime-rebuild'
$env:CARGO_BUILD_BUILD_DIR=$env:CARGO_TARGET_DIR
$env:CARGO_INCREMENTAL='0'
$env:CARGO_PROFILE_TEST_DEBUG='0'
cargo test --locked --package novovm-node --target-dir $env:CARGO_TARGET_DIR --features iroh-transport --lib -- 'native_pipeline::persistence::' --include-ignored
```

## 原始 28 项逐项对应

以下用原测试名标识。存储类走现行 NUAP 的真实准备和重读函数。内容类走同一套只读编解码和约束函数。退役类还要求原交易或原键无法建立计划。测试中的历史行没有执行、持久化或认证权限。准备和冷读始终要求正常构造的 BatchPlan。

| 原测试 | 迁移后的检查 |
|---|---|
| exact_packet_roundtrip_keeps_body_access_receipts_nodes_and_all_commitments | 存储，NUAP 多行往返、原始声明、收据、节点、资源和全部承诺 |
| immutable_nonce_projection_keeps_last_actual_receipt_and_one_allocation | 内容，失败行也取最后实际 nonce，投影引用不变 |
| receipt_projection_codec_preserves_u128_and_distinct_failure_conditions | 内容，最大 u128、失败种类和截断 |
| structured_plan_keeps_exact_archive_receipts_and_cold_recovery | 退役，APFL 和原行编码及投影相同，热计划、结构化输入和冷解码拒绝 |
| marker_absence_is_not_completion_but_completed_missing_records_never_repair | 存储，缺标记和已完成记录损坏分开处理 |
| altered_marker_document_and_node_or_hidden_tail_are_rejected | 存储，标记、文档、节点或额外尾块被改均拒绝 |
| reads_are_bounded_and_response_count_errors_never_become_absence | 存储，多设备授权跨块读取，错误响应条数与缺失区分 |
| each_resource_boundary_is_measured_once_and_rechecked_at_store_admission | 存储，所有上限精确通过，减一拒绝 |
| malformed_counts_and_lengths_fail_before_allocating_declared_content | 存储，伪造长度、截断和尾部 |
| independently_changed_context_body_or_commitments_are_rejected | 存储，逐字段破坏头部与承诺 |
| receipt_hash_accounts_signer_nonce_fee_and_journal_relations_are_checked | 内容，逐项改写回执及跨账户格式跳号 |
| receipt_codec_refuses_trailing_bytes_and_unknown_variants | 内容，非法变体和尾字节 |
| manifest_order_and_content_hash_are_not_accepted_on_trust | 存储，重新核对节点哈希和清单唯一序 |
| controller_packet_cannot_claim_a_delegated_budget | 内容，控制者不能领取委托额度 |
| proportional_packet_binds_quote_basis_even_when_rounded_fee_is_unchanged | 内容，舍入后仍检查签名金额 |
| uca_packet_roundtrip_preserves_authorization_budget_and_unchanged_nonce | 退役，保留失败行、预算与 nonce 的双解码，冷热拒绝 |
| asset_structural_packet_reuses_plan_and_matches_independent_cold_decoder | 退役，NUAS 结构化行匹配原始行，冷热及结构化计划拒绝 |
| typed_asset_preparation_keeps_commitment_root_and_writable_access_checks | 存储与内容，NUAP 根与承诺，旧资产写权限及余额变更 |
| uca_packet_rejects_authorization_effects_and_budget_prefix_changes | 内容，授权、预算前缀、手续费和跳号 |
| uca_packet_rejects_domain_relabel_old_document_and_missing_outputs | 内容和存储，错误域、头、截断和缺失输出 |
| uca_packet_commitment_covers_effect_tail_and_rejects_unknown_codes | 内容，同时篡改两项预算仍被顺序承诺拒绝，未知码和尾字节拒绝 |
| uca_packet_enforces_signed_reservation_even_when_actual_fee_is_zero | 内容，按签署上限预留 |
| asset_management_packet_rejects_budget_nonce_fee_and_signed_account_tampering | 内容，拒绝管理失败后的任何效果或账户篡改 |
| v4_asset_cold_codec_preserves_typed_outputs_and_asset_projections | 退役，V4 授权可重读，旧资产投影仅校验内容，旧键拒绝 |
| v5_asset_archive_preserves_the_original_receipt_and_nonce | 退役，V5 授权可重读，旧资产 nonce 仅校验内容，旧键拒绝 |
| all_document_headers_reject_false_profile_or_branch_relabels | 退役，单独改程序、回执类型或重标文档均不能获准 |
| v4_branch_selection_and_homogeneity_do_not_follow_relabelled_bodies | 退役，混合主体和错误分支不能产生可存储候选 |
| v4_asset_tail_requires_exact_count_known_codes_and_bound_effects | 内容，精确条数、已知授权码、预算与承诺 |

旧资产成功入库的正例已退役。新测试不宣称能把历史资产包重新载入为可执行状态。未来 PSR 的授权、金额守恒、重复收入拒绝与冷恢复仍须用同一份真实 PSR 支付单独验收。

## 回执的父状态边界

`recover_reviewed_execution` 只用于已有收据编码、绑定精确父状态的审核对象。它检查执行块的直接父状态。若已在 h+1 执行，查询时链头继续前进不影响历史证明本身。若错过 h+1，不可把别的父块替换为审核对象。缺失或无效证明只表示未知，不能触发自动重签或重发。重做支付前必须依据认证终局状态确认旧请求未生效且无法再执行，再以新父状态重审、重新出证和签名。该接口没有规定未来所有支付的有效窗口，也没有测得三秒到账。

额外检查发现默认 iroh-transport 的 `actual_uca_startup_three_pins_reopen_and_legacy_asset_rejection` 仍触发 `direct NOV genesis retired; manifest approval cannot issue notes`。它位于 service/config，未计入持久化的 62 项。未放开创世入口。

同一源码增加测试特性 `genesis-pair-qualification` 后，校验 `NOV_H0_TEST_DLL` 的 SHA-256 为 `0FC4DE9929D0BC1FE23F7F3A3403CF8D568A277E90A73C337C8A66404622FD67`，同一三项锁定值与重开测试 1/1 通过，另一次筛选同时运行 Windows 受保护节点密钥冷重开、上述持久化和回执测试，65/65 通过。两组结果有重叠。此处仅在隔离目录使用临时测试身份，正式配置启动和手机支付仍需分别验收。

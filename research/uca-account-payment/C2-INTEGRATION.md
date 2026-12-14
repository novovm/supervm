# C2 isolated integration record

Source baseline 81178255. NO RELEASE. No production parameters, credentials, receipts or transactions are contained here.

|Component|Source and evidence|Remaining requirement|
|---|---|---|
|Node, economics and payment|Main 0a0f08d3 integrated by ed9cb03d. Native note_state::private_ 16/16 with AOEM, including contribution replay, recovery and reopened spent marker.|Actual authorized issuance archive, finalized payment domain and current authorized note. Preview does not replace production genesis or enrollment.|
|Wallet|59f0606e on 3c15df95, native-client + k13-uca32-six-research. certified_k13 3/3. The single-input three-output shortcut rejects other geometries and stale review before signing.|Device-bound signer, genuine note recovery, respend and finality. Keep UCA and Wallet separate.|
|MPC|50c83425 and 81178255, Linux host offline checks. Separate seat payloads. compare_arithmetic_logs.py requires four ordered stdout files and the same explicit start and interval.|All four machines must execute. Log consistency alone cannot authenticate hosts, authorize assets or certify active security.|
|NOVONET|a91303d8 integrated by 3c15df95. iroh-transport recovery tests 5/5 with the pinned H42 network archive. Ten paired full and warm medians 31399 and 7551 microseconds. Cold H41 549647 us and H42 append 21430 us.|Measure app-ready time, failures and pause traffic on E. Archive only for offline network verification.|
|AOEM|Separate repo 073e8bd1. PKL110 one input and three outputs, ten-slot offline suite, two hot samples per build. 6939828 vs 6920425 us. Reverse order aborted under global swap guard.|Do not claim improvement. fb8836f1 local VK reuse requires a separate runtime qualification. No switch across six and ten-slot profiles.|

## Single-payment contract

Before confirmation the wallet may prepare authenticated public parameters, a pinned proving context, current receiving material and the private membership path for its own input. Invalidate prepared work on changes to parent, authorization, fee, outputs or user intent. Recheck before invoking the protected signer. Do not send a stable account or note index to a public lookup service. Keep private input ownership, value and output binding intact. A cache hit never authorizes spending.

The node checks public domain, suite, proof binding and atomic spent state. A future MPC check must independently bind the identical private input and outputs to authenticated state and spending authority. No relation has been removed. Keep single-payment latency separate from server batching. Precomputation can move work outside the confirmation window but does not bound the cost of growing paths.

## Local evidence SHA-256

- c2-wallet2.log FE4DA71BD50C6805C7B51187A73DAAF8C3B8021872F3F93A8574DF3FFA000520
- c2-native.log 8A858455E5C0C1B91FD7902F7660A43155D6FDFCE83F8FB5CE2970DDB2FFDE66
- c2-h42.log CE134C83A43365BB79E6FF1C0D27E83426A66B02F37368F1092853069996C6BE
- pkl-abba1/results.json 56F2B6DDF9C5602799E90EEA3F3BAAA7B4836A42C3F8556AB6B7BA1E24228A9E

## PKL110 follow-up

AOEM 1efe43ff records the fb8836f1 top-window build, ARM64 library SHA-256 ABD8E4AF47FC7814B88B5BB60584C1AFF405CCDBC803F523C38C4892CD9D57C0.
One ten-slot offline proof, 29408 bytes. Cold FFI 11702091 us including 6901654 us proving.
Same proof rechecked with borrowed VK 86508 us and fresh context 2673751 us including VK setup 2516390 us.
Standalone C CPU verification 12126 us, cold total 421015 us. Ten negative cases rejected.
Peak sampled RSS 191980 KiB, process swap zero, global swap-out delta 1063 pages.
This one run qualifies neither sustained stability nor user payment.
Phone log SHA-256 9D3787E5E0758A73AAE28CB4223BBE0412713EC5BD88836F09B06C48A22C75DE.

# Windows Release 高轮接管复测

源码 08024031。Windows x86_64 单进程四个本地 UDP 投票端，原 AOEM 签名与验签实现，临时独立 ML-DSA-65 密钥。四库外另有预置相同父状态的独立重放库。唯一 NUAP 从非提议者 RPC handler 提交。离线通过暂停轮询，恢复前子进程验头并重放候选，恢复后四端同头并由子进程冷开验真。历史空闲使用移位时钟。没有部署或签署正式 H0。

cargo test --release --locked --offline -p novovm-node --lib --features iroh-transport,novovm-exec/k13-uca32 --no-run

测试 EXE SHA256 686D7D7C5A80BA87EF3CC5BBE46D23634DC98394A377B5F143ACFE9622997819

筛选 resident_idle_、real_three_heights_different_qc_subsets_lost_ack_recovery_and_corruption_rejection、native_lifecycle_single_body_three_heights_ 和两项观察候选与终局授权复验。15/15。verified_us 在第四端恢复之前测量，total_us 包含追赶与再开库。partition 表示第三票暂停七秒，delayed 表示第二任提议者在第 8 至 22 秒暂停。结果不能外推为四物理机、真实公网丢包、节点进程断电或交易 TPS。

```text
{"event":"verified","round":444,"offline":false,"proposer":3,"sender":0,"switched_ms":[null,null,null,null],"qc_round":444,"durable_ms":207,"verified_us":366534,"command":"0x84781cc2c8642c31ae5a2fa08089fac2341ab46ff112533e201f4acb3261cac1","block":"0x0ebd96bc5ecada78e2318146e4428adac3fedc7f432db18c5c77d47c42982aa7"}
cold_verified round=444 offline=false partition=false delayed=false total_us=519541
{"event":"verified","round":0,"offline":true,"proposer":3,"sender":0,"switched_ms":[10155,10155,10155,null],"qc_round":1,"durable_ms":10220,"verified_us":10377687,"command":"0x8956f4f4bfcdec32894358e746397ff8ed055aebce5816ce23d970a125e40d77","block":"0x59ff48fed4f8e0621ff79b7def98d2d5704cfe3311d54e76cd668fa4fb2d88d3"}
cold_verified round=0 offline=true partition=false delayed=false total_us=10588479
{"event":"verified","round":100000,"offline":true,"proposer":2,"sender":0,"switched_ms":[10151,10150,null,10152],"qc_round":100001,"durable_ms":10216,"verified_us":10366439,"command":"0x1dd3a663781c4f238e2ffbf8bb26b6f518541c88b5da7fc9857f5a098bd8a7ec","block":"0x7da0b2308f5a6580f76f4c1afa835778ad2623bc9028bb4a01e3d99e630c1682"}
cold_verified round=100000 offline=true partition=false delayed=false total_us=10577883
{"event":"verified","round":444,"offline":true,"proposer":3,"sender":1,"switched_ms":[10154,10153,10154,null],"qc_round":445,"durable_ms":10216,"verified_us":10373856,"command":"0x092e8467e90fdbf89dd5c23584ee773d6e64df25a1a8fefa455587c99b9ba337","block":"0x770376e9295ddf10bfef8116f03fca60ffb191aa31138f902f27ce251e9d97f3"}
cold_verified round=444 offline=true partition=false delayed=false total_us=10589011
{"event":"verified","round":77,"offline":true,"proposer":3,"sender":0,"switched_ms":[10155,10155,10153,null],"qc_round":78,"durable_ms":10221,"verified_us":10373593,"command":"0x8369ae0a00d426755cb0bb8d26f1dd50b3fc685ad3434a039305a980c61bf1f4","block":"0xfcd165f1089018c92c7d861716c291c27f102598df7cb97ef5be997ffdaa060c"}
cold_verified round=77 offline=true partition=false delayed=false total_us=10577145
{"event":"verified","round":88,"offline":true,"proposer":0,"sender":2,"switched_ms":[null,10159,10159,10160],"qc_round":89,"durable_ms":10226,"verified_us":10386104,"command":"0x86b472365b9bdf12e7bcd3783d5de9a5e5ce04ae408e9c62e3f0d52d7da597e5","block":"0x7a425213e61558ee6f60008cb9762a5320b33087e686782ab946ab97d90a88e0"}
cold_verified round=88 offline=true partition=false delayed=false total_us=10594115
{"event":"verified","round":444,"offline":true,"proposer":1,"sender":0,"switched_ms":[17032,null,17031,17031],"qc_round":445,"durable_ms":17098,"verified_us":17249469,"command":"0x03001ccdbe57f8e93f85a902d2e2204643511f02d9b7ea1269f08fa2769b571e","block":"0x5fbb02618e4ded578bd7925a82bf593f2f8c427f2e7e5a67fb76c4a142243d08"}
cold_verified round=444 offline=true partition=true delayed=false total_us=17455683
{"event":"verified","round":444,"offline":true,"proposer":2,"sender":0,"switched_ms":[10160,22005,null,10159],"qc_round":446,"durable_ms":34121,"verified_us":34294175,"command":"0x4baa63ae6df84f9911441298b00b045b395b213f350b2fbb0709f332e6d72cd4","block":"0xb166b873b8027af02327d19a86727c3d70cd2d07fc9a5c07df9d0e4b26ccf623"}
cold_verified round=444 offline=true partition=false delayed=true total_us=34496800
test result: ok. 15 passed; 0 failed; 0 ignored; 0 measured; 2007 filtered out; finished in 116.93s
```

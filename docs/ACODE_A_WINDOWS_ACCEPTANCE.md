# A 机 Windows 桌面验收

## R21 · 2026-12-29 02:15:56 UTC · 已核包，尚未运行

按 [R21 交接](NOVONET_ASAS_ACODE_HANDOFF.md) 核对 SUPERVM aee86469、AOEM-CODE d64d5a41 对应的独立包。版本 0.6.223，ZIP 410772546 字节，解压得到 1053 个文件。下列为静态文件 SHA-256。

| 文件 | SHA-256 |
| --- | --- |
| Acode-Portable.zip | 05246f24a2679283e7044e6748532d40d9efaad4bbeb054f48ee8a01bf0c22dc |
| Acode.exe | 6000c50fda48558c38df401e2b78dc31e7004adae3001a8863bd11c773739c99 |
| novovm-asas-client.exe | 1bf308f1307c5e519d54cda1502c10c1ad97eaf9390d603c7fd6020ac2587839 |

首个阻塞在启动前。Acode.exe 的 Authenticode 状态为 NotSigned。Windows 桌面操作技能要求运行新取得的软件前由用户即时确认。原安装仍在运行，未退出或覆盖，未发送测试问题。首次登录、模型列表就绪、传输及回切、问答、恢复与历史保留均待测。未换网。此记录不作为桌面验收通过依据。

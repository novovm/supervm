# NOVOVM SDK 0.1.0 的 iOS 构建验证

2026-12-01，E 端在 Intel Mac 按 C 端交接完成构建。SUPERVM 源码固定为 `e554413493d55b4afc402beac2f09df5831b231f`，AOEM 源码固定为 `90d4e579750afaca29f016e4a3c9054d9576ea1f`。工具链为 Rust 1.100.1、Xcode 26.5（17F42）、iPhoneOS 与模拟器 SDK 26.5。[构建交接与 E 端回执](https://github.com/novovm/supervm/issues/2#issuecomment-7314350014)

| 组件 | 验证结果 |
|---|---|
| UCA、钱包、冷钱包、AOEM Crypto | 四份 XCFramework 均通过 iPhone arm64、模拟器 arm64 与 x86_64 独立 Swift 链接及 Mach-O 平台核对。共 12 项。 |
| NOVONET | iPhone arm64 Release Rust 归档已生成，归档目标文件确认为 Mach-O arm64。 |
| AOEM 公开 IPA 参数 | 原生成器生成的六份文件全部匹配固定源码中的 SHA-256 清单。 |

AOEM Crypto 使用 `mldsa,native-uca`、shaderc 2026.2 和 glslang 16.6.0。BF16 和 CM2 着色器编译通过。Xcode 的 `bitcode_strip` 返回 `path=strip`，封装使用原构建脚本的复制回退并重新验证链接。

[SDK 组件及构建入口](MOBILE_COMPONENTS.md)提供依赖和构建说明。本次制品在 E 端保留，GitHub Releases 待发布。旧 NOVOCHAT 宿主另完成真机 AOEM 动态装载与签名向量验真。新版 App 的实际签名、UCA 开户、设备授权及 NOVONET 收发待接入后验收。

## 制品 SHA-256

以下 29 项均已从构建产物读回复核，路径相对于构建输出目录。

```text
0dae8beaa19a1a1ff97b15c14b0657aa577700ee97566529e2204098aae34480  uca/NOVOVMUcaNative.xcframework/ios-arm64_x86_64-simulator/libnovovm_uca_sdk-simulator.a
1d425d23c423bff19d5713acf28f254432bb45de181bc65ab5ae6b60419af556  aoem-crypto/AOEMCryptoNative.xcframework/ios-arm64_x86_64-simulator/libaoem_ffi-simulator.a
36ed51a31658f5f218b845cad0d76fb75d6b262e9012b33b472cc1a9bc9cfb66  uca/NOVOVMUcaNative.xcframework/ios-arm64/libnovovm_uca_sdk-aarch64-apple-ios.a
38b84d8ce247a8c01639a1a93fd7fac209712068ef33b41056045ae5222f947a  wallet-cold/NOVOVMColdWalletNative.xcframework/ios-arm64_x86_64-simulator/libnovovm_wallet_cold-simulator.a
3d5645e131c2a06e58e282478c1ae083fb03672a2e8a86dab4c4684794844fb8  aoem-crypto/AOEMCryptoNative.xcframework/Info.plist
45d649dfd5e606c28304fc0f74b18b8c41c527e8210071fd0159ac529b2147cc  uca/NOVOVMUcaNative.xcframework/Info.plist
572f57ada7f36f63b45de786ceb73e328e7e7506c61b9f881962921ba7c33e72  ./cargo-shared/aarch64-apple-ios/release/libnovovm_novonet.rlib
62540f48eb29fa7ef67e3c79e38d567b26bcc7c9456520e426bb757a3826fdeb  wallet-cold/NOVOVMColdWalletNative.xcframework/ios-arm64/libnovovm_wallet_cold-aarch64-apple-ios.a
63593498d22d96d9b7838a9057bcfd55fbd6173cd0801e856b3179ef767db3ba  aoem-crypto/AOEMCryptoNative.xcframework/ios-arm64/Headers/aoem.h
63593498d22d96d9b7838a9057bcfd55fbd6173cd0801e856b3179ef767db3ba  aoem-crypto/AOEMCryptoNative.xcframework/ios-arm64_x86_64-simulator/Headers/aoem.h
6819ca0c575fdbd22774aad3709960dd46e0bbe7efae80248f459d4f7133effb  wallet/NOVOVMWalletNative.xcframework/ios-arm64/Headers/novovm_wallet.h
6819ca0c575fdbd22774aad3709960dd46e0bbe7efae80248f459d4f7133effb  wallet/NOVOVMWalletNative.xcframework/ios-arm64_x86_64-simulator/Headers/novovm_wallet.h
74d859a8dffb7329806b97496573f1c45d6f28fcc07b147b456de5e8c889c3d9  wallet-cold/NOVOVMColdWalletNative.xcframework/ios-arm64/Headers/module.modulemap
74d859a8dffb7329806b97496573f1c45d6f28fcc07b147b456de5e8c889c3d9  wallet-cold/NOVOVMColdWalletNative.xcframework/ios-arm64_x86_64-simulator/Headers/module.modulemap
99d24689c946154e4a961391df8fc3dfcd720643e61a0dc6bbc21cb9c42555d4  wallet-cold/NOVOVMColdWalletNative.xcframework/ios-arm64/Headers/novovm_cold_wallet.h
99d24689c946154e4a961391df8fc3dfcd720643e61a0dc6bbc21cb9c42555d4  wallet-cold/NOVOVMColdWalletNative.xcframework/ios-arm64_x86_64-simulator/Headers/novovm_cold_wallet.h
b0790f678b02193ab28a83873863c3518fa75b3d1d4cc0282354572ba6d5cb42  wallet/NOVOVMWalletNative.xcframework/ios-arm64/Headers/module.modulemap
b0790f678b02193ab28a83873863c3518fa75b3d1d4cc0282354572ba6d5cb42  wallet/NOVOVMWalletNative.xcframework/ios-arm64_x86_64-simulator/Headers/module.modulemap
d3a2f5a3b8a627ebb07b139db752c8d2f02b64c0d7cfd99cf232ac1e46a9f080  aoem-crypto/AOEMCryptoNative.xcframework/ios-arm64/Headers/module.modulemap
d3a2f5a3b8a627ebb07b139db752c8d2f02b64c0d7cfd99cf232ac1e46a9f080  aoem-crypto/AOEMCryptoNative.xcframework/ios-arm64_x86_64-simulator/Headers/module.modulemap
d5a50e3da25737b2500d998384b67d185e04f65659679deba86e2d03fd5af634  uca/NOVOVMUcaNative.xcframework/ios-arm64/Headers/module.modulemap
d5a50e3da25737b2500d998384b67d185e04f65659679deba86e2d03fd5af634  uca/NOVOVMUcaNative.xcframework/ios-arm64_x86_64-simulator/Headers/module.modulemap
d6b048bc66b2bce0c53ac38a720ee1c93ee5d3887999ed00a088c2bf2757ba97  wallet/NOVOVMWalletNative.xcframework/Info.plist
e231962ecb3d2f876a8ee7852dfedc0746d78a185c7c7785dfaa1cbf3782c1ec  wallet/NOVOVMWalletNative.xcframework/ios-arm64_x86_64-simulator/libnovovm_wallet-simulator.a
e6c01b8b08d8c2359296aa8c673d60a10cf94acc58bc04ffaf578ea84370af09  wallet/NOVOVMWalletNative.xcframework/ios-arm64/libnovovm_wallet-aarch64-apple-ios.a
e96ef79472f1ebe575337306a59b007cf6d0e69a4162b85d4ca0f217c6683378  uca/NOVOVMUcaNative.xcframework/ios-arm64/Headers/novovm_uca.h
e96ef79472f1ebe575337306a59b007cf6d0e69a4162b85d4ca0f217c6683378  uca/NOVOVMUcaNative.xcframework/ios-arm64_x86_64-simulator/Headers/novovm_uca.h
ed2f1a86fca0763a6d540c9484147f02d9736c133133385bdaea80614caf65d3  aoem-crypto/AOEMCryptoNative.xcframework/ios-arm64/libaoem_ffi-aarch64-apple-ios.a
eda7df44cd58c951a2c4445ca56ae9719793caa0f3e62bb5346aab0dc1d43ec4  wallet-cold/NOVOVMColdWalletNative.xcframework/Info.plist
```

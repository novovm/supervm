import Foundation
import NOVOVMColdWalletNative

public enum NOVOVMColdWalletError: Error {
    case incompatibleABI
    case invalidRequest
    case internalFailure
}

public enum NOVOVMColdWallet {
    public static func call(_ request: Data) throws -> Data {
        guard novovm_cold_wallet_abi_version() == 1 else { throw NOVOVMColdWalletError.incompatibleABI }
        var result = novovm_cold_wallet_buffer(data: nil, len: 0)
        let status = request.withUnsafeBytes { (bytes: UnsafeRawBufferPointer) in
            novovm_cold_wallet_call_v1(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count, &result)
        }
        switch status {
        case 0:
            defer { novovm_cold_wallet_buffer_free(result) }
            guard let data = result.data else { throw NOVOVMColdWalletError.internalFailure }
            return Data(bytes: data, count: result.len)
        case 1:
            throw NOVOVMColdWalletError.invalidRequest
        default:
            throw NOVOVMColdWalletError.internalFailure
        }
    }
}

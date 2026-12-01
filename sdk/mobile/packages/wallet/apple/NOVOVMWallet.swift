import Foundation
import NOVOVMWalletNative

public enum NOVOVMWalletError: Error {
    case incompatibleABI
    case invalidRequest
    case internalFailure
}

public enum NOVOVMWallet {
    public static func call(_ request: Data) throws -> Data {
        guard novovm_wallet_abi_version() == 1 else { throw NOVOVMWalletError.incompatibleABI }
        var result = novovm_wallet_buffer(data: nil, len: 0)
        let status = request.withUnsafeBytes { (bytes: UnsafeRawBufferPointer) in
            novovm_wallet_call_v1(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count, &result)
        }
        switch status {
        case 0:
            defer { novovm_wallet_buffer_free(result) }
            guard let data = result.data else { throw NOVOVMWalletError.internalFailure }
            return Data(bytes: data, count: result.len)
        case 1:
            throw NOVOVMWalletError.invalidRequest
        default:
            throw NOVOVMWalletError.internalFailure
        }
    }
}

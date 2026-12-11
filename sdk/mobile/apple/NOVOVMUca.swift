import Foundation
import NOVOVMUcaNative

public enum NOVOVMUcaError: Error {
    case unsupportedABI
    case invalidRequest
    case internalFailure
}

public enum NOVOVMUca {
    public static func command(_ request: Data) throws -> Data {
        guard novovm_uca_abi_version() == 1 else {
            throw NOVOVMUcaError.unsupportedABI
        }
        var result = novovm_uca_buffer(data: nil, len: 0)
        let status = request.withUnsafeBytes { (bytes: UnsafeRawBufferPointer) in
            novovm_uca_command_v1(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count, &result)
        }
        switch status {
        case 0:
            defer { novovm_uca_buffer_free(result) }
            guard let data = result.data else { throw NOVOVMUcaError.internalFailure }
            return Data(bytes: data, count: result.len)
        case 1:
            throw NOVOVMUcaError.invalidRequest
        default:
            throw NOVOVMUcaError.internalFailure
        }
    }
}

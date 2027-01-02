import NOVONETNative

public enum NOVONET {
    public enum NetworkKind: Int32 {
        case unknown, wifi, cellular, ethernet, tunnel, other
    }

    public static func networkKind(mask: UInt32) -> NetworkKind {
        NetworkKind(rawValue: novonet_network_kind_v1(mask)) ?? .unknown
    }

    public static func retryDelayMs(failures: UInt32) -> Int64 {
        novonet_retry_delay_ms_v1(failures)
    }

    public static func pulseFresh(current: Bool, timeoutMs: Int64, ageMs: Int64) -> Bool {
        novonet_pulse_fresh_v1(current ? 1 : 0, timeoutMs, ageMs) == 1
    }
}

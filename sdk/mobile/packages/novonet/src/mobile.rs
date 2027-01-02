//! Stateless bridge for existing application owners. No peer, key, message,
//! OS routing policy or network handle crosses this ABI.
use crate::{adaptive::NetworkKind, paired, recovery};
use std::time::Duration;

#[no_mangle]
pub extern "C" fn novonet_network_kind_v1(mask: u32) -> i32 {
    match NetworkKind::from_transport_mask(mask) {
        NetworkKind::Unknown => 0,
        NetworkKind::Wifi => 1,
        NetworkKind::Cellular => 2,
        NetworkKind::Ethernet => 3,
        NetworkKind::Tunnel => 4,
        NetworkKind::Other => 5,
    }
}

#[no_mangle]
pub extern "C" fn novonet_retry_delay_ms_v1(failures: u32) -> i64 {
    recovery::retry_delay(failures).as_millis() as i64
}

/// Applies only to a previously authenticated pulse. This is a freshness
/// check, never a replacement for peer validation or delivery receipts.
#[no_mangle]
pub extern "C" fn novonet_pulse_fresh_v1(current: i32, timeout_ms: i64, age_ms: i64) -> i32 {
    let duration = |v: i64| u64::try_from(v).ok().map(Duration::from_millis);
    i32::from(paired::promotion_fresh(
        current == 1,
        duration(timeout_ms),
        duration(age_ms),
    ))
}

#[cfg(target_os = "android")]
mod android {
    use std::ffi::c_void;

    #[no_mangle]
    pub extern "system" fn Java_org_novovm_novonet_NovonetSdk_networkKind(
        _: *mut c_void,
        _: *mut c_void,
        mask: i32,
    ) -> i32 {
        super::novonet_network_kind_v1(mask as u32)
    }

    #[no_mangle]
    pub extern "system" fn Java_org_novovm_novonet_NovonetSdk_retryDelayMs(
        _: *mut c_void,
        _: *mut c_void,
        failures: i32,
    ) -> i64 {
        u32::try_from(failures).map_or(-1, |count| super::novonet_retry_delay_ms_v1(count))
    }

    #[no_mangle]
    pub extern "system" fn Java_org_novovm_novonet_NovonetSdk_pulseFresh(
        _: *mut c_void,
        _: *mut c_void,
        current: u8,
        timeout: i64,
        age: i64,
    ) -> u8 {
        super::novonet_pulse_fresh_v1(i32::from(current), timeout, age) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_matches_owner_and_rejects_stale_or_missing_state() {
        for (mask, expected) in [(0, 0), (1, 1), (2, 2), (4, 3), (9, 4), (16, 5), (33, 0)] {
            assert_eq!(novonet_network_kind_v1(mask), expected);
        }
        for count in [0, 1, 5, u32::MAX] {
            assert_eq!(
                novonet_retry_delay_ms_v1(count),
                recovery::retry_delay(count).as_millis() as i64
            );
        }
        assert_eq!(novonet_pulse_fresh_v1(1, 50, 49), 1);
        for (current, timeout, age) in
            [(0, 50, 1), (2, 50, 1), (1, -1, 1), (1, 50, -1), (1, 50, 50)]
        {
            assert_eq!(novonet_pulse_fresh_v1(current, timeout, age), 0);
        }
    }
}

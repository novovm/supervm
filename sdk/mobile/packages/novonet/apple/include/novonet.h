#ifndef NOVONET_ROUTE_V1_H
#define NOVONET_ROUTE_V1_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
/* Observed transport bits: Wi-Fi 1, cellular 2, Ethernet 4, VPN 8, other 16.
 * Results: unknown 0, Wi-Fi 1, cellular 2, Ethernet 3, VPN 4, other 5. */
int32_t novonet_network_kind_v1(uint32_t mask);
int64_t novonet_retry_delay_ms_v1(uint32_t failures);
/* A freshness test only. The host must first authenticate the peer. */
int32_t novonet_pulse_fresh_v1(int32_t current, int64_t timeout_ms, int64_t age_ms);
#ifdef __cplusplus
}
#endif
#endif

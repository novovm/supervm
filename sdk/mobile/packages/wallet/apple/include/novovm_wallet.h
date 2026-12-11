#ifndef NOVOVM_WALLET_H
#define NOVOVM_WALLET_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef struct { uint8_t *data; size_t len; } novovm_wallet_buffer;
uint32_t novovm_wallet_abi_version(void);
/* UTF-8 JSON in and out. 0 success, 1 invalid request, 2 internal failure.
 * Input and output must be disjoint, and output unowned on entry. */
int32_t novovm_wallet_call_v1(const uint8_t *input, size_t len, novovm_wallet_buffer *output);
void novovm_wallet_buffer_free(novovm_wallet_buffer result);
#ifdef __cplusplus
}
#endif
#endif

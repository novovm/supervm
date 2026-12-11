#ifndef NOVOVM_UCA_H
#define NOVOVM_UCA_H

#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

typedef struct {
    uint8_t *data;
    size_t len;
} novovm_uca_buffer;

uint32_t novovm_uca_abi_version(void);

/* UTF-8 JSON in and out. Returns 0 on success, 1 for invalid input,
 * 2 for an internal failure. On success release the result exactly once.
 * The input and output must be disjoint. The output must be unowned on entry. */
int32_t novovm_uca_command_v1(const uint8_t *input, size_t input_len,
                             novovm_uca_buffer *output);
void novovm_uca_buffer_free(novovm_uca_buffer result);

#ifdef __cplusplus
}
#endif
#endif

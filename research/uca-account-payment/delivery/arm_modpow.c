// Android qualification. Keep AWS-LC symbols local to this shared object.
#include <openssl/bn.h>
#include <openssl/sha.h>
#include <stdint.h>
#include <stdlib.h>
void nv_pow(const uint8_t *a, const uint8_t *e, const uint8_t *m, uint8_t *out,
            size_t n, size_t exp_bytes) {
  if (exp_bytes != 384 && exp_bytes != 16)
    abort();
  if (n != 384 && n != 768)
    abort();
  BN_CTX *ctx = BN_CTX_new();
  BIGNUM *base = BN_bin2bn(a, n, NULL),
         *power = BN_bin2bn(e + 384 - exp_bytes, exp_bytes, NULL),
         *mod = BN_bin2bn(m, n, NULL), *r = BN_new();
  if (!ctx || !base || !power || !mod || !r ||
      !BN_mod_exp_mont_consttime(r, base, power, mod, ctx, NULL) ||
      !BN_bn2bin_padded(out, n, r))
    abort();
  BN_clear_free(base);
  BN_clear_free(power);
  BN_clear_free(mod);
  BN_clear_free(r);
  BN_CTX_free(ctx);
}

void nv_digest(const uint8_t *data, size_t n, uint8_t *out) {
  if (!SHA256(data, n, out))
    abort();
}

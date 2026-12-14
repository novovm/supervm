// Offline QA only. This binary has no wallet, signing, network or state API.
// Launch only through the hash-pinned runner, in a fresh private shell
// directory.
#include <dlfcn.h>
#include <inttypes.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
#define REQUIRE(x)                                                             \
  do {                                                                         \
    if (!(x)) {                                                                \
      fprintf(stderr, "QA fail line %d\n", __LINE__);                          \
      _exit(2);                                                                \
    }                                                                          \
  } while (0)
static uint64_t now(void) {
  struct timespec t;
  REQUIRE(!clock_gettime(CLOCK_MONOTONIC, &t));
  return 1000000ULL * t.tv_sec + t.tv_nsec / 1000;
}
static long field(const char *file, const char *key) {
  FILE *f = fopen(file, "r");
  REQUIRE(f);
  char s[256];
  long n = -1;
  while (fgets(s, sizeof s, f)) {
    if (!strncmp(s, key, strlen(key)) &&
        sscanf(s + strlen(key), "%ld", &n) == 1)
      break;
  }
  fclose(f);
  REQUIRE(n >= 0);
  return n;
}
static long in0, out0;
static uint64_t start;
static void guard(void) {
  long in = field("/proc/vmstat", "pswpin ") - in0,
       out = field("/proc/vmstat", "pswpout ") - out0;
  long avail = field("/proc/meminfo", "MemAvailable:"),
       hwm = field("/proc/self/status", "VmHWM:"),
       swap = field("/proc/self/status", "VmSwap:");
  fprintf(stderr, "sample %" PRIu64 " %ld %ld %ld %ld %ld\n", now() - start, in,
          out, avail, hwm, swap);
  if (in < 0 || out < 0 || in + out >= 8192 || avail < 576716 ||
      hwm >= 576716) {
    fprintf(stderr, "MEMORY_GUARD\n");
    _exit(77);
  }
}
typedef struct {
  uint32_t processed, success, failed;
  uint64_t writes;
} Result;
static void *ctx;
static int32_t (*execute)(void *, const uint8_t *, size_t, Result *);
static int32_t (*take)(void *, const uint8_t *, size_t, uint64_t, uint8_t **,
                       size_t *);
static void (*release)(uint8_t *, size_t);
static const char *(*last)(void *);
static uint64_t (*metric)(uint32_t);
static uint8_t frame[1757], proof[28640];
static uint64_t seq;
static void op(int prove) {
  const char *k = prove ? "compute.zk.nov_payment_prove_k13_six_v1"
                        : "compute.zk.nov_payment_verify_k13_six_v1";
  const char *id =
      prove ? "novovm-nov-payment-k13-prove" : "novovm-nov-payment-k13-verify";
  uint8_t wire[30720] = {0};
  uint32_t kn = strlen(k), vn = prove ? sizeof frame : 547 + sizeof proof;
  memcpy(wire, "AOV2", 4);
  wire[5] = 1;
  wire[9] = 1;
  wire[13] = prove ? 102 : 101;
  memcpy(wire + 17, &kn, 4);
  memcpy(wire + 21, &vn, 4);
  memset(wire + 33, 255, 8);
  memcpy(wire + 49, k, kn);
  uint8_t *v = wire + 49 + kn;
  memcpy(v, frame, prove ? sizeof frame : 547);
  seq++;
  memcpy(v + 8, &seq, 8);
  if (!prove)
    memcpy(v + 547, proof, sizeof proof);
  Result r = {0};
  int rc = execute(ctx, wire, 49 + kn + vn, &r);
  if (rc || r.success != 1) {
    fprintf(stderr, "opcode %d rc %d error %.180s\n", wire[13], rc, last(ctx));
    _exit(3);
  }
  REQUIRE(r.processed == 1 && r.failed == UINT32_MAX && !r.writes);
  uint8_t *o = NULL;
  size_t n = 0;
  REQUIRE(!take(ctx, (const uint8_t *)id, strlen(id), seq, &o, &n));
  REQUIRE(o && n == (prove ? 28736 : 96) && !memcmp(o, frame + 16, 96));
  if (prove)
    memcpy(proof, o + 96, sizeof proof);
  release(o, n);
  memset(wire, 0, sizeof wire);
}
#define LOAD(sym, name)                                                        \
  do {                                                                         \
    *(void **)(&sym) = dlsym(lib, "aoem_" name);                               \
    REQUIRE(sym);                                                              \
  } while (0)
static void *monitor(void *arg) {
  (void)arg;
  for (;;) {
    usleep(200000);
    guard();
  }
  return NULL;
}
static void *run(void *arg) {
  int count = *(int *)arg;
  FILE *f = fopen("six.frame", "rb");
  REQUIRE(f && fread(frame, 1, sizeof frame, f) == sizeof frame &&
          fgetc(f) == EOF);
  fclose(f);
  REQUIRE(!memcmp(frame, "AONK1306", 8) && !memcmp(frame + 112, "USA32TES", 8));
  uint64_t init = now();
  void *lib = dlopen("./libaoem_ffi.so", RTLD_NOW | RTLD_LOCAL);
  if (!lib) {
    fprintf(stderr, "%s\n", dlerror());
    _exit(2);
  }
  void *(*create)(void);
  void (*destroy)(void *);
  void (*reset)(void);
  LOAD(create, "create");
  LOAD(destroy, "destroy");
  LOAD(execute, "execute_ops_wire_v1");
  LOAD(take, "compute_result_take_v1");
  LOAD(last, "last_error");
  LOAD(release, "free");
  LOAD(metric, "k13_profile_v1");
  LOAD(reset, "k13_profile_reset_v1");
  ctx = create();
  REQUIRE(ctx);
  printf("init_us=%" PRIu64 "\n", now() - init);
  for (int i = 0; i < count; i++) {
    guard();
    reset();
    uint64_t t = now();
    op(1);
    uint64_t done = now();
    guard();
    printf("round=%d call_us=%" PRIu64, i, done - t);
    for (unsigned j = 0; j <= 28; j++)
      printf(" m%u=%" PRIu64, j, metric(j));
    puts("");
    REQUIRE(metric(5) > 0);
    char name[48];
    snprintf(name, sizeof name, "round-%d.proof", i);
    t = now();
    f = fopen(name, "wbx");
    REQUIRE(f && fwrite(proof, 1, sizeof proof, f) == sizeof proof &&
            !fclose(f));
    uint64_t saved = now();
    op(0);
    uint64_t verified = now();
    guard();
    printf("round=%d save_us=%" PRIu64 " verify_call_us=%" PRIu64 "\n", i,
           saved - t, verified - saved);
  }
  destroy(ctx);
  guard();
  puts("offline_only=1 complete=1");
  return NULL;
}
int main(int argc, char **argv) {
  umask(077);
  setbuf(stdout, NULL);
  REQUIRE(argc == 2);
  int count = atoi(argv[1]);
  REQUIRE(count > 0);
  start = now();
  in0 = field("/proc/vmstat", "pswpin ");
  out0 = field("/proc/vmstat", "pswpout ");
  guard();
  pthread_t mon, worker;
  pthread_attr_t attr;
  REQUIRE(!pthread_create(&mon, NULL, monitor, NULL));
  REQUIRE(!pthread_attr_init(&attr) &&
          !pthread_attr_setstacksize(&attr, 32 * 1024 * 1024) &&
          !pthread_create(&worker, &attr, run, &count));
  REQUIRE(!pthread_join(worker, NULL));
  return 0;
}

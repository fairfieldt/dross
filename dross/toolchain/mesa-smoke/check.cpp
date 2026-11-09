extern "C" {
#include "ac_shader_args.h"
}
#include "aco_interface.h"
#include "amdgfxregs.h"
#include <algorithm>
#include <atomic>
#include <pthread.h>
#include <stdio.h>
#include <string.h>
#include <string>
#include <time.h>
#include <vector>

static unsigned constructed;
static unsigned destroyed;
static std::atomic<unsigned> guard_constructed;
static pthread_barrier_t together;
struct Global {
  Global() { constructed = 123; }
  ~Global() {
    destroyed++;
    puts("native-mesa: C++ global destructor ran");
  }
} global;
struct Binary {
  unsigned count, sgprs, vgprs;
  uint64_t hash;
  bool disasm;
};
static void binary(void **out, uint32_t sgprs, uint32_t vgprs,
                   const uint32_t *code, uint32_t count, const char *disasm,
                   uint32_t size) {
  Binary &b = **(Binary **)out;
  b = {count, sgprs, vgprs, 0, size > 0 && disasm != nullptr};
  for (unsigned i = 0; i < count; i++)
    b.hash = b.hash * 1099511628211ull ^ code[i];
}
struct Slow {
  std::string value;
  Slow() : value(1000, 'x') {
    guard_constructed++;
    timespec delay = {0, 30000000};
    nanosleep(&delay, nullptr);
  }
};
static std::string &local() {
  static Slow value;
  return value.value;
}
static void *worker(void *) {
  pthread_barrier_wait(&together);
  return (void *)(uintptr_t)(local().size() == 1000);
}
extern "C" int mesa_native_finalized() { return destroyed == 1; }
extern "C" int mesa_native_check() {
  if (constructed != 123)
    return 1;
  pthread_t threads[4];
  if (pthread_barrier_init(&together, nullptr, 4))
    return 6;
  for (auto &t : threads)
    if (pthread_create(&t, nullptr, worker, nullptr))
      return 2;
  for (auto t : threads) {
    void *r = nullptr;
    if (pthread_join(t, &r) || (uintptr_t)r != 1)
      return 3;
  }
  if (guard_constructed != 1 || pthread_barrier_destroy(&together))
    return 7;
  std::vector<std::string> strings = {"zeta", "alpha", std::string(128, 'y')};
  std::sort(strings.begin(), strings.end());
  if (strings[0] != "alpha")
    return 4;
  const struct {
    radeon_family family;
    amd_gfx_level level;
    const char *name;
  } chips[] = {{CHIP_TAHITI, GFX6, "tahiti"},
               {CHIP_NAVI21, GFX10_3, "navi21"},
               {CHIP_NAVI31, GFX11, "navi31"}};
  for (auto chip : chips) {
    radeon_info gpu = {};
    gpu.family = chip.family;
    gpu.gfx_level = chip.level;
    ac_fill_compiler_info(&gpu, nullptr);
    aco_compiler_options options = {};
    options.compiler_info = &gpu.compiler_info;
    options.family = chip.family;
    options.gfx_level = chip.level;
    options.record_asm = true;
    aco_shader_info info = {};
    info.hw_stage = AC_HW_PIXEL_SHADER;
    info.wave_size = 64;
    info.workgroup_size = 64;
    ac_shader_args args = {};
    aco_ps_epilog_info epilog = {};
    ac_add_arg(&args, AC_ARG_VGPR, 4, AC_ARG_VALUE, &epilog.colors[0]);
    epilog.spi_shader_col_format = V_028714_SPI_SHADER_32_ABGR;
    epilog.alpha_func = COMPARE_FUNC_ALWAYS;
    for (unsigned i = 0; i < MAX_DRAW_BUFFERS; i++)
      epilog.color_map[i] = i;
    Binary result = {};
    void *ptr = &result;
    aco_compile_ps_epilog(&options, &info, &epilog, &args, binary, &ptr);
    if (result.count < 2 || !result.hash || !result.disasm)
      return 5;
    Binary repeated = {};
    ptr = &repeated;
    aco_compile_ps_epilog(&options, &info, &epilog, &args, binary, &ptr);
    if (result.hash != repeated.hash || result.count != repeated.count)
      return 8;
    epilog.clamp_color = true;
    epilog.alpha_to_one = true;
    Binary changed = {};
    ptr = &changed;
    aco_compile_ps_epilog(&options, &info, &epilog, &args, binary, &ptr);
    if (changed.hash == result.hash || changed.count <= result.count)
      return 9;
    printf("native-mesa: %s fragment epilog %u dwords, sgprs=%u vgprs=%u "
           "hash=%016llx\n",
           chip.name, result.count, result.sgprs, result.vgprs,
           (unsigned long long)result.hash);
  }
  return 0;
}

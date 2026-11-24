#!/usr/bin/env python3
"""Exercise the production drain/late-failure branches without running a GPU."""
import argparse
from pathlib import Path
import subprocess
import tempfile


HERE = Path(__file__).resolve().parent


def function(source, name):
    start = source.index(name + '(')
    start = source.rfind('\n', 0, start) + 1
    # Include the return type on the preceding line in Mesa's formatting.
    if source[start:].startswith(name):
        start = source.rfind('\n', 0, start - 1) + 1
    opening = source.index('{', start)
    depth = 0
    for index in range(opening, len(source)):
        depth += (source[index] == '{') - (source[index] == '}')
        if not depth:
            return source[start:index + 1]
    raise ValueError(name + ': unterminated function')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--mesa-source', required=True, type=Path)
    args = parser.parse_args()
    zink = args.mesa_source.resolve() / 'src/gallium/drivers/zink'
    screen = (zink / 'zink_screen.c').read_text()
    backend = (HERE.parent / 'native-gl/zink-radv.c').read_text()
    helper = function(screen, 'zink_native_drain')
    mapping = function(backend, 'drain_error')
    failure = function(backend, 'dross_zink_drain_failed')
    branches = []
    for name in ['zink_context.c', 'zink_screen.c']:
        text = (zink / name).read_text()
        # Use the actual destructor branches and require their queue mutex to
        # have been unlocked before entering the failure path.
        import re
        matches = re.findall(r'simple_mtx_unlock\(screen->queue_lock\);\s*'
                             r'(if \(result != VK_SUCCESS\) \{\s*mesa_loge\([^;]+;\s*'
                             r'#if defined\(__dross__\)\s*'
                             r'dross_zink_drain_failed\((ZINK_NATIVE_DRAIN_[A-Z_]+), result\);\s*'
                             r'#endif\s*\})', text)
        assert len(matches) == 2, (name, matches)
        branches.extend(matches)
    program = f'''
#define __dross__ 1
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <errno.h>
#include <setjmp.h>
#include "{zink / 'zink_public.h'}"
#include "{HERE.parent / 'native-gl/include/dross_gl.h'}"
typedef int32_t VkResult;
#define VK_SUCCESS 0
struct pipe_screen {{ struct zink_screen *native; }};
struct zink_screen {{ bool device_lost; int dev, queue, queue_sparse, flush_queue; int *queue_lock; }};
#define zink_screen(p) ((p)->native)
static int locked, finish_count, idle_count, fail_queue, fail_code, lose_on_finish, lose_on_idle;
static struct zink_screen *active;
static bool util_queue_is_initialized(int *queue) {{ return *queue != 0; }}
static void util_queue_finish(int *queue) {{ assert(*queue); finish_count++; if (lose_on_finish) active->device_lost = true; }}
static void simple_mtx_lock(int *lock) {{ (void)lock; assert(!locked); locked = 1; }}
static void simple_mtx_unlock(int *lock) {{ (void)lock; assert(locked); locked = 0; }}
static VkResult mock_QueueWaitIdle(int queue) {{ assert(locked && finish_count); idle_count++; if(lose_on_idle) active->device_lost=true; return queue==fail_queue ? fail_code : VK_SUCCESS; }}
#define VKSCR(name) mock_##name
{helper}
{mapping}
static jmp_buf custody;
static struct dross_gl_drain_error recorded;
static void dross_gl_retain_gpu_custody(const struct dross_gl_drain_error *error) __attribute__((noreturn));
static void dross_gl_retain_gpu_custody(const struct dross_gl_drain_error *error) {{ assert(!locked); recorded=*error; longjmp(custody,1); }}
{failure}
static void mesa_loge(const char *format, int value) {{ (void)format; (void)value; }}
static int vk_Result_to_str(int value) {{ return value; }}
static int deleted;
'''
    for number, (body, _) in enumerate(branches):
        program += f'\nstatic void destructor_{number}(VkResult result) {{ {body}\n deleted++; }}\n'
    program += '''
int main(void) {
  _Static_assert(sizeof(struct dross_gl_drain_error)==12, "C/Rust drain record");
  struct zink_screen s = {.dev=1,.queue=1,.queue_sparse=2,.flush_queue=1};
  active=&s; struct pipe_screen p={&s}; struct zink_native_drain_error e;
  assert(zink_native_drain(&p,&e)); assert(e.stage==0 && idle_count==2 && !locked);
  s.device_lost=true; idle_count=0;
  assert(!zink_native_drain(&p,&e) && e.stage==ZINK_NATIVE_DRAIN_DEVICE_LOST && !idle_count);
  s.device_lost=false; lose_on_finish=1;
  assert(!zink_native_drain(&p,&e) && e.stage==ZINK_NATIVE_DRAIN_DEVICE_LOST && !idle_count);
  lose_on_finish=0; s.device_lost=false; s.queue=0;
  assert(!zink_native_drain(&p,&e) && e.stage==ZINK_NATIVE_DRAIN_UNPROVEN && !idle_count);
  s.queue=1; fail_queue=1; fail_code=-4;
  assert(!zink_native_drain(&p,&e) && e.stage==ZINK_NATIVE_DRAIN_GRAPHICS_QUEUE && e.driver_status==-4 && !locked);
  fail_queue=2; fail_code=-1;
  assert(!zink_native_drain(&p,&e) && e.stage==ZINK_NATIVE_DRAIN_SPARSE_QUEUE && e.driver_status==-1 && !locked);
  fail_queue=0; lose_on_idle=1;
  assert(!zink_native_drain(&p,&e) && e.stage==ZINK_NATIVE_DRAIN_DEVICE_LOST && !locked);
'''
    for number, (_, stage) in enumerate(branches):
        program += f'''
  deleted=0; destructor_{number}(VK_SUCCESS); assert(deleted==1);
  deleted=0;
  if (!setjmp(custody)) {{ destructor_{number}(-4); assert(!"failure returned"); }}
  assert(!deleted && !locked);
  assert(recorded.stage==drain_error({stage},-4).stage && recorded.driver_status==-4);
'''
    program += 'return 0; }\n'
    generated = HERE.parent / 'target/native-gl-drain-tests'
    generated.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=generated) as temporary:
        temporary = Path(temporary)
        source = temporary / 'drain.c'
        source.write_text(program)
        binary = temporary / 'drain'
        subprocess.run(['cc', '-std=c11', '-Wall', '-Wextra', '-Werror', str(source), '-o', str(binary)], check=True)
        subprocess.run([str(binary)], check=True, timeout=5)
    print('PASS: actual drain helper states and all four late destructor failure branches')


if __name__ == '__main__':
    main()

#!/usr/bin/env python3
"""Exercise Zink's production heap selection without Vulkan or GPU execution."""
import argparse
from pathlib import Path
import re
import subprocess
import tempfile

from test_drain import function


def block(source, start):
    opening = source.index('{', start)
    depth = 1
    end = opening + 1
    while depth:
        depth += (source[end] == '{') - (source[end] == '}')
        end += 1
    return source[start:end]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--mesa-source', type=Path, required=True)
    args = parser.parse_args()
    zink = args.mesa_source.resolve() / 'src/gallium/drivers/zink'
    screen = (zink / 'zink_screen.c').read_text()
    resource = (zink / 'zink_resource.c').read_text()
    types = (zink / 'zink_types.h').read_text()
    header = (zink / 'zink_bo.h').read_text()
    heaps = re.search(r'enum zink_heap \{.*?\n\};', types, re.S)[0]
    flags = re.search(r'enum zink_alloc_flag \{.*?\n\};', types, re.S)[0]
    begin = screen.index('   memset(&screen->heap_map, UINT8_MAX, sizeof(screen->heap_map));')
    end = screen.index('   setup_renderdoc(screen);', begin)
    classify = screen[begin:end]
    begin = resource.index('   if (zink_mem_type_idx_from_types(screen, heap, reqs->memoryTypeBits) == UINT32_MAX) {')
    demote = block(resource, begin)
    program = r'''
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#define ALWAYS_INLINE inline
#define MAX2(a,b) ((a) > (b) ? (a) : (b))
#define BITFIELD_BIT(b) (UINT32_C(1) << (b))
#define VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT 1u
#define VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT 2u
#define VK_MEMORY_PROPERTY_HOST_COHERENT_BIT 4u
#define VK_MEMORY_PROPERTY_HOST_CACHED_BIT 8u
#define VK_MEMORY_PROPERTY_LAZILY_ALLOCATED_BIT 16u
#define PIPE_RESOURCE_FLAG_SPARSE 1u
typedef uint32_t VkMemoryPropertyFlags;
struct memory_type { uint32_t propertyFlags, heapIndex; };
struct memory_heap { uint64_t size; };
'''
    program += heaps + '\n' + flags + r'''
struct zink_screen {
 struct { struct { unsigned memoryTypeCount; struct memory_type memoryTypes[32];
                   struct memory_heap memoryHeaps[16]; } mem_props; } info;
 uint8_t heap_map[ZINK_HEAP_MAX][32]; unsigned heap_count[ZINK_HEAP_MAX];
 bool resizable_bar, always_cached_upload;
};
struct zink_bo { struct { struct { unsigned placement; } base; } base; };
struct zink_resource_object { struct zink_bo *bo; uint64_t size, offset; bool host_visible, coherent; };
struct pipe_resource { unsigned width0, flags; };
struct mem_alloc_info { enum zink_alloc_flag aflags; };
struct requirements { uint32_t memoryTypeBits; };
static uint64_t zink_bo_get_offset(struct zink_bo *bo) { (void)bo; return 0; }
static uint64_t zink_bo_get_size(struct zink_bo *bo) { (void)bo; return 4096; }
'''
    program += function(header, 'vk_domain_from_heap') + '\n'
    program += function(header, 'zink_mem_type_idx_from_types') + '\n'
    program += function(resource, 'update_obj_info') + '\n'
    program += 'static void classify(struct zink_screen *screen) {\n' + classify + '\n}\n'
    program += 'static unsigned compatible(struct zink_screen *screen, enum zink_heap heap, uint32_t mask) {\n'
    program += 'struct requirements requirements = {mask}; struct requirements *reqs = &requirements;\n'
    program += demote + '\nreturn zink_mem_type_idx_from_types(screen,heap,mask);\n}\n'
    program += r'''
#define REQUIRE(value, message) do { if (!(value)) { fprintf(stderr,"FAIL: %s\n",message); return 1; } } while (0)
int main(void) {
 const unsigned D=VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, H=VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT;
 const unsigned C=VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, K=VK_MEMORY_PROPERTY_HOST_CACHED_BIT;
 struct zink_screen s={0};
 s.info.mem_props.memoryTypeCount=5;
 s.info.mem_props.memoryTypes[0]=(struct memory_type){D,0};
 s.info.mem_props.memoryTypes[1]=(struct memory_type){D,0};
 s.info.mem_props.memoryTypes[2]=(struct memory_type){H|C,1};
 s.info.mem_props.memoryTypes[3]=(struct memory_type){H|C|K,1};
 s.info.mem_props.memoryTypes[4]=(struct memory_type){H|C|K,1};
 s.info.mem_props.memoryHeaps[0].size=6ull<<30;
 s.info.mem_props.memoryHeaps[1].size=16ull<<30;
 classify(&s);
 for (unsigned i=0;i<s.heap_count[ZINK_HEAP_DEVICE_LOCAL_VISIBLE];i++) {
  unsigned index=s.heap_map[ZINK_HEAP_DEVICE_LOCAL_VISIBLE][i];
  REQUIRE((s.info.mem_props.memoryTypes[index].propertyFlags & (H|C)) == (H|C),
          "missing visible VRAM selected memory without HOST_VISIBLE|HOST_COHERENT");
 }
 REQUIRE(!s.resizable_bar && !s.always_cached_upload,"host RAM fallback must not claim a visible BAR");
 unsigned index=zink_mem_type_idx_from_types(&s,ZINK_HEAP_DEVICE_LOCAL_VISIBLE,0x1f);
 REQUIRE(index==2,"first compatible host memory type must be selected");
 struct zink_bo bo={.base.base.placement=index};
 struct zink_resource_object obj={.bo=&bo}; struct pipe_resource templ={0}; struct mem_alloc_info alloc={0};
 update_obj_info(&s,&obj,&templ,&alloc);
 REQUIRE(obj.host_visible && obj.coherent,"resource flags must describe the actual selected type");
 REQUIRE(zink_mem_type_idx_from_types(&s,ZINK_HEAP_DEVICE_LOCAL_VISIBLE,1u<<4)==4,
         "host fallback must respect memoryTypeBits");
 REQUIRE(zink_mem_type_idx_from_types(&s,ZINK_HEAP_DEVICE_LOCAL_VISIBLE,1)==UINT32_MAX,
         "host fallback must not invent a compatible type");
 REQUIRE(compatible(&s,ZINK_HEAP_DEVICE_LOCAL_VISIBLE,1)==0,
         "existing resource-specific device-only demotion must remain available");
 REQUIRE(s.heap_count[ZINK_HEAP_DEVICE_LOCAL_LAZY]==s.heap_count[ZINK_HEAP_DEVICE_LOCAL] &&
         !memcmp(s.heap_map[ZINK_HEAP_DEVICE_LOCAL_LAZY],s.heap_map[ZINK_HEAP_DEVICE_LOCAL],
                 s.heap_count[ZINK_HEAP_DEVICE_LOCAL]),"lazy heap fallback changed");
 struct zink_screen cached={0}; cached.info.mem_props=s.info.mem_props;
 cached.info.mem_props.memoryTypeCount=3; classify(&cached);
 REQUIRE(cached.heap_count[ZINK_HEAP_HOST_VISIBLE_COHERENT_CACHED]==1 &&
         cached.heap_map[ZINK_HEAP_HOST_VISIBLE_COHERENT_CACHED][0]==2,"cached-host fallback changed");
 struct zink_screen bar={0}; bar.info.mem_props=s.info.mem_props;
 bar.info.mem_props.memoryTypes[1]=(struct memory_type){D|H|C,2};
 bar.info.mem_props.memoryHeaps[2].size=256ull<<20; classify(&bar);
 REQUIRE(bar.heap_count[ZINK_HEAP_DEVICE_LOCAL_VISIBLE]==1 &&
         bar.heap_map[ZINK_HEAP_DEVICE_LOCAL_VISIBLE][0]==1 && !bar.resizable_bar,
         "real small visible BAR type/order changed");
 struct zink_screen rebar={0}; rebar.info.mem_props=bar.info.mem_props;
 rebar.info.mem_props.memoryHeaps[2].size=6ull<<30; classify(&rebar);
 REQUIRE(rebar.heap_map[ZINK_HEAP_DEVICE_LOCAL_VISIBLE][0]==1 && rebar.resizable_bar,
         "real full visible BAR behavior changed");
 puts("PASS: production heap selection, actual resource flags/masks, cached/lazy and real BAR cases");
 return 0;
}
'''
    generated = Path(__file__).resolve().parent.parent / 'target/native-gl-heap-tests'
    generated.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=generated) as temporary:
        temporary = Path(temporary)
        source, binary = temporary / 'heaps.c', temporary / 'heaps'
        source.write_text(program)
        subprocess.run(['cc', '-std=c11', '-Wall', '-Wextra', '-Werror', str(source), '-o', str(binary)], check=True)
        result = subprocess.run([str(binary)], timeout=5)
        if result.returncode:
            raise SystemExit(result.returncode)


if __name__ == '__main__':
    main()

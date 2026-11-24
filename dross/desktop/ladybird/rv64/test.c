/* SPDX-License-Identifier: MIT
 * Differential test: the same bytecode and values enter upstream native assembly
 * and portable C. Runtime stubs record ABI traffic; they are test fixtures only.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "interpreter.c"
#include "interpreter.c.h"
void reference_interpreter(const uint8_t*,uint32_t,uint64_t*,void*);
extern const void* const reference_interpreter_dispatch_table[256];
extern const void* const reference_interpreter_debug_dispatch_table[256];
static uint32_t last_pc, callbacks, breakpoints;
static uint64_t observed[300];
static uint8_t vm_data[4096], context_data[4096], executable_data[4096], caller_data[4096];
static int return_fixture, construct, derived;
static uint8_t code[512];
static uint64_t initial_values[256];
static int callback_mode;
#define CHECK(c) do { if(!(c)){fprintf(stderr,"check %s at %d\n",#c,__LINE__);abort();} } while(0)
static uint64_t integer(int32_t v){return INT32_TAG_SHIFTED | (uint32_t)v;}
static void initialize(const void* const* table){
 memset(vm_data,0,sizeof vm_data);memset(context_data,0,sizeof context_data);memset(executable_data,0,sizeof executable_data);
 store64((uintptr_t)vm_data+VM_RUNNING_EXECUTION_CONTEXT,(uintptr_t)context_data);
 store64((uintptr_t)vm_data+VM_DISPATCH_TABLES,(uintptr_t)table);
 store64((uintptr_t)context_data+EXECUTION_CONTEXT_EXECUTABLE,(uintptr_t)executable_data);
 store64((uintptr_t)executable_data+EXECUTABLE_BYTECODE_DATA,(uintptr_t)code);
 memcpy(context_data+SIZEOF_EXECUTION_CONTEXT,initial_values,sizeof initial_values);
 memset(caller_data,0,sizeof caller_data);
 if(return_fixture){
  store64((uintptr_t)context_data+EXECUTION_CONTEXT_CALLER_FRAME,(uintptr_t)caller_data);
  store8((uintptr_t)context_data+EXECUTION_CONTEXT_CALLER_IS_CONSTRUCT,construct);
  store8((uintptr_t)context_data+EXECUTION_CONTEXT_CALLER_IS_DERIVED_CONSTRUCT,derived);
  store8((uintptr_t)context_data+EXECUTION_CONTEXT_RETURNS_TO_NATIVE_CALLER,1);
  store32((uintptr_t)context_data+EXECUTION_CONTEXT_CALLER_DST_RAW,2);
  store64((uintptr_t)context_data+EXECUTION_CONTEXT_THIS_VALUE,integer(99));
 }
 callbacks=breakpoints=last_pc=0;memset(observed,0,sizeof observed);
}
int64_t asm_fallback_handler(void*vm,uint32_t pc,const void* instruction){
 (void)vm;CHECK(instruction==code+pc);last_pc=pc;return -1;
}
void asm_debugger_check_breakpoint(void*vm,uint32_t pc){(void)vm;(void)pc;breakpoints++;}
int64_t asm_slow_path_stack_overflow(void* vm,uint32_t pc){(void)vm;(void)pc;abort();}
static int64_t binary(void*vm,uint32_t pc,uint64_t*out,uint64_t a,uint64_t b,uint32_t n){
 CHECK(load32((uintptr_t)context_data+EXECUTION_CONTEXT_PROGRAM_COUNTER)==pc);CHECK(vm==vm_data);
 callbacks++;observed[0]=a;observed[1]=b;observed[2]=n;*out=integer(123456);
 return ((int64_t)1<<32)|(pc+n);
}
#define BINARY(name) int64_t asm_slow_path_##name##_values(void*vm,uint32_t pc,uint64_t*out,uint64_t a,uint64_t b,uint32_t n){return binary(vm,pc,out,a,b,n);}
BINARY(add) BINARY(sub) BINARY(mul) BINARY(div) BINARY(mod)
BINARY(bitwise_and) BINARY(bitwise_or) BINARY(bitwise_xor)
BINARY(left_shift) BINARY(right_shift) BINARY(unsigned_right_shift)
BINARY(less_than) BINARY(less_than_equals) BINARY(greater_than) BINARY(greater_than_equals)
FlapPair asm_slow_path_import_call(void*vm,uint32_t pc,const void*instruction,uint64_t a,uint64_t b){
 CHECK(vm==vm_data);CHECK(instruction==code+pc);callbacks++;observed[0]=a;observed[1]=b;
 return(FlapPair){callback_mode?-1:((UINT64_C(1)<<32)|(pc+SIZE_ImportCall)),integer(42)};
}
int64_t asm_slow_path_concat_string(void*vm,uint32_t pc,const void*instruction,uint64_t*record,uint64_t a,uint64_t b){
 CHECK(vm==vm_data);CHECK(instruction==code+pc);callbacks++;observed[0]=a;observed[1]=b;
 record[0]=integer(43);return callback_mode?-1:((UINT64_C(1)<<32)|(pc+SIZE_ConcatString));
}
int64_t asm_slow_path_copy_object_excluding_properties(void*vm,uint32_t pc,const void*instruction,uint64_t*record){
 CHECK(vm==vm_data);CHECK(instruction==code+pc);callbacks++;
 for(unsigned i=1;i<257;i++)observed[i]=record[i];
 record[0]=integer(44);return callback_mode?-1:((UINT64_C(1)<<32)|(pc+5+255));
}
#include "unused-stubs.h"
static unsigned cases;
static uint64_t digest=UINT64_C(14695981039346656037);
static void hash_bytes(const void*ptr,size_t size){const uint8_t*p=ptr;for(size_t i=0;i<size;i++){digest^=p[i];digest*=UINT64_C(1099511628211);}}
#ifdef PORTABLE_VM
#include "expected.h"
#endif
static void compare(int debug){
 #ifndef PORTABLE_VM
 uint64_t reference_values[256],reference_observed[300],reference_caller[256];uint32_t reference_pc,reference_callbacks,reference_breakpoints;
 initialize(debug?reference_interpreter_debug_dispatch_table:reference_interpreter_dispatch_table);
 reference_interpreter(code,0,(uint64_t*)(context_data+SIZEOF_EXECUTION_CONTEXT),vm_data);
 memcpy(reference_values,context_data+SIZEOF_EXECUTION_CONTEXT,sizeof reference_values);
 memcpy(reference_caller,caller_data+SIZEOF_EXECUTION_CONTEXT,sizeof reference_caller);
 memcpy(reference_observed,observed,sizeof observed);reference_pc=last_pc;reference_callbacks=callbacks;reference_breakpoints=breakpoints;
 #endif
 initialize(debug?js_interpreter_debug_dispatch_table:js_interpreter_dispatch_table);
 js_interpreter(code,0,(uint64_t*)(context_data+SIZEOF_EXECUTION_CONTEXT),vm_data);
 #ifndef PORTABLE_VM
 if(memcmp(reference_caller,caller_data+SIZEOF_EXECUTION_CONTEXT,sizeof reference_caller)||memcmp(reference_values,context_data+SIZEOF_EXECUTION_CONTEXT,sizeof reference_values)||memcmp(reference_observed,observed,sizeof observed)||reference_pc!=last_pc||reference_callbacks!=callbacks||reference_breakpoints!=breakpoints){
  fprintf(stderr,"mismatch case %u opcode %u a=%016llx b=%016llx ref=%016llx got=%016llx pc=%u/%u callbacks=%u/%u\n",cases,code[0],(unsigned long long)initial_values[0],(unsigned long long)initial_values[1],(unsigned long long)reference_values[2],(unsigned long long)load64((uintptr_t)context_data+SIZEOF_EXECUTION_CONTEXT+16),reference_pc,last_pc,reference_callbacks,callbacks);abort();
 }
 #endif
 hash_bytes(context_data+SIZEOF_EXECUTION_CONTEXT,sizeof initial_values);hash_bytes(observed,sizeof observed);hash_bytes(&last_pc,sizeof last_pc);hash_bytes(&callbacks,sizeof callbacks);hash_bytes(&breakpoints,sizeof breakpoints);
 hash_bytes(caller_data+SIZEOF_EXECUTION_CONTEXT,sizeof initial_values);
 cases++;
}
static void binary_case(uint8_t op,uint64_t a,uint64_t b){
 memset(code,255,sizeof code);code[0]=op;code[1]=code[2]=0;code[3]=2;code[4]=0;code[5]=1;
 memset(initial_values,0,sizeof initial_values);initial_values[0]=a;initial_values[1]=b;compare(0);
}
int main(void){
 const uint8_t ops[]={OP_Add,OP_Sub,OP_Mul,OP_Div,OP_Mod,OP_BitwiseAnd,OP_BitwiseOr,OP_BitwiseXor,OP_LeftShift,OP_RightShift,OP_UnsignedRightShift,OP_LessThan,OP_LessThanEquals,OP_GreaterThan,OP_GreaterThanEquals};
 const uint64_t values[]={INT32_TAG_SHIFTED,INT32_TAG_SHIFTED|1,INT32_TAG_SHIFTED|UINT32_MAX,INT32_TAG_SHIFTED|INT32_MAX,INT32_TAG_SHIFTED|UINT32_C(2147483648),INT32_TAG_SHIFTED|31,INT32_TAG_SHIFTED|32,INT32_TAG_SHIFTED|63,0,UINT64_C(0x8000000000000000),UINT64_C(0x3ff8000000000000),UINT64_C(0x7ff0000000000000),UINT64_C(0xfff0000000000000),UINT64_C(0x7ff8000000000000),UINT64_C(0x43e0000000000000),UINT64_C(0xc3e0000000000000),(UNDEFINED_TAG<<48),NULL_VALUE};
 for(unsigned op=0;op<sizeof ops;op++)for(unsigned a=0;a<sizeof values/sizeof*values;a++)for(unsigned b=0;b<sizeof values/sizeof*values;b++)binary_case(ops[op],values[a],values[b]);
 uint32_t random=1234;
 for(unsigned i=0;i<10000;i++){random=random*1664525+1013904223;int32_t a=random;random=random*1664525+1013904223;int32_t b=random;binary_case(ops[i%sizeof ops],integer(a),integer(b));}
 /* Constant-operand specializations fold bytecode loads into checked arithmetic.
  * Exercise both operand orders and the overflow/recovery path against upstream. */
 const int32_t immediates[]={0,1,-1,5,INT32_MIN,INT32_MAX,31,-2147483647};
 for(unsigned v=0;v<sizeof values/sizeof*values;v++)for(unsigned n=0;n<sizeof immediates/sizeof*immediates;n++){
  const uint8_t specialized[]={OP_AddLhsInt32,OP_AddRhsInt32,OP_SubRhsInt32};
  for(unsigned op=0;op<sizeof specialized;op++){
   memset(code,255,sizeof code);memset(initial_values,0,sizeof initial_values);
   initial_values[0]=values[v];code[0]=specialized[op];code[1]=code[2]=0;code[3]=2;
   if(op==0){store32((uintptr_t)code+4,(uint32_t)immediates[n]);code[8]=0;}
   else{code[4]=0;store32((uintptr_t)code+5,(uint32_t)immediates[n]);}
   compare(0);
  }
 }
 for(int mode=0;mode<2;mode++){
  callback_mode=mode;memset(code,255,sizeof code);memset(initial_values,0,sizeof initial_values);initial_values[0]=integer(12);initial_values[1]=integer(34);
  code[0]=OP_ImportCall;code[1]=2;code[2]=0;code[3]=1;compare(0);
  code[0]=OP_ConcatString;code[1]=0;code[2]=1;code[3]=255;compare(0);
  for(unsigned i=0;i<255;i++)initial_values[i]=integer(i);
  code[0]=OP_CopyObjectExcludingProperties;code[1]=255;code[2]=0;code[3]=0;code[4]=255;for(unsigned i=0;i<255;i++)code[5+i]=i;code[260]=255;compare(0);
 }
 callback_mode=0;memset(code,255,sizeof code);code[0]=OP_Mov;code[1]=2;code[2]=1;compare(1);
 /* The tag switch groups integer, boolean, object and symbol identities in
  * one variadic AnyEqual branch; every tag must reach the identity comparison. */
 const uint64_t identities[]={OBJECT_TAG<<48,(OBJECT_TAG<<48)|8,SYMBOL_TAG<<48,(SYMBOL_TAG<<48)|8,UNDEFINED_TAG<<48,NULL_VALUE,BOOLEAN_TAG<<48,(BOOLEAN_TAG<<48)|1};
 for(unsigned a=0;a<sizeof identities/sizeof*identities;a++)for(unsigned b=0;b<sizeof identities/sizeof*identities;b++)binary_case(OP_StrictlyEquals,identities[a],identities[b]);
 /* Constructor return flags are folded byte loads in Return and End. */
 return_fixture=1;
 const uint64_t returned[]={INT32_TAG_SHIFTED|7,UNDEFINED_TAG<<48,OBJECT_TAG<<48};
 for(construct=0;construct<2;construct++)for(derived=0;derived<2;derived++)for(unsigned v=0;v<sizeof returned/sizeof*returned;v++)for(int end=0;end<2;end++){
  memset(code,255,sizeof code);memset(initial_values,0,sizeof initial_values);
  code[0]=end?OP_End:OP_Return;code[1]=0;initial_values[0]=returned[v];compare(0);
 }
 printf("portable Flap differential: %u cases passed, digest=%016llx\n",cases,(unsigned long long)digest);
 #ifdef PORTABLE_VM
 CHECK(digest==EXPECTED_DIGEST);
 #endif
 return 0;
}

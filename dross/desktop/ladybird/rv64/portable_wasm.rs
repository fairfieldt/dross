// SPDX-License-Identifier: MIT
//! Portable execution of the WebAssembly profile's optimized LowIR.
use super::*;

pub(super) fn numeric(op: NumericOperation, a: &[String]) -> Result<String, CompileError> {
    use NumericOperation::*;
    let d = &a[0];
    let inplace = matches!(
        op,
        RotateLeft32
            | RotateLeft64
            | RotateRight32
            | RotateRight64
            | AddFloat32
            | SubtractFloat32
            | MultiplyFloat32
            | DivideFloat32
    );
    let x = if inplace { d } else { &a[1] };
    let y = a
        .get(if inplace { 1 } else { 2 })
        .map(String::as_str)
        .unwrap_or("0");
    let name = format!("{op:?}");
    let n = if name.ends_with("32") { 32 } else { 64 };
    let value = match op {
        DivideSigned32 | DivideSigned64 => {
            format!("(uint{n}_t)div{n}((int{n}_t){x},(int{n}_t){y})")
        }
        DivideUnsigned32 | DivideUnsigned64 => {
            format!("((uint{n}_t){y} ? (uint{n}_t){x}/(uint{n}_t){y} : UINT{n}_MAX)")
        }
        RemainderSigned32 | RemainderSigned64 => {
            format!("(uint{n}_t)rem{n}((int{n}_t){x},(int{n}_t){y})")
        }
        RemainderUnsigned32 | RemainderUnsigned64 => {
            format!("((uint{n}_t){y} ? (uint{n}_t){x}%(uint{n}_t){y} : (uint{n}_t){x})")
        }
        CountLeadingZeros32 | CountLeadingZeros64 | CountTrailingZeros32 | CountTrailingZeros64
        | PopulationCount32 | PopulationCount64 => {
            let f = if name.starts_with("CountLeading") {
                "clz"
            } else if name.starts_with("CountTrailing") {
                "ctz"
            } else {
                "popcount"
            };
            let suffix = if n == 64 { "ll" } else { "" };
            if f == "popcount" {
                format!("__builtin_{f}{suffix}((uint{n}_t){x})")
            } else {
                format!("((uint{n}_t){x} ? __builtin_{f}{suffix}((uint{n}_t){x}) : {n})")
            }
        }
        RotateLeft32 | RotateLeft64 => format!(
            "(uint{n}_t)(((uint{n}_t){x}<<({y}&{}))|((uint{n}_t){x}>>((0-{y})&{})))",
            n - 1,
            n - 1
        ),
        RotateRight32 | RotateRight64 => format!(
            "(uint{n}_t)(((uint{n}_t){x}>>({y}&{}))|((uint{n}_t){x}<<((0-{y})&{})))",
            n - 1,
            n - 1
        ),
        Float64FromBits => format!("as_double({x})"),
        Float64ToBits => format!("double_bits({x})"),
        Float32FromBits => format!("as_float({x})"),
        Float32ToBits => format!("float_bits({x})"),
        TruncateFloat64ToSigned64 => format!("truncate_s64({x})"),
        ConvertSigned64ToFloat32 => format!("(float)(int64_t){x}"),
        ConvertSigned64ToFloat64 => format!("(double)(int64_t){x}"),
        RoundFloat64ToZero => format!("trunc({x})"),
        RoundFloat64ToNearest => format!("nearbyint({x})"),
        RoundFloat64Up => format!("ceil({x})"),
        RoundFloat64Down => format!("floor({x})"),
        SquareRootFloat64 => format!("sqrt({x})"),
        AddFloat32 => format!("(float)((float){x}+(float){y})"),
        SubtractFloat32 => format!("(float)((float){x}-(float){y})"),
        MultiplyFloat32 => format!("(float)((float){x}*(float){y})"),
        DivideFloat32 => format!("(float)((float){x}/(float){y})"),
        SquareRootFloat32 => format!("sqrtf((float){x})"),
        PromoteFloat32 => format!("(double)(float){x}"),
        DemoteFloat64 => format!("(float){x}"),
    };
    Ok(format!("{d}={value};"))
}
pub(super) fn atomic(op: AtomicOperation, a: &[String]) -> Result<String, CompileError> {
    use AtomicOperationKind::*;
    let n = bits(op.width());
    Ok(match op.kind() {
        Fence => "__atomic_thread_fence(__ATOMIC_SEQ_CST);".into(),
        Load => format!(
            "{}=__atomic_load_n((uint{n}_t*)(uintptr_t){},__ATOMIC_SEQ_CST);",
            a[0], a[1]
        ),
        Exchange | FetchAdd => format!(
            "{}=__atomic_{}_n((uint{n}_t*)(uintptr_t){},(uint{n}_t){},__ATOMIC_SEQ_CST);",
            a[0],
            if op.kind() == Exchange {
                "exchange"
            } else {
                "fetch_add"
            },
            a[1],
            a[0]
        )
        .replace("__atomic_fetch_add_n", "__atomic_fetch_add"),
        CompareExchange => format!(
            "{{uint{n}_t expected=(uint{n}_t){};__atomic_compare_exchange_n((uint{n}_t*)(uintptr_t){},&expected,(uint{n}_t){},0,__ATOMIC_SEQ_CST,__ATOMIC_SEQ_CST);{}=expected;}}",
            a[0], a[1], a[2], a[0]
        ),
    })
}
pub(super) fn vector(op: VectorOperation, a: &[String]) -> Result<String, CompileError> {
    use VectorOperation::*;
    let d = &a[0];
    let name = format!("{op:?}");
    if op == FromU64Pair {
        return Ok(format!("{d}=(FlapVector){{.u64={{{},{}}}}};", a[1], a[2]));
    }
    let binary = op.kind() == VectorOperationKind::Binary;
    let x = if binary { d } else { &a[1] };
    let y = if binary {
        a.last().unwrap().as_str()
    } else {
        "(FlapVector){0}"
    };
    let body;
    let lanes = |width| 128 / width;
    let lane_width = if name.ends_with("I8") {
        8
    } else if name.ends_with("I16") {
        16
    } else if name.ends_with("I32") || name.ends_with("F32") {
        32
    } else {
        64
    };
    let n = lane_width;
    let count = lanes(n);
    let loop_expr =
        |field: &str, expr: String| format!("for(unsigned i=0;i<{count};++i)z.{field}[i]={expr};");
    match op{
        And|Or|Xor|AndNot=>body=loop_expr("u64",format!("{}x.u64[i] {} y.u64[i]",if op==AndNot{"~"}else{""},if op==Or{"|"}else if op==Xor{"^"}else{"&"})),
        AddI8|AddI16|AddI32|AddI64|SubtractI8|SubtractI16|SubtractI32|SubtractI64|MultiplyI16|MultiplyI32=>body=loop_expr(&format!("u{n}"),format!("(uint{n}_t)((uint64_t)x.u{n}[i] {} (uint64_t)y.u{n}[i])",if name.starts_with("Add"){"+"}else if name.starts_with("Subtract"){"-"}else{"*"})),
        EqualI8|EqualI16|EqualI32|EqualI64|GreaterSignedI8|GreaterSignedI16|GreaterSignedI32|GreaterSignedI64=>body=loop_expr(&format!("u{n}"),format!("(uint{n}_t)-(x.{}[i] {} y.{}[i])",if name.starts_with("Equal"){format!("u{n}")}else{format!("s{n}")},if name.starts_with("Equal"){"=="}else{">"},if name.starts_with("Equal"){format!("u{n}")}else{format!("s{n}")})),
        AddSaturateSignedI8|AddSaturateSignedI16|SubtractSaturateSignedI8|SubtractSaturateSignedI16|AddSaturateUnsignedI8|AddSaturateUnsignedI16|SubtractSaturateUnsignedI8|SubtractSaturateUnsignedI16=>{
            let signed=name.contains("Signed");let field=if signed{format!("s{n}")}else{format!("u{n}")};
            body=loop_expr(&format!("u{n}"),format!("saturate((int64_t)x.{field}[i] {} (int64_t)y.{field}[i],{}, {})",if name.starts_with("Add"){"+"}else{"-"},if signed{-(1i64<<(n-1))}else{0},if signed{(1i64<<(n-1))-1}else{(1i64<<n)-1}));
        },
        AverageUnsignedI8|AverageUnsignedI16=>body=loop_expr(&format!("u{n}"),format!("((uint32_t)x.u{n}[i]+y.u{n}[i]+1)>>1")),
        MultiplyUnsignedLowI32=>body="for(unsigned i=0;i<2;++i)z.u64[i]=(uint64_t)x.u32[i*2]*y.u32[i*2];".into(),
        MultiplyHighSignedI16=>body=loop_expr("u16","((int32_t)x.s16[i]*y.s16[i])>>16".into()),
        MultiplyHighUnsignedI16=>body=loop_expr("u16","((uint32_t)x.u16[i]*y.u16[i])>>16".into()),
        MultiplyHighRoundScaleI16=>body=loop_expr("u16","(((int32_t)x.s16[i]*y.s16[i])+16384)>>15".into()),
        MultiplyAddI16=>body="for(unsigned i=0;i<4;++i)z.u32[i]=(uint32_t)((int64_t)x.s16[2*i]*y.s16[2*i]+(int64_t)x.s16[2*i+1]*y.s16[2*i+1]);".into(),
        MultiplyAddUnsignedSignedI8=>body="for(unsigned i=0;i<8;++i)z.s16[i]=saturate((int32_t)x.u8[2*i]*y.s8[2*i]+(int32_t)x.u8[2*i+1]*y.s8[2*i+1],-32768,32767);".into(),
        MinimumSignedI8|MinimumSignedI16|MinimumSignedI32|MinimumUnsignedI8|MinimumUnsignedI16|MinimumUnsignedI32|MaximumSignedI8|MaximumSignedI16|MaximumSignedI32|MaximumUnsignedI8|MaximumUnsignedI16|MaximumUnsignedI32=>{
            let field=if name.contains("Unsigned"){format!("u{n}")}else{format!("s{n}")};body=loop_expr(&field,format!("x.{field}[i] {} y.{field}[i] ? x.{field}[i] : y.{field}[i]",if name.starts_with("Minimum"){"<"}else{">"}));
        },
        ShiftLeftI16|ShiftLeftI32|ShiftLeftI64|ShiftRightUnsignedI16|ShiftRightUnsignedI32|ShiftRightUnsignedI64|ShiftRightSignedI16|ShiftRightSignedI32=>{
            let signed=name.contains("Signed");let left=name.starts_with("ShiftLeft");
            body=loop_expr(&format!("u{n}"),if signed{format!("x.s{n}[i]>>(y.u64[0]>={n}?{}:y.u64[0])",n-1)}else{format!("y.u64[0]>={n}?0:(uint{n}_t)((uint64_t)x.u{n}[i] {} y.u64[0])",if left{"<<"}else{">>"})});
        },
        Shuffle8=>body="for(unsigned i=0;i<16;++i)z.u8[i]=y.u8[i]&128?0:x.u8[y.u8[i]&15];".into(),
        NarrowSignedI16|NarrowSignedI32|NarrowUnsignedI16|NarrowUnsignedI32=>{
            let m=n/2;let signed=name.contains("Signed");let lo=if signed{-(1i64<<(m-1))}else{0};let hi=if signed{(1i64<<(m-1))-1}else{(1i64<<m)-1};
            body=format!("for(unsigned i=0;i<{count};++i){{z.u{m}[i]=saturate(x.s{n}[i],{lo},{hi});z.u{m}[i+{count}]=saturate(y.s{n}[i],{lo},{hi});}}");
        },
        InterleaveLowI8|InterleaveLowI16|InterleaveLowI32|InterleaveLowI64|InterleaveHighI8|InterleaveHighI16|InterleaveHighI32|InterleaveHighI64=>{
            let half=count/2;let start=if name.contains("High"){half}else{0};body=format!("for(unsigned i=0;i<{half};++i){{z.u{n}[2*i]=x.u{n}[i+{start}];z.u{n}[2*i+1]=y.u{n}[i+{start}];}}");
        },
        AddF32|SubtractF32|MultiplyF32|DivideF32|AddF64|SubtractF64|MultiplyF64|DivideF64=>body=loop_expr(&format!("f{n}"),format!("x.f{n}[i] {} y.f{n}[i]",if name.starts_with("Add"){"+"}else if name.starts_with("Subtract"){"-"}else if name.starts_with("Multiply"){"*"}else{"/"})),
        MinimumF32|MinimumF64|MaximumF32|MaximumF64=>body=loop_expr(&format!("f{n}"),format!("x.f{n}[i] {} y.f{n}[i] ? x.f{n}[i] : y.f{n}[i]",if name.starts_with("Minimum"){"<"}else{">"})),
        EqualF32|EqualF64|NotEqualF32|NotEqualF64|LessF32|LessF64|LessOrEqualF32|LessOrEqualF64|UnorderedF32|UnorderedF64=>body=loop_expr(&format!("u{n}"),format!("(uint{n}_t)-({})",if name.starts_with("Unordered"){format!("isnan(x.f{n}[i])||isnan(y.f{n}[i])")}else{format!("x.f{n}[i] {} y.f{n}[i]",if name.starts_with("NotEqual"){"!="}else if name.starts_with("Equal"){"=="}else if name.starts_with("LessOrEqual"){"<="}else{"<"})})),
        SquareRootF32|SquareRootF64|CeilF32|CeilF64|FloorF32|FloorF64|TruncF32|TruncF64|NearestF32|NearestF64=>body=loop_expr(&format!("f{n}"),format!("{}{}(x.f{n}[i])",if name.starts_with("SquareRoot"){"sqrt"}else if name.starts_with("Ceil"){"ceil"}else if name.starts_with("Floor"){"floor"}else if name.starts_with("Trunc"){"trunc"}else{"nearbyint"},if n==32{"f"}else{""})),
        AbsoluteI8|AbsoluteI16|AbsoluteI32=>body=loop_expr(&format!("u{n}"),format!("x.s{n}[i]<0 ? (uint{n}_t)(UINT64_C(0)-x.u{n}[i]) : x.u{n}[i]")),
        ExtendLowSignedI8|ExtendLowSignedI16|ExtendLowSignedI32|ExtendLowUnsignedI8|ExtendLowUnsignedI16|ExtendLowUnsignedI32=>{let m=n*2;let field=if name.contains("Unsigned"){format!("u{n}")}else{format!("s{n}")};body=format!("for(unsigned i=0;i<{};++i)z.u{m}[i]=x.{field}[i];",lanes(m));},
        ConvertSignedI32ToF32=>body="for(unsigned i=0;i<4;++i)z.f32[i]=(float)x.s32[i];".into(),
        TruncateF32ToSignedI32=>body="for(unsigned i=0;i<4;++i)z.s32[i]=truncate_s32(x.f32[i]);".into(),
        ConvertLowSignedI32ToF64=>body="for(unsigned i=0;i<2;++i)z.f64[i]=(double)x.s32[i];".into(),
        TruncateF64ToSignedI32=>body="for(unsigned i=0;i<2;++i)z.s32[i]=truncate_s32(x.f64[i]);".into(),
        PromoteLowF32=>body="for(unsigned i=0;i<2;++i)z.f64[i]=x.f32[i];".into(),
        DemoteF64=>body="for(unsigned i=0;i<2;++i)z.f32[i]=(float)x.f64[i];".into(),
        HighHalf=>body="z.u64[0]=x.u64[1];z.u64[1]=x.u64[1];".into(),BroadcastLowI32=>body="for(unsigned i=0;i<4;++i)z.u32[i]=x.u32[0];".into(),
        Low64|High64=>return Ok(format!("{d}={x}.u64[{}];",if op==High64{1}else{0})),
        ByteMask|SignMaskF32|SignMaskF64=>{let m=if op==ByteMask{8}else if op==SignMaskF32{32}else{64};return Ok(format!("{{FlapVector x={x};uint64_t mask=0;for(unsigned i=0;i<{};++i)mask|=(uint64_t)(x.u{m}[i]>>{})<<i;{d}=mask;}}",lanes(m),m-1));},
        FromU64Pair=>unreachable!(),
    }
    Ok(format!("{{FlapVector x={x},y={y},z={{0}};{body}{d}=z;}}"))
}
const PREAMBLE_WASM: &str = r#"
typedef union { uint8_t u8[16];int8_t s8[16];uint16_t u16[8];int16_t s16[8];uint32_t u32[4];int32_t s32[4];uint64_t u64[2];int64_t s64[2];float f32[4];double f64[2];} FlapVector;
static inline FlapVector load128(uintptr_t p){FlapVector v;v.u64[0]=load64(p);v.u64[1]=load64(p+8);return v;}
static inline void store128(uintptr_t p,FlapVector v){store64(p,v.u64[0]);store64(p+8,v.u64[1]);}
static inline int64_t div64(int64_t a,int64_t b){return b==0?-1:(a==INT64_MIN&&b==-1)?INT64_MIN:a/b;}
static inline int32_t div32(int32_t a,int32_t b){return b==0?-1:(a==INT32_MIN&&b==-1)?INT32_MIN:a/b;}
static inline uint64_t truncate_s64(double x){return x>=-0x1p63&&x<0x1p63?(uint64_t)(int64_t)x:UINT64_C(0x8000000000000000);}
static inline int32_t truncate_s32(double x){return x>-2147483649.0&&x<2147483648.0?(int32_t)x:INT32_MIN;}
static inline int64_t saturate(int64_t x,int64_t low,int64_t high){return x<low?low:x>high?high:x;}
"#;
pub(crate) fn generate(
    program: &Program,
    functions: &[RuntimeFunction],
) -> Result<String, CompileError> {
    let mut out = PREAMBLE.to_owned();
    out.push_str(PREAMBLE_WASM);
    out.push_str(&declarations(functions));
    let fallback = program
        .dispatch
        .fallback
        .ok_or_else(|| error("WebAssembly needs fallback handler"))?
        .index();
    let table = |handlers: &[Option<crate::identity::HandlerId>]| {
        handlers
            .iter()
            .map(|h| h.map_or(fallback, |h| h.index()).to_string())
            .collect::<Vec<_>>()
            .join(",")
    };
    writeln!(
        out,
        "const uintptr_t wasm_interpreter_dispatch_table[256]={{{}}};",
        table(&program.dispatch_handlers)
    )
    .unwrap();
    for t in &program.dispatch.secondary {
        writeln!(
            out,
            "static const uintptr_t secondary_{}[]={{{}}};",
            t.prefix,
            table(&t.handlers)
        )
        .unwrap();
    }
    let maps = program
        .handlers
        .iter()
        .map(|h| {
            let mut m = BTreeMap::new();
            for i in &h.instructions {
                for o in &i.operands {
                    add_registers(o, &mut m)
                }
            }
            m
        })
        .collect::<Vec<_>>();
    let n = maps.iter().map(BTreeMap::len).max().unwrap_or(1).max(1);
    writeln!(out,"void wasm_interpreter_portable(const uint8_t* bytecode,uint64_t argument,uintptr_t top){{uint64_t r[{n}];double f[{n}];FlapVector v[{n}];uintptr_t ip=(uintptr_t)bytecode,stp=0,vsp=argument,fp=top,sp=top,memory_base=0,handler,secondary_prefix,secondary_opcode;goto dispatch_current;").unwrap();
    for (h, registers) in program.handlers.iter().zip(maps) {
        writeln!(out, "handler_{}:; /* {} */", h.id.index(), h.name).unwrap();
        let mut emit = Emit {
            program,
            handler: h,
            functions,
            registers,
            out: String::new(),
            wasm: true,
        };
        for i in &h.instructions {
            emit.instruction(i)?;
        }
        out.push_str(&emit.out);
        out.push_str("__builtin_trap();\n");
    }
    out.push_str("dispatch_current:handler=wasm_interpreter_dispatch_table[load8(ip)];goto dispatch_selected;\ndispatch_secondary:switch(secondary_prefix){\n");
    for t in &program.dispatch.secondary {
        writeln!(
            out,
            "case {}:handler=secondary_opcode<{}?secondary_{}[secondary_opcode]:{fallback};break;",
            t.prefix,
            t.handlers.len(),
            t.prefix
        )
        .unwrap();
    }
    writeln!(
        out,
        "default:handler={fallback};break;}}\ndispatch_selected:switch(handler){{"
    )
    .unwrap();
    for h in &program.handlers {
        writeln!(out, "case {}:goto handler_{};", h.id.index(), h.id.index()).unwrap();
    }
    writeln!(out, "default:goto handler_{fallback};}}}}\n").unwrap();
    Ok(out)
}

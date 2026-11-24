// SPDX-License-Identifier: MIT
//! Portable C lowering of Flap's optimized LowIR, used by the RV64 native port.
//! The bytecode definitions and fast/slow semantics remain upstream interpreter.flap.
mod wasm;
use crate::frontend::layout::KnownLayoutConstant as K;
use crate::intrinsic::*;
use crate::low_ir::{
    self, AddressDisplacement, AddressRegister, AddressScale, Handler, Operand, Program,
};
use crate::metadata::{ParameterMode, SlowPathAbi};
use crate::runtime_interface::{RuntimeFunction, RuntimeFunctionKind};
use crate::target::description::{Operation, OverflowOperation};
use crate::types::RegisterClass;
use crate::{CompileError, CompileStage};
use std::collections::BTreeMap;
use std::fmt::Write;

fn error(message: impl Into<String>) -> CompileError {
    CompileError::new(CompileStage::Emission, None, message)
}
fn ident(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}
fn bits(w: IntegerWidth) -> u32 {
    match w {
        IntegerWidth::U8 => 8,
        IntegerWidth::U16 => 16,
        IntegerWidth::U32 => 32,
        IntegerWidth::U64 => 64,
    }
}
fn mem_bits(w: MemoryWidth) -> Result<u32, CompileError> {
    Ok(match w {
        MemoryWidth::Byte => 8,
        MemoryWidth::HalfWord => 16,
        MemoryWidth::Word | MemoryWidth::Float => 32,
        MemoryWidth::DoubleWord | MemoryWidth::Double => 64,
        MemoryWidth::Vector => 128,
    })
}
fn bin(op: BinaryOperation) -> &'static str {
    match op {
        BinaryOperation::Add => "+",
        BinaryOperation::Subtract => "-",
        BinaryOperation::Multiply => "*",
        BinaryOperation::And => "&",
        BinaryOperation::Or => "|",
        BinaryOperation::Xor => "^",
    }
}
fn relation(r: ComparisonRelation) -> &'static str {
    match r {
        ComparisonRelation::Less => "<",
        ComparisonRelation::LessOrEqual => "<=",
        ComparisonRelation::Greater => ">",
        ComparisonRelation::GreaterOrEqual => ">=",
    }
}
fn equality(r: EqualityCondition) -> &'static str {
    match r {
        EqualityCondition::Equal => "==",
        EqualityCondition::NotEqual => "!=",
    }
}
fn sign(r: SignCondition) -> &'static str {
    match r {
        SignCondition::Negative => "<",
        SignCondition::NotNegative => ">=",
    }
}
struct Emit<'a> {
    program: &'a Program,
    handler: &'a Handler,
    functions: &'a [RuntimeFunction],
    registers: BTreeMap<String, (usize, RegisterClass)>,
    out: String,
    wasm: bool,
}
impl Emit<'_> {
    fn c(&self, k: K) -> i64 {
        self.program.runtime[k]
    }
    fn label(&self, s: &str) -> String {
        format!("h{}_{}", self.handler.id.index(), ident(s))
    }
    fn operand(&self, o: &Operand) -> Result<String, CompileError> {
        Ok(match o {
            Operand::VirtualRegister(r) => {
                let (n, class) = self.registers[&r.to_string()];
                format!(
                    "{}[{n}]",
                    match class {
                        RegisterClass::GeneralPurpose => "r",
                        RegisterClass::FloatingPoint => "f",
                        RegisterClass::Vector => "v",
                    }
                )
            }
            Operand::InterpreterRegister(r) => r.as_str().into(),
            Operand::Immediate(n) | Operand::ValueConstant(n) => format!("UINT64_C({})", *n as u64),
            Operand::LayoutConstant(n) => format!("UINT64_C({})", n.value() as u64),
            Operand::Address(a) => self.address(a)?,
            Operand::Label(l) => self.label(l.as_str()),
            Operand::Relocation(r) => r.as_str().into(),
            other => return Err(error(format!("unmaterialized operand {other:?}"))),
        })
    }
    fn address_register(&self, r: &AddressRegister) -> Result<String, CompileError> {
        match r {
            AddressRegister::Virtual(v) => self.operand(&Operand::VirtualRegister(v.clone())),
            AddressRegister::Interpreter(v) => Ok(v.as_str().into()),
            _ => Err(error("physical register before portable lowering")),
        }
    }
    fn address(&self, a: &low_ir::MemoryAddress) -> Result<String, CompileError> {
        let mut s = self.address_register(&a.base)?;
        if let Some(i) = &a.index {
            let scale = match a.scale {
                None => 1,
                Some(AddressScale::Immediate(n)) => n,
                Some(AddressScale::LayoutConstant(n)) => n.value(),
            };
            s = format!(
                "({s} + {} * UINT64_C({}))",
                self.address_register(i)?,
                scale as u64
            );
        }
        if let Some(d) = &a.displacement {
            let n = match d {
                AddressDisplacement::Immediate(n) => *n,
                AddressDisplacement::LayoutConstant(n) => n.value(),
                _ => return Err(error("unmaterialized displacement")),
            };
            s = format!("({s} + UINT64_C({}))", n as u64);
        }
        Ok(s)
    }
    fn sync_pc(&mut self) {
        writeln!(
            self.out,
            "store32(exec_ctx + {}, pc);",
            self.c(K::ExecutionContextProgramCounter)
        )
        .unwrap();
    }
    fn reload(&mut self) {
        writeln!(self.out,"exec_ctx=load64(vm+{}); pb=load64(load64(exec_ctx+{})+{}); values=exec_ctx+{}; dispatch=load64(vm+{}+8*(load8(load64(exec_ctx+{})+{}) & {}));",self.c(K::VmRunningExecutionContext),self.c(K::ExecutionContextExecutable),self.c(K::ExecutableBytecodeData),self.c(K::SizeOfExecutionContext),self.c(K::VmDispatchTables),self.c(K::ExecutionContextExecutable),self.c(K::ExecutableDispatchTableIndex),self.c(K::DispatchTableIndexMask)).unwrap();
    }
    fn finish_slow(&mut self) {
        writeln!(
            self.out,
            "if(control<0) return; if(!((uint64_t)control & (UINT64_C(1)<<{}))) {{",
            self.c(K::SlowPathContinuationBit)
        )
        .unwrap();
        self.reload();
        self.out
            .push_str("}\npc=(uint32_t)control; goto dispatch_current;\n");
    }
    fn values_call(
        &mut self,
        symbol: &str,
        try_call: bool,
        dst: Option<&str>,
    ) -> Result<(), CompileError> {
        let function = self
            .functions
            .iter()
            .find(|f| f.symbol == symbol)
            .ok_or_else(|| error(format!("unknown runtime function {symbol}")))?;
        let (abi, layout) = match &function.kind {
            RuntimeFunctionKind::Try { layout, .. } => (SlowPathAbi::Record, layout.clone()),
            RuntimeFunctionKind::SlowPath { abi, layout, .. } => (*abi, layout.clone()),
            _ => return Err(error("call kind has no value layout")),
        };
        let inputs = layout
            .fields
            .iter()
            .filter(|f| f.mode != ParameterMode::Out)
            .collect::<Vec<_>>();
        self.out.push_str("{\nuint64_t operands[288], original_values=values, original_context=exec_ctx, instruction=pb+pc; uint8_t indices[32];\n");
        if layout.fields.len() > 32 {
            return Err(error("slow-path scalar record exceeds portable bound"));
        }
        if layout.array.is_some() {
            self.sync_pc();
            writeln!(
                self.out,
                "if((uintptr_t)operands < load64(vm+{})+{}) {{control={};}}else{{",
                self.c(K::VmStackInfoBase),
                self.c(K::VmStackSpaceLimit),
                if try_call {
                    "1"
                } else {
                    "asm_slow_path_stack_overflow((void*)vm,(uint32_t)pc)"
                }
            )
            .unwrap();
        }
        for (i, f) in layout.fields.iter().enumerate() {
            writeln!(
                self.out,
                "indices[{i}]=load8(instruction+{}); operands[{i}]={};",
                f.instruction_offset,
                if f.mode == ParameterMode::Out {
                    format!("UINT64_C({})", self.c(K::EmptyValue) as u64)
                } else if f.optional {
                    format!(
                        "indices[{i}]==255 ? UINT64_C({}) : load64(values+8*indices[{i}])",
                        self.c(K::EmptyValue) as u64
                    )
                } else {
                    format!("load64(values+8*indices[{i}])")
                }
            )
            .unwrap();
        }
        if let Some(array) = &layout.array {
            writeln!(self.out,"for(uint32_t i=0,n=load8(instruction+{});i<n;i++){{uint8_t index=load8(instruction+{}+i); operands[{}+i]={};}}",array.count_offset,array.instruction_offset,layout.fields.len(),if array.optional{format!("index==255 ? UINT64_C({}) : load64(values+8*index)",self.c(K::EmptyValue)as u64)}else{"load64(values+8*index)".into()}).unwrap();
        }
        // Runtime callbacks may collect or unwind; publish the current bytecode first.
        self.sync_pc();
        let mut args = vec![
            "(void*)vm".into(),
            "(uint32_t)pc".into(),
            "(void*)instruction".into(),
        ];
        if abi != SlowPathAbi::Scalar {
            args.push("operands".into());
        }
        if abi != SlowPathAbi::Record {
            for f in &inputs {
                args.push(format!("operands[{}]", f.value_offset / 8));
            }
        }
        if abi == SlowPathAbi::Scalar {
            writeln!(
                self.out,
                "FlapPair returned={symbol}({}); control=(int64_t)returned.first;",
                args.join(",")
            )
            .unwrap();
            if let Some((i, _)) = layout
                .fields
                .iter()
                .enumerate()
                .find(|(_, f)| f.mode == ParameterMode::Out)
            {
                writeln!(self.out, "operands[{i}]=returned.second;").unwrap();
            }
        } else {
            writeln!(self.out, "control={symbol}({});", args.join(",")).unwrap();
        }
        let success = if try_call {
            "control==0".into()
        } else {
            format!(
                "control>=0 && ((uint64_t)control & (UINT64_C(1)<<{}))",
                self.c(K::SlowPathContinuationBit)
            )
        };
        for (i, f) in layout
            .fields
            .iter()
            .enumerate()
            .filter(|(_, f)| f.mode != ParameterMode::In)
        {
            let condition = if f.mode == ParameterMode::InOut {
                format!(
                    "load64(vm+{})==original_context",
                    self.c(K::VmRunningExecutionContext)
                )
            } else if try_call {
                format!(
                    "({success}) && load64(vm+{})==original_context",
                    self.c(K::VmRunningExecutionContext)
                )
            } else {
                success.clone()
            };
            writeln!(
                self.out,
                "if(({condition}) && {}) store64(original_values+8*indices[{i}],operands[{i}]);",
                if f.optional {
                    format!("indices[{i}]!=255")
                } else {
                    "1".into()
                }
            )
            .unwrap();
        }
        if layout.array.is_some() {
            self.out.push_str("}\n");
        }
        if let Some(dst) = dst {
            writeln!(self.out, "{dst}=(uint64_t)control;").unwrap();
        }
        self.out.push_str("}\n");
        if !try_call {
            self.finish_slow();
        }
        Ok(())
    }
    fn instruction(&mut self, i: &low_ir::Instruction) -> Result<(), CompileError> {
        let mut a = i
            .operands
            .iter()
            .map(|o| self.operand(o))
            .collect::<Result<Vec<_>, _>>()?;
        // The lowerer folds byte loads into comparisons and bit tests. An address
        // operand here names the memory being tested, not the address's own bits.
        if let Operation::Branch(branch) | Operation::AssertBranch(branch) = i.opcode {
            let width = match branch {
                BranchOperation::Equality { width, .. }
                | BranchOperation::Ordered { width, .. }
                | BranchOperation::Zero { width, .. }
                | BranchOperation::Sign { width, .. } => Some(bits(width)),
                BranchOperation::Bits { width, .. } => Some(mem_bits(width)?),
                BranchOperation::Memory { .. } => None, // emitted with its own load below
                _ => None,
            };
            for (index, operand) in i.operands.iter().enumerate() {
                if matches!(operand, Operand::Address(_)) {
                    if let Some(width) = width {
                        a[index] = format!("load{width}({})", a[index]);
                    } else if !matches!(branch, BranchOperation::Memory { .. }) {
                        return Err(error(format!("unhandled memory branch {branch:?}")));
                    }
                }
            }
        }
        if matches!(
            i.opcode,
            Operation::Overflow(
                OverflowOperation::AddWithOverflow
                    | OverflowOperation::SubtractWithOverflow
                    | OverflowOperation::RecoverAddLhs
                    | OverflowOperation::RecoverSubtractLhs
            )
        ) && matches!(i.operands.get(1), Some(Operand::Address(_)))
        {
            a[1] = format!("load32({})", a[1]);
        }
        let at = |n: usize| {
            a.get(n)
                .map(String::as_str)
                .ok_or_else(|| error(format!("operand {n} missing for {:?}", i.opcode)))
        };
        let mut s = String::new();
        match i.opcode {
            Operation::Cold => {}
            Operation::Label => s = format!("{}: ;", at(0)?),
            Operation::Control(c) => match c {
                ControlOperation::Exit => s = "return;".into(),
                ControlOperation::JumpLabel => s = format!("goto {};", at(0)?),
                ControlOperation::Dispatch => s = "goto dispatch_current;".into(),
                ControlOperation::DispatchNext => {
                    let size = self
                        .handler
                        .size
                        .ok_or_else(|| error("variable handler dispatch_next"))?;
                    s = if self.wasm {
                        format!("ip+={size}; goto dispatch_current;")
                    } else {
                        format!("pc=(uint32_t)(pc+{size}); goto dispatch_current;")
                    };
                }
                ControlOperation::DispatchVariable => {
                    s = format!("pc=(uint32_t)(pc+{}); goto dispatch_current;", at(0)?)
                }
                ControlOperation::GotoHandler => {
                    s = format!("pc=(uint32_t){}; goto dispatch_current;", at(0)?)
                }
                ControlOperation::JumpBytecode => {
                    s = format!("pc=load32(pb+pc+{}); goto dispatch_current;", at(0)?)
                }
                ControlOperation::DispatchSecondary => {
                    if !self.wasm {
                        return Err(error("secondary opcode dispatch in JS"));
                    }
                    s = format!(
                        "secondary_prefix={}; secondary_opcode={}; goto dispatch_secondary;",
                        at(0)?,
                        at(1)?
                    );
                }
            },
            Operation::Move(w) => s = format!("{}=(uint{}_t){};", at(0)?, bits(w), at(1)?),
            Operation::LoadVm => s = format!("{}=vm;", at(0)?),
            Operation::LoadProgramCounter => s = format!("{}=pc;", at(0)?),
            Operation::LoadEffectiveAddress => s = format!("{}={};", at(0)?, at(1)?),
            Operation::LoadLabel => s = format!("{}=load32(pb+pc+{});", at(0)?, at(1)?),
            Operation::StoreOperand => {
                s = format!("store64(values+8*load8(pb+pc+{}),{});", at(0)?, at(1)?)
            }
            Operation::StoreExecutionContext => s = format!("store64({},exec_ctx);", at(0)?),
            Operation::Store64IndexedOffset => {
                s = format!(
                    "store64({}+{}*{}+{},{});",
                    at(0)?,
                    at(1)?,
                    at(2)?,
                    at(3)?,
                    at(4)?
                )
            }
            Operation::StorePairIndexed(w) => {
                let n = if w == PairWidth::Word { 32 } else { 64 };
                s = format!(
                    "store{n}({}+{}*{},{}); store{n}({}+{}*{}+{},{});",
                    at(0)?,
                    at(1)?,
                    at(2)?,
                    at(3)?,
                    at(0)?,
                    at(1)?,
                    at(2)?,
                    n / 8,
                    at(4)?
                );
            }
            Operation::Increment32Memory => {
                s = format!("store32({},load32({})+1);", at(0)?, at(0)?)
            }
            Operation::MemoryUpdate { operation, width } => {
                let n = mem_bits(width)?;
                s = format!(
                    "store{n}({},load{n}({}){}{});",
                    at(0)?,
                    at(0)?,
                    bin(operation),
                    at(1)?
                );
            }
            Operation::Memory(m) => match m {
                MemoryOperation::Load { width, signed } => {
                    let n = mem_bits(width)?;
                    let value = if width == MemoryWidth::Double {
                        format!("as_double(load64({}))", at(1)?)
                    } else if width == MemoryWidth::Float {
                        format!("as_float(load32({}))", at(1)?)
                    } else if signed {
                        format!("(uint64_t)(int64_t)(int{n}_t)load{n}({})", at(1)?)
                    } else {
                        format!("load{n}({})", at(1)?)
                    };
                    s = format!("{}={value};", at(0)?);
                }
                MemoryOperation::Store(width) => {
                    let n = mem_bits(width)?;
                    let value = if width == MemoryWidth::Double {
                        format!("double_bits({})", at(1)?)
                    } else if width == MemoryWidth::Float {
                        format!("float_bits({})", at(1)?)
                    } else {
                        at(1)?.into()
                    };
                    s = format!("store{n}({},{value});", at(0)?);
                }
                MemoryOperation::LoadPair(w) => {
                    let n = if w == PairWidth::Word { 32 } else { 64 };
                    s = format!(
                        "{}=load{n}({}); {}=load{n}({});",
                        at(0)?,
                        at(2)?,
                        at(1)?,
                        at(3)?
                    );
                }
                MemoryOperation::StorePair(w) => {
                    let n = if w == PairWidth::Word { 32 } else { 64 };
                    s = format!(
                        "store{n}({},{}); store{n}({},{});",
                        at(0)?,
                        at(2)?,
                        at(1)?,
                        at(3)?
                    );
                }
                _ => return Err(error(format!("unlowered memory {m:?}"))),
            },
            Operation::IntegerBinary { operation, width } => {
                let n = bits(width);
                let (lhs, rhs) = if a.len() == 3 {
                    (at(1)?, at(2)?)
                } else {
                    (at(0)?, at(1)?)
                };
                s = match operation {
                    // LowIR uses xor-self as a register definition. Do not read
                    // an uninitialized C object to reproduce a machine zero idiom.
                    IntegerBinaryOperation::Binary(BinaryOperation::Xor) if lhs == rhs => {
                        format!("{}=0;", at(0)?)
                    }
                    IntegerBinaryOperation::Binary(op) => format!(
                        "{}=(uint{n}_t)((uint64_t)(uint{n}_t){lhs} {} (uint64_t)(uint{n}_t){rhs});",
                        at(0)?,
                        bin(op)
                    ),
                    IntegerBinaryOperation::Shift(ShiftOperation::Left) => format!(
                        "{}=(uint{n}_t)((uint64_t)(uint{n}_t){lhs} << ((uint64_t){rhs}&{}));",
                        at(0)?,
                        n - 1
                    ),
                    IntegerBinaryOperation::Shift(op) => format!(
                        "{}=(uint{n}_t)(({}{n}_t){lhs} {} ((uint64_t){rhs}&{}));",
                        at(0)?,
                        if op == ShiftOperation::RightArithmetic {
                            "int"
                        } else {
                            "uint"
                        },
                        if op == ShiftOperation::Left {
                            "<<"
                        } else {
                            ">>"
                        },
                        n - 1
                    ),
                };
            }
            Operation::Negate => s = format!("{}=UINT64_C(0)-{};", at(0)?, at(0)?),
            Operation::Not(w) => s = format!("{}=(uint{}_t)~{};", at(0)?, bits(w), at(0)?),
            Operation::UnboxInt32 => {
                s = format!("{}=(uint64_t)(int64_t)(int32_t){};", at(0)?, at(1)?)
            }
            Operation::ExtractTag => s = format!("{}={}>>48;", at(0)?, at(1)?),
            Operation::UnboxObject => {
                s = format!(
                    "{}=heap_region_base+({}&UINT64_C({}));",
                    at(0)?,
                    at(1)?,
                    self.c(K::HeapRegionOffsetMask) as u64
                )
            }
            Operation::DecompressCellPointer { nullable } => {
                s = format!(
                    "{}={}(heap_region_base+((uint64_t)(uint32_t){}<<3));",
                    at(0)?,
                    if nullable {
                        format!("{}==0 ? 0 : ", at(1)?)
                    } else {
                        String::new()
                    },
                    at(1)?
                )
            }
            Operation::BoxInt32 { .. } => {
                s = format!(
                    "{}=(uint32_t){}|UINT64_C({});",
                    at(0)?,
                    at(1)?,
                    self.c(K::Int32TagShifted) as u64
                )
            }
            Operation::ToggleBit | Operation::ClearBit => {
                s = format!(
                    "{}{}(UINT64_C(1)<<({}&63));",
                    at(0)?,
                    if i.opcode == Operation::ToggleBit {
                        "^="
                    } else {
                        "&=~"
                    },
                    at(1)?
                )
            }
            Operation::FloatMove => {
                let float = |o: &Operand| matches!(o,Operand::VirtualRegister(v)if v.class()==RegisterClass::FloatingPoint);
                s = match (float(&i.operands[0]), float(&i.operands[1])) {
                    (true, false) => format!("{}=as_double({});", at(0)?, at(1)?),
                    (false, true) => format!("{}=double_bits({});", at(0)?, at(1)?),
                    _ => format!("{}={};", at(0)?, at(1)?),
                };
            }
            Operation::Modulo(width) => {
                let n = bits(width);
                s = format!("{}=(uint{n}_t)rem{n}({},{});", at(0)?, at(1)?, at(2)?);
            }
            Operation::Or32Branch(condition) => {
                s = format!(
                    "{}=(uint32_t)({}|{}); if((int32_t){} {} 0)goto {};",
                    at(0)?,
                    at(1)?,
                    at(2)?,
                    at(0)?,
                    sign(condition),
                    at(3)?
                )
            }
            Operation::Branch(b) | Operation::AssertBranch(b) => {
                let (condition, target) = self.branch(b, &a)?;
                s = format!(
                    "if({condition}) {}",
                    if matches!(i.opcode, Operation::AssertBranch(_)) {
                        "__builtin_trap();".into()
                    } else {
                        format!("goto {target};")
                    }
                );
            }
            Operation::AssertNonzero => s = format!("if({}==0)__builtin_trap();", at(0)?),
            Operation::AssertFailure => s = "__builtin_trap();".into(),
            Operation::Numeric(op) => s = wasm::numeric(op, &a)?,
            Operation::Vector(op) => s = wasm::vector(op, &a)?,
            Operation::Atomic(op) => s = wasm::atomic(op, &a)?,
            Operation::Overflow(op) => s = self.overflow(op, &a)?,
            Operation::Float(op) => s = self.float(op, &a)?,
            Operation::Call(call) => match call {
                CallOperation::Helper => s = format!("{}={}({});", at(2)?, at(0)?, at(1)?),
                CallOperation::HelperWithTwoArguments => {
                    s = format!("{}={}({},{});", at(3)?, at(0)?, at(1)?, at(2)?)
                }
                CallOperation::RawNative => {
                    s = format!(
                        "{{ FlapPair returned=((FlapPair(*)(void*))(uintptr_t){})((void*)vm); {}=returned.first; {}=returned.second; }}",
                        at(0)?,
                        at(1)?,
                        at(2)?
                    )
                }
                CallOperation::SlowPath => return self.values_call(at(0)?, false, None),
                CallOperation::Interpreter => return self.values_call(at(0)?, true, Some(at(1)?)),
                CallOperation::BinarySlowPath => {
                    self.sync_pc();
                    writeln!(self.out,"{{uint64_t output=0; uint64_t dst={};control={}((void*)vm,(uint32_t)pc,&output,{},{},{});if(control>=0 && ((uint64_t)control&(UINT64_C(1)<<{})))store64(values+8*dst,output);}}",at(1)?,at(0)?,at(2)?,at(3)?,self.handler.size.ok_or_else(||error("binary slow path needs instruction length"))?,self.c(K::SlowPathContinuationBit)).unwrap();
                    self.finish_slow();
                }
                CallOperation::JumpSlowPath => {
                    self.sync_pc();
                    writeln!(
                        self.out,
                        "control={}((void*)vm,(uint32_t)pc,{},{},(uint32_t){},(uint32_t){});",
                        at(0)?,
                        at(1)?,
                        at(2)?,
                        at(3)?,
                        at(4)?
                    )
                    .unwrap();
                    self.finish_slow();
                }
            },
        }
        if !s.is_empty() {
            writeln!(self.out, "{s}").unwrap();
        }
        Ok(())
    }
    fn branch(&self, op: BranchOperation, a: &[String]) -> Result<(String, String), CompileError> {
        let at = |n: usize| {
            a.get(n)
                .map(String::as_str)
                .ok_or_else(|| error(format!("missing branch operand {n}: {op:?}")))
        };
        let condition = match op {
            BranchOperation::Equality { width, condition } => format!(
                "(uint{}_t){} {} (uint{}_t){}",
                bits(width),
                at(0)?,
                equality(condition),
                bits(width),
                at(1)?
            ),
            BranchOperation::Ordered {
                width,
                relation: r,
                signedness,
            } => {
                let n = bits(width);
                let t = if signedness == IntegerSignedness::Signed {
                    "int"
                } else {
                    "uint"
                };
                format!("({t}{n}_t){} {} ({t}{n}_t){}", at(0)?, relation(r), at(1)?)
            }
            BranchOperation::Float(c) => format!(
                "{}",
                match c {
                    FloatComparison::Unordered => format!("isnan({}) || isnan({})", at(0)?, at(1)?),
                    _ => format!(
                        "{} {} {}",
                        at(0)?,
                        match c {
                            FloatComparison::Less => "<",
                            FloatComparison::Greater => ">",
                            FloatComparison::LessOrEqual => "<=",
                            FloatComparison::GreaterOrEqual => ">=",
                            FloatComparison::Equal => "==",
                            _ => unreachable!(),
                        },
                        at(1)?
                    ),
                }
            ),
            BranchOperation::OrderedFloat(c) => format!(
                "{} {} {}",
                at(0)?,
                match c {
                    OrderedFloatComparison::Equal => "==",
                    OrderedFloatComparison::NotEqual => "!=",
                    OrderedFloatComparison::Less => "<",
                    OrderedFloatComparison::LessOrEqual => "<=",
                    OrderedFloatComparison::Greater => ">",
                    OrderedFloatComparison::GreaterOrEqual => ">=",
                },
                at(1)?
            ),
            BranchOperation::Zero { width, condition } => format!(
                "(uint{}_t){} {} 0",
                bits(width),
                at(0)?,
                if condition == ZeroCondition::Zero {
                    "=="
                } else {
                    "!="
                }
            ),
            BranchOperation::Sign { width, condition } => {
                format!("(int{}_t){} {} 0", bits(width), at(0)?, sign(condition))
            }
            BranchOperation::Bits { width, condition } => format!(
                "((uint{}_t){} & {}) {} 0",
                mem_bits(width)?,
                at(0)?,
                at(1)?,
                if condition == TestCondition::Set {
                    "!="
                } else {
                    "=="
                }
            ),
            BranchOperation::Bit(condition) => format!(
                "({} & (UINT64_C(1)<<({}&63))) {} 0",
                at(0)?,
                at(1)?,
                if condition == TestCondition::Set {
                    "!="
                } else {
                    "=="
                }
            ),
            BranchOperation::Tag(condition) => {
                format!("({}>>48) {} {}", at(0)?, equality(condition), at(1)?)
            }
            BranchOperation::Singleton(condition) => {
                format!("{} {} {}", at(0)?, equality(condition), at(1)?)
            }
            BranchOperation::Memory { width, condition } => format!(
                "load{}({}) {} {}",
                if width == PairWidth::Word { 32 } else { 64 },
                at(0)?,
                equality(condition),
                at(1)?
            ),
            BranchOperation::AnyEqual => a[1..a.len() - 1]
                .iter()
                .map(|candidate| format!("{}=={candidate}", a[0]))
                .collect::<Vec<_>>()
                .join(" || "),
            BranchOperation::ValueBitsNegative => format!("(int64_t){}<0", at(0)?),
        };
        Ok((condition, a.last().cloned().unwrap_or_default()))
    }
    fn overflow(&self, op: OverflowOperation, a: &[String]) -> Result<String, CompileError> {
        let at = |n: usize| {
            a.get(n)
                .map(String::as_str)
                .ok_or_else(|| error(format!("missing overflow operand {n}: {op:?}")))
        };
        let dst = at(0)?;
        Ok(match op {
            OverflowOperation::RecoverAddLhs => format!("{dst}=(uint32_t)({dst}-{});", at(1)?),
            OverflowOperation::RecoverSubtractLhs => format!("{dst}=(uint32_t)({dst}+{});", at(1)?),
            OverflowOperation::AddWithOverflow
            | OverflowOperation::SubtractWithOverflow
            | OverflowOperation::Increment
            | OverflowOperation::Decrement => {
                let (operand, label) = if matches!(
                    op,
                    OverflowOperation::Increment | OverflowOperation::Decrement
                ) {
                    ("1", at(1)?)
                } else {
                    (at(1)?, at(2)?)
                };
                let operator = if matches!(
                    op,
                    OverflowOperation::AddWithOverflow | OverflowOperation::Increment
                ) {
                    "+"
                } else {
                    "-"
                };
                format!(
                    "{{int64_t wide=(int64_t)(int32_t){dst} {operator} (int64_t)(int32_t){operand}; {dst}=(uint32_t)wide; if(wide<INT32_MIN || wide>INT32_MAX)goto {label};}}"
                )
            }
            OverflowOperation::MultiplyWithOverflow | OverflowOperation::MultiplyCopy => {
                let (lhs, rhs, label) = if op == OverflowOperation::MultiplyCopy {
                    (at(1)?, at(2)?, at(3)?)
                } else {
                    (dst, at(1)?, at(2)?)
                };
                format!(
                    "{{int64_t wide=(int64_t)(int32_t){lhs}*(int64_t)(int32_t){rhs}; {dst}=(uint64_t)wide; if(wide<INT32_MIN || wide>INT32_MAX)goto {label}; {dst}=(uint32_t)wide;}}"
                )
            }
            OverflowOperation::Negate => format!(
                "{{int32_t original=(int32_t){dst}; {dst}=(uint32_t)(0u-(uint32_t)original); if(original==INT32_MIN)goto {};}}",
                at(1)?
            ),
        })
    }
    fn float(&self, op: FloatingPointOperation, a: &[String]) -> Result<String, CompileError> {
        let at = |n: usize| {
            a.get(n)
                .map(String::as_str)
                .ok_or_else(|| error(format!("missing float operand {n}: {op:?}")))
        };
        let dst = at(0)?;
        let src = at(1)?;
        Ok(match op {
            FloatingPointOperation::Binary(op) => format!(
                "{dst}={} {} {};",
                if a.len() == 3 { at(1)? } else { dst },
                match op {
                    FloatBinaryOperation::Add => "+",
                    FloatBinaryOperation::Subtract => "-",
                    FloatBinaryOperation::Multiply => "*",
                    FloatBinaryOperation::Divide => "/",
                },
                if a.len() == 3 { at(2)? } else { src }
            ),
            FloatingPointOperation::Unary(op) => format!(
                "{dst}={}({src});",
                match op {
                    FloatUnaryOperation::Floor => "floor",
                    FloatUnaryOperation::Ceil => "ceil",
                    FloatUnaryOperation::SquareRoot => "sqrt",
                }
            ),
            FloatingPointOperation::CanonicalizeNan => format!(
                "{dst}=isnan({src})?UINT64_C({}):double_bits({src});",
                self.c(K::CanonicalNanBits) as u64
            ),
            FloatingPointOperation::Convert(op) => match op {
                FloatConversion::Int32ToFloat64 => format!("{dst}=(double)(int32_t){src};"),
                FloatConversion::Int64ToFloat64 => format!("{dst}=(double)(int64_t){src};"),
                FloatConversion::Uint32ToFloat64 => format!("{dst}=(double)(uint32_t){src};"),
                FloatConversion::Float32ToFloat64 => format!("{dst}=(double)(float){src};"),
                FloatConversion::Float64ToFloat32 => format!("{dst}=(float){src};"),
                FloatConversion::Float64ToInt32 | FloatConversion::JavaScriptToInt32 => format!(
                    "if(!({src}>=-2147483648.0 && {src}<=2147483647.0) || trunc({src})!={src})goto {}; {dst}=(uint32_t)(int32_t){src};",
                    at(2)?
                ),
                FloatConversion::Float64ToInt64 => format!(
                    "if(!({src}>=-0x1p63 && {src}<0x1p63) || trunc({src})!={src})goto {}; {dst}=(uint64_t)(int64_t){src};",
                    at(2)?
                ),
            },
        })
    }
}

fn declarations(functions: &[RuntimeFunction]) -> String {
    let mut out = String::new();
    for function in functions {
        let (ret, args) = match &function.kind {
            RuntimeFunctionKind::Helper => ("uint64_t", "uint64_t".into()),
            RuntimeFunctionKind::HelperWithTwoArguments => ("uint64_t", "uint64_t,uint64_t".into()),
            RuntimeFunctionKind::FallbackHandler => {
                ("int64_t", "void*,uint32_t,const void*".into())
            }
            RuntimeFunctionKind::BreakpointCheck => ("void", "void*,uint32_t".into()),
            RuntimeFunctionKind::StackOverflowSlowPath => ("int64_t", "void*,uint32_t".into()),
            RuntimeFunctionKind::BinarySlowPath => (
                "int64_t",
                "void*,uint32_t,uint64_t*,uint64_t,uint64_t,uint32_t".into(),
            ),
            RuntimeFunctionKind::JumpSlowPath => (
                "int64_t",
                "void*,uint32_t,uint64_t,uint64_t,uint32_t,uint32_t".into(),
            ),
            RuntimeFunctionKind::Try { .. } => {
                ("int64_t", "void*,uint32_t,const void*,uint64_t*".into())
            }
            RuntimeFunctionKind::SlowPath { abi, layout, .. } => {
                let mut args = "void*,uint32_t,const void*".to_string();
                if *abi != SlowPathAbi::Scalar {
                    args.push_str(",uint64_t*");
                }
                if *abi != SlowPathAbi::Record {
                    for _ in layout
                        .fields
                        .iter()
                        .filter(|f| f.mode != ParameterMode::Out)
                    {
                        args.push_str(",uint64_t");
                    }
                }
                (
                    if *abi == SlowPathAbi::Scalar {
                        "FlapPair"
                    } else {
                        "int64_t"
                    },
                    args,
                )
            }
        };
        writeln!(out, "extern {ret} {}({args});", function.symbol).unwrap();
    }
    out
}
fn add_registers(operand: &Operand, registers: &mut BTreeMap<String, (usize, RegisterClass)>) {
    let mut add = |v: &low_ir::VirtualRegister| {
        let n = registers.len();
        registers.entry(v.to_string()).or_insert((n, v.class()));
    };
    match operand {
        Operand::VirtualRegister(v) => add(v),
        Operand::Address(a) => {
            if let AddressRegister::Virtual(v) = &a.base {
                add(v)
            }
            if let Some(AddressRegister::Virtual(v)) = &a.index {
                add(v)
            }
        }
        _ => {}
    }
}
const PREAMBLE: &str = r#"/* Generated from interpreter.flap by the Dross portable Flap backend. */
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <math.h>
#include <limits.h>
typedef struct { uint64_t first,second; } FlapPair;
#define MEMORY_ACCESS(N) \
 static inline uint##N##_t load##N(uintptr_t p){if(!(p&(sizeof(uint##N##_t)-1)))return __atomic_load_n((uint##N##_t*)p,__ATOMIC_RELAXED);uint##N##_t v=0;for(unsigned i=0;i<sizeof(v);++i)v|=(uint##N##_t)__atomic_load_n((uint8_t*)p+i,__ATOMIC_RELAXED)<<(8*i);return v;} \
 static inline void store##N(uintptr_t p,uint##N##_t v){if(!(p&(sizeof(v)-1))){__atomic_store_n((uint##N##_t*)p,v,__ATOMIC_RELAXED);return;}for(unsigned i=0;i<sizeof(v);++i)__atomic_store_n((uint8_t*)p+i,(uint8_t)(v>>(8*i)),__ATOMIC_RELAXED);}
MEMORY_ACCESS(8) MEMORY_ACCESS(16) MEMORY_ACCESS(32) MEMORY_ACCESS(64)
static inline double as_double(uint64_t v){double d;memcpy(&d,&v,8);return d;}
static inline uint64_t double_bits(double d){uint64_t v;memcpy(&v,&d,8);return v;}
static inline float as_float(uint32_t v){float d;memcpy(&d,&v,4);return d;}
static inline uint32_t float_bits(float d){uint32_t v;memcpy(&v,&d,4);return v;}
static inline int64_t rem64(int64_t a,int64_t b){return b==0?a:(a==INT64_MIN && b==-1)?0:a%b;}
static inline int32_t rem32(int32_t a,int32_t b){return b==0?a:(a==INT32_MIN && b==-1)?0:a%b;}
"#;
pub(crate) fn generate(
    program: &Program,
    functions: &[RuntimeFunction],
    profiling: bool,
) -> Result<String, CompileError> {
    let suffix = if profiling { "_profiling" } else { "" };
    let mut out = PREAMBLE.to_owned();
    out.push_str(&declarations(functions));
    let table = program
        .dispatch_handlers
        .iter()
        .map(|h| h.map_or(0, |h| h.index() + 1))
        .chain(std::iter::repeat(0))
        .take(256)
        .map(|h| format!("(const void*)(uintptr_t){h}"))
        .collect::<Vec<_>>()
        .join(",");
    writeln!(
        out,
        "const void* const js_interpreter_dispatch_table{suffix}[256]={{{table}}};"
    )
    .unwrap();
    writeln!(
        out,
        "const void* const js_interpreter_debug_dispatch_table{suffix}[256]={{{}}};",
        std::iter::repeat_n("(const void*)(uintptr_t)65535", 256)
            .collect::<Vec<_>>()
            .join(",")
    )
    .unwrap();
    // Portable handlers share a C function. Empty, non-null ranges make the assembly-dump API well-defined.
    writeln!(out,"static const uint8_t empty_code=0; struct CodeRange {{const uint8_t *a,*b,*c,*d;}}; const struct CodeRange js_interpreter_handler_ranges{suffix}[256]={{{}}};",std::iter::repeat_n("{&empty_code,&empty_code,&empty_code,&empty_code}",256).collect::<Vec<_>>().join(",")).unwrap();
    let maps = program
        .handlers
        .iter()
        .map(|h| {
            let mut m = BTreeMap::new();
            for i in &h.instructions {
                for o in &i.operands {
                    add_registers(o, &mut m);
                }
            }
            m
        })
        .collect::<Vec<_>>();
    let n = maps.iter().map(BTreeMap::len).max().unwrap_or(1).max(1);
    let c = |k| program.runtime[k];
    writeln!(out,"void js_interpreter{suffix}(const uint8_t* bytecode,uint32_t initial_pc,uint64_t* initial_values,void* initial_vm) {{\nuint64_t r[{n}]; double f[{n}]; uintptr_t vm=(uintptr_t)initial_vm,pb=(uintptr_t)bytecode,pc=initial_pc,values=(uintptr_t)initial_values; uintptr_t exec_ctx=load64(vm+{}),heap_region_base=load64(vm+{}),dispatch=0,fp=(uintptr_t)__builtin_alloca(0); int64_t control; uintptr_t handler;",c(K::VmRunningExecutionContext),c(K::VmHeapRegionBase)).unwrap();
    writeln!(
        out,
        "dispatch=load64(vm+{}+8*(load8(load64(exec_ctx+{})+{})&{}));goto dispatch_current;",
        c(K::VmDispatchTables),
        c(K::ExecutionContextExecutable),
        c(K::ExecutableDispatchTableIndex),
        c(K::DispatchTableIndexMask)
    )
    .unwrap();
    for (h, registers) in program.handlers.iter().zip(maps) {
        writeln!(out, "handler_{}:; /* {} */", h.id.index(), h.name).unwrap();
        let mut emitter = Emit {
            program,
            handler: h,
            functions,
            registers,
            out: String::new(),
            wasm: false,
        };
        for instruction in &h.instructions {
            emitter.instruction(instruction)?;
        }
        out.push_str(&emitter.out);
        out.push_str("__builtin_trap();\n");
    }
    out.push_str("dispatch_current:; handler=__atomic_load_n((uintptr_t*)(dispatch+8*load8(pb+pc)),__ATOMIC_RELAXED);\ndispatch_selected: switch(handler){\n");
    for h in &program.handlers {
        writeln!(
            out,
            "case {}:goto handler_{};",
            h.id.index() + 1,
            h.id.index()
        )
        .unwrap();
    }
    out.push_str("case 65535:goto breakpoint; default:goto fallback;}\n");
    let reload = format!(
        "exec_ctx=load64(vm+{});pb=load64(load64(exec_ctx+{})+{});values=exec_ctx+{};dispatch=load64(vm+{}+8*(load8(load64(exec_ctx+{})+{})&{}));",
        c(K::VmRunningExecutionContext),
        c(K::ExecutionContextExecutable),
        c(K::ExecutableBytecodeData),
        c(K::SizeOfExecutionContext),
        c(K::VmDispatchTables),
        c(K::ExecutionContextExecutable),
        c(K::ExecutableDispatchTableIndex),
        c(K::DispatchTableIndexMask)
    );
    writeln!(out,"fallback:store32(exec_ctx+{},pc);control=asm_fallback_handler((void*)vm,(uint32_t)pc,(void*)(pb+pc));if(control<0)return;if(!((uint64_t)control&(UINT64_C(1)<<{}))){{{reload}}}pc=(uint32_t)control;goto dispatch_current;",c(K::ExecutionContextProgramCounter),c(K::SlowPathContinuationBit)).unwrap();
    writeln!(out,"breakpoint:store32(exec_ctx+{},pc);asm_debugger_check_breakpoint((void*)vm,(uint32_t)pc);{reload}pc=load32(exec_ctx+{});handler=(uintptr_t)js_interpreter_dispatch_table{suffix}[load8(pb+pc)];goto dispatch_selected;\n}}",c(K::ExecutionContextProgramCounter),c(K::ExecutionContextProgramCounter)).unwrap();
    Ok(out)
}

pub(crate) use wasm::generate as generate_wasm;

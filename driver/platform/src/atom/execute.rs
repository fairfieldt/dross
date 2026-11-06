// SPDX-License-Identifier: MIT
// ATOM semantics derived from AMD's MIT-licensed Linux atom.c.
// Copyright 2008 Advanced Micro Devices, Inc.
// Permission is hereby granted, free of charge, to any person obtaining a
// copy of this software and associated documentation files (the "Software"),
// to deal in the Software without restriction, including without limitation
// the rights to use, copy, modify, merge, publish, distribute, sublicense,
// and/or sell copies of the Software, and to permit persons to whom the
// Software is furnished to do so, subject to the following conditions:
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL
// THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
// FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
// DEALINGS IN THE SOFTWARE.

//! Bounded pre-SoC15 ATOM execution. All reachable tables, branch boundaries,
//! operand encodings and indirect-I/O methods are decoded before hardware
//! writes. Register access remains confined by the hardware implementation.
use super::{Error, Image, Result, dword, invalid, word};
use alloc::{format, vec, vec::Vec};

const MASK: [u32; 8] = [!0, 0xffff, 0xffff00, 0xffff0000, 0xff, 0xff00, 0xff0000, 0xff000000];
const SHIFT: [u32; 8] = [0, 0, 8, 16, 0, 8, 16, 24];
const DST: [[u8; 4]; 8] =
    [[0; 4], [1, 2, 3, 0], [1, 2, 3, 0], [1, 2, 3, 0], [4, 5, 6, 7], [4, 5, 6, 7], [4, 5, 6, 7], [4, 5, 6, 7]];
const MAX_STEPS: u64 = 1_000_000;
const MAX_NS: u64 = 20_000_000_000;

pub trait Hardware {
    /// Register numbers are dwords; implementations validate their aperture.
    fn read(&mut self, register: u32) -> Result<u32>;
    fn write(&mut self, register: u32, value: u32) -> Result<()>;
    fn now_ns(&mut self) -> u64;
    fn delay_us(&mut self, us: u32) -> Result<()>;
    fn location(&mut self, _table: usize, _offset: usize) {}
}
#[derive(Debug, Clone, Copy)]
pub struct Stats {
    pub instructions: u64,
    pub writes: u64,
    pub elapsed_ns: u64,
}
#[derive(Debug, Clone, Copy)]
struct Field {
    kind: u8,
    index: u32,
    align: u8,
}
#[derive(Debug, Clone, Copy)]
enum Math {
    Move,
    And,
    Or,
    Left,
    Right,
    Mul,
    Div,
    Add,
    Sub,
    Compare,
    Test,
    Clear,
    Mask,
    Xor,
    Shl,
    Shr,
    Mul64,
    Div64,
}
#[derive(Debug)]
enum Inst {
    Math(Math, Field, Field, u32),
    Port(u16),
    Reg(u16),
    Framebuffer(Field),
    Data(u8),
    Jump(u8, u16),
    Switch(Field, Vec<(u32, u16)>),
    Delay(u32),
    Call(u8),
    Nop,
    End,
}
#[derive(Debug)]
struct Program {
    base: usize,
    shift: usize,
    work: usize,
    code: Vec<(usize, Inst)>,
}
#[derive(Debug)]
enum Indirect {
    Read(u16),
    Write(u16),
    Clear(u8, u8),
    Set(u8, u8),
    Move(u8, u8, u8, u8),
    Nop,
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}
impl Cursor<'_> {
    fn byte(&mut self) -> Result<u8> {
        let b = *self.bytes.get(self.at).ok_or_else(|| invalid("ATOM instruction overrun"))?;
        self.at += 1;
        Ok(b)
    }
    fn word(&mut self) -> Result<u16> {
        let v = word(self.bytes, self.at)?;
        self.at += 2;
        Ok(v)
    }
    fn immediate(&mut self, align: u8) -> Result<u32> {
        Ok(match align {
            0 => {
                let v = dword(self.bytes, self.at)?;
                self.at += 4;
                v
            }
            1..=3 => self.word()? as u32,
            _ => self.byte()? as u32,
        })
    }
    fn field(&mut self, kind: u8, align: u8) -> Result<Field> {
        if kind >= 6 {
            return Err(Error::Unsupported("ATOM direct PLL/MC operand".into()));
        }
        let index = match kind {
            0 | 4 => self.word()? as u32,
            5 => self.immediate(align)?,
            _ => self.byte()? as u32,
        };
        Ok(Field { kind, index, align })
    }
    fn source(&mut self, attr: u8) -> Result<Field> {
        self.field(attr & 7, (attr >> 3) & 7)
    }
}
fn decode(bytes: &[u8]) -> Result<Vec<(usize, Inst)>> {
    let mut c = Cursor { bytes, at: 6 };
    let mut code = Vec::new();
    while c.at < bytes.len() {
        let at = c.at;
        let op = c.byte()?;
        let math = match op {
            1..=18 => Some(([Math::Move, Math::And, Math::Or][(op as usize - 1) / 6], (op - 1) % 6)),
            19..=30 => Some((if op < 25 { Math::Left } else { Math::Right }, (op - 19) % 6)),
            31..=54 => Some(([Math::Mul, Math::Div, Math::Add, Math::Sub][(op as usize - 31) / 6], (op - 31) % 6)),
            60..=65 => Some((Math::Compare, op - 60)),
            74..=79 => Some((Math::Test, op - 74)),
            84..=89 => Some((Math::Clear, op - 84)),
            92..=97 => Some((Math::Mask, op - 92)),
            103..=120 => Some(([Math::Xor, Math::Shl, Math::Shr][(op as usize - 103) / 6], (op - 103) % 6)),
            123..=124 => Some((Math::Mul64, op - 122)),
            125..=126 => Some((Math::Div64, op - 124)),
            _ => None,
        };
        let inst = if let Some((operation, kind)) = math {
            let attr = c.byte()?;
            let align = (attr >> 3) & 7;
            let dst_align = if matches!(operation, Math::Left | Math::Right | Math::Clear) {
                align
            } else {
                DST[align as usize][(attr >> 6) as usize]
            };
            let dst = c.field([0, 1, 2, 3, 6, 7][kind as usize], dst_align)?;
            let mask = if matches!(operation, Math::Mask) { c.immediate(align)? } else { 0 };
            let src = if matches!(operation, Math::Clear) {
                Field { kind: 5, index: 0, align: 0 }
            } else if matches!(operation, Math::Left | Math::Right) {
                Field { kind: 5, index: c.byte()? as u32, align: 0 }
            } else {
                c.source(attr)?
            };
            Inst::Math(operation, dst, src, mask)
        } else {
            match op {
                55 => {
                    let port = c.word()?;
                    if port > 127 {
                        return Err(invalid("ATOM indirect port"));
                    }
                    Inst::Port(port)
                }
                56 | 57 => return Err(Error::Unsupported("ATOM PCI/SYSIO port".into())),
                58 => Inst::Reg(c.word()?),
                59 => {
                    let attr = c.byte()?;
                    Inst::Framebuffer(c.source(attr)?)
                }
                66 => {
                    let attr = c.byte()?;
                    let src = c.source(attr)?;
                    let mut cases = Vec::new();
                    loop {
                        if word(c.bytes, c.at)? == 0x5a5a {
                            c.at += 2;
                            break;
                        }
                        if c.byte()? != 0x63 {
                            return Err(invalid("ATOM switch case"));
                        }
                        let value = c.immediate((attr >> 3) & 7)?;
                        let target = c.word()?;
                        cases.push((value, target));
                    }
                    Inst::Switch(src, cases)
                }
                67..=73 => Inst::Jump(op - 67, c.word()?),
                80 | 81 => Inst::Delay(c.byte()? as u32 * if op == 80 { 1000 } else { 1 }),
                82 => Inst::Call(c.byte()?),
                90 | 99 => Inst::Nop,
                91 => Inst::End,
                98 | 121 => {
                    c.byte()?;
                    Inst::Nop
                }
                102 => Inst::Data(c.byte()?),
                122 => {
                    let len = c.word()? as usize;
                    c.at =
                        c.at.checked_add(len)
                            .filter(|&end| end <= bytes.len())
                            .ok_or_else(|| invalid("ATOM data block overrun"))?;
                    Inst::Nop
                }
                _ => return Err(Error::Unsupported(format!("ATOM opcode {op} at {at:#x}"))),
            }
        };
        code.push((at, inst));
    }
    for (_, inst) in &code {
        let check = |target: u16| {
            code.binary_search_by_key(&(target as usize), |v| v.0)
                .map(|_| ())
                .map_err(|_| invalid("ATOM branch is not an instruction boundary"))
        };
        match inst {
            Inst::Jump(_, target) => check(*target)?,
            Inst::Switch(_, cases) => {
                for &(_, target) in cases {
                    check(target)?
                }
            }
            _ => (),
        }
    }
    let mut pending = vec![0usize];
    let mut visited = vec![false; code.len()];
    while let Some(index) = pending.pop() {
        let (.., inst) = code.get(index).ok_or_else(|| invalid("ATOM control flow falls past table"))?;
        if visited[index] {
            continue;
        }
        visited[index] = true;
        let target =
            |offset: u16| code.binary_search_by_key(&(offset as usize), |v| v.0).map_err(|_| invalid("ATOM jump"));
        match inst {
            Inst::End => (),
            Inst::Jump(0, offset) => pending.push(target(*offset)?),
            Inst::Jump(_, offset) => {
                pending.push(target(*offset)?);
                pending.push(index + 1);
            }
            Inst::Switch(_, cases) => {
                for &(_, offset) in cases {
                    pending.push(target(offset)?);
                }
                pending.push(index + 1);
            }
            _ => pending.push(index + 1),
        }
    }
    Ok(code)
}

/// Fully decoded reachable command graph; constructing it does not touch hardware.
pub struct Plan<'a> {
    image: &'a Image<'a>,
    programs: Vec<Option<Program>>,
    indirect: Vec<Option<Vec<Indirect>>>,
    root: usize,
    scratch: usize,
}
impl<'a> Plan<'a> {
    pub fn compile(image: &'a Image<'a>, root: usize) -> Result<Self> {
        if image.command_count() > 256 || image.command(root)?.is_none() {
            return Err(invalid("ATOM root/table count"));
        }
        let mut programs: Vec<Option<Program>> = (0..image.command_count()).map(|_| None).collect();
        let mut todo = vec![root];
        let mut bytes = 0usize;
        let mut instructions = 0usize;
        while let Some(index) = todo.pop() {
            if index >= programs.len() {
                return Err(invalid("ATOM command index"));
            }
            if programs[index].is_some() {
                continue;
            }
            let Some(command) = image.command(index)? else {
                continue;
            };
            bytes += command.table.bytes.len();
            if bytes > 1024 * 1024 {
                return Err(invalid("ATOM decoded byte budget"));
            }
            if command.parameter_bytes % 4 != 0 {
                return Err(invalid("ATOM parameter alignment"));
            }
            let code = decode(command.table.bytes).map_err(|e| Error::Invalid(format!("table {index}: {e}")))?;
            instructions += code.len();
            if instructions > 65536 {
                return Err(invalid("ATOM decoded instruction budget"));
            }
            for (_, inst) in &code {
                if let Inst::Call(target) = inst {
                    todo.push(*target as usize);
                }
            }
            programs[index] = Some(Program {
                base: command.table.offset,
                shift: command.parameter_bytes as usize / 4,
                work: command.workspace_dwords as usize,
                code,
            });
        }
        let mut indirect: Vec<Option<Vec<Indirect>>> = (0..256).map(|_| None).collect();
        if let Some(table) = image.data(23)? {
            let mut c = Cursor { bytes: table.bytes, at: 4 };
            while c.at < c.bytes.len() && c.bytes[c.at] == 1 {
                c.byte()?;
                let id = c.byte()? as usize;
                let mut method = Vec::new();
                loop {
                    let op = c.byte()?;
                    let inst = match op {
                        0 => Indirect::Nop,
                        2 => Indirect::Read(c.word()?),
                        3 => Indirect::Write(c.word()?),
                        4 | 5 => {
                            let count = c.byte()?;
                            let shift = c.byte()?;
                            check_bits(count, shift)?;
                            if op == 4 { Indirect::Clear(count, shift) } else { Indirect::Set(count, shift) }
                        }
                        6..=8 => {
                            let count = c.byte()?;
                            let source = c.byte()?;
                            let target = c.byte()?;
                            check_bits(count, source)?;
                            check_bits(count, target)?;
                            Indirect::Move(op, count, source, target)
                        }
                        9 => {
                            c.word()?;
                            break;
                        }
                        _ => return Err(invalid("ATOM indirect opcode")),
                    };
                    method.push(inst);
                }
                if indirect[id].is_some() {
                    return Err(invalid("duplicate ATOM indirect method"));
                }
                indirect[id] = Some(method);
            }
        }
        for program in programs.iter().flatten() {
            for (_, inst) in &program.code {
                if let Inst::Port(port) = inst {
                    if *port != 0 && (indirect[*port as usize].is_none() || indirect[*port as usize | 128].is_none()) {
                        return Err(invalid("missing ATOM indirect method"));
                    }
                }
            }
        }
        let scratch = if let Some(table) = image.data(11)? { word(table.bytes, 8)? as usize * 1024 } else { 0 };
        let scratch = if scratch == 0 { 20 * 1024 } else { scratch };
        if scratch > 1024 * 1024 {
            return Err(invalid("ATOM scratch reservation exceeds 1 MiB"));
        }
        Ok(Self { image, programs, indirect, root, scratch: scratch / 4 })
    }
    pub fn table_count(&self) -> usize {
        self.programs.iter().flatten().count()
    }
    pub fn validate_parameters(&self, count: usize) -> Result<()> {
        if count > 256 {
            return Err(invalid("ATOM parameter count"));
        }
        self.check_frames(self.root, count, &mut Vec::new(), &mut Vec::new())
    }
    pub fn execute(&self, hw: &mut impl Hardware, params: &mut [u32]) -> Result<Stats> {
        self.execute_scratch(hw, params, &mut [])
    }
    /// Copy the requested prefix of private ATOM framebuffer scratch on success.
    /// This is CPU memory, used by commands such as ProcessI2cChannelTransaction.
    pub fn execute_scratch(&self, hw: &mut impl Hardware, params: &mut [u32], output: &mut [u8]) -> Result<Stats> {
        self.validate_parameters(params.len())?;
        if output.len() > self.scratch * 4 {
            return Err(invalid("ATOM scratch output length"));
        }
        let start = hw.now_ns();
        let mut state = State {
            hw,
            start,
            steps: 0,
            writes: 0,
            div: [0; 2],
            data: 0,
            reg: 0,
            fb: 0,
            shift: 0,
            attr: 0,
            port: 0,
            equal: false,
            above: false,
            scratch: vec![0; self.scratch],
        };
        state.run(self, self.root, params, 0)?;
        for (i, byte) in output.iter_mut().enumerate() {
            *byte = state.scratch[i / 4].to_le_bytes()[i % 4];
        }
        Ok(Stats {
            instructions: state.steps,
            writes: state.writes,
            elapsed_ns: state.hw.now_ns().saturating_sub(start),
        })
    }
    fn check_frames(
        &self,
        index: usize,
        available: usize,
        ancestors: &mut Vec<usize>,
        checked: &mut Vec<(usize, usize)>,
    ) -> Result<()> {
        if ancestors.len() >= 32 || ancestors.contains(&index) {
            return Err(invalid("ATOM recursive/deep call graph"));
        }
        if checked.contains(&(index, available)) {
            return Ok(());
        }
        if checked.len() > 4096 {
            return Err(invalid("ATOM parameter-validation budget"));
        }
        let Some(program) = self.programs.get(index).ok_or_else(|| invalid("ATOM call index"))?.as_ref() else {
            return Ok(());
        };
        if program.shift > available {
            return Err(invalid("ATOM parameter frame"));
        }
        let check = |field: Field| -> Result<()> {
            if (field.kind == 1 && field.index as usize >= available)
                || (field.kind == 2 && !(0x40..=0x48).contains(&field.index) && field.index as usize >= program.work)
            {
                return Err(invalid("ATOM parameter/workspace index"));
            }
            Ok(())
        };
        ancestors.push(index);
        for (_, inst) in &program.code {
            match inst {
                Inst::Math(_, dst, src, _) => {
                    check(*dst)?;
                    check(*src)?;
                }
                Inst::Framebuffer(src) | Inst::Switch(src, _) => check(*src)?,
                Inst::Call(target) => {
                    self.check_frames(*target as usize, available - program.shift, ancestors, checked)?
                }
                _ => (),
            }
        }
        ancestors.pop();
        checked.push((index, available));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    struct Fake {
        regs: BTreeMap<u32, u32>,
        writes: usize,
        clock: u64,
        advance: u64,
    }
    impl Fake {
        fn new() -> Self {
            Self { regs: BTreeMap::new(), writes: 0, clock: 0, advance: 0 }
        }
    }
    impl Hardware for Fake {
        fn read(&mut self, reg: u32) -> Result<u32> {
            Ok(*self.regs.get(&reg).unwrap_or(&0))
        }
        fn write(&mut self, reg: u32, value: u32) -> Result<()> {
            self.writes += 1;
            self.regs.insert(reg, value);
            Ok(())
        }
        fn now_ns(&mut self) -> u64 {
            let v = self.clock;
            self.clock += self.advance;
            v
        }
        fn delay_us(&mut self, us: u32) -> Result<()> {
            self.clock += us as u64 * 1000;
            Ok(())
        }
    }
    fn put(b: &mut [u8], at: usize, v: u16) {
        b[at..at + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn image(code: &[u8], child: Option<&[u8]>, iio: Option<&[u8]>) -> Vec<u8> {
        let mut b = super::super::tests::fixture();
        put(&mut b, 0x144, 0x300);
        put(&mut b, 0x300, (6 + code.len()) as u16);
        b[0x304] = 16;
        b[0x305] = 0;
        b[0x306..0x306 + code.len()].copy_from_slice(code);
        if let Some(child) = child {
            put(&mut b, 0x146, 0x400);
            put(&mut b, 0x400, (6 + child.len()) as u16);
            b[0x404] = 16;
            b[0x405] = 0;
            b[0x406..0x406 + child.len()].copy_from_slice(child);
        }
        if let Some(iio) = iio {
            put(&mut b, 0x192, 0x500);
            put(&mut b, 0x500, (4 + iio.len()) as u16);
            b[0x504..0x504 + iio.len()].copy_from_slice(iio);
        }
        super::super::tests::sum(&mut b);
        b
    }
    fn move_ps(index: u8, value: u32) -> Vec<u8> {
        let mut b = vec![2, 5, index];
        b.extend(value.to_le_bytes());
        b
    }
    #[test]
    fn register_fields_arithmetic_and_child_parameter_frames() {
        let mut code = vec![1, 5, 2, 0];
        code.extend(0xaabbccddu32.to_le_bytes());
        code.extend([1, 0x65, 2, 0, 0x11]); // write byte 1 without changing other bytes
        code.extend([115, 0x65, 2, 0, 8]); // shift full saved register, select byte 1
        code.extend([2, 0, 0, 2, 0]); // PS0 = REG2
        code.extend([82, 1, 91]);
        let child = [move_ps(0, 0x12345678), vec![91]].concat();
        let mut b = image(&code, Some(&child), None);
        b[0x305] = 4;
        super::super::tests::sum(&mut b);
        let rom = Image::parse(&b, 0x1002, 0x68f9).unwrap();
        let plan = Plan::compile(&rom, 0).unwrap();
        let mut hw = Fake::new();
        let mut ps = [0; 16];
        let stats = plan.execute(&mut hw, &mut ps).unwrap();
        assert_eq!(hw.regs[&2], 0xaabbbbdd); // full-register shift selects original byte 2
        assert_eq!(ps[0], 0xaabbbbdd);
        assert_eq!(ps[1], 0x12345678);
        assert_eq!(stats.writes, 3);
    }
    #[test]
    fn comparisons_branch_only_to_decoded_instructions() {
        let mut code = vec![61, 5, 0, 5, 0, 0, 0, 68, 0, 0];
        code.extend(move_ps(1, 1));
        code.extend([67, 0, 0]);
        let good = 6 + code.len();
        code.extend(move_ps(1, 2));
        let end = 6 + code.len();
        code.push(91);
        code[8..10].copy_from_slice(&(good as u16).to_le_bytes());
        code[18..20].copy_from_slice(&(end as u16).to_le_bytes());
        let b = image(&code, None, None);
        let rom = Image::parse(&b, 0x1002, 0x68f9).unwrap();
        let plan = Plan::compile(&rom, 0).unwrap();
        for (input, expected) in [(5, 2), (6, 1)] {
            let mut hw = Fake::new();
            let mut ps = [input, 0];
            plan.execute(&mut hw, &mut ps).unwrap();
            assert_eq!(ps[1], expected);
        }
        let bad = image(&[67, 7, 0, 91], None, None);
        let rom = Image::parse(&bad, 0x1002, 0x68f9).unwrap();
        assert!(Plan::compile(&rom, 0).is_err());
    }
    #[test]
    fn indirect_io_uses_distinct_read_write_methods() {
        let code = [55, 3, 0, 1, 5, 7, 0, 0x44, 0, 0, 0, 2, 0, 0, 7, 0, 91];
        let iio = [1, 3, 2, 5, 0, 9, 0, 0, 1, 0x83, 8, 32, 0, 0, 3, 5, 0, 9, 0, 0];
        let b = image(&code, None, Some(&iio));
        let rom = Image::parse(&b, 0x1002, 0x68f9).unwrap();
        let plan = Plan::compile(&rom, 0).unwrap();
        let mut hw = Fake::new();
        let mut ps = [0; 16];
        plan.execute(&mut hw, &mut ps).unwrap();
        assert_eq!(hw.regs[&5], 0x44);
        assert_eq!(ps[0], 0x44);
    }
    #[test]
    fn arithmetic_wraps_and_preserves_quotient_remainder_and_masked_fields() {
        let mut code = move_ps(0, u32::MAX);
        for (opcode, value) in [(44, 2u32), (50, 3), (32, 3)] {
            code.extend([opcode, 5, 0]);
            code.extend(value.to_le_bytes());
        }
        code.extend([2, 2, 1, 0x40]); // PS1 = wrapped multiply result
        code.extend([38, 5, 0, 2, 0, 0, 0, 2, 2, 2, 0x40, 2, 2, 3, 0x41]);
        code.extend([93, 5, 1]);
        code.extend(0xffff0000u32.to_le_bytes());
        code.extend(0x5678u32.to_le_bytes());
        code.push(91);
        let b = image(&code, None, None);
        let rom = Image::parse(&b, 0x1002, 0x68f9).unwrap();
        let plan = Plan::compile(&rom, 0).unwrap();
        let mut ps = [0; 16];
        plan.execute(&mut Fake::new(), &mut ps).unwrap();
        assert_eq!(&ps[..4], &[0xfffffffe, 0xffff5678, 0x7fffffff, 0]);
    }
    #[test]
    fn frame_errors_and_recursion_fail_before_hardware_writes() {
        for code in [vec![2, 5, 20, 1, 0, 0, 0, 91], vec![82, 0, 91]] {
            let b = image(&code, None, None);
            let rom = Image::parse(&b, 0x1002, 0x68f9).unwrap();
            let plan = Plan::compile(&rom, 0).unwrap();
            let mut hw = Fake::new();
            assert!(plan.execute(&mut hw, &mut [0; 16]).is_err());
            assert_eq!(hw.writes, 0);
        }
    }
    #[test]
    fn scratch_end_is_rejected_and_polling_has_time_and_step_limits() {
        let b = image(&[59, 5, 0, 0x50, 0, 0, 4, 5, 0, 1, 0, 0, 0, 91], None, None);
        let rom = Image::parse(&b, 0x1002, 0x68f9).unwrap();
        let plan = Plan::compile(&rom, 0).unwrap();
        assert!(plan.execute(&mut Fake::new(), &mut [0; 16]).is_err());
        let b = image(&[67, 6, 0, 91], None, None);
        let rom = Image::parse(&b, 0x1002, 0x68f9).unwrap();
        let plan = Plan::compile(&rom, 0).unwrap();
        for advance in [0, MAX_NS] {
            let mut hw = Fake::new();
            hw.advance = advance;
            assert!(matches!(plan.execute(&mut hw, &mut [0; 16]), Err(Error::Timeout)));
        }
    }
    #[test]
    fn conditional_clock_records_match_type_and_link_mask() {
        let code = vec![3, 5, 0x42, 0, 5, 0, 0, 82, 1, 2, 2, 1, 0x42, 91];
        // A compact real ATOM search idiom: record stride, then threshold,
        // encoder type and a link bitmask. Select the first suitable clock.
        let child = [
            0x03, 0x0c, 0x41, 0, 0, 0x2d, 0x0d, 0x42, 2, 0, 0x3d, 0xa4, 0, 2, 0, 0x49, 0x28, 0, 0x4b, 0xe4, 0, 3, 0,
            0x44, 0x28, 0, 0x3d, 0x0c, 0, 0, 0, 0x47, 0x2f, 0, 0x2d, 0x0a, 0x42, 0x41, 0x43, 0x10, 0, 0x5b,
        ];
        let mut b = image(&code, Some(&child), None);
        b[0x305] = 0;
        b[0x405] = 0;
        put(&mut b, 0x500, 12);
        for (i, (clock, kind)) in
            [(12500, 2), (14500, 2), (65535, 2), (7500, 3), (16500, 3), (65535, 3)].into_iter().enumerate()
        {
            let at = 0x502 + i * 12;
            put(&mut b, at, clock);
            b[at + 2] = kind;
            b[at + 3] = 0x3c;
        }
        super::super::tests::sum(&mut b);
        let rom = Image::parse(&b, 0x1002, 0x68f9).unwrap();
        let plan = Plan::compile(&rom, 0).unwrap();
        let mut params = [0; 16];
        params[0] = 0x08033f48;
        plan.execute(&mut Fake::new(), &mut params).unwrap();
        assert_eq!(params[1], 0x532);
    }
    #[test]
    fn data_pointer_workspace_writes_wrap_at_sixteen_bits() {
        let mut code = vec![3, 5, 0x42];
        code.extend(0xfffffff0u32.to_le_bytes());
        code.extend([45, 5, 0x42]);
        code.extend(0x210u32.to_le_bytes());
        code.extend([2, 4, 0, 0, 0, 91]);
        let b = image(&code, None, None);
        let rom = Image::parse(&b, 0x1002, 0x68f9).unwrap();
        let plan = Plan::compile(&rom, 0).unwrap();
        let mut ps = [0; 16];
        plan.execute(&mut Fake::new(), &mut ps).unwrap();
        assert_eq!(ps[0], 0x00010007);
    }
    #[test]
    fn scratch_output_is_little_endian_and_length_is_checked_before_writes() {
        let b = image(&[4, 5, 0, 0x12, 0x34, 0x56, 0x78, 91], None, None);
        let rom = Image::parse(&b, 0x1002, 0x68f9).unwrap();
        let plan = Plan::compile(&rom, 0).unwrap();
        let mut out = [0; 7];
        plan.execute_scratch(&mut Fake::new(), &mut [0; 16], &mut out).unwrap();
        assert_eq!(out, [0x12, 0x34, 0x56, 0x78, 0, 0, 0]);
        let mut hw = Fake::new();
        assert!(plan.execute_scratch(&mut hw, &mut [0; 16], &mut vec![0; plan.scratch * 4 + 1]).is_err());
        assert_eq!(hw.writes, 0);
    }
    #[test]
    fn malformed_opcode_streams_do_not_panic() {
        for op in 0..=255u8 {
            let b = image(&[op, 5, 0, 0, 0, 0, 0, 91], None, None);
            let rom = Image::parse(&b, 0x1002, 0x68f9).unwrap();
            assert!(std::panic::catch_unwind(|| Plan::compile(&rom, 0)).is_ok(), "opcode {op}");
        }
    }
}
fn check_bits(count: u8, shift: u8) -> Result<()> {
    if count == 0 || count as u16 + shift as u16 > 32 { Err(invalid("ATOM bitfield")) } else { Ok(()) }
}
fn bits(count: u8) -> u32 {
    if count == 32 { !0 } else { (1u32 << count) - 1 }
}
struct State<'h, H: Hardware> {
    hw: &'h mut H,
    start: u64,
    steps: u64,
    writes: u64,
    div: [u32; 2],
    data: usize,
    reg: u16,
    fb: u32,
    shift: u8,
    attr: u16,
    port: u16,
    equal: bool,
    above: bool,
    scratch: Vec<u32>,
}
impl<H: Hardware> State<'_, H> {
    fn tick(&mut self) -> Result<()> {
        if self.steps >= MAX_STEPS || (self.steps % 64 == 0 && self.hw.now_ns().saturating_sub(self.start) >= MAX_NS) {
            return Err(Error::Timeout);
        }
        self.steps += 1;
        Ok(())
    }
    fn write_register(&mut self, register: u32, value: u32) -> Result<()> {
        self.writes += 1;
        self.hw.write(register, value)
    }
    fn io(&mut self, plan: &Plan<'_>, index: u32, data: u32, write: bool) -> Result<u32> {
        if self.port == 0 {
            return if write {
                self.write_register(index, if index == 0 { data.wrapping_shl(2) } else { data })?;
                Ok(0)
            } else {
                self.hw.read(index)
            };
        }
        let method = plan.indirect[(self.port as usize) | if write { 128 } else { 0 }]
            .as_ref()
            .ok_or_else(|| invalid("ATOM indirect port"))?;
        let mut temp = 0xcdcdcdcd;
        for op in method {
            self.tick()?;
            match *op {
                Indirect::Nop => (),
                Indirect::Read(reg) => temp = self.hw.read(reg as u32)?,
                Indirect::Write(reg) => self.write_register(reg as u32, temp)?,
                Indirect::Clear(count, shift) => temp &= !(bits(count) << shift),
                Indirect::Set(count, shift) => temp |= bits(count) << shift,
                Indirect::Move(op, count, source, target) => {
                    let value = match op {
                        6 => index,
                        7 => self.attr as u32,
                        8 => data,
                        _ => unreachable!(),
                    };
                    temp = (temp & !(bits(count) << target)) | (((value >> source) & bits(count)) << target);
                }
            }
        }
        Ok(temp)
    }
    fn read(&mut self, plan: &Plan<'_>, field: Field, params: &[u32], work: &[u32]) -> Result<(u32, u32)> {
        let idx = field.index as usize;
        if field.kind == 5 {
            return Ok((field.index, field.index));
        }
        let full = match field.kind {
            0 => self.io(plan, field.index + self.reg as u32, 0, false)?,
            1 => *params.get(idx).ok_or_else(|| invalid("ATOM parameter read"))?,
            2 => match idx {
                0x40 => self.div[0],
                0x41 => self.div[1],
                0x42 => self.data as u32,
                0x43 => self.shift as u32,
                0x44 | 0x45 => {
                    let v = 1u32.checked_shl(self.shift as u32).ok_or_else(|| invalid("ATOM shift"))?;
                    if idx == 0x44 { v } else { !v }
                }
                0x46 => self.fb,
                0x47 => self.attr as u32,
                0x48 => self.reg as u32,
                _ => *work.get(idx).ok_or_else(|| invalid("ATOM workspace read"))?,
            },
            3 => {
                let byte = (self.fb as usize)
                    .checked_add(idx * 4)
                    .filter(|v| v % 4 == 0)
                    .ok_or_else(|| invalid("ATOM scratch address"))?;
                *self.scratch.get(byte / 4).ok_or_else(|| invalid("ATOM scratch read"))?
            }
            4 => dword(plan.image.bytes, self.data.checked_add(idx).ok_or_else(|| invalid("ATOM ROM address"))?)
                .map_err(|_| {
                    Error::Invalid(format!(
                        "ATOM ROM read base {:#x}, offset {idx:#x}, PS0 {:#x}, FB {:#x}",
                        self.data,
                        params.first().copied().unwrap_or(0),
                        self.fb
                    ))
                })?,
            _ => return Err(invalid("ATOM source")),
        };
        Ok(((full & MASK[field.align as usize]) >> SHIFT[field.align as usize], full))
    }
    fn write(
        &mut self,
        plan: &Plan<'_>,
        field: Field,
        value: u32,
        saved: u32,
        params: &mut [u32],
        work: &mut [u32],
    ) -> Result<()> {
        let idx = field.index as usize;
        let mask = MASK[field.align as usize];
        let value = (saved & !mask) | ((value << SHIFT[field.align as usize]) & mask);
        match field.kind {
            0 => {
                self.io(plan, field.index + self.reg as u32, value, true)?;
            }
            1 => *params.get_mut(idx).ok_or_else(|| invalid("ATOM parameter write"))? = value,
            2 => match idx {
                0x40 => self.div[0] = value,
                0x41 => self.div[1] = value,
                // ATOM's data-block register is 16 bits, including writes via
                // the otherwise dword-sized workspace operand. Tables use its
                // wraparound while walking sentinel-terminated ROM records.
                0x42 => self.data = value as u16 as usize,
                0x43 => self.shift = value as u8,
                0x44 | 0x45 => (),
                0x46 => self.fb = value,
                0x47 => self.attr = value as u16,
                0x48 => self.reg = value as u16,
                _ => *work.get_mut(idx).ok_or_else(|| invalid("ATOM workspace write"))? = value,
            },
            3 => {
                let byte = (self.fb as usize)
                    .checked_add(idx * 4)
                    .filter(|v| v % 4 == 0)
                    .ok_or_else(|| invalid("ATOM scratch address"))?;
                *self.scratch.get_mut(byte / 4).ok_or_else(|| invalid("ATOM scratch write"))? = value;
            }
            _ => return Err(invalid("ATOM destination")),
        }
        Ok(())
    }
    fn run(&mut self, plan: &Plan<'_>, index: usize, params: &mut [u32], depth: usize) -> Result<()> {
        if depth >= 32 {
            return Err(invalid("ATOM call depth"));
        }
        let Some(program) = plan.programs.get(index).ok_or_else(|| invalid("ATOM call index"))?.as_ref() else {
            return Ok(());
        };
        if program.shift > params.len() {
            return Err(invalid("ATOM parameter frame"));
        }
        let mut work = vec![0; program.work];
        let mut ip = 0;
        loop {
            self.tick()?;
            let (offset, inst) = program.code.get(ip).ok_or_else(|| invalid("ATOM table fell through without EOT"))?;
            self.hw.location(index, *offset);
            ip += 1;
            let jump = |target: u16| {
                program.code.binary_search_by_key(&(target as usize), |v| v.0).map_err(|_| invalid("ATOM jump"))
            };
            match inst {
                Inst::End => return Ok(()),
                Inst::Nop => (),
                Inst::Reg(reg) => self.reg = *reg,
                Inst::Port(port) => self.port = *port,
                Inst::Framebuffer(src) => self.fb = self.read(plan, *src, params, &work)?.0,
                Inst::Data(block) => {
                    self.data = match *block {
                        0 => 0,
                        255 => program.base,
                        _ => plan.image.data(*block as usize)?.map_or(0, |t| t.offset),
                    }
                }
                Inst::Delay(us) => self.hw.delay_us(*us)?,
                Inst::Call(target) => self.run(plan, *target as usize, &mut params[program.shift..], depth + 1)?,
                Inst::Jump(condition, target) => {
                    let taken = match condition {
                        0 => true,
                        1 => self.equal,
                        2 => !self.above && !self.equal,
                        3 => self.above,
                        4 => !self.above,
                        5 => self.above || self.equal,
                        6 => !self.equal,
                        _ => unreachable!(),
                    };
                    if taken {
                        ip = jump(*target)?;
                    }
                }
                Inst::Switch(src, cases) => {
                    let value = self.read(plan, *src, params, &work)?.0;
                    if let Some((_, target)) = cases.iter().find(|v| v.0 == value) {
                        ip = jump(*target)?;
                    }
                }
                Inst::Math(op, dst, src, mask) => {
                    let (a, saved) = if matches!(op, Math::Move) && dst.align == 0 {
                        (0, 0)
                    } else {
                        self.read(plan, *dst, params, &work)?
                    };
                    let b = self.read(plan, *src, params, &work)?.0;
                    let value = match op {
                        Math::Move => b,
                        Math::And => a & b,
                        Math::Or => a | b,
                        Math::Xor => a ^ b,
                        Math::Add => a.wrapping_add(b),
                        Math::Sub => a.wrapping_sub(b),
                        Math::Clear => 0,
                        Math::Mask => (a & mask) | b,
                        Math::Left => a.checked_shl(b).ok_or_else(|| invalid("ATOM left shift"))?,
                        Math::Right => a.checked_shr(b).ok_or_else(|| invalid("ATOM right shift"))?,
                        Math::Shl | Math::Shr => {
                            let value =
                                if matches!(op, Math::Shl) { saved.checked_shl(b) } else { saved.checked_shr(b) }
                                    .ok_or_else(|| invalid("ATOM field shift"))?;
                            (value & MASK[dst.align as usize]) >> SHIFT[dst.align as usize]
                        }
                        Math::Compare => {
                            self.equal = a == b;
                            self.above = a > b;
                            continue;
                        }
                        Math::Test => {
                            self.equal = a & b == 0;
                            continue;
                        }
                        Math::Mul => {
                            self.div[0] = a.wrapping_mul(b);
                            continue;
                        }
                        Math::Div => {
                            self.div = if b == 0 { [0; 2] } else { [a / b, a % b] };
                            continue;
                        }
                        Math::Mul64 | Math::Div64 => {
                            let value = if matches!(op, Math::Mul64) {
                                a as u64 * b as u64
                            } else if b == 0 {
                                0
                            } else {
                                ((self.div[1] as u64) << 32 | a as u64) / b as u64
                            };
                            self.div = [value as u32, (value >> 32) as u32];
                            continue;
                        }
                    };
                    self.write(plan, *dst, value, saved, params, &mut work)?;
                }
            }
        }
    }
}

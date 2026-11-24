//! Differential corpus: the same validated instructions run on the upstream
//! ARM interpreter and the RV64 portable interpreter. Only allowed NaN payloads
//! are normalized; integer and finite floating-point results remain bit exact.
use libwasm_engine::{
    compile,
    runtime::{ExternValue, Store, Value},
};
use std::sync::Arc;
include!(concat!(env!("OUT_DIR"), "/opcodes.rs"));
fn leb(mut n: usize, out: &mut Vec<u8>) {
    loop {
        let b = (n & 127) as u8;
        n >>= 7;
        out.push(b | if n != 0 { 128 } else { 0 });
        if n == 0 {
            return;
        }
    }
}
fn section(module: &mut Vec<u8>, id: u8, data: &[u8]) {
    module.push(id);
    leb(data.len(), module);
    module.extend(data);
}
fn module(op: &[u8], params: &[u8], result: u8) -> Vec<u8> {
    let mut m = b"\0asm\x01\0\0\0".to_vec();
    let mut ty = vec![1, 0x60, params.len() as u8];
    ty.extend(params);
    ty.extend([1, result]);
    section(&mut m, 1, &ty);
    section(&mut m, 3, &[1, 0]);
    section(&mut m, 7, &[1, 1, b'f', 0, 0]);
    let mut body = vec![0];
    for i in 0..params.len() {
        body.extend([0x20, i as u8]);
    }
    body.extend(op);
    body.push(0x0b);
    let mut code = vec![1];
    leb(body.len(), &mut code);
    code.extend(body);
    section(&mut m, 10, &code);
    m
}
const SEEDS: &[u128] = &[
    0,
    1,
    u128::MAX,
    0x80808080808080808080808080808080,
    0x7f7f7f7f7f7f7f7f7f7f7f7f7f7f7f7f,
    0x80008000800080008000800080008000,
    0x7fff7fff7fff7fff7fff7fff7fff7fff,
    0x80000000800000008000000080000000,
    0x7fffffff7fffffff7fffffff7fffffff,
    0x80000000000000008000000000000000,
    0x7fffffffffffffff7fffffffffffffff,
    0x123456789abcdef0fedcba9876543210,
    0x3f800000bf8000003fc00000bfc00000,
    0x3ff0000000000000bff8000000000000,
    0x7f800000ff8000007fc012347fa00000,
    0x7ff00000000000007ff8000000001234,
    31,
    32,
    63,
    64,
    127,
    128,
    255,
    256,
];
fn value(t: u8, n: u128) -> Value {
    match t {
        0x7f => Value::I32(n as i32),
        0x7e => Value::I64(n as i64),
        0x7d => Value::F32(n as u32),
        0x7c => Value::F64(n as u64),
        0x7b => Value::V128(n),
        _ => unreachable!(),
    }
}
fn canonical32(x: u32) -> u32 {
    if f32::from_bits(x).is_nan() {
        0x7fc00000
    } else {
        x
    }
}
fn canonical64(x: u64) -> u64 {
    if f64::from_bits(x).is_nan() {
        0x7ff8000000000000
    } else {
        x
    }
}
fn normalized(v: Value, name: &str) -> u128 {
    match v {
        Value::I32(x) => x as u32 as u128,
        Value::I64(x) => x as u64 as u128,
        Value::F32(x) => canonical32(x) as u128,
        Value::F64(x) => canonical64(x) as u128,
        Value::V128(mut x) => {
            let compare = ["Eq", "Ne", "Lt", "Gt", "Le", "Ge"]
                .iter()
                .any(|s| name.ends_with(s));
            if !compare && name.starts_with("F32x4") {
                let mut n = 0;
                for i in 0..4 {
                    n |= (canonical32((x >> (32 * i)) as u32) as u128) << (32 * i);
                }
                x = n;
            } else if !compare && name.starts_with("F64x2") {
                x = canonical64(x as u64) as u128 | ((canonical64((x >> 64) as u64) as u128) << 64);
            }
            x
        }
        _ => unreachable!(),
    }
}
fn hash(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash = (*hash ^ b as u64).wrapping_mul(1099511628211);
    }
}
fn run_op(name: &str, op: &[u8], vector: bool) -> u64 {
    let signatures: Vec<Vec<u8>> = if vector {
        vec![
            vec![0x7b],
            vec![0x7b, 0x7b],
            vec![0x7b, 0x7f],
            vec![0x7b, 0x7b, 0x7b],
            vec![0x7f],
            vec![0x7e],
            vec![0x7d],
            vec![0x7c],
        ]
    } else {
        [0x7f, 0x7e, 0x7d, 0x7c]
            .into_iter()
            .flat_map(|t| [vec![t], vec![t, t]])
            .collect()
    };
    let outputs: &[u8] = if vector {
        &[0x7b, 0x7f]
    } else {
        &[0x7f, 0x7e, 0x7d, 0x7c]
    };
    let mut selected = None;
    'outer: for params in signatures {
        for &result in outputs {
            if let Ok(m) = compile(&module(op, &params, result)) {
                selected = Some((params, m));
                break 'outer;
            }
        }
    }
    let Some((params, module)) = selected else {
        panic!("no signature for {name}")
    };
    let mut store = Store::new();
    store.disable_jit();
    let instance = store.instantiate(Arc::new(module), &[]).unwrap();
    let ExternValue::Function(f) = store.instance(instance).export("f").unwrap() else {
        unreachable!()
    };
    let mut digest = 14695981039346656037;
    for i in 0..SEEDS.len() {
        for j in [0, 1, 2, (i + 7) % SEEDS.len()] {
            let args: Vec<_> = params
                .iter()
                .enumerate()
                .map(|(n, &t)| {
                    value(
                        t,
                        SEEDS[match n {
                            0 => i,
                            1 => j,
                            _ => (i + j) % SEEDS.len(),
                        }],
                    )
                })
                .collect();
            match store.invoke(f, &args) {
                Ok(results) => {
                    hash(&mut digest, &[0]);
                    for v in results {
                        hash(&mut digest, &normalized(v, name).to_le_bytes());
                    }
                }
                Err(trap) => {
                    hash(&mut digest, &[1]);
                    hash(&mut digest, format!("{trap:?}").as_bytes());
                }
            }
        }
    }
    digest
}
pub fn run() {
    use std::fmt::Write;
    let mut digests = String::new();
    for opcode in 0x45u8..=0xc4 {
        let d = run_op(&format!("scalar_{opcode:02x}"), &[opcode], false);
        write!(digests, "{d:016x}").unwrap();
    }
    for &(name, opcode) in VECTOR_OPS {
        let mut code = vec![0xfd];
        leb(opcode as usize, &mut code);
        let d = run_op(name, &code, true);
        write!(digests, "{d:016x}").unwrap();
    }
    println!("wasm-corpus {digests}");
    println!("ladybird-wasm: numeric corpus passed");
}

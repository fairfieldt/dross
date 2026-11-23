extern crate dross_host;
use std::sync::Arc;
use libwasm_engine::{compile, runtime::{Store, Value, ExternValue, Trap}};

fn leb(mut n: usize, out: &mut Vec<u8>) { loop { let b=(n & 127) as u8; n >>= 7; out.push(b | if n!=0 {128} else {0}); if n==0 {return;} } }
fn section(module: &mut Vec<u8>, id: u8, bytes: &[u8]) { module.push(id); leb(bytes.len(),module); module.extend(bytes); }
fn fixture() -> Vec<u8> {
    // Standard Wasm binary sections, assembled from reviewable instruction bytes.
    // Memory is shared, one page initially and at most three pages.
    let mut module=b"\0asm\x01\0\0\0".to_vec();
    section(&mut module,1,&[5,0x60,1,0x7f,1,0x7f, 0x60,2,0x7f,0x7f,0, 0x60,1,0x7f,1,0x7b, 0x60,2,0x7f,0x7b,0, 0x60,2,0x7f,0x7f,1,0x7f]);
    section(&mut module,3,&[8,0,1,0,2,3,4,0,0]);
    section(&mut module,5,&[1,3,1,3]);
    let names=["load","store","grow","vload","vstore","atomic_add","load_high","atomic_load"];
    let mut exports=vec![names.len() as u8];
    for (i,name) in names.iter().enumerate() { leb(name.len(),&mut exports); exports.extend(name.as_bytes()); exports.push(0); leb(i,&mut exports); }
    section(&mut module,7,&exports);
    let bodies:&[&[u8]]=&[
        &[0x20,0,0x28,2,0], &[0x20,0,0x20,1,0x36,2,0], &[0x20,0,0x40,0],
        &[0x20,0,0xfd,0,4,0], &[0x20,0,0x20,1,0xfd,0x0b,4,0],
        &[0x20,0,0x20,1,0xfe,0x1e,2,0],
        &[0x20,0,0x28,2,0x80,0x80,0x80,0x80,4],
        &[0x20,0,0xfe,0x10,2,0],
    ];
    let mut code=vec![bodies.len() as u8];
    for instructions in bodies { leb(instructions.len()+2,&mut code); code.push(0); code.extend(*instructions); code.push(0x0b); }
    section(&mut module,10,&code); module
}
fn main() {
    dross_c_runtime::link();
    // Set before any engine compile workers exist. Native x86/ARM eager mode
    // proves the same checked bytecode semantics survive machine-code generation.
    let interpreted=std::env::args().any(|arg|arg=="--interpreted") || cfg!(target_arch="riscv64");
    unsafe { std::env::set_var("LIBWASM_JIT",if interpreted {"off"} else {"eager,sync,verify-ir"}); }
    let module=Arc::new(compile(&fixture()).unwrap());
    let mut store=Store::new(); let instance=store.instantiate(module,&[]).unwrap();
    let function=|name| match store.instance(instance).export(name).unwrap() { ExternValue::Function(f)=>f,_=>panic!("function export") };
    let [load,write,grow,vload,vstore,atomic_add,load_high,atomic_load]=["load","store","grow","vload","vstore","atomic_add","load_high","atomic_load"].map(function);
    if !interpreted {
        for f in [load,write,grow,vload,vstore,atomic_add,load_high,atomic_load] {
            assert_eq!(store.function(f).header.kind,libwasm_engine::abi::FUNCTION_KIND_COMPILED,"eager native JIT compilation");
        }
    }
    assert_eq!(store.invoke(write,&[Value::I32(65532),Value::I32(42)]),Ok(vec![]));
    assert_eq!(store.invoke(load,&[Value::I32(65532)]),Ok(vec![Value::I32(42)]));
    for address in [65533,65536,-1] {
        assert_eq!(store.invoke(load,&[Value::I32(address)]),Err(Trap::MemoryOutOfBounds));
        assert_eq!(store.invoke(write,&[Value::I32(address),Value::I32(9)]),Err(Trap::MemoryOutOfBounds));
    }
    assert_eq!(store.invoke(load_high,&[Value::I32(0)]),Err(Trap::MemoryOutOfBounds));
    assert_eq!(store.invoke(load_high,&[Value::I32(-1)]),Err(Trap::MemoryOutOfBounds));
    let vector=0x123456789abcdef0fedcba9876543210u128;
    assert_eq!(store.invoke(vstore,&[Value::I32(65520),Value::V128(vector)]),Ok(vec![]));
    assert_eq!(store.invoke(vload,&[Value::I32(65520)]),Ok(vec![Value::V128(vector)]));
    for address in [65521,-1] {
        assert_eq!(store.invoke(vload,&[Value::I32(address)]),Err(Trap::MemoryOutOfBounds));
        assert_eq!(store.invoke(vstore,&[Value::I32(address),Value::V128(vector)]),Err(Trap::MemoryOutOfBounds));
    }
    assert_eq!(store.invoke(atomic_add,&[Value::I32(0),Value::I32(7)]),Ok(vec![Value::I32(0)]));
    assert_eq!(store.invoke(atomic_load,&[Value::I32(0)]),Ok(vec![Value::I32(7)]));
    assert_eq!(store.invoke(atomic_load,&[Value::I32(65536)]),Err(Trap::MemoryOutOfBounds));
    assert!(store.invoke(atomic_load,&[Value::I32(1)]).is_err());
    assert_eq!(store.invoke(grow,&[Value::I32(1)]),Ok(vec![Value::I32(1)]));
    assert_eq!(store.invoke(load,&[Value::I32(65536)]),Ok(vec![Value::I32(0)]));
    assert_eq!(store.invoke(grow,&[Value::I32(3)]),Ok(vec![Value::I32(-1)]));
    // A trapped store leaves the engine callable, including after memory growth.
    assert_eq!(store.invoke(write,&[Value::I32(65536),Value::I32(99)]),Ok(vec![]));
    assert_eq!(store.invoke(load,&[Value::I32(65536)]),Ok(vec![Value::I32(99)]));
    drop(store); dross_c_runtime::finish();
    println!("ladybird-wasm: scalar, SIMD, atomic bounds traps and growth passed ({})",if interpreted {"interpreter"} else {"native JIT"});
}

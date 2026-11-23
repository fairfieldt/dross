extern crate dross_host;
use libgc_rust as _;
use libunicode_rust as _;
use libtextcodec_rust as _;
use libjs_rust::{interpreter::vm::Vm, layout::{cell::Gc,value::Value}, runtime::{realm::Realm,completion::Must}, script::Script};
unsafe extern "C" {
    fn ladybird_core_event_loop_create() -> *mut core::ffi::c_void;
    fn ladybird_core_event_loop_destroy(loop_: *mut core::ffi::c_void);
    fn ladybird_core_event_loop_pump(loop_: *mut core::ffi::c_void, wait: bool) -> i32;
}
fn evaluate(vm: &Vm, realm: Gc<Realm>, source: &str) -> Value {
    let source=ak::Utf16String::from_utf8(source);
    let script=Script::parse(vm,&source,realm).unwrap_or_else(|errors| panic!("parse: {}",errors[0]));
    vm.run_script(script,None).unwrap_or_else(|throw| {
        let text=throw.value().to_utf16_string(vm).unwrap_or_else(|_| throw.value().to_utf16_string_without_side_effects());
        panic!("script threw: {}",String::from_utf16_lossy(&text.to_utf16()))
    })
}
fn check(vm: &Vm, realm: Gc<Realm>, name: &str, source: &str) {
    assert_eq!(evaluate(vm,realm,source),Value::TRUE,"{name}");
    println!("ladybird-js: {name} passed");
}
fn main() {
    dross_c_runtime::link(); ladybird_native_core::link();
    std::thread::Builder::new().name("Ladybird JS".into()).stack_size(8*1024*1024).spawn(run).unwrap().join().unwrap();
    dross_c_runtime::finish();
}
fn run() {
    std::hint::black_box(libgc_rust::rust_gc_wake_decommit_worker as extern "C" fn());
    let event_loop=unsafe { ladybird_core_event_loop_create() };
    assert!(!event_loop.is_null());
    {
        let mut vm=Vm::create();
        #[cfg(not(target_arch="riscv64"))]
        { vm.jit.options.sync=true; vm.jit.options.threshold=10; vm.jit.options.warmup=2; vm.jit.options.verify_ir=true; }
        let context=Realm::initialize_host_defined_realm(&vm,None,None).must();
        let realm=context.realm().unwrap();
        #[cfg(not(target_arch="riscv64"))]
        libjs_rust::jit::testing::define_jit_testing_object(&vm,realm,&realm.global_object());
        check(&vm,realm,"top-level evaluation","true");
        check(&vm,realm,"function calls","(()=>true)()");
        for (name,source) in [
            ("closure diagnostic", "(()=>{const make=x=>y=>x+y;return make(20)(22);})()"),
            ("class diagnostic", "(()=>{class A{#x=7;value(){return this.#x;}} class B extends A{value(){return super.value()+5;}} return new B().value();})()"),
            ("generator diagnostic", "(()=>{function* sequence(){yield* [1,2,3];}return [...sequence()].join(',');})()"),
        ] {
            let v=evaluate(&vm,realm,source);
            let text=v.to_utf16_string(&vm).must();
            println!("{name}: {}",String::from_utf16_lossy(&text.to_utf16()));
        }
        check(&vm,realm,"closures, classes and generators",r#"(() => {
            const make = x => y => x+y; class A { #x=7; value(){return this.#x;} }
            class B extends A { value(){return super.value()+5;} }
            function* sequence(){ yield* [1,2,3]; }
            return make(20)(22)===42 && new B().value()===12 && [...sequence()].join(',')==='1,2,3';
        })()"#);
        check(&vm,realm,"BigInt, typed arrays and shared-memory atomics",r#"(() => {
            const shared=new SharedArrayBuffer(64), a=new Int32Array(shared);
            Atomics.store(a,0,40); const old=Atomics.add(a,0,2);
            const bytes=new Uint8Array([0,1,127,255]);
            return old===40 && Atomics.load(a,0)===42 && (2n**100n).toString()==='1267650600228229401496703205376' && bytes.reduce((a,b)=>a+b,0)===383;
        })()"#);
        check(&vm,realm,"Unicode regular expressions",r#"(() => {
            const m=/(?<=a)(?<letters>\p{L}+)/u.exec('aé水');
            return m.groups.letters==='é水' && 'ab12cd'.replace(/\d+/g,'!')==='ab!cd';
        })()"#);
        check(&vm,realm,"Intl, normalization and timezone data",r#"(() => {
            return 'e\u0301'.normalize('NFC')==='é'
                && new Intl.NumberFormat('en-US').format(12345.5)==='12,345.5'
                && new Intl.DateTimeFormat('en-US',{timeZone:'America/New_York',hour:'numeric',hour12:false}).format(new Date('2026-01-01T12:00:00Z'))==='07'
                && [...new Intl.Segmenter('en',{granularity:'grapheme'}).segment('e\u0301👩‍💻')].length===2;
        })()"#);
        check(&vm,realm,"promise setup",r#"var nativeAsyncResult=0; (async()=>{ const values=await Promise.all([Promise.resolve(20),22]); nativeAsyncResult=values[0]+values[1]; })(); true"#);
        vm.run_queued_promise_jobs();
        check(&vm,realm,"async/await and promise jobs","nativeAsyncResult===42");
        #[cfg(not(target_arch="riscv64"))]
        check(&vm,realm,"executing optimized JIT code",r#"(() => {
            function nativeCompiled(x){ if (jit.inCompiledCode()) return x+1; return x; }
            jit.prepare(nativeCompiled); for(let i=0;i<30;i++) nativeCompiled(i);
            if(!jit.compile(nativeCompiled)||!jit.isCompiled(nativeCompiled)) return false;
            return nativeCompiled(41)===42;
        })()"#);
        for _ in 0..12 {
            check(&vm,realm,"GC live object graph",r#"(() => {
                const root=globalThis.nativeRoot={children:[]}; for(let i=0;i<10000;i++)root.children.push({i,parent:root,text:'node'+i});
                return root.children[9999].parent===root && root.children[9999].text==='node9999';
            })()"#);
            vm.heap().collect_garbage();
            check(&vm,realm,"rooted object graph after collection", "nativeRoot.children[9999].parent===nativeRoot && nativeRoot.children[9999].text==='node9999'");
            evaluate(&vm,realm,"delete globalThis.nativeRoot");
            unsafe { ladybird_core_event_loop_pump(event_loop,false); }
        }
        assert_eq!(vm.pop_execution_context(),context.as_non_null());
        drop(context);
    }
    unsafe { ladybird_core_event_loop_destroy(event_loop); }
    println!("ladybird-js: complete native JavaScript runtime acceptance passed");
}

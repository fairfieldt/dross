//! Real pinned JavaScript engine probe; no hosted ABI or emulated success path.
use std::{
    ffi::{c_int, c_long, c_void},
    ptr,
};

use mozjs::jsapi::JSJitCompilerOption::{
    JSJITCOMPILER_BASELINE_INTERPRETER_WARMUP_TRIGGER, JSJITCOMPILER_BASELINE_WARMUP_TRIGGER,
    JSJITCOMPILER_ION_NORMAL_WARMUP_TRIGGER, JSJITCOMPILER_OFFTHREAD_COMPILATION_ENABLE,
};
use mozjs::jsapi::{GCReason, JS_GC, JS_SetGlobalJitCompilerOption, OnNewGlobalHookOption};
use mozjs::jsval::UndefinedValue;
use mozjs::realm::AutoRealm;
use mozjs::rooted;
use mozjs::rust::wrappers2::{InitRealmStandardClasses, JS_DefineFunction, JS_NewGlobalObject};
use mozjs::rust::{
    CompileOptionsWrapper, JSEngine, RealmOptions, Runtime, SIMPLE_GLOBAL_CLASS, evaluate_script,
};

fn evaluate(runtime: &mut Runtime, script: &str, expected: i32) {
    let context = runtime.cx();
    let options = RealmOptions::default();
    // SAFETY: the Runtime owns this context; rooted values stay inside its lifetime.
    unsafe {
        rooted!(&in(context) let global = JS_NewGlobalObject(
            context, &SIMPLE_GLOBAL_CLASS, ptr::null_mut(),
            OnNewGlobalHookOption::FireOnNewGlobalHook, &*options,
        ));
        assert!(!global.get().is_null(), "native global object");
        {
            let mut realm = AutoRealm::new_from_handle(context, global.handle());
            assert!(
                InitRealmStandardClasses(&mut realm),
                "native standard classes"
            );
            assert!(
                !JS_DefineFunction(
                    &mut realm,
                    global.handle().into(),
                    c"nativeInIon".as_ptr(),
                    Some(mozjs::jsapi::glue::DrossProbeInIon),
                    0,
                    0,
                )
                .is_null(),
                "native JIT frame observer"
            );
        }
        rooted!(&in(context) let mut result = UndefinedValue());
        let options = CompileOptionsWrapper::new(&context, c"native-probe".to_owned(), 1);
        evaluate_script(
            context,
            global.handle(),
            script,
            result.handle_mut(),
            options,
        )
        .expect("native script evaluation");
        assert!(result.get().is_int32(), "native script returned an integer");
        assert_eq!(result.get().to_int32(), expected);
        JS_GC(context.raw_cx(), GCReason::API);
    }
}

fn wasm_traps(runtime: &mut Runtime) {
    // A real Wasm memory load and two different trap paths. OOB and
    // unreachable must become catchable RuntimeErrors through native fault
    // recovery, rather than kill the process or silently return a value.
    evaluate(
        runtime,
        r#"
        (() => {
          const bytes = new Uint8Array([
            0,97,115,109,1,0,0,0,
            1,10,2,96,1,127,1,127,96,0,1,127,
            3,3,2,0,1,
            5,3,1,0,1,
            7,24,3,4,108,111,97,100,0,0,
              4,116,114,97,112,0,1,6,109,101,109,111,114,121,2,0,
            10,13,2,7,0,32,0,40,2,0,11,3,0,0,11
          ]);
          const e = new WebAssembly.Instance(new WebAssembly.Module(bytes)).exports;
          new Uint8Array(e.memory.buffer)[0] = 42;
          if (e.load(0) !== 42) throw new Error('native wasm load');
          let traps = 0;
          try { e.load(65536); } catch (err) {
            if (!(err instanceof WebAssembly.RuntimeError)) throw err;
            traps++;
          }
          try { e.trap(); } catch (err) {
            if (!(err instanceof WebAssembly.RuntimeError)) throw err;
            traps++;
          }
          if (traps !== 2) throw new Error('native wasm traps');
          return 42;
        })()
    "#,
        42,
    );
    println!("native-mozjs: Wasm load, OOB and illegal-instruction traps passed");
}

unsafe extern "C" {
    fn tmpfile() -> *mut c_void;
    fn fwrite(data: *const c_void, size: usize, count: usize, file: *mut c_void) -> usize;
    fn fread(data: *mut c_void, size: usize, count: usize, file: *mut c_void) -> usize;
    fn fseek(file: *mut c_void, offset: c_long, whence: c_int) -> c_int;
    fn ftell(file: *mut c_void) -> c_long;
    fn fclose(file: *mut c_void) -> c_int;
}

fn probe_mapped_buffer() {
    // The native tmpfile is a real private seekable stream. The C-runtime
    // acceptance probe separately exercises delegated filesystem offset reads.
    let bytes: Vec<u8> = (0..8192).map(|i| ((i * 7) % 251) as u8).collect();
    let offset = 24;
    let length = 4112;
    // SAFETY: the stream and mapped range remain live for each FFI call; their
    // unique owners close/release them after all pointer accesses finish.
    unsafe {
        let file = tmpfile();
        assert!(!file.is_null(), "native private file stream");
        assert_eq!(
            fwrite(bytes.as_ptr().cast(), 1, bytes.len(), file),
            bytes.len()
        );
        assert_eq!(fseek(file, 37, 0), 0);
        assert!(mozjs::jsapi::CreateMappedArrayBufferContents(file.cast(), 1, 16).is_null());
        assert!(mozjs::jsapi::CreateMappedArrayBufferContents(file.cast(), 8192, 16).is_null());
        let mapping = mozjs::jsapi::CreateMappedArrayBufferContents(file.cast(), offset, length);
        assert!(!mapping.is_null(), "native mapped ArrayBuffer snapshot");
        assert_eq!(ftell(file), 37, "native snapshot preserves source cursor");
        let mapped = std::slice::from_raw_parts_mut(mapping.cast::<u8>(), length);
        assert_eq!(mapped, &bytes[offset..offset + length]);
        mapped[0] ^= 0xff;
        assert_eq!(fseek(file, offset as c_long, 0), 0);
        let mut original = 0u8;
        assert_eq!(fread((&mut original as *mut u8).cast(), 1, 1, file), 1);
        assert_eq!(original, bytes[offset], "native snapshot is private");
        assert_eq!(fclose(file), 0);
        assert_eq!(mapped[0], bytes[offset] ^ 0xff);
        assert_eq!(&mapped[1..], &bytes[offset + 1..offset + length]);
        mozjs::jsapi::ReleaseMappedArrayBufferContents(mapping, length);
    }
    println!("native-mozjs: mapped buffer bounds, cursor and private lifetime passed");
}

fn main() {
    dross_c_runtime::link();
    let mut bootstrap = dross_host::take_bootstrap().expect("native probe bootstrap");
    let position = bootstrap
        .handles
        .iter()
        .position(|(name, _)| name == "native-fault")
        .expect("supervised native fault endpoint");
    let raw = bootstrap.handles.swap_remove(position).1;
    // SAFETY: removing the received attachment transfers its unique ownership.
    let owned = unsafe { dross_rt::owned::OwnedHandle::<dross_rt::owned::Untyped>::from_raw(raw) };
    // CHANNEL_PROGRESS proves kernel object type and write rights without
    // injecting a message. The install handshake checks the peer/read route.
    dross_rt::sys::channel_progress(owned.as_handle().as_raw()).expect("native fault channel");
    // SAFETY: the kernel operation above verified this uniquely owned Channel.
    let endpoint = unsafe { dross_rt::owned::Channel::from_raw(owned.into_raw()) };
    dross_c_runtime::faults::install(endpoint).expect("native fault dispatch handshake");
    for (_, handle) in bootstrap.handles.drain(..) {
        dross_rt::sys::close(handle).expect("unused native bootstrap attachment");
    }
    {
        let engine = JSEngine::init().expect("native JavaScript engine");
        let mut runtime = Runtime::new(engine.handle());
        probe_mapped_buffer();
        // Deterministic probe thresholds and compilation scheduling. The
        // browser embedding uses the engine's normal shipping configuration.
        unsafe {
            let cx = runtime.cx().raw_cx();
            JS_SetGlobalJitCompilerOption(cx, JSJITCOMPILER_BASELINE_INTERPRETER_WARMUP_TRIGGER, 1);
            JS_SetGlobalJitCompilerOption(cx, JSJITCOMPILER_BASELINE_WARMUP_TRIGGER, 2);
            JS_SetGlobalJitCompilerOption(cx, JSJITCOMPILER_ION_NORMAL_WARMUP_TRIGGER, 4);
            JS_SetGlobalJitCompilerOption(cx, JSJITCOMPILER_OFFTHREAD_COMPILATION_ENABLE, 0);
        }
        evaluate(&mut runtime, "21 * 2", 42);
        println!("native-mozjs: evaluation and GC passed");
        evaluate(
            &mut runtime,
            r#"
            (() => {
              if (new Date(0).getTimezoneOffset() !== 0) throw new Error('native UTC offset');
              if (new Intl.DateTimeFormat('en-US').resolvedOptions().timeZone !== 'UTC') {
                throw new Error('native default timezone');
              }
              const la = new Intl.DateTimeFormat('en-US', {
                timeZone: 'America/Los_Angeles', hour: 'numeric', hourCycle: 'h23'
              });
              if (la.format(new Date(0)) !== '16') throw new Error('explicit IANA timezone');
              const de = new Intl.NumberFormat('de-DE', {
                minimumFractionDigits: 1, maximumFractionDigits: 1
              });
              if (de.format(1234.5) !== '1.234,5') throw new Error('explicit locale');
              const ja = new Intl.DateTimeFormat('ja-JP-u-ca-japanese');
              if (ja.resolvedOptions().calendar !== 'japanese') throw new Error('explicit calendar');
              return 42;
            })()
        "#,
            42,
        );
        println!("native-mozjs: native UTC and explicit Intl timezone, locale and calendar passed");
        evaluate(
            &mut runtime,
            "(() => { let n=0; for(let i=0;i<100000;i++) n=(n+i)|0; return n; })()",
            704982704,
        );
        println!("native-mozjs: hot loop passed");
        evaluate(
            &mut runtime,
            r#"
            (() => {
              function probe() { return nativeInIon() ? 42 : 0; }
              for (let i = 0; i < 10000; i++) {
                if (probe() === 42) return 42;
              }
              throw new Error('native Ion tier was never entered');
            })()
        "#,
            42,
        );
        println!("native-mozjs: actual Ion frame entry passed");
        wasm_traps(&mut runtime);
        let parent = runtime.prepare_for_new_child();
        std::thread::spawn(move || {
            let mut child = unsafe { Runtime::create_with_parent(parent) };
            evaluate(&mut child, "6 * 7", 42);
            wasm_traps(&mut child);
            println!("native-mozjs: worker Wasm owner traps passed");
        })
        .join()
        .expect("native engine worker");
        println!("native-mozjs: worker evaluation and teardown passed");
    }
    dross_c_runtime::faults::shutdown(dross_rt::deadline::Deadline::from_now(
        dross_rt::deadline::Duration::from_secs(2),
    ))
    .expect("native fault handler drain");
    dross_c_runtime::finish();
    println!("native-mozjs: passed (evaluation/GC/thread/JIT/Wasm gate)");
}

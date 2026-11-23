#!/usr/bin/env python3
"""Install the portable Flap backend into an owned copy of pinned upstream."""
from pathlib import Path
import shutil
import subprocess
HERE=Path(__file__).resolve().parent

def install_flap(flap):
    flap=Path(flap)
    shutil.copy2(HERE/'portable.rs', flap/'src/portable.rs')
    (flap/'src/portable').mkdir(exist_ok=True)
    shutil.copy2(HERE/'portable_wasm.rs', flap/'src/portable/wasm.rs')
    (flap/'examples').mkdir(exist_ok=True)
    shutil.copy2(HERE/'emit.rs', flap/'examples/portable.rs')
    path=flap/'src/lib.rs'
    text=path.read_text()
    if 'mod portable;' not in text:
        text=text.replace('pub(crate) mod bytecode;', 'pub(crate) mod bytecode;\nmod portable;')
        text=text.replace('    /// Compile a previously prepared set of handler templates.', '''    /// Compile the same optimized handler semantics to portable C.
    /// The generated source uses the platform C ABI, including for runtime calls.
    pub fn compile_portable(&self, prepared: &PreparedProgram) -> Result<Assembly, CompileError> {
        let program = self.lower(prepared)?;
        let functions = self.runtime_functions(prepared)?;
        let text = if self.options.profile == Profile::WebAssembly {
            portable::generate_wasm(&program, &functions)
        } else { portable::generate(&program, &functions, self.options.profiling) }?;
        Ok(Assembly { text })
    }

    /// Compile a previously prepared set of handler templates.''')
        path.write_text(text)
    elif 'portable emitter requires JavaScript profile' in text:
        start=text.index('        if self.options.profile != Profile::JavaScript {')
        end=text.index('\n    }',start)
        replacement='''        let program = self.lower(prepared)?;
        let functions = self.runtime_functions(prepared)?;
        let text = if self.options.profile == Profile::WebAssembly {
            portable::generate_wasm(&program, &functions)
        } else { portable::generate(&program, &functions, self.options.profiling) }?;
        Ok(Assembly { text })'''
        path.write_text(text[:start]+replacement+text[end:])

def install(source):
    """Apply to an owned pristine upstream copy, after platform-specific overlays."""
    source = Path(source)
    install_flap(source/'Libraries/LibJS/Flap')
    for name in ['runtime-build.patch', 'cage.patch']:
        subprocess.run(['patch', '-p1', '--forward', '--batch', '-i', str(HERE/name)],
                       cwd=source, check=True)

if __name__=='__main__':
    import argparse
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('flap',type=Path);a=p.parse_args()
    install_flap(a.flap)

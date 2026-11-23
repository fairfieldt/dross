# Trash command mode

Build the native shell with:

```sh
python3 dross/toolchain/build.py dross/toolchain/trash-sh/Cargo.toml
```

Install `dross/toolchain/target/build/x86_64-unknown-dross/release/oscar-sh`
as `/bin/sh` inside the delegated filesystem. Stint invokes it as
`/bin/sh -c command`. Arguments after the command set `$0` and `$1` through
`$9`. Without those arguments, `$0` is the executable name.

The command mode shares its word parser with Oscar's Trash desktop shell.
It accepts single and double quotes, backslash escapes, comments, environment
variable references (`$NAME` or `${NAME}`), `$?`, and `$$`. Each expansion stays
inside its argument. Commands can be separated by a newline or `;`, connected
with `|`, or gated with `&&` and `||`. Redirections support `<`, `>`, `>>`,
`2>`, `2>>`, and `2>&1`, applied from left to right. Pipeline stages run
concurrently and the final stage supplies the status. A standalone `cd` changes
the shell's working directory for subsequent commands.

Builtins include `echo [-n]`, `printf` (%s, %d, %%, and newline/tab/return
escapes), `pwd`, `cd`, `ls [-al1]` (long output shows type and size),
`cat`, `head`, `tail`, `wc [-clw]` (one selector at a time), `grep [-F]`
(literal substring), `mkdir [-p]`, `rmdir`, `rm [-rf]`, `cp`, `mv`,
`touch`, `env`, `sleep`, `uname`, `test`, `[`, `true`, `false`, `:`, and
`exit`. Tests support string equality, nonempty/empty strings, and file or
directory existence. File operations use the guest's delegated root and retain
Oscar's path-confinement rules. `touch` requires a boot wall clock.

Other commands run through native `std::process::Command` using the inherited
`PATH` or an explicit executable path. The shell returns 127 for a missing
command, 126 for a launch failure, and 2 for a syntax error. This command mode
covers command lists and pipelines. Shell scripts, loops, assignments, globbing,
command substitution, functions, and job control are outside its grammar.

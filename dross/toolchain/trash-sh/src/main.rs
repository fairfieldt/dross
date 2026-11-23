//! Noninteractive Trash shell for native Oscar processes.
#[cfg(target_os = "dross")]
extern crate dross_host;
use oscar_desktop::shell::{Token, Word, tokenize};
use std::io::Write;
use std::{
    env, fs, io,
    process::{Child, Command, ExitCode, Stdio},
};
mod commands;

#[derive(Default)]
struct Simple {
    words: Vec<Word>,
    redirects: Vec<(&'static str, Option<Word>)>,
}
struct Pipeline {
    condition: &'static str,
    stages: Vec<Simple>,
}

fn parse(script: &str) -> Result<Vec<Pipeline>, &'static str> {
    let mut tokens = tokenize(script, true)?.into_iter().peekable();
    let mut result = Vec::new();
    let mut stages = Vec::new();
    let mut simple = Simple::default();
    let mut condition = ";";
    let mut needs_command = false;
    while let Some(token) = tokens.next() {
        match token {
            Token::Word(word) => {
                simple.words.push(word);
                needs_command = false;
            }
            Token::Operator(op @ ("<" | ">" | ">>" | "2>" | "2>>")) => {
                let Some(Token::Word(path)) = tokens.next() else {
                    return Err("expected a redirection path");
                };
                simple.redirects.push((op, Some(path)));
            }
            Token::Operator("2>&1") => simple.redirects.push(("2>&1", None)),
            Token::Operator("\n") if simple.words.is_empty() && simple.redirects.is_empty() => {}
            Token::Operator(op) => {
                if simple.words.is_empty() {
                    return Err("expected a command");
                }
                stages.push(std::mem::take(&mut simple));
                if op != "|" {
                    result.push(Pipeline {
                        condition,
                        stages: std::mem::take(&mut stages),
                    });
                    condition = op;
                }
                needs_command = matches!(op, "|" | "&&" | "||");
            }
        }
    }
    if !simple.words.is_empty() {
        stages.push(simple);
        result.push(Pipeline { condition, stages });
    } else if needs_command || !simple.redirects.is_empty() {
        return Err("expected a command");
    }
    Ok(result)
}

enum Output {
    Stdout,
    Stderr,
    File(fs::File),
    Pipe(io::PipeWriter),
}
impl Output {
    fn duplicate(&self) -> io::Result<Self> {
        Ok(match self {
            Self::Stdout => Self::Stdout,
            Self::Stderr => Self::Stderr,
            Self::File(file) => Self::File(file.try_clone()?),
            Self::Pipe(pipe) => Self::Pipe(pipe.try_clone()?),
        })
    }
    fn diagnostic(&mut self, name: &str, error: &io::Error) {
        let mut writer: Box<dyn Write + '_> = match self {
            Self::Stdout => Box::new(io::stdout()),
            Self::Stderr => Box::new(io::stderr()),
            Self::File(file) => Box::new(file),
            Self::Pipe(pipe) => Box::new(pipe),
        };
        let _ = writeln!(writer, "sh: {name}: {error}");
    }
    fn as_stdio(&self) -> io::Result<Stdio> {
        Ok(match self {
            Self::Stdout => io::stdout().into(),
            Self::Stderr => io::stderr().into(),
            Self::File(file) => file.try_clone()?.into(),
            Self::Pipe(pipe) => pipe.try_clone()?.into(),
        })
    }
}

struct Shell {
    args: Vec<String>,
    status: u8,
    exit: bool,
}
impl Shell {
    fn expand(&self, word: &Word) -> String {
        word.expand(|name| match name {
            "?" => self.status.to_string(),
            "$" => std::process::id().to_string(),
            name if name.len() == 1 && name.as_bytes()[0].is_ascii_digit() => self
                .args
                .get((name.as_bytes()[0] - b'0') as usize)
                .cloned()
                .unwrap_or_default(),
            name => env::var(name).unwrap_or_default(),
        })
    }
    fn pipeline(&mut self, stages: &[Simple]) -> u8 {
        let mut children = Vec::<Child>::new();
        let mut previous = None;
        let mut immediate = 0;
        let launch = (|| -> io::Result<()> {
            for (i, simple) in stages.iter().enumerate() {
                let argv: Vec<_> = simple.words.iter().map(|w| self.expand(w)).collect();
                let (name, args) = argv.split_first().unwrap();
                let mut input: Stdio = previous.take().map_or_else(Stdio::inherit, Stdio::from);
                let mut output = if i + 1 < stages.len() {
                    let (reader, writer) = io::pipe()?;
                    previous = Some(reader);
                    Output::Pipe(writer)
                } else {
                    Output::Stdout
                };
                let mut err = Output::Stderr;
                for (op, word) in &simple.redirects {
                    if *op == "2>&1" {
                        err = output.duplicate()?;
                        continue;
                    }
                    let path = self.expand(word.as_ref().unwrap());
                    if *op == "<" {
                        input = fs::File::open(&path)?.into();
                    } else {
                        let append = op.ends_with(">>");
                        let file = fs::OpenOptions::new()
                            .create(true)
                            .write(true)
                            .append(append)
                            .truncate(!append)
                            .open(&path)?;
                        if op.starts_with('2') {
                            err = Output::File(file);
                        } else {
                            output = Output::File(file);
                        }
                    }
                }
                let builtin = commands::known(name);
                if stages.len() == 1
                    && builtin
                    && (simple.redirects.is_empty() || matches!(name.as_str(), "cd" | "exit"))
                {
                    let result = match name.as_str() {
                        "exit" => {
                            self.exit = true;
                            commands::exit_code(args, self.status)
                        }
                        _ => commands::run(name, args),
                    };
                    immediate = result.unwrap_or_else(|error| {
                        err.diagnostic(name, &error);
                        1
                    });
                    continue;
                }
                let mut command = if builtin {
                    let mut command = Command::new(env::current_exe()?);
                    command.args(["--builtin", name]);
                    command
                } else {
                    Command::new(name)
                };
                let child = command
                    .args(args)
                    .stdin(input)
                    .stdout(output.as_stdio()?)
                    .stderr(err.as_stdio()?)
                    .spawn();
                match child {
                    Ok(child) => children.push(child),
                    Err(e) => {
                        err.diagnostic(name, &e);
                        immediate = if e.kind() == io::ErrorKind::NotFound {
                            127
                        } else {
                            126
                        };
                        // Later pipeline stages still receive EOF and determine the status.
                        continue;
                    }
                }
                immediate = 0;
            }
            Ok(())
        })();
        drop(previous);
        if let Err(e) = launch {
            eprintln!("sh: {e}");
            for child in &mut children {
                let _ = child.kill();
            }
            for mut child in children {
                let _ = child.wait();
            }
            return 1;
        }
        let failed_last = immediate != 0;
        let mut last = immediate;
        for mut child in children {
            match child.wait() {
                Ok(status) if !failed_last => last = status.code().unwrap_or(1) as u8,
                Ok(_) => {}
                Err(e) => {
                    eprintln!("sh: wait: {e}");
                    last = 1;
                }
            }
        }
        last
    }
    fn run(&mut self, script: &str) -> u8 {
        let pipelines = match parse(script) {
            Ok(value) => value,
            Err(e) => {
                eprintln!("sh: {e}");
                return 2;
            }
        };
        for pipeline in pipelines {
            if pipeline.condition == "&&" && self.status != 0
                || pipeline.condition == "||" && self.status == 0
            {
                continue;
            }
            self.status = self.pipeline(&pipeline.stages);
            if self.exit {
                break;
            }
        }
        self.status
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if let [_, mode, name, rest @ ..] = &args[..]
        && mode == "--builtin"
        && commands::known(name)
    {
        return match commands::run(name, rest) {
            Ok(code) => ExitCode::from(code),
            Err(e) => {
                eprintln!("sh: {name}: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let [exe, mode, script, extra @ ..] = &args[..] else {
        eprintln!("usage: sh -c command [name [argument ...]]");
        return ExitCode::from(2);
    };
    if mode != "-c" {
        eprintln!("usage: sh -c command [name [argument ...]]");
        return ExitCode::from(2);
    }
    let args = if extra.is_empty() {
        vec![exe.clone()]
    } else {
        extra.to_vec()
    };
    ExitCode::from(
        Shell {
            args,
            status: 0,
            exit: false,
        }
        .run(script),
    )
}

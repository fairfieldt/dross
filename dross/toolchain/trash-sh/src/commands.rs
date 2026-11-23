use std::{
    collections::VecDeque,
    env, fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
};

pub fn known(name: &str) -> bool {
    matches!(
        name,
        ":" | "true"
            | "false"
            | "exit"
            | "pwd"
            | "cd"
            | "echo"
            | "printf"
            | "ls"
            | "cat"
            | "mkdir"
            | "rmdir"
            | "rm"
            | "cp"
            | "mv"
            | "touch"
            | "head"
            | "tail"
            | "wc"
            | "grep"
            | "env"
            | "sleep"
            | "test"
            | "["
            | "uname"
    )
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

pub fn exit_code(args: &[String], default: u8) -> io::Result<u8> {
    match args {
        [] => Ok(default),
        [code] => code
            .parse::<i64>()
            .map(|n| n as u8)
            .map_err(|_| invalid("expected an integer exit status")),
        _ => Err(invalid("usage: exit [status]")),
    }
}

fn input(path: &str) -> io::Result<Box<dyn Read>> {
    if path == "-" {
        Ok(Box::new(io::stdin()))
    } else {
        Ok(Box::new(fs::File::open(path)?))
    }
}

fn paths(args: &[String]) -> impl Iterator<Item = &str> {
    args.iter()
        .map(String::as_str)
        .chain(args.is_empty().then_some("-"))
}

fn printf(format: &str, values: &[String], out: &mut impl Write) -> io::Result<()> {
    let mut values = values.iter();
    loop {
        let mut chars = format.chars();
        let mut consumes = false;
        while let Some(c) = chars.next() {
            match c {
                '%' => match chars.next() {
                    Some('%') => write!(out, "%")?,
                    Some('s') => {
                        consumes = true;
                        write!(out, "{}", values.next().map_or("", String::as_str))?;
                    }
                    Some('d') => {
                        consumes = true;
                        let value = values
                            .next()
                            .map_or("0", String::as_str)
                            .parse::<i64>()
                            .map_err(|_| invalid("printf: expected an integer"))?;
                        write!(out, "{value}")?;
                    }
                    _ => return Err(invalid("printf supports %s, %d, and %%")),
                },
                '\\' => match chars.next() {
                    Some('n') => writeln!(out)?,
                    Some('t') => write!(out, "\t")?,
                    Some('r') => write!(out, "\r")?,
                    Some('\\') => write!(out, "\\")?,
                    Some(c) => write!(out, "\\{c}")?,
                    None => write!(out, "\\")?,
                },
                c => write!(out, "{c}")?,
            }
        }
        if !consumes || values.len() == 0 {
            break;
        }
    }
    Ok(())
}

fn list(args: &[String], out: &mut impl Write) -> io::Result<()> {
    let mut all = false;
    let mut long = false;
    let mut paths = Vec::new();
    let mut options = true;
    for arg in args {
        if options && arg == "--" {
            options = false;
        } else if options && arg.starts_with('-') {
            for flag in arg[1..].chars() {
                match flag {
                    'a' | 'A' => all = true,
                    'l' => long = true,
                    '1' => {}
                    _ => return Err(invalid("usage: ls [-al1] [path ...]")),
                }
            }
        } else {
            paths.push(arg.as_str());
        }
    }
    if paths.is_empty() {
        paths.push(".");
    }
    let multiple = paths.len() > 1;
    for path in paths {
        let mut items = Vec::new();
        if fs::symlink_metadata(path)?.is_dir() {
            if multiple {
                writeln!(out, "{path}:")?;
            }
            for item in fs::read_dir(path)? {
                let item = item?;
                let name = item.file_name().to_string_lossy().into_owned();
                if all || !name.starts_with('.') {
                    items.push((name, item.path()));
                }
            }
        } else {
            items.push((path.to_owned(), Path::new(path).into()));
        }
        items.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        for (name, path) in items {
            if long {
                let metadata = fs::symlink_metadata(path)?;
                let kind = if metadata.is_dir() {
                    'd'
                } else if metadata.is_symlink() {
                    'l'
                } else {
                    '-'
                };
                write!(out, "{kind} {:>10} ", metadata.len())?;
            }
            writeln!(out, "{name}")?;
        }
    }
    Ok(())
}

fn lines(command: &str, args: &[String], out: &mut impl Write) -> io::Result<()> {
    let (count, files) = match args {
        [n, value, rest @ ..] if n == "-n" => (value.parse::<usize>(), rest),
        [n, rest @ ..] if n.starts_with('-') && n.len() > 1 => (n[1..].parse::<usize>(), rest),
        _ => (Ok(10), args),
    };
    let count = count.map_err(|_| invalid("expected a nonnegative line count"))?;
    for path in paths(files) {
        let mut reader = BufReader::new(input(path)?);
        let mut tail = VecDeque::new();
        let mut emitted = 0;
        let mut line = Vec::new();
        while command == "tail" || emitted < count {
            line.clear();
            if reader.read_until(b'\n', &mut line)? == 0 {
                break;
            }
            if command == "head" {
                out.write_all(&line)?;
                emitted += 1;
            } else if count > 0 {
                if tail.len() == count {
                    tail.pop_front();
                }
                tail.push_back(line.clone());
            }
        }
        for line in tail {
            out.write_all(&line)?;
        }
    }
    Ok(())
}

pub fn run(command: &str, args: &[String]) -> io::Result<u8> {
    let mut out = io::stdout().lock();
    match command {
        ":" | "true" => {}
        "false" => return Ok(1),
        "exit" => return exit_code(args, 0),
        "pwd" if args.is_empty() => writeln!(out, "{}", env::current_dir()?.display())?,
        "cd" if args.len() <= 1 => {
            let path = args
                .first()
                .cloned()
                .or_else(|| env::var("HOME").ok())
                .unwrap_or_else(|| "/".into());
            env::set_current_dir(path)?;
        }
        "echo" => {
            let no_newline = args.first().is_some_and(|s| s == "-n");
            write!(out, "{}", args[usize::from(no_newline)..].join(" "))?;
            if !no_newline {
                writeln!(out)?;
            }
        }
        "printf" => {
            let (format, values) = args
                .split_first()
                .ok_or_else(|| invalid("usage: printf format [value ...]"))?;
            printf(format, values, &mut out)?;
        }
        "ls" => list(args, &mut out)?,
        "cat" => {
            for file in paths(args) {
                io::copy(&mut input(file)?, &mut out)?;
            }
        }
        "head" | "tail" => lines(command, args, &mut out)?,
        "mkdir" => {
            let recursive = args.first().is_some_and(|s| s == "-p");
            let paths = &args[usize::from(recursive)..];
            if paths.is_empty() {
                return Err(invalid("usage: mkdir [-p] directory ..."));
            }
            for path in paths {
                if recursive {
                    fs::create_dir_all(path)?
                } else {
                    fs::create_dir(path)?
                }
            }
        }
        "touch" | "rmdir" if !args.is_empty() => {
            for path in args {
                if command == "rmdir" {
                    fs::remove_dir(path)?;
                } else {
                    // Opening an existing file preserves its contents.
                    let f = fs::OpenOptions::new()
                        .create(true)
                        .truncate(false)
                        .write(true)
                        .open(path)?;
                    #[cfg(target_os = "dross")]
                    if !dross_host::has_wall_clock() {
                        return Err(io::Error::new(
                            io::ErrorKind::Unsupported,
                            "touch: wall clock unavailable",
                        ));
                    }
                    let now = std::time::SystemTime::now();
                    f.set_times(fs::FileTimes::new().set_accessed(now).set_modified(now))?;
                }
            }
        }
        "rm" => {
            let mut recursive = false;
            let mut force = false;
            let mut paths = args.iter().peekable();
            while let Some(flag) = paths.next_if(|v| v.starts_with('-')) {
                if flag == "--" {
                    break;
                }
                for c in flag[1..].chars() {
                    match c {
                        'r' | 'R' => recursive = true,
                        'f' => force = true,
                        _ => return Err(invalid("usage: rm [-rf] path ...")),
                    }
                }
            }
            if paths.peek().is_none() && !force {
                return Err(invalid("missing file operand"));
            }
            for path in paths {
                let result = match fs::symlink_metadata(path) {
                    Ok(meta) if recursive && meta.is_dir() => fs::remove_dir_all(path),
                    Ok(_) => fs::remove_file(path),
                    Err(e) => Err(e),
                };
                if let Err(e) = result
                    && !(force && e.kind() == io::ErrorKind::NotFound)
                {
                    return Err(e);
                }
            }
        }
        "cp" | "mv" if args.len() == 2 => {
            let from = Path::new(&args[0]);
            let mut to = std::path::PathBuf::from(&args[1]);
            if to.is_dir() {
                to.push(from.file_name().ok_or_else(|| invalid("invalid source"))?);
            }
            if command == "cp" {
                fs::copy(from, to)?;
            } else {
                fs::rename(from, to)?;
            }
        }
        "wc" => {
            let (mode, files) = match args {
                [flag, rest @ ..] if flag == "-c" || flag == "-l" || flag == "-w" => {
                    (flag.as_str(), rest)
                }
                _ => ("", args),
            };
            for file in paths(files) {
                let mut reader = input(file)?;
                let mut buffer = [0; 8192];
                let (mut bytes, mut words, mut lines, mut in_word) = (0u64, 0u64, 0u64, false);
                loop {
                    let n = reader.read(&mut buffer)?;
                    if n == 0 {
                        break;
                    }
                    bytes += n as u64;
                    for b in &buffer[..n] {
                        lines += u64::from(*b == b'\n');
                        let start = !b.is_ascii_whitespace();
                        words += u64::from(start && !in_word);
                        in_word = start;
                    }
                }
                match mode {
                    "-c" => write!(out, "{bytes}")?,
                    "-l" => write!(out, "{lines}")?,
                    "-w" => write!(out, "{words}")?,
                    _ => write!(out, "{lines} {words} {bytes}")?,
                }
                if !files.is_empty() {
                    write!(out, " {file}")?;
                }
                writeln!(out)?;
            }
        }
        "grep" => {
            let args = args.strip_prefix(&[String::from("-F")]).unwrap_or(args);
            let (pattern, files) = args
                .split_first()
                .ok_or_else(|| invalid("usage: grep [-F] literal [file ...]"))?;
            let mut found = false;
            for file in paths(files) {
                for line in BufReader::new(input(file)?).lines() {
                    let line = line?;
                    if line.contains(pattern) {
                        found = true;
                        writeln!(out, "{line}")?;
                    }
                }
            }
            return Ok(u8::from(!found));
        }
        "env" if args.is_empty() => {
            for (key, value) in env::vars() {
                writeln!(out, "{key}={value}")?;
            }
        }
        "sleep" if args.len() == 1 => {
            let secs = args[0]
                .parse::<f64>()
                .map_err(|_| invalid("expected seconds"))?;
            let duration = std::time::Duration::try_from_secs_f64(secs)
                .map_err(|_| invalid("invalid duration"))?;
            std::thread::sleep(duration);
        }
        "test" | "[" => {
            let args = if command == "[" {
                let Some((close, rest)) = args.split_last() else {
                    return Err(invalid("missing ]"));
                };
                if close != "]" {
                    return Err(invalid("missing ]"));
                }
                rest
            } else {
                args
            };
            let negate = args.first().is_some_and(|v| v == "!");
            let result = match &args[usize::from(negate)..] {
                [] => false,
                [text] => !text.is_empty(),
                [op, text] => match op.as_str() {
                    "-n" => !text.is_empty(),
                    "-z" => text.is_empty(),
                    "-e" => fs::exists(text)?,
                    "-f" => Path::new(text).is_file(),
                    "-d" => Path::new(text).is_dir(),
                    _ => return Err(invalid("unsupported test operator")),
                },
                [left, op, right] => match op.as_str() {
                    "=" => left == right,
                    "!=" => left != right,
                    _ => return Err(invalid("unsupported test operator")),
                },
                _ => return Err(invalid("unsupported test expression")),
            };
            return Ok(u8::from(result == negate));
        }
        "uname" if args.is_empty() => writeln!(out, "{}", env::consts::OS)?,
        _ => return Err(invalid(&format!("unsupported {command} arguments"))),
    }
    Ok(0)
}

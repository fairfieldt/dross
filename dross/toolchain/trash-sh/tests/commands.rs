use std::{fs, process::Command};

#[test]
fn command_lists_pipes_and_open_file_descriptions() {
    let work = std::env::temp_dir().join(format!("oscar-sh-{}", std::process::id()));
    fs::create_dir(&work).unwrap();
    let sh = env!("CARGO_BIN_EXE_oscar-sh");
    let output = Command::new(sh)
        .current_dir(&work)
        .args([
            "-c",
            r#"
mkdir sub && cd sub >log
printf '%s\n' "a b" c | tail -1 >result
echo d >>result
test -f result && cat <result | wc -l
nosuchprogram 2>errors || printf 'missing %s\n' "$?"
"$1" -c 'printf "%s\n" "$0"' child
cd /this-directory-does-not-exist 2>>errors
grep -F nosuchprogram errors
exit 7
"#,
            "session",
            sh,
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.starts_with("2\nmissing 127\nchild\n"), "{stdout}");
    assert!(stdout.contains("nosuchprogram"), "{stdout}");
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    assert_eq!(fs::read(work.join("sub/result")).unwrap(), b"c\nd\n");
    fs::remove_dir_all(work).unwrap();
}

#[test]
fn syntax_errors_precede_execution() {
    for script in [
        "echo wrong; cat |",
        "echo wrong; echo 'unfinished",
        "echo wrong; echo $(pwd)",
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_oscar-sh"))
            .args(["-c", script])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
}

//! Tests of the command line, in process and as a separate process.

use std::io::Write;
use std::process::{Command, Stdio};

// Its own import group: the crate name varies per repository.
use jsonl_query::cli;

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sample.txt");

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

fn exec(list: &[&str], stdin: &str) -> (i32, String, String) {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = cli::run(&args(list), stdin.as_bytes(), &mut out, &mut err);
    (
        code,
        String::from_utf8(out).expect("utf8"),
        String::from_utf8(err).expect("utf8"),
    )
}

#[test]
fn reads_standard_input_without_a_file() {
    let (code, out, err) = exec(
        &["select(.status >= 500) | .path"],
        "{\"status\":200,\"path\":\"/a\"}\n{\"status\":503,\"path\":\"/b\"}\n",
    );
    assert_eq!((code, out.as_str(), err.as_str()), (0, "\"/b\"\n", ""));
}

#[test]
fn reads_a_file() {
    let (code, out, _) = exec(&["--threads", "2", "group_by(.path; count)", FIXTURE], "");
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "{\"key\":\"/a\",\"value\":2}\n{\"key\":\"/b\",\"value\":1}\n"
    );
    let (code, out, _) = exec(&["-j", "1", "--", "sum(.ms)", FIXTURE], "");
    assert_eq!((code, out.as_str()), (0, "60\n"));
}

#[test]
fn the_documented_form_runs() {
    // The documented form: "jsonl-query '<query>' [file]".
    let (code, out, _) = exec(&["count", FIXTURE], "");
    assert_eq!((code, out.as_str()), (0, "3\n"));
}

#[test]
fn a_bad_query_exits_2() {
    let (code, out, err) = exec(&[".user["], "");
    assert_eq!(code, 2);
    assert_eq!(out, "");
    assert!(err.contains("invalid query: syntax error at byte 6"));
}

#[test]
fn a_bad_record_exits_1() {
    let (code, _, err) = exec(&[".a"], "{\"a\":1}\nnope\n");
    assert_eq!(code, 1);
    assert!(err.contains("invalid record at line 2"));
    let (code, out, err) = exec(&["--skip-invalid", ".a"], "{\"a\":1}\nnope\n");
    assert_eq!((code, out.as_str()), (0, "1\n"));
    assert!(err.contains("skipped 1 invalid"));
    let (code, _, err) = exec(&["--max-record-bytes", "4", ".a"], "{\"a\":12345}\n");
    assert_eq!(code, 1);
    assert!(err.contains("longer than 4 bytes"));
}

#[test]
fn a_missing_file_exits_1() {
    let (code, _, err) = exec(&[".a", "/nonexistent/input.txt"], "");
    assert_eq!(code, 1);
    assert!(err.contains("cannot open input file"));
}

#[test]
fn usage_errors_exit_2() {
    let cases: [&[&str]; 8] = [
        &[],
        &["--bogus", ".a"],
        &["--threads"],
        &["--threads", "0", ".a"],
        &["--threads", "x", ".a"],
        &[".a", "f", "g"],
        &["--max-record-bytes"],
        &["--max-record-bytes", "-1", ".a"],
    ];
    for case in cases {
        let (code, _, err) = exec(case, "");
        assert_eq!(code, 2, "{case:?}");
        assert!(err.contains("Usage:"), "{case:?}");
    }
}

#[test]
fn help_and_version_exit_0() {
    let (code, out, _) = exec(&["--help"], "");
    assert_eq!(code, 0);
    assert!(out.contains("Usage: trysac-jsonl-query"));
    let (code, out, _) = exec(&["-V"], "");
    assert_eq!(code, 0);
    assert!(out.starts_with("trysac-jsonl-query "));
    let (code, _, _) = exec(&["-h"], "");
    assert_eq!(code, 0);
    let (code, _, _) = exec(&["--version"], "");
    assert_eq!(code, 0);
}

fn spawn(list: &[&str], stdin: &str) -> (Option<i32>, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_trysac-jsonl-query"))
        .args(list)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the executable starts");
    child
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(stdin.as_bytes())
        .expect("stdin accepts the input");
    let output = child.wait_with_output().expect("the executable finishes");
    (
        output.status.code(),
        String::from_utf8(output.stdout).expect("utf8"),
        String::from_utf8(output.stderr).expect("utf8"),
    )
}

#[test]
fn the_executable_reads_stdin_and_exits_0() {
    let input = "{\"status\":200,\"path\":\"/a\"}\n{\"status\":503,\"path\":\"/b\"}\n";
    let (code, out, _) = spawn(&["select(.status >= 500) | .path"], input);
    assert_eq!((code, out.as_str()), (Some(0), "\"/b\"\n"));
}

#[test]
fn the_executable_reads_a_file() {
    let (code, out, _) = spawn(&["count", FIXTURE], "");
    assert_eq!((code, out.as_str()), (Some(0), "3\n"));
}

#[test]
fn the_executable_exits_2_for_a_bad_query_and_1_for_a_bad_record() {
    let (code, _, err) = spawn(&[".user["], "");
    assert_eq!(code, Some(2));
    assert!(err.contains("byte 6"));
    let (code, _, err) = spawn(&[".a"], "nope\n");
    assert_eq!(code, Some(1));
    assert!(err.contains("line 1"));
}

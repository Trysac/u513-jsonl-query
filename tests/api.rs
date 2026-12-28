//! Tests of the public API, from outside the crate.

use std::io::{self, Read, Write};

use proptest::prelude::*;
use serde_json::{Value, json};

// Its own import group: rustfmt sorts imports within a group, and the crate name varies per repository.
use jsonl_query::{Query, QueryError, RunError, Runner, Summary};

fn q(text: &str) -> Query {
    Query::parse(text).expect("query parses")
}

fn run_text(query: &str, input: &str, threads: usize) -> String {
    let mut out = Vec::new();
    Runner::new(q(query))
        .threads(threads)
        .run(input.as_bytes(), &mut out)
        .expect("run succeeds");
    String::from_utf8(out).expect("utf8")
}

fn run_cfg(query: &str, input: &[u8], threads: usize, chunk: usize) -> (Vec<u8>, Summary) {
    let mut out = Vec::new();
    let summary = Runner::new(q(query))
        .threads(threads)
        .skip_invalid(true)
        .chunk_bytes(chunk)
        .run(input, &mut out)
        .expect("run succeeds");
    (out, summary)
}

fn run_err(query: &str, input: &str) -> RunError {
    let mut out = Vec::new();
    Runner::new(q(query))
        .threads(3)
        .chunk_bytes(1)
        .run(input.as_bytes(), &mut out)
        .expect_err("run fails")
}

#[test]
fn parse_compiles_and_reports_the_offset_of_a_syntax_error() {
    assert!(Query::parse(".user.id").is_ok());
    assert!(matches!(
        Query::parse(".user["),
        Err(QueryError::Syntax { offset: 6, .. })
    ));
}

#[test]
fn syntax_error_offsets() {
    let cases = [
        ("{\"a\\", 4),
        ("", 0),
        ("foo", 0),
        (".a | count | .b", 11),
        ("count | .a", 6),
        ("select(.a", 9),
        (".a b", 3),
        ("select(.a >)", 11),
        ("sum(.a", 6),
        (".a |", 4),
        ("{id: .a", 7),
        (".a[1", 4),
        (".a[\"x", 5),
        (".a.", 3),
        ("select(.a == -)", 13),
    ];
    for (text, want) in cases {
        match Query::parse(text) {
            Err(QueryError::Syntax { offset, .. }) => assert_eq!(offset, want, "query {text:?}"),
            other => panic!("query {text:?}: {other:?}"),
        }
    }
    assert!(matches!(
        Query::parse(r#"select(.a == "x\q")"#),
        Err(QueryError::Syntax { offset: 13, .. })
    ));
    for text in [
        "group_by(.a; foo)",
        "group_by(.a count)",
        "select .a",
        ".a[99999999999999999999]",
    ] {
        assert!(Query::parse(text).is_err(), "query {text:?}");
    }
}

#[test]
fn query_limits() {
    let long = format!(".{}", "a".repeat(70_000));
    let err = Query::parse(&long).expect_err("too long");
    assert!(matches!(err, QueryError::TooLong { .. }));
    assert_eq!(err.code(), "query_too_long");
    assert!(err.to_string().contains("longer than"));
    let deep = format!("select({}.a{})", "(".repeat(40), ")".repeat(40));
    assert!(matches!(
        Query::parse(&deep),
        Err(QueryError::Syntax { .. })
    ));
    let shallow = format!("select({}.a{})", "(".repeat(10), ")".repeat(10));
    assert!(Query::parse(&shallow).is_ok());
    let nots = format!("select({}.a)", "not ".repeat(40));
    assert!(Query::parse(&nots).is_err());
    let wide = format!("select({})", vec![".a"; 300].join(" and "));
    assert!(Query::parse(&wide).is_err());
    let err = Query::parse(".a[").expect_err("syntax");
    assert_eq!(err.code(), "query_syntax");
    assert!(err.to_string().starts_with("syntax error at byte 3"));
}

#[test]
fn paths_index_iterate_and_optional() {
    let input = format!("{}\n", r#"{"items":[1,2,3],"a":{"b":4}}"#);
    assert_eq!(run_text(".items[0]", &input, 1), "1\n");
    assert_eq!(run_text(".items[-1]", &input, 1), "3\n");
    assert_eq!(run_text(".items[]", &input, 1), "1\n2\n3\n");
    assert_eq!(run_text(".a.b", &input, 1), "4\n");
    assert_eq!(run_text(".a | .b", &input, 1), "4\n");
    assert_eq!(run_text(".items[5]", &input, 1), "null\n");
    assert_eq!(run_text(".items[-9]", &input, 1), "null\n");
    assert_eq!(run_text(".missing", &input, 1), "null\n");
    assert_eq!(run_text(".missing.deeper", &input, 1), "null\n");
    assert_eq!(run_text(".missing[0]", &input, 1), "null\n");
    assert_eq!(run_text(r#".["items"][1]"#, &input, 1), "2\n");
    assert_eq!(run_text(".a[]", &input, 1), "4\n");
    assert_eq!(run_text(".items[] | select(. >= 2)", &input, 1), "2\n3\n");
    assert_eq!(run_text(".a.[\"b\"]", &input, 1), "4\n");
}

#[test]
fn optional_suppresses_type_errors_and_plain_paths_report_them() {
    assert_eq!(run_text(".a?", "5\n", 1), "");
    assert_eq!(run_text(".a?.b", "5\n", 1), "");
    assert_eq!(run_text(".[]?", "5\n", 1), "");
    assert_eq!(run_text(".[0]?", "\"s\"\n", 1), "");
    assert_eq!(run_text(".a?", "{\"a\":1}\n", 1), "1\n");
    for text in [".a", ".[0]", ".[]"] {
        match run_err(text, "5\n") {
            RunError::Record { line: 1, message } => assert!(message.starts_with("cannot")),
            other => panic!("{text}: {other:?}"),
        }
    }
}

#[test]
fn evaluate_reports_errors_and_results() {
    let query = q(".items[]");
    assert!(!query.is_aggregate());
    assert_eq!(
        query.evaluate(&json!({"items": [1, 2]})).expect("ok"),
        vec![json!(1), json!(2)]
    );
    let err = q(".a").evaluate(&json!(5)).expect_err("type error");
    assert_eq!(err.message(), "cannot index number with a field name");
    assert_eq!(err.to_string(), err.message());
    assert!(q("count").is_aggregate());
    assert_eq!(q("count").evaluate(&json!(1)).expect("ok"), vec![json!(1)]);
}

#[test]
fn object_construction() {
    let input = format!("{}\n", r#"{"user":{"id":7},"name":"n"}"#);
    assert_eq!(
        run_text("{id: .user.id, name}", &input, 1),
        "{\"id\":7,\"name\":\"n\"}\n"
    );
    assert_eq!(
        run_text(
            r#"{k: "lit", n: -2.5, t: true, z: null, "q r": .name}"#,
            &input,
            1
        ),
        "{\"k\":\"lit\",\"n\":-2.5,\"q r\":\"n\",\"t\":true,\"z\":null}\n"
    );
    assert_eq!(run_text("{}", &input, 1), "{}\n");
}

#[test]
fn select_keeps_matching_records() {
    let input = [
        r#"{"status":200,"path":"/a"}"#,
        r#"{"status":500,"path":"/health"}"#,
        r#"{"status":503,"path":"/a"}"#,
        r#"{"status":500,"path":"/b"}"#,
        r#"{"path":"/c"}"#,
        r#"{"status":"500","path":"/d"}"#,
    ]
    .join("\n");
    let got = run_text(
        r#"select(.status >= 500 and .path != "/health")"#,
        &input,
        2,
    );
    let want = [
        r#"{"path":"/a","status":503}"#,
        r#"{"path":"/b","status":500}"#,
        r#"{"path":"/d","status":"500"}"#,
    ]
    .join("\n")
        + "\n";
    assert_eq!(got, want);
}

#[test]
fn comparison_order_is_null_false_true_numbers_strings() {
    let input = "{\"v\":null}\n{\"v\":false}\n{\"v\":true}\n{\"v\":1}\n{\"v\":\"a\"}\n";
    let vs = |query: &str| run_text(&format!("select({query}) | .v"), input, 1).replace('\n', " ");
    assert_eq!(vs(".v > false"), "true 1 \"a\" ");
    assert_eq!(vs(".v < 1"), "null false true ");
    assert_eq!(vs(r#".v < "a""#), "null false true 1 ");
    assert_eq!(vs(".v == null"), "null ");
    assert_eq!(vs(".v <= true"), "null false true ");
    assert_eq!(vs(".v != 1"), "null false true \"a\" ");
    assert_eq!(vs(".v > 0.5"), "1 \"a\" ");
    assert_eq!(vs(".v == 1.0"), "1 ");
    assert_eq!(vs(".v"), "true 1 \"a\" ");
    assert_eq!(vs("not .v"), "null false ");
    assert_eq!(vs(".v == 1 or .v == true"), "true 1 ");
    assert_eq!(vs("not (.v == 1 or .v == true)"), "null false \"a\" ");
    assert_eq!(
        run_text("select(.a < .b) | .a", "{\"a\":[1],\"b\":[1,0]}\n", 1),
        "[1]\n"
    );
    assert_eq!(
        run_text(
            "select(.a < .b) | .a",
            "{\"a\":{\"x\":1},\"b\":{\"x\":2}}\n",
            1
        ),
        "{\"x\":1}\n"
    );
    assert_eq!(
        run_text("select(.a > .b) | .a", "{\"a\":{\"x\":1},\"b\":[]}\n", 1),
        "{\"x\":1}\n"
    );
}

#[test]
fn aggregates_cover_the_whole_stream() {
    let input = [
        r#"{"path":"/a","ms":10,"status":200}"#,
        r#"{"path":"/b","ms":20,"status":500}"#,
        r#"{"path":"/a","ms":30,"status":503}"#,
        r#"{"path":"/a","status":404}"#,
    ]
    .join("\n");
    assert_eq!(run_text("count", &input, 2), "4\n");
    assert_eq!(run_text("sum(.ms)", &input, 2), "60\n");
    assert_eq!(run_text("min(.ms)", &input, 2), "null\n");
    assert_eq!(run_text("max(.ms)", &input, 2), "30\n");
    assert_eq!(run_text("select(.status >= 500) | count", &input, 2), "2\n");
    assert_eq!(run_text(".ms | max(.)", &input, 1), "30\n");
    assert_eq!(
        run_text("group_by(.path; count)", &input, 2),
        "{\"key\":\"/a\",\"value\":3}\n{\"key\":\"/b\",\"value\":1}\n"
    );
    assert_eq!(
        run_text("group_by(.path; sum(.ms))", &input, 1),
        "{\"key\":\"/a\",\"value\":40}\n{\"key\":\"/b\",\"value\":20}\n"
    );
    assert_eq!(
        run_text("group_by(.missing; min(.ms))", &input, 1),
        "{\"key\":null,\"value\":null}\n"
    );
    assert_eq!(
        run_text("sum(.ms)", "{\"ms\":1.5}\n{\"ms\":2}\n", 1),
        "3.5\n"
    );
    assert_eq!(run_text("count", "", 1), "0\n");
    assert_eq!(run_text("sum(.ms)", "", 1), "0\n");
    assert_eq!(run_text("min(.ms)", "", 1), "null\n");
    assert_eq!(run_text("group_by(.path; count)", "", 1), "");
    let big = format!("{{\"n\":{}}}\n{{\"n\":{}}}\n", i64::MAX, i64::MAX);
    assert!(
        run_text("sum(.n)", &big, 1).contains('e') || run_text("sum(.n)", &big, 1).contains('.')
    );
}

#[test]
fn parallel_output_equals_the_single_thread_output() {
    let lines: Vec<String> = (0..3000)
        .map(|i| {
            if i % 11 == 7 {
                "oops".to_string()
            } else {
                format!(
                    "{{\"i\":{i},\"status\":{},\"path\":\"/p{}\",\"ms\":{}}}",
                    200 + (i % 7) * 50,
                    i % 5,
                    i % 97
                )
            }
        })
        .collect();
    let input = lines.join("\n");
    let queries = [
        r#"select(.status >= 500 and .path != "/p1")"#,
        ".path",
        "{i, p: .path}",
        "count",
        "sum(.ms)",
        "max(.ms)",
        "group_by(.path; sum(.ms))",
    ];
    for query in queries {
        for chunk in [1, 300, 1 << 20] {
            let (single, s1) = run_cfg(query, input.as_bytes(), 1, chunk);
            let (multi, s4) = run_cfg(query, input.as_bytes(), 4, chunk);
            assert_eq!(single, multi, "query {query} chunk {chunk}");
            assert_eq!(
                (s1.records, s1.skipped, s1.emitted),
                (s4.records, s4.skipped, s4.emitted)
            );
            assert_eq!(s1.skipped, 273);
            assert!(s4.peak_chunks <= 16);
        }
    }
}

#[test]
fn invalid_records_stop_the_run_with_their_line() {
    match run_err(".a", "{\"a\":1}\nnot json\n{\"a\":2}\n") {
        RunError::Record { line, message } => {
            assert_eq!(line, 2);
            assert!(message.chars().count() <= 200);
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        run_err(".a", "{\"a\":1}\n{\"a\":2}\n[\n"),
        RunError::Record { line: 3, .. }
    ));
    let err = run_err(".a", "x\n");
    assert_eq!(err.code(), "record_invalid");
    assert!(err.to_string().starts_with("invalid record at line 1"));
    assert!(std::error::Error::source(&err).is_none());
}

#[test]
fn skip_invalid_counts_skipped_records() {
    let input = "{\"a\":1}\nnot json\n\n  \n{\"a\":2}\r\n5\n";
    let mut out = Vec::new();
    let summary = Runner::new(q(".a?"))
        .skip_invalid(true)
        .run(input.as_bytes(), &mut out)
        .expect("run succeeds");
    assert_eq!(String::from_utf8(out).expect("utf8"), "1\n2\n");
    assert_eq!(summary.skipped, 1);
    assert_eq!(summary.records, 3);
    assert_eq!(summary.emitted, 2);
    let mut out = Vec::new();
    let summary = Runner::new(q(".a"))
        .skip_invalid(true)
        .run("1\n".as_bytes(), &mut out)
        .expect("run succeeds");
    assert_eq!((summary.skipped, out.len()), (1, 0));
}

#[test]
fn literal_acceptance_names_record_skipped_and_peak_chunks() {
    // `RunError::Record { line, .. }`, `Summary::skipped` and `Summary::peak_chunks`.
    match run_err(".a", "{\"a\":1}\nbad\n") {
        RunError::Record { line, .. } => assert_eq!(line, 2),
        other => panic!("{other:?}"),
    }
    let (_, summary) = run_cfg(".a", b"{\"a\":1}\nbad\n", 2, 1);
    assert_eq!(summary.skipped, 1);
    assert!(summary.peak_chunks <= 2 * 4);
}

#[test]
fn a_skipped_record_never_counts_in_part() {
    let run = |query: &str, input: &str| {
        let (out, summary) = run_cfg(query, input.as_bytes(), 1, 1 << 20);
        assert_eq!(summary.skipped, 1);
        String::from_utf8(out).expect("utf8")
    };
    let input = "{\"p\":\"/x\",\"a\":5}\n{\"p\":\"/y\",\"a\":{\"b\":1}}\n";
    assert_eq!(
        run("group_by(.p; sum(.a.b))", input),
        "{\"key\":\"/y\",\"value\":1}\n"
    );
    let input = "{\"i\":[{\"m\":5},3]}\n{\"i\":[{\"m\":2}]}\n";
    for aggregate in ["sum(.m)", "min(.m)", "max(.m)"] {
        assert_eq!(run(&format!(".i[] | {aggregate}"), input), "2\n");
    }
    assert_eq!(
        run(".i[] | group_by(.m; count)", input),
        "{\"key\":2,\"value\":1}\n"
    );
}

#[test]
fn numbers_compare_by_exact_value() {
    let holds =
        |record: &str, cond: &str| !run_text(&format!("select({cond})"), record, 1).is_empty();
    let big = "{\"id\":18446744073709551614}\n";
    assert!(!holds(big, ".id == 18446744073709551615"));
    assert!(holds(big, ".id < 18446744073709551615"));
    assert!(holds(big, ".id > 9223372036854775807"));
    assert!(holds(big, ".id < 18446744073709551616.0"));
    let odd = "{\"id\":9007199254740993}\n";
    assert!(!holds(odd, ".id == 9007199254740992.0"));
    assert!(holds(odd, ".id > 9007199254740992.0"));
    assert!(holds(odd, "9007199254740992.0 < .id"));
    assert!(holds(
        "{\"id\":-9007199254740993}\n",
        ".id < -9007199254740992.0"
    ));
    assert!(holds(
        "{\"id\":9007199254740992}\n",
        ".id == 9007199254740992.0"
    ));
}

#[test]
fn equal_numbers_share_a_group() {
    let input = "{\"p\":1}\n{\"p\":1.0}\n{\"p\":2}\n";
    let want = "{\"key\":1,\"value\":2}\n{\"key\":2,\"value\":1}\n";
    for chunk in [1, 1 << 20] {
        let (out, _) = run_cfg("group_by(.p; count)", input.as_bytes(), 2, chunk);
        assert_eq!(String::from_utf8(out).expect("utf8"), want);
    }
}

#[test]
fn floats_keep_their_value() {
    let input = "{\"z\":7.038531e-26}\n";
    assert_eq!(run_text(".", input, 1), input);
}

#[test]
fn long_queries_do_not_exhaust_the_stack() {
    assert_eq!(run_text(&".a".repeat(32_000), "{}\n", 1), "null\n");
    assert_eq!(run_text(&".[0]".repeat(16_000), "[]\n", 1), "null\n");
    let stages = |n: usize| "{a:.}|".repeat(n) + ".b";
    assert_eq!(run_text(&stages(255), "{}\n", 1), "null\n");
    assert!(matches!(
        Query::parse(&stages(256)),
        Err(QueryError::Syntax { .. })
    ));
}

struct Endless;

impl Read for Endless {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        buf.fill(b'x');
        Ok(buf.len())
    }
}

#[test]
fn a_record_over_the_limit_is_rejected_without_reading_the_rest() {
    let mut out = Vec::new();
    let err = Runner::new(q(".a"))
        .max_record_bytes(1024)
        .run(Endless, &mut out)
        .expect_err("too long");
    assert!(matches!(
        err,
        RunError::RecordTooLong { line: 1, max: 1024 }
    ));
    assert_eq!(err.code(), "record_too_long");
    assert!(err.to_string().contains("longer than 1024"));

    let input = format!("{{\"a\":1}}\n{{\"a\":\"{}\"}}\n", "x".repeat(100));
    let mut out = Vec::new();
    let err = Runner::new(q(".a"))
        .threads(2)
        .max_record_bytes(16)
        .run(input.as_bytes(), &mut out)
        .expect_err("too long");
    assert!(matches!(err, RunError::RecordTooLong { line: 2, max: 16 }));
    assert_eq!(String::from_utf8(out).expect("utf8"), "1\n");
}

#[test]
fn the_default_record_limit_is_16_mib() {
    let mut out = Vec::new();
    let err = Runner::new(q(".a"))
        .run(Endless, &mut out)
        .expect_err("too long");
    assert!(matches!(
        err,
        RunError::RecordTooLong { line: 1, max } if max == 16 * 1024 * 1024
    ));
}

struct Generated {
    left: usize,
    line: Vec<u8>,
    off: usize,
}

impl Read for Generated {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut n = 0;
        while n < buf.len() && self.left > 0 {
            let take = (buf.len() - n)
                .min(self.line.len() - self.off)
                .min(self.left);
            buf[n..n + take].copy_from_slice(&self.line[self.off..self.off + take]);
            n += take;
            self.off = (self.off + take) % self.line.len();
            self.left -= take;
        }
        Ok(n)
    }
}

#[test]
fn streaming_200_mib_keeps_at_most_threads_times_four_chunks() {
    let mut line = b"{\"a\":\"".to_vec();
    line.extend(std::iter::repeat_n(b'x', 65_536 - 9));
    line.extend_from_slice(b"\"}\n");
    assert_eq!(line.len(), 65_536);
    let total = 200 * 1024 * 1024;
    let reader = Generated {
        left: total,
        line,
        off: 0,
    };
    let threads = 4;
    let mut out = Vec::new();
    let summary = Runner::new(q("count"))
        .threads(threads)
        .run(reader, &mut out)
        .expect("run succeeds");
    assert_eq!(out, b"3200\n");
    assert_eq!(summary.records, 3200);
    assert!(summary.peak_chunks >= 1);
    assert!(
        summary.peak_chunks <= threads * 4,
        "peak {}",
        summary.peak_chunks
    );
}

struct Broken;

impl Read for Broken {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other("boom"))
    }
}

struct Closed;

impl Write for Closed {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("closed"))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn io_failures_are_reported() {
    let mut out = Vec::new();
    let err = Runner::new(q("."))
        .run(Broken, &mut out)
        .expect_err("read fails");
    assert!(matches!(err, RunError::Io(_)));
    assert_eq!(err.code(), "io");
    assert!(std::error::Error::source(&err).is_some());
    assert!(err.to_string().starts_with("I/O error"));
    let input = "1\n2\n3\n".repeat(100);
    let err = Runner::new(q("."))
        .threads(2)
        .chunk_bytes(2)
        .run(input.as_bytes(), Closed)
        .expect_err("write fails");
    assert!(matches!(err, RunError::Io(_)));
    let err = Runner::new(q("count"))
        .run("1\n".as_bytes(), Closed)
        .expect_err("final write fails");
    assert!(matches!(err, RunError::Io(_)));
}

#[test]
fn too_many_groups_is_an_error() {
    let input = "{\"k\":1}\n{\"k\":2}\n{\"k\":3}\n";
    for chunk in [1, 1 << 20] {
        let mut out = Vec::new();
        let err = Runner::new(q("group_by(.k; count)"))
            .chunk_bytes(chunk)
            .max_groups(2)
            .run(input.as_bytes(), &mut out)
            .expect_err("too many groups");
        assert!(matches!(err, RunError::TooManyGroups { max: 2 }), "{err:?}");
        assert_eq!(err.code(), "too_many_groups");
        assert!(err.to_string().contains("more than 2"));
    }
    let mut out = Vec::new();
    Runner::new(q("group_by(.k; count)"))
        .max_groups(3)
        .run(input.as_bytes(), &mut out)
        .expect("three groups fit");
}

#[test]
fn threads_are_clamped() {
    let out = |n: usize| {
        let mut out = Vec::new();
        Runner::new(q("."))
            .threads(n)
            .chunk_bytes(0)
            .run("1\n2\n".as_bytes(), &mut out)
            .expect("run succeeds");
        out
    };
    assert_eq!(out(0), b"1\n2\n");
    assert_eq!(out(100_000), b"1\n2\n");
}

mod naive {
    use serde_json::Value;

    fn rank(v: &Value) -> u8 {
        match v {
            Value::Null => 0,
            Value::Bool(false) => 1,
            Value::Bool(true) => 2,
            Value::Number(_) => 3,
            Value::String(_) => 4,
            _ => 5,
        }
    }

    fn at_least(a: &Value, b: &Value) -> bool {
        if rank(a) != rank(b) {
            return rank(a) > rank(b);
        }
        match (a, b) {
            (Value::Number(x), Value::Number(y)) => x.as_f64() >= y.as_f64(),
            (Value::String(x), Value::String(y)) => x >= y,
            _ => true,
        }
    }

    pub fn selected(rec: &Value) -> bool {
        let null = Value::Null;
        let status = rec.get("status").unwrap_or(&null);
        let path = rec.get("path").unwrap_or(&null);
        at_least(status, &Value::from(500)) && *path != "/health"
    }

    pub fn a_b(rec: &Value) -> Value {
        match rec.get("a") {
            Some(Value::Object(m)) => m.get("b").cloned().unwrap_or(Value::Null),
            _ => Value::Null,
        }
    }
}

fn leaf() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        (-1000i64..1000).prop_map(Value::from),
        Just(Value::from(500)),
        "[a-z/]{0,6}".prop_map(Value::String),
    ]
}

fn record() -> impl Strategy<Value = Value> {
    let a = prop_oneof![
        Just(Value::Null),
        leaf().prop_map(|b| json!({ "b": b })),
        Just(json!({})),
    ];
    (
        proptest::option::of(leaf()),
        proptest::option::of(prop_oneof![Just(json!("/health")), leaf()]),
        proptest::option::of(a),
    )
        .prop_map(|(status, path, a)| {
            let mut m = serde_json::Map::new();
            if let Some(v) = status {
                m.insert("status".to_string(), v);
            }
            if let Some(v) = path {
                m.insert("path".to_string(), v);
            }
            if let Some(v) = a {
                m.insert("a".to_string(), v);
            }
            Value::Object(m)
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn select_matches_the_naive_evaluator(records in proptest::collection::vec(record(), 0..40)) {
        let input: String = records.iter().map(|r| r.to_string() + "\n").collect();
        let want: String = records
            .iter()
            .filter(|r| naive::selected(r))
            .map(|r| r.to_string() + "\n")
            .collect();
        let query = r#"select(.status >= 500 and .path != "/health")"#;
        let mut out = Vec::new();
        Runner::new(q(query))
            .threads(3)
            .chunk_bytes(64)
            .run(input.as_bytes(), &mut out)
            .expect("run succeeds");
        prop_assert_eq!(String::from_utf8(out).expect("utf8"), want);
    }

    #[test]
    fn paths_match_the_naive_evaluator(records in proptest::collection::vec(record(), 0..40)) {
        let input: String = records.iter().map(|r| r.to_string() + "\n").collect();
        let want: String = records.iter().map(|r| naive::a_b(r).to_string() + "\n").collect();
        let mut out = Vec::new();
        Runner::new(q(".a.b"))
            .threads(2)
            .chunk_bytes(64)
            .run(input.as_bytes(), &mut out)
            .expect("run succeeds");
        prop_assert_eq!(String::from_utf8(out).expect("utf8"), want);
    }
}

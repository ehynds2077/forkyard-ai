use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
};

#[test]
fn claude_helper_keeps_user_input_and_only_persists_metrics() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("usage.json");
    let run = |input: &[u8], tee: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_forkyard"));
        cmd.env("FORKYARD_USAGE_PATH", &path).arg("--claude-usage");
        if tee {
            cmd.arg("--tee");
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        out.stdout
    };
    let mut input = json!({
        "private":"not stored",
        "context_window":{"used_percentage":32, "context_window_size":200000, "current_usage":{
            "input_tokens":2000, "cache_read_input_tokens":62000, "output_tokens":400
        }},
        "rate_limits":{"five_hour":{"used_percentage":15},"seven_day":{"used_percentage":58}}
    });
    let bytes = format!("{input}\n");
    assert_eq!(run(bytes.as_bytes(), true), bytes.as_bytes());
    let stored = fs::read_to_string(&path).unwrap();
    assert!(!stored.contains("private"));
    let report: Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(report["context"]["tokens"], 64000);
    assert_eq!(report["context"]["last_request"], 64400);
    input["rate_limits"] = Value::Null;
    assert_eq!(run(input.to_string().as_bytes(), false), b"Context 32%\n");
    assert_eq!(run(b"unrecognized", true), b"unrecognized");
    let limits: Value =
        serde_json::from_slice(&fs::read(dir.path().join("claude-limits.json")).unwrap()).unwrap();
    assert_eq!(limits, report["limits"]);
    assert_eq!(limits[0]["used"], 15.);
    assert_eq!(limits[1]["used"], 58.);
}

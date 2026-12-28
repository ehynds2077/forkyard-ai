//! Bounded, non-interactive inference. Never launch a session host, expose
//! Forkyard's control credentials, or give a model a shell in a checkout.
use super::*;
use forkyard_core::Provider;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub(super) struct Reply {
    pub data: Value,
    pub tokens: Option<u64>,
}

pub(super) fn infer(n: &Node, model: &str, prompt: &str, stop: &Arc<AtomicBool>) -> Result<Reply> {
    let schema = n.options.output_schema()?;
    ensure!(!stop.load(Ordering::Relaxed), "Cancelled");
    if n.options.strict {
        return api(n, model, prompt, schema);
    }
    let name = match n.provider {
        Provider::Codex => "codex",
        Provider::Claude => "claude",
        _ => bail!("Unsupported one-shot provider"),
    };
    cli(
        n,
        model,
        prompt,
        stop,
        schema,
        forkyard_agents::resolve_executable(name),
    )
}
fn cli(
    n: &Node,
    model: &str,
    prompt: &str,
    stop: &AtomicBool,
    schema: Value,
    program: std::ffi::OsString,
) -> Result<Reply> {
    let temp = tempfile::tempdir()?;
    let last = temp.path().join("answer.json");
    let spec = temp.path().join("output.json");
    fs::write(&spec, serde_json::to_vec(&schema)?)?;
    let mut cmd = match n.provider {
        Provider::Codex => {
            let mut cmd = Command::new(program);
            cmd.args([
                "exec",
                "--ephemeral",
                "--skip-git-repo-check",
                "--ignore-user-config",
                "--sandbox",
                "read-only",
                "--disable",
                "shell_tool",
                "--disable",
                "unified_exec",
                "--disable",
                "hooks",
                "--disable",
                "multi_agent",
                "-c",
                "web_search=\"disabled\"",
                "--json",
                "--output-schema",
            ])
            .arg(&spec)
            .arg("--output-last-message")
            .arg(&last);
            if !model.is_empty() {
                cmd.arg("--model").arg(model);
            }
            cmd.arg("-");
            cmd
        }
        Provider::Claude => {
            let mut cmd = Command::new(program);
            cmd.args([
                "-p",
                "--restricted",
                "--strict-mcp-config",
                "--no-session-persistence",
                "--disable-slash-commands",
                "--tools",
                "",
                "--permission-mode",
                "dontAsk",
                "--output-format",
                "json",
                "--json-schema",
            ])
            .arg(schema.to_string());
            if !model.is_empty() {
                cmd.arg("--model").arg(model);
            }
            cmd
        }
        _ => bail!("Unsupported one-shot provider"),
    };
    let out = temp.path().join("events");
    for (key, _) in std::env::vars_os() {
        if ["FORKYARD_", "AGENCY_"]
            .iter()
            .any(|k| key.to_string_lossy().starts_with(*k))
        {
            cmd.env_remove(key);
        }
    }
    cmd.env_remove("PWD")
        .env_remove("OLDPWD")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE");
    let mut child = cmd
        .current_dir(temp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::from(fs::File::create(&out)?))
        .stderr(Stdio::null())
        .spawn()
        .context("Check that the provider CLI is installed")?;
    let mut stdin = child.stdin.take().context("Missing input pipe")?;
    let input = prompt.to_owned();
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if stop.load(Ordering::Relaxed)
            || start.elapsed() > Duration::from_secs(n.options.limit().into())
            || fs::metadata(&out).is_ok_and(|m| m.len() > 4_000_000)
        {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Provider cancelled, timed out or exceeded the output limit");
        }
        std::thread::sleep(Duration::from_millis(80));
    };
    ensure!(
        status.success(),
        "{} exited with {status}. Check CLI sign-in, model and support for restricted one-shot mode.",
        n.provider.label()
    );
    writer
        .join()
        .map_err(|_| anyhow::anyhow!("Input pipe failed"))??;
    let events = bounded(fs::File::open(out)?)?;
    parse_cli(n.provider, &events, &last)
}
fn parse_cli(provider: Provider, events: &str, last: &std::path::Path) -> Result<Reply> {
    if provider == Provider::Codex {
        let mut tokens = None;
        for line in events.lines() {
            if let Ok(v) = serde_json::from_str::<Value>(line)
                && v["type"] == "turn.completed"
            {
                tokens = usage(&v["usage"]);
            }
        }
        Ok(Reply {
            data: serde_json::from_str(&bounded(fs::File::open(last)?)?)?,
            tokens,
        })
    } else {
        let v: Value = serde_json::from_str(events)?;
        ensure!(v["is_error"] != true, "Claude could not complete this step");
        let data = match v.get("structured_output") {
            Some(obj) if obj.is_object() => obj.clone(),
            _ => serde_json::from_str(
                v["result"]
                    .as_str()
                    .context("No structured Claude response")?,
            )?,
        };
        Ok(Reply {
            data,
            tokens: usage(&v["usage"]),
        })
    }
}

fn bounded(reader: impl Read) -> Result<String> {
    let mut buf = String::new();
    reader.take(4_000_001).read_to_string(&mut buf)?;
    ensure!(buf.len() <= 4_000_000, "Provider output too large");
    Ok(buf)
}
fn usage(v: &Value) -> Option<u64> {
    v["total_tokens"].as_u64().or_else(|| {
        v["input_tokens"]
            .as_u64()?
            .checked_add(v["output_tokens"].as_u64()?)
    })
}

/// An explicit, separately billed transport with no tools or local provider
/// process. Missing credentials must never downgrade to the CLI.
fn api(n: &Node, model: &str, prompt: &str, schema: Value) -> Result<Reply> {
    ensure!(
        !model.trim().is_empty(),
        "Select a preset with an API model"
    );
    let client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(n.options.limit().into()))
        .build()?;
    let env =
        |key: &str| std::env::var(key).with_context(|| format!("Set {key} for tool-free API runs"));
    let (request, body) = match n.provider {
        Provider::Codex => (
            client
                .post("https://api.openai.com/v1/responses")
                .bearer_auth(env("OPENAI_API_KEY")?),
            json!({"model":model,"store":false,"input":prompt,"text":{"format":{"type":"json_schema","name":"workflow","strict":true,"schema":schema}}}),
        ),
        Provider::Claude => (
            client
                .post("https://api.anthropic.com/v1/messages")
                .header("x-api-key", env("ANTHROPIC_API_KEY")?)
                .header("anthropic-version", "2023-06-01"),
            json!({"model":model,"max_tokens":8192,"messages":[{"role":"user","content":prompt}],"output_config":{"format":{"type":"json_schema","schema":schema}}}),
        ),
        _ => bail!("Unsupported API provider"),
    };
    let response = request
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()?
        .error_for_status()?;
    let v: Value = serde_json::from_str(&bounded(response)?)?;
    let result = if n.provider == Provider::Claude {
        v["content"][0]["text"].as_str()
    } else {
        v["output"]
            .as_array()
            .and_then(|a| a.iter().find(|x| x["type"] == "message"))
            .and_then(|m| m["content"][0]["text"].as_str())
    }
    .context("The model did not return a result")?;
    Ok(Reply {
        data: serde_json::from_str(result)?,
        tokens: usage(&v["usage"]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn structured_responses_and_usage_are_read_without_provider_calls() -> Result<()> {
        let d = tempfile::tempdir()?;
        let last = d.path().join("last");
        let data = json!({"brief":"demo","checks":["test"]});
        fs::write(&last, data.to_string())?;
        let events = json!({"type":"turn.completed","usage":{"input_tokens":3,"output_tokens":2}})
            .to_string();
        let reply = parse_cli(Provider::Codex, &events, &last)?;
        assert_eq!(reply.tokens, Some(5));
        assert_eq!(reply.data, data);
        let claude = json!({"structured_output":data,"usage":{"total_tokens":9}});
        let reply = parse_cli(Provider::Claude, &claude.to_string(), &last)?;
        assert_eq!(reply.data, data);
        assert_eq!(reply.tokens, Some(9));
        assert!(parse_cli(Provider::Claude, r#"{"is_error":true}"#, &last).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn isolated_cli_receives_input_on_stdin_and_returns_one_response() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let program = dir.path().join("fake-provider");
        fs::write(
            &program,
            r#"#!/bin/sh
set -eu
test "$(cat)" = "private task"
test -f output.json
if env | grep -Eq '^(FORKYARD_|AGENCY_)'; then exit 1; fi
case "$1" in
  exec)
    while test "$1" != "--output-last-message"; do shift; done
    echo '{"result":"codex reply"}' > "$2"
    echo '{"type":"turn.completed","usage":{"input_tokens":4,"output_tokens":2}}'
    ;;
  -p)
    echo '{"structured_output":{"result":"claude reply"},"usage":{"total_tokens":6}}'
    ;;
  *) exit 2;;
esac
"#,
        )?;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700))?;
        let mut node = Node::new(1, Kind::Agent, "Test", 0, 0);
        node.options.mode = Mode::Lightweight;
        for (provider, expected) in [
            (Provider::Codex, "codex reply"),
            (Provider::Claude, "claude reply"),
        ] {
            node.provider = provider;
            let reply = cli(
                &node,
                "model",
                "private task",
                &AtomicBool::new(false),
                node.options.output_schema()?,
                program.clone().into_os_string(),
            )?;
            assert_eq!(node.options.result(&reply.data)?, expected);
            assert_eq!(reply.tokens, Some(6));
        }
        Ok(())
    }
}

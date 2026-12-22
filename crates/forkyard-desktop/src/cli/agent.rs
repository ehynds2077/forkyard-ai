//! `forkyard COMMAND`: what an agent can ask of Forkyard, run from its shell.
//!
//! Each command is one entry in `forkyard_protocol::tools::commands`, so its name,
//! options and help come from the same definition Forkyard checks the request
//! against. The request goes over the session's control channel with the
//! credentials Forkyard put in the agent's environment; Forkyard decides from
//! those, not from anything said here, what the caller may do.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value, json};

const ROLES: [&str; 3] = ["worker", "manager", "integrator"];

pub fn handle_cli(arguments: &[String]) -> Result<bool> {
    let Some(name) = arguments.first() else {
        return Ok(false);
    };
    if name == "commands" {
        ensure!(arguments.len() == 1, "Usage: forkyard commands");
        println!("{}", list(&role()));
        return Ok(true);
    }
    let Some(command) = find(name) else {
        return Ok(false);
    };
    let rest = &arguments[1..];
    if rest.iter().any(|a| a == "--help" || a == "-h") {
        println!("{}", usage(&command));
        return Ok(true);
    }
    let (Ok(address), Ok(token)) = (
        std::env::var("FORKYARD_CONTROL_ADDR"),
        std::env::var("FORKYARD_CONTROL_TOKEN"),
    ) else {
        bail!("`forkyard {name}` runs in the shell of an agent inside a Forkyard session");
    };
    println!("{}", run(&command, rest, &address, &token)?);
    Ok(true)
}

/// Check the arguments, ask Forkyard, and return what to print: JSON, so the
/// agent and Forkyard's own reading of the conversation can both take it apart.
fn run(command: &Value, arguments: &[String], address: &str, token: &str) -> Result<String> {
    let request = parse(command, arguments)?;
    let tool = command["name"].as_str().unwrap_or_default();
    let result = forkyard_protocol::tools::control_request(address, token, tool, request).map_err(|error| {
        // Forkyard's own refusals pass through; only a failed connection gets advice.
        if error.downcast_ref::<std::io::Error>().is_some() {
            error.context(format!(
                "`forkyard {}` could not reach Forkyard. If this shell is sandboxed, run the command again outside the sandbox",
                command_name(command)
            ))
        } else {
            error
        }
    })?;
    Ok(serde_json::to_string_pretty(&result).unwrap_or_else(|_| result.to_string()))
}

/// The kind of session this shell belongs to. Only decides what `commands`
/// lists: Forkyard checks each request against the caller's real role.
fn role() -> String {
    std::env::var("FORKYARD_ROLE")
        .ok()
        .filter(|role| ROLES.contains(&role.as_str()))
        .unwrap_or_else(|| "worker".into())
}

use forkyard_protocol::tools::command_name;

fn find(name: &str) -> Option<Value> {
    ROLES
        .iter()
        .flat_map(|role| forkyard_protocol::tools::commands(role))
        .find(|command| command_name(command) == name)
}

fn properties(command: &Value) -> Map<String, Value> {
    command["inputSchema"]["properties"]
        .as_object()
        .cloned()
        .unwrap_or_default()
}

fn required(command: &Value) -> Vec<String> {
    command["inputSchema"]["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|name| name.as_str().map(str::to_owned))
        .collect()
}

fn list(role: &str) -> String {
    let commands = forkyard_protocol::tools::commands(role);
    let mut text =
        "Forkyard commands. Run `forkyard COMMAND --help` for a command's options.\n".to_owned();
    for command in commands {
        let description = command["description"].as_str().unwrap_or_default();
        let first = description.split_inclusive(". ").next().unwrap_or_default();
        text.push_str(&format!(
            "\n  {}\n      {}",
            synopsis(&command),
            first.trim()
        ));
    }
    text.push_str("\n\nAlso: `forkyard merge-queue --help` and `forkyard guide`.");
    text
}

/// The command with its required values in order, then its options.
fn synopsis(command: &Value) -> String {
    let required = required(command);
    let mut text = command_name(command);
    for name in &required {
        text.push_str(&format!(" {}", name.to_uppercase()));
    }
    for name in properties(command).keys() {
        if !required.contains(name) {
            text.push_str(&format!(" [--{} VALUE]", name.replace('_', "-")));
        }
    }
    text
}

fn usage(command: &Value) -> String {
    let required = required(command);
    let mut text = format!(
        "Usage: forkyard {}\n\n{}",
        synopsis(command),
        command["description"].as_str().unwrap_or_default()
    );
    let properties = properties(command);
    if !properties.is_empty() {
        text.push_str("\n\nValues may be given in order or by name:");
    }
    for (name, schema) in &properties {
        let kind = match schema["type"].as_str() {
            Some("object") => "JSON object".to_owned(),
            Some(kind) => match schema["enum"].as_array() {
                Some(choices) => choices
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("|"),
                None => kind.to_owned(),
            },
            None => "value".to_owned(),
        };
        text.push_str(&format!(
            "\n  --{} {}{}",
            name.replace('_', "-"),
            kind,
            if required.contains(name) {
                " (required)"
            } else {
                ""
            }
        ));
    }
    text
}

/// Build the request from `VALUE... [--name VALUE]...`. Values without a name
/// fill the required ones in order.
fn parse(command: &Value, arguments: &[String]) -> Result<Value> {
    let properties = properties(command);
    let required = required(command);
    let help = || format!("\n\n{}", usage(command));
    let mut request = Map::new();
    let mut unnamed = Vec::new();
    let mut iter = arguments.iter().peekable();
    while let Some(argument) = iter.next() {
        let Some(flag) = argument.strip_prefix("--").filter(|flag| !flag.is_empty()) else {
            unnamed.push(argument.as_str());
            continue;
        };
        let (flag, inline) = match flag.split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None => (flag, None),
        };
        let name = flag.replace('-', "_");
        let schema = properties
            .get(&name)
            .with_context(|| format!("Unknown option --{flag}{}", help()))?;
        let boolean = schema["type"] == "boolean";
        let text = match inline {
            Some(value) => value,
            // `--flag` alone means true.
            None if boolean && iter.peek().is_none_or(|next| next.starts_with("--")) => "true",
            None => iter
                .next()
                .with_context(|| format!("--{flag} needs a value{}", help()))?,
        };
        ensure!(
            request.insert(name, value(schema, text, flag)?).is_none(),
            "--{flag} was given twice"
        );
    }
    let mut unnamed = unnamed.into_iter();
    for name in &required {
        if !request.contains_key(name) {
            let text = unnamed
                .next()
                .with_context(|| format!("Missing {}{}", name.to_uppercase(), help()))?;
            request.insert(name.clone(), value(&properties[name], text, name)?);
        }
    }
    if let Some(extra) = unnamed.next() {
        bail!(
            "Unexpected {extra:?}. Quote a value that contains spaces{}",
            help()
        );
    }
    Ok(Value::Object(request))
}

fn value(schema: &Value, text: &str, name: &str) -> Result<Value> {
    Ok(match schema["type"].as_str() {
        Some("boolean") => json!(
            text.parse::<bool>()
                .with_context(|| format!("{name} is true or false, not {text:?}"))?
        ),
        Some("integer") => json!(
            text.parse::<i64>()
                .with_context(|| format!("{name} is a whole number, not {text:?}"))?
        ),
        Some("object") => {
            let value: Value = serde_json::from_str(text)
                .with_context(|| format!("{name} is a JSON object, not {text:?}"))?;
            ensure!(value.is_object(), "{name} is a JSON object, not {text:?}");
            value
        }
        _ => json!(text),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(arguments: &[&str]) -> Vec<String> {
        arguments.iter().map(|a| a.to_string()).collect()
    }

    fn request(name: &str, arguments: &[&str]) -> Result<Value> {
        parse(&find(name).unwrap(), &strings(arguments))
    }

    /// The whole path an agent's command takes: shell arguments, the
    /// session's credentials, Forkyard's control server, and the printed reply.
    #[test]
    fn a_command_reaches_forkyard_as_the_calling_session_and_prints_its_reply() {
        let server =
            forkyard_session_host::ControlServer::start(std::sync::Arc::new(|| {})).unwrap();
        let session = uuid::Uuid::new_v4();
        let token = server.authorize(session);
        let address = server.address.clone();
        let forkyard = std::thread::spawn(move || {
            let mut seen = vec![];
            for call in server.calls.iter().take(2) {
                seen.push((call.actor, call.tool.clone(), call.arguments.clone()));
                let reply = match call.tool.as_str() {
                    "ask_user" => Ok(json!({"question_id": "q1", "status": "forwarded"})),
                    _ => Err("Naming is closed".to_owned()),
                };
                call.reply.send(reply).unwrap();
            }
            // Handed back so the server outlives the calls it answered.
            (seen, server)
        });
        let ask = find("ask-user").unwrap();
        let printed = run(&ask, &strings(&["Keep the cache?"]), &address, &token).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&printed).unwrap(),
            json!({"question_id": "q1", "status": "forwarded"})
        );
        // Forkyard's refusal is the command's error.
        let rename = find("rename-session").unwrap();
        let error = run(&rename, &strings(&["Cache"]), &address, &token).unwrap_err();
        assert_eq!(format!("{error:#}"), "Naming is closed");
        let (seen, _server) = forkyard.join().unwrap();
        assert_eq!(
            seen,
            vec![
                (
                    session,
                    "ask_user".into(),
                    json!({"question": "Keep the cache?"})
                ),
                (session, "rename_session".into(), json!({"title": "Cache"})),
            ]
        );
        // Bad arguments never reach Forkyard, a stranger is turned away, and an
        // unreachable Forkyard says what to try.
        assert!(run(&ask, &[], &address, &token).is_err());
        let error = run(&ask, &strings(&["Hi"]), &address, "not-a-token").unwrap_err();
        assert!(
            format!("{error:#}").contains("Invalid or expired"),
            "{error:#}"
        );
        let error = run(&ask, &strings(&["Hi"]), "127.0.0.1:1", &token).unwrap_err();
        assert!(
            format!("{error:#}").contains("outside the sandbox"),
            "{error:#}"
        );
    }

    #[test]
    fn every_command_of_every_role_has_a_shell_name_and_usage() {
        for role in ROLES {
            let listed = list(role);
            for command in forkyard_protocol::tools::commands(role) {
                let name = command_name(&command);
                assert!(!name.contains('_') && find(&name).is_some(), "{name}");
                assert!(listed.contains(&format!("\n  {name}")), "{role}: {name}");
                assert!(usage(&command).starts_with(&format!("Usage: forkyard {name}")));
                // A command name must never shadow Forkyard's other commands.
                assert!(!["commands", "guide", "merge-queue", "dev", "open"].contains(&&*name));
            }
        }
        assert!(list("worker").contains("ask-user QUESTION"));
        assert!(!list("worker").contains("create-session"));
        assert!(list("manager").contains("create-session"));
        assert!(list("integrator").contains("claim-merge"));
        assert!(find("guide").is_none() && find("ask_user").is_none());
    }

    #[test]
    fn values_are_given_in_order_or_by_name_with_their_types() {
        assert_eq!(
            request("ask-user", &["Keep the cache?"]).unwrap(),
            json!({"question": "Keep the cache?"})
        );
        assert_eq!(
            request("ask-user", &["--question=Keep --it?"]).unwrap(),
            json!({"question": "Keep --it?"})
        );
        assert_eq!(request("list-activity", &[]).unwrap(), json!({}));
        assert_eq!(
            request(
                "read-subsession-message",
                &["--wait-seconds", "10", "--session-id", "abc"]
            )
            .unwrap(),
            json!({"wait_seconds": 10, "session_id": "abc"})
        );
        assert_eq!(
            request(
                "finish-merge",
                &["7d3f", "--resolved", "--summary", "Kept both sides"]
            )
            .unwrap(),
            json!({"id": "7d3f", "resolved": true, "summary": "Kept both sides"})
        );
        assert_eq!(
            request("finish-merge", &["7d3f", "false", "Cannot fix safely"]).unwrap(),
            json!({"id": "7d3f", "resolved": false, "summary": "Cannot fix safely"})
        );
        assert_eq!(
            request(
                "create-session",
                &[
                    "p1",
                    "Fix login",
                    "Fix the login bug",
                    "codex",
                    "--isolated",
                    "--model-options",
                    r#"{"model":"gpt"}"#
                ]
            )
            .unwrap(),
            json!({"project_id": "p1", "title": "Fix login", "prompt": "Fix the login bug",
                "provider": "codex", "isolated": true, "model_options": {"model": "gpt"}})
        );
    }

    #[test]
    fn mistakes_are_explained_with_the_commands_usage() {
        for (name, arguments, problem) in [
            ("ask-user", vec![], "Missing QUESTION"),
            ("ask-user", vec!["Keep", "it?"], "Quote a value"),
            ("ask-user", vec!["--nope", "x"], "Unknown option --nope"),
            (
                "ask-user",
                vec!["a", "--question", "b", "--question", "c"],
                "twice",
            ),
            ("rename-session", vec!["--title"], "needs a value"),
            ("finish-merge", vec!["id", "maybe", "s"], "true or false"),
            (
                "read-subsession-message",
                vec!["--wait-seconds", "soon"],
                "whole number",
            ),
            (
                "create-session",
                vec!["p", "t", "x", "codex", "--model-options", "[]"],
                "JSON object",
            ),
        ] {
            let error = format!("{:#}", request(name, &arguments).unwrap_err());
            assert!(error.contains(problem), "{name}: {error}");
        }
        let error = request("ask-user", &[]).unwrap_err().to_string();
        assert!(
            error.contains("Usage: forkyard ask-user QUESTION"),
            "{error}"
        );
        assert!(!handle_cli(&["nonsense".into()]).unwrap());
        assert!(!handle_cli(&[]).unwrap());
    }
}

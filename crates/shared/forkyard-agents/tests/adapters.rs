use forkyard_agents::*;
use forkyard_core::Provider;
use serde_json::json;

/// Agents run Forkyard's commands from their shell, so a launch offers no MCP
/// tools unless it asks for them, and always passes the shell its credentials.
#[test]
fn agents_get_forkyard_credentials_in_their_shell_and_mcp_tools_only_on_request() {
    let helper = std::path::Path::new("/fixture/forkyard");
    for provider in adapters().iter().map(|adapter| adapter.provider()) {
        let launch = |mcp: bool| {
            let directory = tempfile::tempdir().unwrap();
            let folders = vec![directory.path().to_path_buf()];
            let plan = adapter(provider)
                .launch(&LaunchContext {
                    session_id: uuid::Uuid::new_v4(),
                    folders: &folders,
                    prompt: "Task",
                    instructions: "Coordinate carefully",
                    resume_id: None,
                    imported_home: None,
                    helper,
                    session_state_directory: directory.path(),
                    session_directory: directory.path(),
                    control_address: "127.0.0.1:12345",
                    control_token: "session-capability",
                    manager: false,
                    mcp,
                    commands: &[],
                    model: None,
                })
                .unwrap();
            assert_eq!(
                plan.env
                    .get(std::ffi::OsStr::new("FORKYARD_CONTROL_ADDR"))
                    .unwrap(),
                "127.0.0.1:12345"
            );
            assert_eq!(
                plan.env
                    .get(std::ffi::OsStr::new("FORKYARD_CONTROL_TOKEN"))
                    .unwrap(),
                "session-capability"
            );
            // Everything the launch passes or writes that could name the server.
            let mut configured = format!("{:?} {:?}", plan.args, plan.env);
            for file in walk(directory.path()) {
                let text = std::fs::read_to_string(file).unwrap_or_default();
                // Pi's extension always carries the code; FORKYARD_MCP switches it on.
                if !text.contains("process.env.FORKYARD_MCP === '1'") {
                    configured.push_str(&text);
                }
            }
            configured.contains("--mcp")
                || configured.contains("FORKYARD_MCP")
                || configured.contains("mcp_servers.forkyard")
        };
        assert!(launch(true), "{provider:?} lost its MCP tools");
        assert!(!launch(false), "{provider:?} still offers MCP tools");
    }
}

/// Forkyard's commands are how an agent talks to Forkyard, so Claude Code is
/// launched allowed to run them, and nothing else, without asking.
#[test]
fn claude_may_run_exactly_forkyards_commands_without_asking() {
    let directory = tempfile::tempdir().unwrap();
    let folders = vec![directory.path().to_path_buf()];
    let commands = vec!["forkyard ask-user".to_owned(), "forkyard guide".to_owned()];
    let plan = adapter(Provider::Claude)
        .launch(&LaunchContext {
            session_id: uuid::Uuid::new_v4(),
            folders: &folders,
            prompt: "Task",
            instructions: "Coordinate carefully",
            resume_id: None,
            imported_home: None,
            helper: std::path::Path::new("/fixture/forkyard"),
            session_state_directory: directory.path(),
            session_directory: directory.path(),
            control_address: "127.0.0.1:12345",
            control_token: "session-capability",
            manager: false,
            mcp: false,
            commands: &commands,
            model: None,
        })
        .unwrap();
    let position = plan.args.iter().position(|a| a == "--settings").unwrap();
    let settings: serde_json::Value =
        serde_json::from_str(plan.args[position + 1].to_str().unwrap()).unwrap();
    assert_eq!(
        settings["permissions"],
        json!({"allow": ["Bash(forkyard ask-user *)", "Bash(forkyard guide *)"]})
    );
    // The same commands leave Claude Code's sandbox, if the user turned it
    // on, since a sandboxed command cannot reach Forkyard's local port.
    assert_eq!(
        settings["sandbox"],
        json!({"excludedCommands": ["forkyard ask-user *", "forkyard guide *"]})
    );
    assert!(settings["hooks"].is_object());
    // The session stays in Forkyard's terminal.
    assert_eq!(settings["disableAgentView"], true);

    // Scoping a server off adds to those settings and passes no second set.
    let mut scoped = plan.clone();
    let servers = [("figma", false), ("blender", true)].into();
    adapter(Provider::Claude)
        .scope_mcp_servers(&mut scoped, &servers)
        .unwrap();
    assert_eq!(scoped.args.len(), plan.args.len());
    let mut expected = settings;
    expected["deniedMcpServers"] = json!([{"serverName": "figma"}]);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(scoped.args[position + 1].to_str().unwrap())
            .unwrap(),
        expected
    );
}

/// Codex is told only about servers its own config defines, in the home the
/// launch uses, because it refuses to start when told about any other.
#[test]
fn codex_is_told_about_the_servers_in_the_home_it_is_launched_with() {
    let home = tempfile::tempdir().unwrap();
    let servers = [("figma", false), ("blender", true)].into();
    let scoped = |config: Option<&str>| {
        match config {
            Some(config) => std::fs::write(home.path().join("config.toml"), config).unwrap(),
            None => drop(std::fs::remove_file(home.path().join("config.toml"))),
        }
        let mut plan = terminal_plan(Provider::Codex, home.path(), "Work");
        plan.env.insert("CODEX_HOME".into(), home.path().into());
        let prompt = plan.args.clone();
        adapter(Provider::Codex)
            .scope_mcp_servers(&mut plan, &servers)
            .unwrap();
        assert!(plan.args.ends_with(&prompt));
        let told = &plan.args[..plan.args.len() - prompt.len()];
        told.iter()
            .map(|arg| arg.to_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        scoped(Some(
            "model = \"one\"\n[mcp_servers.figma]\nurl = \"https://example.invalid/mcp\"\n\
             [mcp_servers.blender]\ncommand = \"blender-mcp\"\n[mcp_servers.blender.env]\nA = \"b\"\n"
        )),
        [
            "-c",
            "mcp_servers.blender.enabled=true",
            "-c",
            "mcp_servers.figma.enabled=false"
        ]
    );
    assert_eq!(
        scoped(Some("[mcp_servers.figma]\ncommand = \"figma\"\n")),
        ["-c", "mcp_servers.figma.enabled=false"]
    );
    // No config, one Forkyard cannot read, or one with no servers: nothing is said.
    for config in [None, Some("not = [toml"), Some("model = \"one\"\n")] {
        assert_eq!(scoped(config), [""; 0]);
    }
    let unsafe_name = [("a.b", false)].into();
    let mut plan = terminal_plan(Provider::Codex, home.path(), "Work");
    plan.env.insert("CODEX_HOME".into(), home.path().into());
    assert!(
        adapter(Provider::Codex)
            .scope_mcp_servers(&mut plan, &unsafe_name)
            .is_err()
    );
}

/// A chosen model and effort reach each CLI as its own options, ahead of the
/// prompt, and on a resume too. An agent that takes none is launched as before.
#[test]
fn a_chosen_model_and_effort_reach_claude_and_codex_as_their_own_options() {
    let directory = tempfile::tempdir().unwrap();
    let folders = vec![directory.path().to_path_buf()];
    let options = forkyard_core::ModelOptions {
        model: Some("fable".into()),
        reasoning_effort: Some("xhigh".into()),
    };
    let context = LaunchContext {
        session_id: uuid::Uuid::new_v4(),
        folders: &folders,
        prompt: "--model is a word in this task",
        instructions: "Coordinate carefully",
        resume_id: None,
        imported_home: None,
        helper: std::path::Path::new("/fixture/forkyard"),
        session_state_directory: directory.path(),
        session_directory: directory.path(),
        control_address: "127.0.0.1:12345",
        control_token: "session-capability",
        manager: false,
        mcp: false,
        commands: &[],
        model: Some(&options),
    };
    let pair = |args: &[std::ffi::OsString], first: &str, second: &str| {
        args.windows(2)
            .position(|pair| pair[0] == first && pair[1] == second)
    };
    for resume_id in [None, Some("saved-conversation")] {
        let context = LaunchContext {
            resume_id,
            ..context
        };
        let claude = adapter(Provider::Claude).launch(&context).unwrap().args;
        let prompt = claude.iter().position(|arg| arg == "--").unwrap();
        assert!(pair(&claude, "--model", "fable").unwrap() < prompt);
        assert!(pair(&claude, "--effort", "xhigh").unwrap() < prompt);
        assert_eq!(claude.len(), prompt + 2);

        let codex = adapter(Provider::Codex).launch(&context).unwrap().args;
        assert!(pair(&codex, "-c", r#"model="fable""#).is_some());
        assert!(pair(&codex, "-c", r#"model_reasoning_effort="xhigh""#).is_some());
    }
    let only_effort = forkyard_core::ModelOptions {
        model: None,
        reasoning_effort: Some("low".into()),
    };
    let claude = adapter(Provider::Claude)
        .launch(&LaunchContext {
            model: Some(&only_effort),
            ..context
        })
        .unwrap()
        .args;
    assert!(pair(&claude, "--effort", "low").is_some());
    assert!(!claude.iter().any(|arg| arg == "--model"));
    for provider in adapters().iter().map(|adapter| adapter.provider()) {
        let takes = adapter(provider).takes_model_options();
        assert_eq!(
            takes,
            matches!(provider, Provider::Claude | Provider::Codex)
        );
        let chosen = adapter(provider).launch(&context).unwrap().args;
        let plain = adapter(provider)
            .launch(&LaunchContext {
                model: None,
                ..context
            })
            .unwrap()
            .args;
        assert_eq!(chosen != plain, takes, "{provider:?}");
    }
}

fn walk(folder: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = vec![];
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(walk(&path));
        } else {
            files.push(path);
        }
    }
    files
}

#[test]
fn providers_keep_prompts_as_data_and_observation_credentials_out_of_arguments() {
    let directory = tempfile::tempdir().unwrap();
    let folders = vec![directory.path().to_path_buf()];
    let helper = directory.path().join("Agent App").join(if cfg!(windows) {
        "forkyard.exe"
    } else {
        "forkyard"
    });
    for provider in adapters().iter().map(|adapter| adapter.provider()) {
        let id = uuid::Uuid::new_v4();
        let context = LaunchContext {
            session_id: id,
            folders: &folders,
            prompt: "Fix spaces; $(not-a-shell-command)",
            instructions: "Coordinate carefully",
            resume_id: None,
            imported_home: None,
            helper: &helper,
            session_state_directory: directory.path(),
            session_directory: directory.path(),
            control_address: "127.0.0.1:12345",
            control_token: "private-capability-token",
            manager: false,
            mcp: true,
            commands: &[],
            model: None,
        };
        let plan = adapter(provider).launch(&context).unwrap();
        let blank = adapter(provider)
            .launch(&LaunchContext {
                prompt: "",
                ..context
            })
            .unwrap();
        // The only difference is the prompt flag/terminator and the user task.
        // Starting interactively must not submit a synthetic conversation turn.
        if provider != Provider::Codex {
            assert_eq!(blank.args, plan.args[..plan.args.len() - 2]);
        } else {
            assert_eq!(blank.args, plan.args);
            assert_eq!(
                blank.transport,
                Transport::CodexTui {
                    prompt: String::new(),
                    resume_id: None
                }
            );
        }
        let resumed = adapter(provider)
            .launch(&LaunchContext {
                prompt: "",
                resume_id: Some("saved-conversation"),
                imported_home: adapter(provider).conversations().map(|_| directory.path()),
                ..context
            })
            .unwrap();
        if let Some(store) = adapter(provider).conversations() {
            assert_eq!(
                resumed.env[std::ffi::OsStr::new(store.variable)],
                directory.path().as_os_str()
            );
        }
        if provider == Provider::Claude {
            assert!(
                resumed
                    .args
                    .windows(2)
                    .any(|pair| pair[0] == "--resume" && pair[1] == "saved-conversation")
            );
            assert!(!resumed.args.iter().any(|arg| arg == "--session-id"));
        }
        if provider == Provider::Codex {
            assert_eq!(
                resumed.transport,
                Transport::CodexTui {
                    prompt: String::new(),
                    resume_id: Some("saved-conversation".into())
                }
            );
        } else {
            assert!(resumed.args.iter().any(|arg| arg == "saved-conversation"));
        }
        assert!(
            !resumed
                .args
                .iter()
                .any(|arg| arg == context.prompt || arg == "--prompt" || arg == "--")
        );
        if provider == Provider::Codex {
            assert_eq!(
                plan.transport,
                Transport::CodexTui {
                    prompt: context.prompt.into(),
                    resume_id: None
                }
            );
            assert!(
                !plan
                    .args
                    .iter()
                    .any(|arg| arg.to_string_lossy().starts_with("hooks."))
            );
            assert!(
                plan.args
                    .iter()
                    .any(|arg| arg == "features.default_mode_request_user_input=true")
            );
        } else {
            assert_eq!(plan.transport, Transport::Pty);
            assert!(plan.args.iter().any(|arg| arg == context.prompt));
        }
        assert!(
            !plan
                .args
                .iter()
                .any(|arg| arg.to_string_lossy().contains(context.control_token))
        );
        assert!(
            !plan
                .args
                .iter()
                .any(|arg| arg.to_string_lossy().contains("dangerously"))
        );
        if provider == Provider::Codex {
            for pair in plan.args.windows(2).filter(|pair| pair[0] == "-c") {
                let _: toml::Value = toml::from_str(&pair[1].to_string_lossy()).unwrap();
            }
        }
        if provider == Provider::Claude {
            let config: serde_json::Value =
                serde_json::from_slice(&std::fs::read(directory.path().join("mcp.json")).unwrap())
                    .unwrap();
            assert_eq!(
                config["mcpServers"]["forkyard"]["env"]["FORKYARD_CONTROL_TOKEN"],
                context.control_token
            );
        }
    }
}

#[test]
fn native_hooks_normalize_tool_calls_without_confusing_completion_with_integration() {
    for provider in [Provider::Codex, Provider::Claude] {
        let raw = json!({"hook_event_name":"PreToolUse","tool_use_id":"call_1","tool_name":"Read","tool_input":{"path":"src/main.rs"}});
        assert!(
            matches!(&decode_hook(provider,&raw)[0],AgentEventKind::ToolStarted {id,name,..} if id=="call_1"&&name=="Read")
        );
        let raw = json!({"hook_event_name":"Stop","last_assistant_message":"Finished reading"});
        assert!(matches!(
            &decode_hook(provider, &raw)[0],
            AgentEventKind::TurnFinished { .. }
        ));
    }
}

#[test]
fn provider_transcripts_supply_actual_message_roles() {
    let codex = json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"The tests pass."}]}});
    let claude = json!({"type":"assistant","uuid":"msg-1","message":{"role":"assistant","content":[{"type":"text","text":"The tests pass."}]}});
    for (provider, value) in [(Provider::Codex, codex), (Provider::Claude, claude)] {
        assert!(
            matches!(&decode_transcript(provider,&value,"source")[0],AgentEventKind::Message {role:MessageRole::Assistant,text,..} if text=="The tests pass.")
        );
    }
    let tool_result = json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"not a user message"}]}});
    assert!(decode_transcript(Provider::Claude, &tool_result, "source").is_empty());
}

#[test]
fn opencode_preserves_user_roles_and_tool_status() {
    let event = json!({"type":"message.part.updated","forkyard_role":"user","properties":{"part":{"type":"text","id":"part1","text":"Fix this"}}});
    assert!(matches!(
        &decode_hook(Provider::OpenCode, &event)[0],
        AgentEventKind::Message {
            role: MessageRole::User,
            ..
        }
    ));
    let event = json!({"type":"message.part.updated","properties":{"part":{"type":"tool","callID":"call1","tool":"bash","state":{"status":"error","error":"command failed"}}}});
    assert!(matches!(
        &decode_hook(Provider::OpenCode, &event)[0],
        AgentEventKind::ToolFinished { success: false, .. }
    ));
}

#[test]
fn pi_lifecycle_waits_for_settlement_and_preserves_tool_failures() {
    let provider = Provider::Pi;
    let directory = tempfile::tempdir().unwrap();
    let transcript = directory.path().join("pi-conversation.jsonl");
    let started = json!({"type":"session_start","session_file":transcript});
    assert!(
        matches!(&decode_hook(provider, &started)[0], AgentEventKind::SessionStarted { provider_session_id, transcript: Some(path) } if provider_session_id == path && path == &transcript.to_string_lossy())
    );
    assert!(matches!(
        &decode_hook(provider, &json!({"type":"session_start"}))[0],
        AgentEventKind::Error { .. }
    ));
    assert!(matches!(
        &decode_hook(provider, &json!({"type":"agent_start"}))[0],
        AgentEventKind::TurnStarted
    ));
    let streamed = json!({"type":"message_update","forkyardMessageId":"pi-stream:1","assistantMessageEvent":{"type":"text_delta","delta":"Hello"}});
    assert!(matches!(
        &decode_hook(provider, &streamed)[0],
        AgentEventKind::Message { id, role: MessageRole::Assistant, text, append: true }
            if id == "pi-stream:1" && text == "Hello"
    ));
    assert!(decode_hook(provider, &json!({"type":"message_update","forkyardMessageId":"pi-stream:1","assistantMessageEvent":{"type":"thinking_delta","delta":"hidden"}})).is_empty());
    for intermediate in ["turn_end", "agent_end", "auto_retry_start", "future_event"] {
        assert!(decode_hook(provider, &json!({"type":intermediate})).is_empty());
    }
    assert!(matches!(
        &decode_hook(provider, &json!({"type":"agent_settled"}))[0],
        AgentEventKind::TurnFinished { .. }
    ));
    assert!(
        matches!(&decode_hook(provider, &json!({"type":"tool_execution_start","toolCallId":"t1","toolName":"bash","args":{"command":"cargo test"}}))[0], AgentEventKind::ToolStarted { id, name, input } if id == "t1" && name == "bash" && input["command"] == "cargo test")
    );
    assert!(
        matches!(&decode_hook(provider, &json!({"type":"tool_execution_update","toolCallId":"t1","partialResult":{"content":[{"type":"text","text":"running"}]}}))[0], AgentEventKind::ToolOutput { id, output } if id == "t1" && output == "running")
    );
    for success in [true, false] {
        assert!(
            matches!(&decode_hook(provider, &json!({"type":"tool_execution_end","toolCallId":"t1","isError":!success,"result":{"content":[]}}))[0], AgentEventKind::ToolFinished { id, success: actual, .. } if id == "t1" && *actual == success)
        );
    }
    assert!(
        matches!(&decode_hook(provider, &json!({"type":"ui_prompt_start","title":"Allow command?"}))[0], AgentEventKind::NeedsInput { reason } if reason.contains("Allow command?"))
    );
    assert!(matches!(
        &decode_hook(provider, &json!({"type":"ui_prompt_end","is_idle":false}))[0],
        AgentEventKind::TurnStarted
    ));
    assert!(matches!(
        &decode_hook(provider, &json!({"type":"ui_prompt_end","is_idle":true}))[0],
        AgentEventKind::TurnFinished { .. }
    ));
    assert!(
        matches!(&decode_hook(provider, &json!({"type":"message_end","message":{"stopReason":"error","errorMessage":"Rate limited"}}))[0], AgentEventKind::Error { message } if message == "Rate limited")
    );
}

#[test]
fn pi_transcript_keeps_entry_ids_and_only_user_and_assistant_text() {
    for (role, expected) in [
        ("user", MessageRole::User),
        ("assistant", MessageRole::Assistant),
    ] {
        let raw = json!({"type":"message","id":"entry-1","message":{"role":role,"content":[{"type":"thinking","thinking":"private"},{"type":"text","text":"Visible"},{"type":"toolCall","name":"bash"}]}});
        assert!(
            matches!(&decode_transcript(Provider::Pi, &raw, "file:offset")[0], AgentEventKind::Message { id, role, text, append: false } if id == "entry-1" && *role == expected && text == "Visible")
        );
    }
    for raw in [
        json!({"type":"message","message":{"role":"toolResult","content":[{"type":"text","text":"tool output"}]}}),
        json!({"type":"message","message":{"role":"system","content":"instructions"}}),
        json!({"type":"compaction","summary":"summary"}),
    ] {
        assert!(decode_transcript(Provider::Pi, &raw, "file:offset").is_empty());
    }
}

#[test]
fn antigravity_configures_a_stable_workspace_and_a_fresh_hook_inbox_on_resume() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("Project");
    let extra = directory.path().join("Additional project");
    let folders = [project.clone(), extra.clone()];
    let state = directory.path().join("Forkyard session");
    let first_run = state.join("runs/first");
    let next_run = state.join("runs/next");
    let helper = directory.path().join("Forkyard helper");
    let context = LaunchContext {
        session_id: uuid::Uuid::new_v4(),
        folders: &folders,
        prompt: "--literal prompt",
        instructions: "Use Forkyard's worker tools.",
        resume_id: None,
        imported_home: None,
        helper: &helper,
        session_state_directory: &state,
        session_directory: &first_run,
        control_address: "127.0.0.1:12345",
        control_token: "session-capability",
        manager: false,
        mcp: true,
        commands: &[],
        model: None,
    };
    let adapter = adapter(Provider::Antigravity);
    let first = adapter.launch(&context).unwrap();
    let config_root = state.join("antigravity");
    assert_eq!(first.cwd, project);
    assert_eq!(
        &first.args[..4],
        &[
            "--add-dir".into(),
            extra.into_os_string(),
            "--add-dir".into(),
            config_root.clone().into_os_string(),
        ]
    );
    assert_eq!(first.args[4], "--prompt-interactive");
    assert_eq!(first.args[5], context.prompt);
    let next = adapter
        .launch(&LaunchContext {
            prompt: "",
            instructions: "Use Forkyard's updated worker instructions.",
            resume_id: Some("saved-conversation"),
            session_directory: &next_run,
            ..context
        })
        .unwrap();
    assert_eq!(&first.args[..4], &next.args[..4]);
    assert_eq!(next.args[4], "--conversation");
    assert_eq!(next.args[5], "saved-conversation");
    assert_eq!(
        next.env
            .get(std::ffi::OsStr::new("FORKYARD_HOOK_DIR"))
            .unwrap(),
        next_run.join("inbox").as_os_str()
    );
    let config = config_root.join(".agents");
    let rules = std::fs::read_to_string(config.join("rules/forkyard-session.md")).unwrap();
    assert!(rules.starts_with(
        "---\ntrigger: always_on\n---\nUse Forkyard's updated worker instructions.\n"
    ));
    let hooks: serde_json::Value =
        serde_json::from_slice(&std::fs::read(config.join("hooks.json")).unwrap()).unwrap();
    let group = &hooks["forkyard-session"];
    assert_eq!(group["SessionStart"][0]["type"], "command");
    assert_eq!(group["PreToolUse"][0]["matcher"], "*");
    assert!(
        group["PreToolUse"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .ends_with(" --hook --antigravity-pre-tool")
    );
    assert!(
        group["Stop"][0]["command"]
            .as_str()
            .unwrap()
            .ends_with(" --hook")
    );
    let mcp = std::fs::read_to_string(config.join("mcp_config.json")).unwrap();
    assert!(!mcp.contains(context.control_token));
    let mcp: serde_json::Value = serde_json::from_str(&mcp).unwrap();
    let server = &mcp["mcpServers"]["forkyard"];
    assert_eq!(server["command"], json!(helper));
    assert_eq!(server["args"], json!(["--mcp"]));
    assert_eq!(server["tools"]["rename_session"]["eager"], true);
}

#[test]
fn antigravity_hooks_track_identity_tools_and_only_settled_stops() {
    let provider = Provider::Antigravity;
    let directory = tempfile::tempdir().unwrap();
    let transcript = directory.path().join("transcript_full.jsonl");
    let invocation = json!({"hookEventName":"PreInvocation","conversationId":"saved-conversation","transcriptPath":transcript});
    assert!(matches!(decode_hook(provider, &invocation).as_slice(), [
        AgentEventKind::SessionStarted { provider_session_id, .. }, AgentEventKind::TurnStarted
    ] if provider_session_id == "saved-conversation"));
    assert_eq!(
        adapter(provider).transcript_path(&invocation),
        Some(transcript)
    );
    let pre_tool = json!({"hookEventName":"PreToolUse","toolCall":{"id":"call_42","name":"ask_question","args":{"questions":[]}}});
    assert!(matches!(decode_hook(provider, &pre_tool).as_slice(), [
        AgentEventKind::ToolStarted { id, name, .. }, AgentEventKind::NeedsInput { .. }
    ] if id == "call_42" && name == "ask_question"));
    for error in ["", "tool failed"] {
        let post_tool = json!({"hookEventName":"PostToolUse","toolCall":{"id":"call_42","name":"ask_question"},"error":error});
        assert!(matches!(decode_hook(provider, &post_tool).as_slice(), [
            AgentEventKind::ToolFinished { id, success, .. }
        ] if id == "call_42" && *success == error.is_empty()));
    }
    for payload in [
        json!({"hookEventName":"PreInvocation","invocationNum":1}),
        json!({"hookEventName":"PostInvocation"}),
        json!({"hookEventName":"Stop","fullyIdle":false}),
        json!({"hookEventName":"Stop","fullyIdle":true,"continuationActive":true}),
    ] {
        assert!(decode_hook(provider, &payload).is_empty());
    }
    let idle = json!({"hookEventName":"Stop","fullyIdle":true,"error":""});
    assert!(matches!(
        decode_hook(provider, &idle).as_slice(),
        [AgentEventKind::TurnFinished { .. }]
    ));
    let failure = json!({"hookEventName":"Stop","fullyIdle":true,"error":"model failed"});
    assert!(
        matches!(decode_hook(provider, &failure).as_slice(), [AgentEventKind::Error { message }] if message == "model failed")
    );
}

#[test]
fn antigravity_transcript_keeps_completed_visible_messages_by_step_index() {
    let provider = Provider::Antigravity;
    let source = "transcript:/test/transcript_full.jsonl:100";
    let user = json!({"step_index":3,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\nfirst line\n</USER_REQUEST>\nlast line\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\ntime\n</ADDITIONAL_METADATA>"});
    let reply = json!({"step_index":4,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"Visible","thinking":"private"});
    assert!(
        matches!(decode_transcript(provider, &user, source).as_slice(), [
        AgentEventKind::Message { id, role: MessageRole::User, text, append: false }
    ] if id.ends_with(":step:3") && text == "first line\n</USER_REQUEST>\nlast line")
    );
    assert!(
        matches!(decode_transcript(provider, &reply, source).as_slice(), [
        AgentEventKind::Message { id, role: MessageRole::Assistant, text, append: false }
    ] if id.ends_with(":step:4") && text == "Visible")
    );
    for raw in [
        json!({"source":"MODEL","type":"PLANNER_RESPONSE","status":"ACTIVE","content":"partial"}),
        json!({"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","thinking":"private"}),
        json!({"source":"SYSTEM_SDK","type":"SYSTEM_MESSAGE","status":"DONE","content":"injected"}),
        json!({"source":"MODEL","type":"RUN_COMMAND","status":"DONE","content":"tool output"}),
    ] {
        assert!(decode_transcript(provider, &raw, source).is_empty());
    }
}

#[test]
fn registry_providers_round_trip_without_changing_persisted_names() {
    let expected = ["codex", "claude", "opencode", "pi", "antigravity"];
    let actual: Vec<_> = adapters()
        .iter()
        .map(|adapter| serde_json::to_value(adapter.provider()).unwrap())
        .collect();
    assert_eq!(actual, expected.map(|name| json!(name)));
    for adapter in adapters() {
        let value = serde_json::to_value(adapter.provider()).unwrap();
        let provider: Provider = serde_json::from_value(value).unwrap();
        assert_eq!(
            forkyard_agents::adapter(provider).executable_name(),
            adapter.executable_name()
        );
        assert!(adapter.decode_hook(&json!({"unknown":"event"})).is_empty());
        assert!(
            adapter
                .decode_transcript(&json!({"unknown":"row"}), "source")
                .is_empty()
        );
    }
    assert_eq!(
        serde_json::from_str::<Provider>("\"open_code\"").unwrap(),
        Provider::OpenCode
    );
}

#[test]
fn transcript_discovery_is_owned_by_the_adapter_and_accepts_late_claude_hooks() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("transcript.jsonl");
    let raw = json!({"hook_event_name":"UserPromptSubmit", "transcript_path":path});
    assert_eq!(
        adapter(Provider::Claude).transcript_path(&raw),
        Some(path.clone())
    );
    assert_eq!(adapter(Provider::Pi).transcript_path(&raw), None);
    assert_eq!(
        adapter(Provider::Pi)
            .transcript_path(&json!({"type":"session_start", "session_file":path})),
        Some(path)
    );
}

#[test]
fn each_agent_answers_for_itself_what_the_app_would_otherwise_have_to_know() {
    for adapter in adapters() {
        assert!(!adapter.update_command().is_empty());
    }
    // Pi has no update command of its own: npm installs it again.
    let pi = adapter(Provider::Pi);
    assert!(pi.update_command().ends_with(pi.npm_packages()[0]));
    // Only Antigravity's tool hook waits for an answer.
    assert_eq!(
        forkyard_agents::hook_reply(Some("--antigravity-pre-tool")),
        r#"{"decision":"allow"}"#
    );
    assert_eq!(forkyard_agents::hook_reply(Some("--verbose")), "{}");
    assert_eq!(forkyard_agents::hook_reply(None), "{}");
    for adapter in adapters() {
        let codex = adapter.provider() == Provider::Codex;
        assert_eq!(adapter.attaches_pasted_images(), codex);
        assert_eq!(adapter.terminal_size_offset() < 0.0, codex);
    }
}

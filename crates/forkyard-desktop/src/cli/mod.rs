//! The `forkyard COMMAND` commands.
pub mod agent;
pub mod backend;
pub mod companion;
pub mod guide;
pub mod merge_queue;
pub mod open;
pub mod screenshot;

/// `forkyard --help`.
const HELP: &str = "Forkyard\n\n  forkyard dev [SOURCE_FOLDER]      Build and launch an isolated development preview\n  forkyard dev --hidden             The same, with no window: look at it with forkyard screenshot\n  forkyard guide [PAGE]             Read the guide Forkyard gives its agents\n  forkyard commands                 List what an agent can ask of Forkyard from its shell\n  forkyard open AGENT               Browse the sessions an agent saved, to import one\n  forkyard open AGENT SESSION_ID    Import a conversation into Forkyard\n  forkyard open AGENT --current     Import this conversation from inside the agent\n\nAfter importing a conversation, exit its original terminal and use Resume in Forkyard.\nRun `forkyard open` to see which agents it takes.";

/// Offers the arguments to each command in turn. Returns whether one ran.
pub fn handle_cli(arguments: &[String]) -> anyhow::Result<bool> {
    if matches!(arguments.first().map(String::as_str), Some("--help" | "-h")) {
        println!("{HELP}");
        return Ok(true);
    }
    Ok(backend::handle_cli(arguments)?
        || companion::handle_cli(arguments)?
        || crate::preview::handle_cli(arguments)?
        || guide::handle_cli(arguments)?
        || open::handle_cli(arguments)?
        || merge_queue::handle_cli(arguments)?
        || screenshot::handle_cli(arguments)?
        || agent::handle_cli(arguments)?)
}

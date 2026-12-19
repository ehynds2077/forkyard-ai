//! The `agency COMMAND` commands.
pub mod agent;
pub mod backend;
pub mod companion;
pub mod guide;
pub mod merge_queue;
pub mod open;
pub mod screenshot;

/// `agency --help`.
const HELP: &str = "Agency\n\n  agency dev [SOURCE_FOLDER]      Build and launch an isolated development preview\n  agency dev --hidden             The same, with no window: look at it with agency screenshot\n  agency guide [PAGE]             Read the guide Agency gives its agents\n  agency commands                 List what an agent can ask of Agency from its shell\n  agency open AGENT               Browse the sessions an agent saved, to import one\n  agency open AGENT SESSION_ID    Import a conversation into Agency\n  agency open AGENT --current     Import this conversation from inside the agent\n\nAfter importing a conversation, exit its original terminal and use Resume in Agency.\nRun `agency open` to see which agents it takes.";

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

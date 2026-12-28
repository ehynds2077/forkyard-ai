//! The backend process. It owns the workspace: projects, sessions, todos and
//! merge queues. The app and the `forkyard` command ask it for every change.
//!
//! - [`server`] answers viewers, using [`forkyard_protocol::backend`].
//! - [`controller`] holds the workspace and carries out each change.
//! - [`session_host`] is the connection to the process that runs the agents.
//! - [`companion`] serves the phone app, and `merge_queue` lands finished work.
pub mod companion;
pub mod controller;
pub mod guide;
pub mod instructions;
mod manager;
mod merge_queue;
mod prompts;
mod question_reconciliation;
mod run_commands;
pub mod server;
pub mod session_activity;
pub mod session_host;
pub mod settings;
mod terminal_tabs;
#[cfg(test)]
mod test_support;
mod todo_images;
mod workflow;
pub mod worktrees;

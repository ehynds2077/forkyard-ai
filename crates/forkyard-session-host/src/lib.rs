//! The session host process. It owns every agent and terminal, so they keep
//! running while the backend and the app restart.
//!
//! - [`Host`] answers the backend, using [`forkyard_protocol::host`].
//! - [`Supervisor`] starts and stops the agents and terminals.
//! - [`PtyConsole`] is one terminal; `codex` is one Codex connection.
//! - [`EventLog`] and `observer` record each session's conversation.
//! - [`ControlServer`] takes the tool calls that agents make.
//!
//! Restarting this process stops every agent, so it changes far less often
//! than the backend. The backend must also work with an older build of it.
mod codex;
mod console;
mod control;
mod observer;
mod server;
mod supervisor;
mod thread;
pub use console::PtyConsole;
pub use control::ControlServer;
pub use observer::{EventLog, capture_hook};
pub use server::Host;
pub use supervisor::Supervisor;
pub use thread::HostThread;

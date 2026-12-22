//! Everything Forkyard's processes share in order to talk to each other: the
//! messages, the clients that send them, and how a process is started.
//!
//! - [`backend`] is what viewers (the app and the `forkyard` command) ask of the
//!   backend, and [`client`] is the app's side of that connection.
//! - [`host`] is what the backend asks of the session host.
//! - [`tools`] is what agents ask of Forkyard.
pub mod activity;
pub mod agent;
pub mod backend;
pub mod client;
pub mod host;
pub mod launch;
pub mod service;
pub mod terminal;
pub mod tools;
pub mod wire;

/// Called from any thread when there is something new to look at.
pub type Wake = std::sync::Arc<dyn Fn() + Send + Sync>;

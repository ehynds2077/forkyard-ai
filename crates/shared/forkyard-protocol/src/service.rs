//! What a running backend or session host reports, and how it is told to stop.
use std::sync::{Arc, Mutex, atomic::AtomicBool};

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Status {
    pub running: usize,
    pub working: usize,
    pub attention: usize,
    pub clients: usize,
    pub error: Option<String>,
}
#[derive(Clone, Default)]
pub struct ServiceControl {
    pub stop: Arc<AtomicBool>,
    pub status: Arc<Mutex<Status>>,
}

//! Temporary desktop for the optional iOS integration test. Never uses real
//! workspace credentials. Stops when <fixture path>.stop is created.
use forkyard_backend::companion::server::{CompanionConfig, CompanionServer};
use forkyard_protocol::backend::PairingStatus;
use std::{
    io::Write,
    sync::Arc,
    time::{Duration, Instant},
};

#[test]
#[ignore = "Run with FORKYARD_PAIRING_FIXTURE pointing to a private temporary JSON file"]
fn live_pairing_fixture() {
    let path = std::path::PathBuf::from(
        std::env::var_os("FORKYARD_PAIRING_FIXTURE").expect("fixture output path"),
    );
    let directory = tempfile::tempdir().unwrap();
    CompanionConfig::enable_lan(directory.path(), "Forkyard pairing test").unwrap();
    let config_path = directory.path().join("companion.json");
    let mut config: CompanionConfig =
        serde_json::from_slice(&std::fs::read(&config_path).unwrap()).unwrap();
    config.port = 0;
    config.lan_port = Some(0);
    std::fs::write(config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let server = CompanionServer::from_directory(directory.path(), Arc::new(|| {}))
        .unwrap()
        .unwrap();
    server.begin_pairing().unwrap();
    let PairingStatus::Active { code, .. } = server.pairing_status() else {
        panic!("no pairing window");
    };
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap()).unwrap();
    file.write_all(serde_json::json!({
        "endpoint": format!("wss://127.0.0.1:{}/v1/companion", server.lan_address.unwrap().port()),
        "code": code,
    }).to_string().as_bytes()).unwrap();
    file.persist(&path).unwrap();
    let deadline = Instant::now() + Duration::from_secs(600);
    while Instant::now() < deadline && !path.with_extension("stop").exists() {
        if let Ok(call) = server.calls.recv_timeout(Duration::from_millis(50)) {
            assert_eq!(call.request.method, "snapshot");
            let _ = call.reply.send(Ok(serde_json::json!({ "protocol_version":1, "push_available":false, "sessions":[], "detail":null })));
        }
    }
}

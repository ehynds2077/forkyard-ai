pub fn handle_cli(arguments: &[String]) -> anyhow::Result<bool> {
    let directory = crate::shared::paths::data_root()?;
    #[cfg(target_os = "macos")]
    if matches!(arguments, [command, subcommand, ..] if command == "companion" && subcommand == "push")
        && let Some(bundle) =
            forkyard_protocol::launch::packaged_backend_bundle(&std::env::current_exe()?)?
    {
        use anyhow::Context;
        use std::os::unix::process::CommandExt;

        // Create and authorize the APNs item under the same signing identity
        // that delivers notifications when the GUI is closed.
        let error =
            std::process::Command::new(bundle.join(forkyard_protocol::launch::BACKEND_EXECUTABLE))
                .env("FORKYARD_DATA_DIR", directory)
                .args(arguments)
                .exec();
        return Err(error).context("Launch the packaged Forkyard backend for push setup");
    }
    forkyard_backend::companion::handle_cli(&directory, arguments)
}

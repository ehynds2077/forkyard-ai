//! `forkyard screenshot`: ask the Forkyard GUI to render its own window to a PNG, so
//! agents can look at the app they are changing. The request goes through the
//! workspace backend; the GUI captures its frame (see `app::window_capture`).

use anyhow::{Context, Result, bail, ensure};
use forkyard_protocol::backend::{
    Command, PointerAction, SCREENSHOT_CAPABILITY, SCREENSHOT_INPUT_CAPABILITY, ScreenshotInput,
    ScreenshotState, connection,
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

const USAGE: &str = "Usage: forkyard screenshot [--output PATH] [--view VIEW] [--data-dir PATH]
                         [--click X,Y] [--right-click X,Y] [--hover X,Y]

Renders the Forkyard window (only Forkyard, including open dialogs) to a PNG and
prints its path. The app for the workspace must be open; it may be covered by
other windows, or be a Preview started with `forkyard dev --hidden`. Use
--data-dir to pick a Preview workspace.

--view opens a view first and closes it after the capture:
  dashboard, settings[:PAGE], merge-queue:PROJECT
  (PAGE: general, view, agents, instructions, worktrees, iphone, host, about)

--click, --right-click and --hover act on the window before the capture, in the
order given. X,Y is a position in pixels of an earlier screenshot. They really
press what is there, so use them on a Preview workspace. Menus and dialogs they
open stay open for the next screenshot, and the real pointer does not move.
Each step waits for a menu or dialog to appear, not for content it loads
afterwards: when a click opens something that loads, take a screenshot first.";

fn pointer_input(option: &str, position: &str) -> Result<ScreenshotInput> {
    let action = match option {
        "--click" => PointerAction::Click,
        "--right-click" => PointerAction::RightClick,
        _ => PointerAction::Hover,
    };
    let (x, y) = position
        .split_once(',')
        .and_then(|(x, y)| Some((x.trim().parse().ok()?, y.trim().parse().ok()?)))
        .filter(|(x, y): &(f32, f32)| x.is_finite() && y.is_finite() && *x >= 0.0 && *y >= 0.0)
        .with_context(|| {
            format!("{option} needs a position in screenshot pixels like 240,96, not {position:?}")
        })?;
    Ok(ScreenshotInput { action, x, y })
}

pub fn handle_cli(arguments: &[String]) -> Result<bool> {
    if arguments.first().is_none_or(|s| s != "screenshot") {
        return Ok(false);
    }
    let mut output = None;
    let mut data_dir = None;
    let mut view = None;
    let mut input = vec![];
    let mut iter = arguments[1..].iter();
    while let Some(argument) = iter.next() {
        match argument.as_str() {
            "--output" | "-o" => {
                output = Some(PathBuf::from(iter.next().context("--output needs a path")?))
            }
            "--view" => view = Some(iter.next().context("--view needs a view")?.clone()),
            "--click" | "--right-click" | "--hover" => input.push(pointer_input(
                argument,
                iter.next()
                    .with_context(|| format!("{argument} needs a position X,Y"))?,
            )?),
            "--data-dir" => {
                data_dir = Some(PathBuf::from(
                    iter.next().context("--data-dir needs a path")?,
                ))
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(true);
            }
            other => bail!("Unknown option {other}\n\n{USAGE}"),
        }
    }
    let root = match data_dir {
        Some(root) => root,
        None => crate::shared::paths::data_root()?,
    };
    let output = match output {
        Some(path) if path.is_absolute() => path,
        Some(path) => std::env::current_dir()?.join(path),
        None => std::env::temp_dir().join(format!(
            "forkyard-screenshot-{}.png",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_millis()
        )),
    };
    let endpoint =
        connection::read_endpoint(&root).context("No backend is running for this workspace")?;
    ensure!(
        endpoint
            .capabilities
            .iter()
            .any(|c| c == SCREENSHOT_CAPABILITY),
        "The running Forkyard backend predates `forkyard screenshot`; update Forkyard first"
    );
    ensure!(
        input.is_empty()
            || endpoint
                .capabilities
                .iter()
                .any(|c| c == SCREENSHOT_INPUT_CAPABILITY),
        "The running Forkyard backend predates clicking from `forkyard screenshot`; update Forkyard first"
    );
    let call = |command: Command| {
        connection::exchange(
            &endpoint,
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
            command,
        )?
        .result
        .map_err(anyhow::Error::msg)
    };
    let id: uuid::Uuid = serde_json::from_value(call(Command::RequestScreenshot {
        path: output.clone(),
        view,
        input,
    })?)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let state: ScreenshotState = serde_json::from_value(call(Command::ScreenshotStatus(id))?)?;
        if state.done {
            if let Some(error) = state.error {
                bail!("{error}");
            }
            println!("{}", output.display());
            return Ok(true);
        }
        ensure!(
            Instant::now() < deadline,
            "Timed out waiting for the Forkyard window"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_options_take_a_position_in_screenshot_pixels() {
        assert_eq!(
            pointer_input("--right-click", "240, 96.5").unwrap(),
            ScreenshotInput {
                action: PointerAction::RightClick,
                x: 240.0,
                y: 96.5,
            }
        );
        assert_eq!(
            pointer_input("--click", "0,0").unwrap().action,
            PointerAction::Click
        );
        assert_eq!(
            pointer_input("--hover", "1,2").unwrap().action,
            PointerAction::Hover
        );
        for bad in ["240", "240;96", "-1,5", "a,b", "inf,3", "1,2,3"] {
            let error = pointer_input("--click", bad).unwrap_err().to_string();
            assert!(error.contains("--click needs a position"), "{bad}: {error}");
        }
    }
}

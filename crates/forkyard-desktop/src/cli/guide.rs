//! `forkyard guide [PAGE]`: Forkyard's guide for agents, read from their shell.
//! Forkyard's own pages are built in, so they describe this version's commands;
//! the user's edits and added pages come from the data folder.
use anyhow::{Result, bail};
use forkyard_backend::guide;
use forkyard_protocol::backend::guide::Page;

const USAGE: &str = "Usage:
  forkyard guide         List the guide's pages
  forkyard guide PAGE    Print one page";

pub fn handle_cli(arguments: &[String]) -> Result<bool> {
    if arguments.first().is_none_or(|s| s != "guide") {
        return Ok(false);
    }
    let pages = guide::pages(&crate::shared::paths::data_root()?)?;
    println!("{}", output(&pages, &arguments[1..])?);
    Ok(true)
}

fn output(pages: &[Page], arguments: &[String]) -> Result<String> {
    let list = || {
        let width = pages.iter().map(|page| page.name.len()).max().unwrap_or(0);
        pages
            .iter()
            .map(|page| format!("  {:width$}  {}", page.name, page.content.summary))
            .collect::<Vec<_>>()
            .join("\n")
    };
    match arguments {
        [] => Ok(format!(
            "Forkyard guide. Run `forkyard guide PAGE` to read a page.\n\n{}",
            list()
        )),
        [help] if matches!(help.as_str(), "help" | "--help" | "-h") => Ok(USAGE.into()),
        [name] => match pages.iter().find(|page| page.name == *name) {
            Some(page) => Ok(page.content.text.clone()),
            None => bail!("No guide page named {name:?}. The pages are:\n\n{}", list()),
        },
        _ => bail!("{USAGE}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages() -> Vec<Page> {
        guide::pages(tempfile::tempdir().unwrap().path()).unwrap()
    }

    fn run(arguments: &[&str]) -> Result<String> {
        output(
            &pages(),
            &arguments.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
    }

    #[test]
    fn lists_the_pages_and_prints_the_one_asked_for() {
        let list = run(&[]).unwrap();
        for page in pages() {
            assert!(list.lines().any(|line| {
                line.starts_with(&format!("  {} ", page.name))
                    && line.ends_with(&format!("  {}", page.content.summary))
            }));
            assert_eq!(run(&[&page.name]).unwrap(), page.content.text);
        }
        assert!(run(&["merge-queue"]).unwrap().starts_with("# Merge queue"));
    }

    #[test]
    fn an_unknown_page_names_the_real_ones() {
        let error = run(&["deploy"]).unwrap_err().to_string();
        assert!(error.contains("\"deploy\"") && error.contains("merge-queue"));
        assert!(run(&["merge-queue", "subsessions"]).is_err());
        assert!(!handle_cli(&["merge-queue".into()]).unwrap());
    }
}

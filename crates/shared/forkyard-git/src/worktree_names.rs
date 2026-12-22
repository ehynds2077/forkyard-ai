//! Readable worktree folders, `<managed root>/<repository>/<word-word-word>`,
//! with matching branches, `forkyard/<word-word-word>`.
//! Neither names the session: its branch records the owner in Git config.
use std::path::{Path, PathBuf};

const WORDS: &[&str] = &[
    "acorn", "amber", "anchor", "apple", "arrow", "aspen", "atlas", "autumn", "badge", "bamboo",
    "banjo", "barley", "basil", "battery", "beacon", "berry", "birch", "bison", "blossom",
    "bonsai", "breeze", "brick", "bridge", "brook", "bubble", "cabin", "cactus", "candle",
    "canyon", "cargo", "castle", "cedar", "cello", "cherry", "chess", "cider", "cinder", "citrus",
    "clover", "cobalt", "comet", "copper", "coral", "cosmos", "cotton", "coyote", "crane",
    "crater", "cricket", "crystal", "cypress", "daisy", "dawn", "delta", "desert", "dingo",
    "dolphin", "dragon", "drift", "drum", "dune", "eagle", "echo", "ember", "falcon", "fern",
    "fiddle", "fig", "firefly", "fjord", "flint", "forest", "fossil", "fox", "galaxy", "garnet",
    "gecko", "geyser", "ginger", "glacier", "granite", "grape", "gravel", "harbor", "hazel",
    "heron", "hickory", "honey", "horizon", "horse", "iris", "island", "ivory", "jasmine",
    "jungle", "juniper", "kayak", "kelp", "kettle", "kiwi", "koala", "lagoon", "lantern", "lark",
    "lava", "lemon", "lilac", "lily", "linen", "lotus", "lunar", "lynx", "magic", "magnet",
    "mango", "maple", "marble", "meadow", "meteor", "mint", "mirror", "monsoon", "moose", "mosaic",
    "moss", "nectar", "nebula", "nickel", "nova", "nutmeg", "oak", "oasis", "ocean", "olive",
    "onyx", "opal", "orbit", "orchid", "otter", "owl", "paddle", "panda", "paper", "pebble",
    "pepper", "piano", "pine", "pixel", "planet", "plum", "polar", "pollen", "pond", "poppy",
    "prairie", "prism", "puffin", "pumpkin", "quartz", "quill", "rabbit", "radar", "rain", "raven",
    "reef", "ribbon", "ripple", "river", "robin", "rocket", "saffron", "sage", "salmon",
    "sapphire", "satin", "sequoia", "shadow", "shell", "sierra", "silver", "sketch", "sky",
    "slate", "sparrow", "spruce", "squid", "star", "stone", "storm", "sugar", "summit", "sunset",
    "swan", "tango", "thistle", "thunder", "tiger", "timber", "topaz", "tulip", "tundra", "turtle",
    "valley", "velvet", "violet", "walnut", "willow", "window", "winter", "wolf", "zebra",
    "zenith", "zephyr",
];

/// Folder for one repository's worktrees, named after the repository's folder.
pub fn repository_folder(repository: &Path) -> String {
    let name = repository
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '.' || c == '_' {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches(['-', '.']);
    if slug.is_empty() {
        "repository".to_owned()
    } else {
        slug.to_owned()
    }
}

fn phrase(bytes: &[u8]) -> String {
    bytes
        .iter()
        .zip(bytes.iter().skip(3))
        .take(3)
        .map(|(&a, &b)| WORDS[(usize::from(a) << 8 | usize::from(b)) % WORDS.len()])
        .collect::<Vec<_>>()
        .join("-")
}

/// Choose one unused phrase for a session's worktrees, one location per
/// repository in order. Repositories whose folders share a name get a suffix.
pub fn worktree_locations(managed_root: &Path, repositories: &[&Path]) -> Vec<PathBuf> {
    let folders: Vec<_> = repositories.iter().map(|r| repository_folder(r)).collect();
    let candidate = |name: &str| -> Vec<PathBuf> {
        folders
            .iter()
            .enumerate()
            .map(|(index, folder)| {
                let leaf = if folders[..index].contains(folder) {
                    format!("{name}-{}", index + 1)
                } else {
                    name.to_owned()
                };
                managed_root.join(folder).join(leaf)
            })
            .collect()
    };
    // Each folder name is also its branch name, which may outlive the folder.
    let free = |paths: &[PathBuf]| {
        paths.iter().zip(repositories).all(|(path, repository)| {
            let branch = path.file_name().map(|n| n.to_string_lossy().into_owned());
            !path.exists()
                && !path.is_symlink()
                && branch.is_none_or(|b| {
                    !matches!(
                        crate::ref_commit(repository, &format!("refs/heads/forkyard/{b}")),
                        Ok(Some(_))
                    )
                })
        })
    };
    for _ in 0..32 {
        let paths = candidate(&phrase(uuid::Uuid::new_v4().as_bytes()));
        if free(&paths) {
            return paths;
        }
    }
    // A crowded root still gets a unique folder rather than an error.
    loop {
        let bytes = *uuid::Uuid::new_v4().as_bytes();
        let paths = candidate(&format!(
            "{}-{:02x}{:02x}",
            phrase(&bytes),
            bytes[8],
            bytes[9]
        ));
        if free(&paths) {
            return paths;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_folders_are_safe_path_components() {
        assert_eq!(repository_folder(Path::new("/x/synth")), "synth");
        assert_eq!(
            repository_folder(Path::new("/x/Sample Project")),
            "sample-project"
        );
        assert_eq!(repository_folder(Path::new("/x/..")), "repository");
        assert_eq!(repository_folder(Path::new("/")), "repository");
    }

    #[test]
    fn locations_share_a_phrase_and_avoid_existing_folders() {
        let root = tempfile::tempdir().unwrap();
        let a = Path::new("/repos/app");
        let b = Path::new("/other/app");
        let c = Path::new("/repos/synth");
        let paths = worktree_locations(root.path(), &[a, b, c]);
        let name = paths[0].file_name().unwrap().to_str().unwrap().to_owned();
        assert_eq!(name.split('-').count(), 3);
        assert_eq!(paths[0], root.path().join("app").join(&name));
        assert_eq!(paths[1], root.path().join("app").join(format!("{name}-2")));
        assert_eq!(paths[2], root.path().join("synth").join(&name));
        std::fs::create_dir_all(&paths[2]).unwrap();
        for _ in 0..50 {
            assert_ne!(worktree_locations(root.path(), &[c])[0], paths[2]);
        }
    }
}

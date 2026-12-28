//! Finds the app icons in a project's folders by the names tools give them.
use super::picture;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

/// How deep an icon can be: Android keeps its own seven folders down.
const MAX_DEPTH: usize = 9;
/// Folders read in one search, nearest first, so that a huge project ends it.
const MAX_FOLDERS: usize = 20_000;

/// Folders of dependencies and build output, whose icons are copies or belong
/// to something else. Hidden folders are passed over too.
const SKIPPED: &[&str] = &[
    "node_modules",
    "bower_components",
    "target",
    "dist",
    "out",
    "coverage",
    "storybook-static",
    "deriveddata",
    "pods",
    "carthage",
    "vendor",
    "third_party",
    "venv",
    "__pycache__",
];

/// Folders whose icons are less likely to be the project's own.
const ASIDE: &[&str] = &[
    "doc",
    "docs",
    "demo",
    "example",
    "examples",
    "sample",
    "samples",
    "test",
    "tests",
    "fixtures",
    "template",
    "templates",
];

/// Where a plainly named `icon`, `logo` or `favicon` is the app's own and not
/// one of the pictures inside it.
const HOMES: &[&str] = &[
    "app",
    "assets",
    "branding",
    "build",
    "icon",
    "icons",
    "images",
    "img",
    "logo",
    "media",
    "public",
    "res",
    "resources",
    "src",
    "static",
    "web",
    "www",
];

struct Found {
    path: PathBuf,
    score: i32,
    /// The sizes of one icon share this, and only the sharpest is kept.
    family: (PathBuf, String),
}

/// The images that look like the project's icon, best first. `name` is what
/// the user calls the project.
pub fn icons(folders: &[PathBuf], name: &str) -> Vec<PathBuf> {
    let mut found = vec![];
    for folder in folders {
        let mut names = vec![letters(name)];
        names.extend(folder.file_name().map(|n| letters(&n.to_string_lossy())));
        names.retain(|name| !name.is_empty());
        search(folder, &names, &mut found);
    }
    let mut families: HashMap<_, (Found, u32)> = HashMap::new();
    for icon in found {
        let size = picture::resolution(&icon.path);
        match families.get(&icon.family) {
            Some((best, sharpest)) if (best.score, *sharpest) >= (icon.score, size) => {}
            _ => {
                families.insert(icon.family.clone(), (icon, size));
            }
        }
    }
    let mut icons: Vec<_> = families.into_values().map(|(icon, _)| icon).collect();
    icons.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.path.cmp(&b.path)));
    icons.into_iter().map(|icon| icon.path).collect()
}

fn search(root: &Path, names: &[String], found: &mut Vec<Found>) {
    let mut level = vec![(root.to_path_buf(), 0)];
    let mut read = 0;
    for depth in 0..=MAX_DEPTH {
        let mut next = vec![];
        for (folder, aside) in level {
            read += 1;
            if read > MAX_FOLDERS {
                return;
            }
            let Ok(entries) = fs::read_dir(&folder) else {
                continue;
            };
            let entries: Vec<_> = entries.flatten().collect();
            // A repository inside this one is another project, or a worktree.
            if depth > 0 && entries.iter().any(|entry| entry.file_name() == ".git") {
                continue;
            }
            let parent = lower(&folder);
            let home = depth < 2 || HOMES.contains(&parent.as_str());
            for entry in entries {
                let path = entry.path();
                let name = lower(&path);
                let score = |base: i32| base - 2 * depth as i32 - aside;
                if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    if let Some((base, family)) = named(&path, names, home) {
                        // Android has a folder for each size.
                        let place = if parent.starts_with("mipmap") {
                            folder.parent().unwrap_or(&folder)
                        } else {
                            &folder
                        };
                        found.push(Found {
                            score: score(base),
                            family: (place.to_path_buf(), family),
                            path,
                        });
                    }
                } else if name.ends_with(".appiconset") {
                    // A debug or beta build can have a set of its own.
                    let base = if name == "appicon.appiconset" {
                        100
                    } else {
                        88
                    };
                    found.extend(icon_set(&path).map(|icon| Found {
                        score: score(base),
                        family: (path, String::new()),
                        path: icon,
                    }));
                } else if parent != "build"
                    && !name.starts_with('.')
                    && !SKIPPED.contains(&name.as_str())
                {
                    let aside = if ASIDE.contains(&name.as_str()) {
                        50
                    } else {
                        aside
                    };
                    next.push((path, aside));
                }
            }
        }
        level = next;
    }
}

/// How likely a file is to be the app's icon, and its name without a size.
fn named(path: &Path, names: &[String], home: bool) -> Option<(i32, String)> {
    let extension = lower(Path::new(path.extension()?));
    if extension == "icns" {
        return Some((90, extension));
    }
    if !["png", "svg", "ico", "webp", "jpg", "jpeg"].contains(&extension.as_str()) {
        return None;
    }
    let stem = path.file_stem()?.to_string_lossy().to_lowercase();
    let words: Vec<&str> = stem
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty() && !is_size(word))
        .collect();
    let family = words.concat();
    let own = |text: &str| names.iter().any(|name| name == text);
    let first = |ending: &str| {
        (1..=words.len()).find(|count| {
            let start = words[..*count].concat();
            start
                .strip_suffix(ending)
                .is_some_and(|start| start == "app" || own(start))
        })
    };
    let score = if let Some(count) = first("icon") {
        // `app-icon`, or a variant of it such as `app-icon-beta`.
        if count == words.len() { 95 } else { 60 }
    } else if family == "iclauncher" {
        85
    } else if !home {
        return None;
    } else {
        match family.as_str() {
            "icon" => 80,
            "appletouchicon" | "appletouchiconprecomposed" | "androidchrome" => 70,
            "favicon" => 50,
            "logo" => 40,
            _ if first("logo") == Some(words.len()) || own(&family) => 40,
            _ => return None,
        }
    };
    Some((score, family))
}

/// The largest image of an Xcode icon set that is not a dark or tinted one.
fn icon_set(folder: &Path) -> Option<PathBuf> {
    let contents = fs::read(folder.join("Contents.json")).ok()?;
    let contents: serde_json::Value = serde_json::from_slice(&contents).ok()?;
    contents["images"]
        .as_array()?
        .iter()
        .filter(|image| image.get("appearances").is_none())
        .filter_map(|image| Some(folder.join(Path::new(image["filename"].as_str()?).file_name()?)))
        .filter(|path| path.is_file())
        .max_by_key(|path| picture::resolution(path))
}

/// `512`, `512x512` or `2x`.
fn is_size(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_digit())
        && word.chars().all(|c| c.is_ascii_digit() || c == 'x')
}

fn lower(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

fn letters(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes a square PNG `size` pixels wide at each path.
    fn project(files: &[(&str, u32)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (file, size) in files {
            let path = dir.path().join("shop").join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            if file.ends_with(".png") {
                image::RgbaImage::new(*size, *size).save(path).unwrap();
            } else {
                fs::write(path, "").unwrap();
            }
        }
        dir
    }

    fn found(dir: &tempfile::TempDir) -> Vec<String> {
        let root = dir.path().join("shop");
        icons(std::slice::from_ref(&root), "Corner Shop")
            .iter()
            .map(|path| {
                let path = path.strip_prefix(&root).unwrap();
                path.to_string_lossy().replace('\\', "/")
            })
            .collect()
    }

    #[test]
    fn the_app_icon_comes_before_the_logo_and_the_favicon() {
        let dir = project(&[
            ("public/favicon-16.png", 16),
            ("public/favicon-512.png", 512),
            ("public/shop-logo.png", 64),
            ("public/apple-touch-icon.png", 180),
            ("src-tauri/icons/icon.png", 512),
            ("src-tauri/icons/shop.icns", 0),
            ("app-icon.png", 512),
            ("app-icon-beta.png", 512),
        ]);
        assert_eq!(
            found(&dir),
            [
                "app-icon.png",
                "src-tauri/icons/shop.icns",
                "src-tauri/icons/icon.png",
                "public/apple-touch-icon.png",
                "app-icon-beta.png",
                "public/favicon-512.png",
                "public/shop-logo.png",
            ]
        );
    }

    #[test]
    fn a_project_can_name_its_icon_after_itself_or_its_folder() {
        let dir = project(&[("art/corner-shop-icon.png", 64), ("art/shop_icon.png", 64)]);
        assert_eq!(
            found(&dir),
            ["art/corner-shop-icon.png", "art/shop_icon.png"]
        );
    }

    #[test]
    fn mobile_apps_have_theirs_at_the_largest_size() {
        let dir = project(&[
            ("app/src/main/res/mipmap-mdpi/ic_launcher.png", 48),
            ("app/src/main/res/mipmap-xxxhdpi/ic_launcher.png", 192),
            (
                "app/src/main/res/mipmap-mdpi/ic_launcher_foreground.png",
                99,
            ),
            ("ios/Assets.xcassets/AppIcon.appiconset/small.png", 40),
            ("ios/Assets.xcassets/AppIcon.appiconset/large.png", 256),
            ("ios/Assets.xcassets/AppIcon.appiconset/dark.png", 512),
            ("ios/Assets.xcassets/Tab.imageset/icon.png", 64),
        ]);
        fs::write(
            dir.path()
                .join("shop/ios/Assets.xcassets/AppIcon.appiconset/Contents.json"),
            r#"{"images": [
                {"size": "20x20"},
                {"filename": "small.png"},
                {"filename": "large.png"},
                {"filename": "dark.png", "appearances": [{"value": "dark"}]}
            ]}"#,
        )
        .unwrap();
        assert_eq!(
            found(&dir),
            [
                "ios/Assets.xcassets/AppIcon.appiconset/large.png",
                "app/src/main/res/mipmap-xxxhdpi/ic_launcher.png",
            ]
        );
    }

    #[test]
    fn icons_of_other_projects_and_inside_the_app_are_left_out() {
        let dir = project(&[
            ("node_modules/thing/icon.png", 64),
            (".svelte-kit/output/favicon.png", 64),
            ("libs/engine/.git", 0),
            ("libs/engine/app-icon.png", 64),
            ("ui/src/buttons/save/icon.png", 64),
            ("build/icon.png", 64),
            ("build/web/icons/icon.png", 64),
            ("examples/app-icon.png", 64),
        ]);
        assert_eq!(found(&dir), ["build/icon.png", "examples/app-icon.png"]);
    }
}

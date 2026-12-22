use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};
fn git(root: &Path, args: &[&str]) -> Vec<u8> {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| o.stdout)
        .unwrap_or_default()
}
fn value(root: &Path, args: &[&str]) -> String {
    String::from_utf8_lossy(&git(root, args)).trim().to_owned()
}
fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root");
    for path in ["crates", "Cargo.toml", "Cargo.lock", "scripts", "packaging"] {
        println!("cargo:rerun-if-changed={}", root.join(path).display());
    }
    for name in ["HEAD", "index", "refs"] {
        let path = value(
            &root,
            &["rev-parse", "--path-format=absolute", "--git-path", name],
        );
        if !path.is_empty() {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    let commit = value(&root, &["rev-parse", "HEAD"]);
    let branch = value(&root, &["symbolic-ref", "--short", "HEAD"]);
    let dirty = !git(&root, &["status", "--porcelain", "--untracked-files=all"]).is_empty();
    let mut source = git(&root, &["diff", "HEAD", "--binary"]);
    source.extend(commit.as_bytes());
    for name in git(&root, &["ls-files", "--others", "--exclude-standard", "-z"])
        .split(|c| *c == 0)
        .filter(|n| !n.is_empty())
    {
        source.extend(name);
        source.push(0);
        if let Ok(path) = std::str::from_utf8(name)
            && let Ok(bytes) = std::fs::read(root.join(path))
        {
            source.extend(bytes);
        }
    }
    let mut hasher = Command::new("git")
        .arg("hash-object")
        .arg("--stdin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("git hash-object");
    hasher
        .stdin
        .take()
        .unwrap()
        .write_all(&source)
        .expect("hash source");
    let output = hasher.wait_with_output().expect("hash source");
    let source_id = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    for (key, val) in [
        ("COMMIT", commit),
        ("BRANCH", branch),
        ("DIRTY", dirty.to_string()),
        ("SOURCE_ID", source_id),
        ("SOURCE_ROOT", root.display().to_string()),
        (
            "BUILT_AT",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                .to_string(),
        ),
    ] {
        println!("cargo:rustc-env=FORKYARD_BUILD_{key}={val}");
    }
}

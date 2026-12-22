//! The changed files as a folder tree, in the order their diffs are listed.
use forkyard_git::changes::ChangedFile;
use std::collections::BTreeMap;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Entry {
    /// `path` identifies the folder; `end` is the index after its last descendant.
    Folder { path: String, end: usize },
    /// An index into the ordered files.
    File(usize),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Node {
    pub depth: usize,
    pub label: String,
    pub entry: Entry,
}

#[derive(Default)]
struct Folder {
    folders: BTreeMap<String, Folder>,
    files: Vec<(String, usize)>,
}

/// Orders `files` folders first, as a file tree lists them, and returns them
/// with the tree's rows. A chain of folders with nothing else in them is one row.
pub(super) fn build(files: Vec<ChangedFile>) -> (Vec<ChangedFile>, Vec<Node>) {
    let mut root = Folder::default();
    for (index, file) in files.iter().enumerate() {
        let path = file.path.label();
        let mut parts: Vec<&str> = path.split('/').collect();
        let name = parts.pop().unwrap_or_default();
        let mut folder = &mut root;
        for part in parts {
            folder = folder.folders.entry(part.to_owned()).or_default();
        }
        folder.files.push((name.to_owned(), index));
    }
    let mut nodes = Vec::new();
    let mut order = Vec::with_capacity(files.len());
    flatten(root, 0, "", &mut nodes, &mut order);
    let mut files: Vec<_> = files.into_iter().map(Some).collect();
    let ordered = order
        .into_iter()
        .map(|index| files[index].take().expect("each file is listed once"))
        .collect();
    (ordered, nodes)
}

fn flatten(
    folder: Folder,
    depth: usize,
    parent: &str,
    nodes: &mut Vec<Node>,
    order: &mut Vec<usize>,
) {
    for (mut label, mut child) in folder.folders {
        while child.files.is_empty() && child.folders.len() == 1 {
            let (name, only) = child.folders.pop_first().expect("one folder");
            label = format!("{label}/{name}");
            child = only;
        }
        let path = if parent.is_empty() {
            label.clone()
        } else {
            format!("{parent}/{label}")
        };
        let at = nodes.len();
        nodes.push(Node {
            depth,
            label,
            entry: Entry::Folder {
                path: path.clone(),
                end: 0,
            },
        });
        flatten(child, depth + 1, &path, nodes, order);
        let last = nodes.len();
        if let Entry::Folder { end, .. } = &mut nodes[at].entry {
            *end = last;
        }
    }
    let mut files = folder.files;
    files.sort();
    for (label, index) in files {
        nodes.push(Node {
            depth,
            label,
            entry: Entry::File(order.len()),
        });
        order.push(index);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forkyard_git::changes::FilePath;

    #[test]
    fn folders_come_first_and_single_chains_collapse_into_one_row() {
        let files = [
            "README.md",
            "src-ui/b.rs",
            "src/deep/only/x.rs",
            "src/a.rs",
            "docs/guide/a.md",
        ]
        .iter()
        .map(|name| ChangedFile {
            path: FilePath(name.as_bytes().to_vec()),
            previous: None,
            status: 'M',
            counts: None,
        })
        .collect();
        let (files, nodes) = build(files);
        let order: Vec<_> = files.iter().map(|f| f.path.label().into_owned()).collect();
        assert_eq!(
            order,
            [
                "docs/guide/a.md",
                "src/deep/only/x.rs",
                "src/a.rs",
                "src-ui/b.rs",
                "README.md"
            ]
        );
        let rows: Vec<_> = nodes
            .iter()
            .map(|n| (n.depth, n.label.as_str(), matches!(n.entry, Entry::File(_))))
            .collect();
        assert_eq!(
            rows,
            [
                (0, "docs/guide", false),
                (1, "a.md", true),
                (0, "src", false),
                (1, "deep/only", false),
                (2, "x.rs", true),
                (1, "a.rs", true),
                (0, "src-ui", false),
                (1, "b.rs", true),
                (0, "README.md", true),
            ]
        );
        assert_eq!(
            nodes[2].entry,
            Entry::Folder {
                path: "src".into(),
                end: 6
            }
        );
        // Files are numbered in the order they are listed.
        let listed: Vec<_> = nodes
            .iter()
            .filter_map(|n| match n.entry {
                Entry::File(index) => Some(index),
                _ => None,
            })
            .collect();
        assert_eq!(listed, [0, 1, 2, 3, 4]);
    }
}

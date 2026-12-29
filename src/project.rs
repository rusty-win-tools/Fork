use crate::{
    guard::{Folder, Identity, Node, Watch, absolute, relative},
    text::{HEX_LIMIT, TEXT_LIMIT, TextView},
    work::Progress,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

mod merge;
pub use merge::{Direction, Plan, apply, discard, review};
#[cfg(test)]
mod tests;

const MAX_RECORD: u64 = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 100_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Content {
    Directory,
    File { len: u64, hash: String },
}

pub fn describe(value: Option<&Content>) -> String {
    match value {
        None => "Missing".into(),
        Some(Content::Directory) => "Folder".into(),
        Some(Content::File { len, .. }) => pulse_ui::bytes(*len),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    id: Identity,
    content: Content,
}

type Tree = BTreeMap<PathBuf, Entry>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Root {
    path: PathBuf,
    id: Identity,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u32,
    id: Uuid,
    roots: [Root; 2],
    base: BTreeMap<PathBuf, Content>,
    last_backup: Option<PathBuf>,
}

#[derive(Clone)]
pub struct Project {
    pub id: Uuid,
    pub roots: [PathBuf; 2],
    pub last_backup: Option<PathBuf>,
}

impl Record {
    fn summary(&self) -> Project {
        Project {
            id: self.id,
            roots: self.roots.each_ref().map(|root| root.path.clone()),
            last_backup: self.last_backup.clone(),
        }
    }

    fn pin(&self, store: &Folder) -> Result<[Folder; 2]> {
        let open = |root: &Root| -> Result<Folder> {
            let folder = Folder::open(&root.path)?;
            ensure!(
                folder.path == root.path && folder.id() == root.id,
                "Root was moved or replaced: {}",
                root.path.display()
            );
            ensure!(
                folder.path.file_name().is_some(),
                "A drive root is not a project folder."
            );
            folder.separate(store)?;
            Ok(folder)
        };
        let roots = [open(&self.roots[0])?, open(&self.roots[1])?];
        roots[0].separate(&roots[1])?;
        Ok(roots)
    }
}

fn record_path(store: &Folder, id: Uuid) -> PathBuf {
    store.path.join(format!("{id}.fork"))
}

fn load(store: &Folder, id: Uuid) -> Result<Record> {
    let file = Node::open(&record_path(store, id), false)?.file;
    ensure!(
        file.metadata()?.len() <= MAX_RECORD,
        "Project record too large."
    );
    let record: Record = serde_json::from_reader(io::BufReader::new(file))?;
    ensure!(
        record.version == 1 && record.id == id && record.base.len() <= MAX_ENTRIES,
        "Invalid or unsupported project record."
    );
    for path in record.base.keys() {
        relative(path)?;
    }
    Ok(record)
}

fn save(store: &Folder, record: &Record, replacing: bool) -> Result<()> {
    let path = record_path(store, record.id);
    let pending = store.path.join(format!("{}.pending", Uuid::new_v4()));
    let mut file = io::BufWriter::new(File::create_new(&pending)?);
    serde_json::to_writer(&mut file, record)?;
    file.flush()?;
    file.get_ref().sync_all()?;
    ensure!(
        file.get_ref().metadata()?.len() <= MAX_RECORD,
        "Project record too large."
    );
    drop(file);
    if replacing {
        fs::rename(&pending, &path)?;
    } else {
        Node::open(&pending, true)?.move_new(&path)?;
    }
    Ok(())
}

pub struct Library {
    pub projects: Vec<Project>,
    pub warnings: Vec<String>,
}

pub fn list(directory: &Path) -> Result<Library> {
    let store = Folder::open(directory)?;
    let mut library = Library {
        projects: Vec::new(),
        warnings: Vec::new(),
    };
    for item in fs::read_dir(&store.path)? {
        let path = item?.path();
        if path.extension().is_some_and(|s| s == "fork")
            && let Some(id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| Uuid::parse_str(s).ok())
        {
            match load(&store, id) {
                Ok(record) => library.projects.push(record.summary()),
                Err(e) => library
                    .warnings
                    .push(format!("Could not read {}: {e:#}", path.display())),
            }
        }
    }
    library.projects.sort_by(|a, b| a.roots.cmp(&b.roots));
    Ok(library)
}

fn inspect(node: &mut Node, progress: &Progress, preview: bool) -> Result<(Entry, Vec<u8>)> {
    let mut bytes = Vec::new();
    let content = if node.directory {
        Content::Directory
    } else {
        let size = node.file.metadata()?.len();
        let retain = if !preview {
            0
        } else if size <= TEXT_LIMIT as u64 {
            size as usize
        } else {
            HEX_LIMIT
        };
        let mut block = vec![0; 64 * 1024];
        let mut hasher = blake3::Hasher::new();
        let mut len = 0;
        loop {
            progress.check()?;
            let n = node.file.read(&mut block)?;
            if n == 0 {
                break;
            }
            len += n as u64;
            hasher.update(&block[..n]);
            bytes.extend_from_slice(&block[..n.min(retain - bytes.len())]);
        }
        ensure!(size == len, "A file changed while it was being read.");
        Content::File {
            len,
            hash: hasher.finalize().to_hex().to_string(),
        }
    };
    Ok((
        Entry {
            id: node.id,
            content,
        },
        bytes,
    ))
}

fn read_tree(root: &Path, progress: &mut Progress) -> Result<Tree> {
    fn visit(root: &Path, dir: &Path, tree: &mut Tree, progress: &mut Progress) -> Result<()> {
        ensure!(dir.components().count() < 128, "Folder depth exceeds 127.");
        let full = root.join(dir);
        for child in
            fs::read_dir(&full).with_context(|| format!("Cannot read {}", full.display()))?
        {
            let name = child?.file_name();
            relative(Path::new(&name))?;
            let key = dir.join(name);
            let path = root.join(&key);
            progress.step("Checking", &path)?;
            let mut node = Node::open(&path, false)?;
            let (entry, _) = inspect(&mut node, progress, false)
                .with_context(|| format!("Cannot read {}", path.display()))?;
            ensure!(
                tree.len() < MAX_ENTRIES,
                "Project exceeds {MAX_ENTRIES} files and folders."
            );
            ensure!(
                tree.insert(key.clone(), entry).is_none(),
                "Duplicate path: {}",
                path.display()
            );
            if node.directory {
                visit(root, &key, tree, progress)?;
            }
        }
        Ok(())
    }
    let mut tree = Tree::new();
    visit(root, Path::new(""), &mut tree, progress)?;
    Ok(tree)
}

fn check_names<'a>(keys: impl Iterator<Item = &'a PathBuf>) -> Result<()> {
    let mut names = HashMap::new();
    for key in keys {
        let name = key.to_str().context("File name is not valid Unicode.")?;
        if let Some(existing) = names.insert(name.to_uppercase(), name) {
            ensure!(
                existing == name,
                "Case-only changes require manual resolution: {existing} and {name}"
            );
        }
    }
    Ok(())
}

fn content<'a>(tree: &'a Tree, path: &Path) -> Option<&'a Content> {
    tree.get(path).map(|item| &item.content)
}

// Keep every intermediate directory pinned while operating on a leaf, and check
// it against the scan so a swapped-out parent cannot redirect a reviewed action.
fn parents(root: &Path, key: &Path, expected: &Tree) -> Result<Vec<Node>> {
    relative(key)?;
    let mut pins = Vec::new();
    let mut path = PathBuf::new();
    for part in key.parent().unwrap().components() {
        path.push(part);
        let node = Node::folder(&root.join(&path))?;
        ensure!(
            expected.get(&path).is_some_and(|entry| entry.id == node.id),
            "Folder changed since review: {}",
            path.display()
        );
        pins.push(node);
    }
    Ok(pins)
}

fn verify(node: &mut Node, expected: &Entry, progress: &Progress) -> Result<()> {
    ensure!(
        &inspect(node, progress, false)?.0 == expected,
        "File changed since review. Rescan before proceeding."
    );
    Ok(())
}

fn copy_reviewed(
    from: &Path,
    key: &Path,
    source: &Tree,
    dest: &Path,
    progress: &mut Progress,
) -> Result<Entry> {
    let _chain = parents(from, key, source)?;
    let source_path = from.join(key);
    let node = Node::open(&source_path, false)?;
    ensure!(
        node.id == source[key].id,
        "File identity changed: {}",
        source_path.display()
    );
    progress.step("Copying", &source_path)?;
    node.copy_new(&source_path, dest)?;
    let mut copy = Node::open(dest, false)?;
    let entry = inspect(&mut copy, progress, false)?.0;
    ensure!(
        node.id != copy.id && entry.content == source[key].content,
        "Could not verify an independent copy of {}",
        source_path.display()
    );
    Ok(entry)
}

pub fn create(
    directory: &Path,
    source: &Path,
    destination: &Path,
    progress: &mut Progress,
) -> Result<Session> {
    let store = Folder::open(directory)?;
    let left = Folder::open(source)?;
    left.separate(&store)?;
    ensure!(
        left.path.file_name().is_some(),
        "Choose a folder, not a whole drive."
    );
    let target = absolute(destination)?;
    let parent = Folder::open(target.parent().context("Choose a new folder name.")?)?;
    let target = parent
        .path
        .join(target.file_name().context("Choose a new folder name.")?);
    ensure!(
        !parent.inside(&left) && !parent.inside(&store),
        "Destination cannot be inside the source or app data."
    );
    ensure!(
        matches!(fs::symlink_metadata(&target), Err(e) if e.kind() == io::ErrorKind::NotFound),
        "Destination must be a new, unused folder: {}",
        target.display()
    );
    for project in list(directory)?.projects {
        for (side, active) in project.roots.iter().enumerate() {
            let shared_original = side == 0 && &left.path == active;
            ensure!(
                !target.starts_with(active)
                    && !active.starts_with(&target)
                    && (shared_original
                        || (!left.path.starts_with(active) && !active.starts_with(&left.path))),
                "This would overlap a saved project at {}",
                active.display()
            );
        }
    }
    let original = read_tree(&left.path, progress)?;
    check_names(original.keys())?;
    let id = Uuid::new_v4();
    let staging = parent.path.join(format!("Rusty Fork pending {id}"));
    fs::create_dir(&staging)?;
    let copy = || -> Result<Record> {
        let right = Node::folder(&staging)?;
        let mut built = Tree::new();
        for (key, entry) in &original {
            let _chain = parents(&staging, key, &built)?;
            let path = staging.join(key);
            let copy = if entry.content == Content::Directory {
                fs::create_dir(&path)?;
                Entry {
                    id: Node::folder(&path)?.id,
                    content: Content::Directory,
                }
            } else {
                copy_reviewed(&left.path, key, &original, &path, progress)?
            };
            built.insert(key.clone(), copy);
        }
        ensure!(
            original == read_tree(&left.path, progress)? && built == read_tree(&staging, progress)?,
            "A folder changed during the copy. Review both locations before retrying."
        );
        let right_id = right.id;
        drop(right);
        let ready = Node::open(&staging, true)?;
        ensure!(ready.id == right_id, "Staging folder was replaced.");
        ready.move_new(&target)?;
        Ok(Record {
            version: 1,
            id,
            roots: [
                Root {
                    path: left.path.clone(),
                    id: left.id(),
                },
                Root {
                    path: target.clone(),
                    id: right_id,
                },
            ],
            base: original.into_iter().map(|(k, v)| (k, v.content)).collect(),
            last_backup: None,
        })
    };
    let record = copy().with_context(|| {
        format!(
            "Copy stopped; check {}. No automatic cleanup.",
            staging.display()
        )
    })?;
    save(&store, &record, false).with_context(|| {
        format!(
            "Copy retained at {}, but could not save its record.",
            target.display()
        )
    })?;
    open(directory, id, progress)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Same,
    Original,
    Copy,
    Conflict,
    TypeChange,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Same => "Same",
            Self::Original => "Original changed",
            Self::Copy => "Copy changed",
            Self::Conflict => "Conflict",
            Self::TypeChange => "Type conflict",
        }
    }

    pub fn conflict(self) -> bool {
        matches!(self, Self::Conflict | Self::TypeChange)
    }
}

fn status(left: Option<&Content>, right: Option<&Content>, base: Option<&Content>) -> Status {
    if left == right {
        Status::Same
    } else if matches!(
        (left, right),
        (Some(Content::Directory), Some(Content::File { .. }))
            | (Some(Content::File { .. }), Some(Content::Directory))
    ) {
        Status::TypeChange
    } else if left == base {
        Status::Copy
    } else if right == base {
        Status::Original
    } else {
        Status::Conflict
    }
}

pub struct Row {
    pub key: PathBuf,
    pub name: String,
    pub status: Status,
    pub sizes: [String; 2],
}

pub struct Scan {
    record: Record,
    trees: [Tree; 2],
    pub rows: Vec<Row>,
    pub project: Project,
}

impl Scan {
    pub fn values(&self, key: &Path) -> [Option<&Content>; 3] {
        [
            content(&self.trees[0], key),
            content(&self.trees[1], key),
            self.record.base.get(key),
        ]
    }

    fn unchanged(&self, store: &Folder, progress: &mut Progress) -> Result<[Folder; 2]> {
        ensure!(
            load(store, self.record.id)? == self.record,
            "Project record changed. Reopen the project."
        );
        let roots = self.record.pin(store)?;
        for (folder, expected) in roots.iter().zip(&self.trees) {
            ensure!(
                read_tree(&folder.path, progress)? == *expected,
                "Folder changed since review: {}. Rescan first.",
                folder.path.display()
            );
        }
        Ok(roots)
    }
}

pub struct Session {
    pub scan: Arc<Scan>,
    pub watches: [Option<Watch>; 2],
}

pub fn open(directory: &Path, id: Uuid, progress: &mut Progress) -> Result<Session> {
    let store = Folder::open(directory)?;
    let record = load(&store, id)?;
    let roots = record.pin(&store)?;
    let watches = roots.each_ref().map(Watch::new);
    let trees = [
        read_tree(&roots[0].path, progress)?,
        read_tree(&roots[1].path, progress)?,
    ];
    let originals: HashSet<_> = trees[0].values().map(|entry| entry.id).collect();
    ensure!(
        !trees[1].values().any(|entry| originals.contains(&entry.id)),
        "The folders share a hard-linked file. Restore independent files before merging."
    );
    check_names(
        record
            .base
            .keys()
            .chain(trees[0].keys())
            .chain(trees[1].keys()),
    )?;
    let keys: BTreeSet<_> = trees[0].keys().chain(trees[1].keys()).collect();
    let rows = keys
        .into_iter()
        .map(|key| {
            let sides = trees.each_ref().map(|tree| content(tree, key));
            Row {
                key: key.clone(),
                name: key.display().to_string(),
                status: status(sides[0], sides[1], record.base.get(key)),
                sizes: sides.map(describe),
            }
        })
        .collect();
    let project = record.summary();
    Ok(Session {
        scan: Arc::new(Scan {
            record,
            trees,
            rows,
            project,
        }),
        watches,
    })
}

pub fn preview(
    directory: &Path,
    scan: &Scan,
    key: &Path,
    progress: &mut Progress,
) -> Result<TextView> {
    let store = Folder::open(directory)?;
    let roots = scan.record.pin(&store)?;
    let mut buffers = [Vec::new(), Vec::new()];
    let mut sizes = [0; 2];
    for side in 0..2 {
        if let Some(expected) = scan.trees[side].get(key)
            && let Content::File { len, .. } = &expected.content
        {
            let root = &roots[side].path;
            let _pins = parents(root, key, &scan.trees[side])?;
            let mut file = Node::open(&root.join(key), false)?;
            let (actual, data) = inspect(&mut file, progress, true)?;
            ensure!(actual == *expected, "File changed. Rescan first.");
            buffers[side] = data;
            sizes[side] = *len;
        }
    }
    Ok(TextView::from_bytes([&buffers[0], &buffers[1]], sizes))
}

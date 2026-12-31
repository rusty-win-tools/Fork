use crate::{
    guard::{Folder, Identity, Node, relative},
    project::{self, Session},
    work::Progress,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::{Component, Path, PathBuf, Prefix},
    time::SystemTime,
};

#[derive(PartialEq, Eq)]
struct Stamp {
    id: Identity,
    digest: Option<blake3::Hash>,
    size: u64,
    modified: SystemTime,
}

type Snapshot = BTreeMap<PathBuf, Stamp>;

fn snapshot(root: &Path, progress: &mut Progress) -> Result<Snapshot> {
    fn walk(
        root: &Path,
        key: &Path,
        rows: &mut Snapshot,
        buffer: &mut [u8],
        progress: &mut Progress,
    ) -> Result<()> {
        ensure!(key.components().count() < 128, "Folder depth exceeds 127.");
        for child in fs::read_dir(root.join(key))? {
            let relative_path = key.join(child?.file_name());
            relative(&relative_path)?;
            ensure!(
                rows.len() < 100_000,
                "Choose a smaller folder. A project is limited to 100,000 entries."
            );
            let path = root.join(&relative_path);
            progress.step("Reviewing", &path)?;
            let mut node = Node::open(&path, false)?;
            let info = node.file.metadata()?;
            let digest = if node.directory {
                None
            } else {
                let mut hash = blake3::Hasher::new();
                loop {
                    progress.check()?;
                    let n = node.file.read(buffer)?;
                    if n == 0 {
                        break;
                    }
                    hash.update(&buffer[..n]);
                }
                Some(hash.finalize())
            };
            let stamp = Stamp {
                id: node.id,
                digest,
                size: if node.directory { 0 } else { info.len() },
                modified: info.modified()?,
            };
            ensure!(
                rows.insert(relative_path.clone(), stamp).is_none(),
                "Duplicate path."
            );
            if node.directory {
                walk(root, &relative_path, rows, buffer, progress)?;
            }
        }
        Ok(())
    }
    let mut rows = Snapshot::new();
    walk(
        root,
        Path::new(""),
        &mut rows,
        &mut vec![0; 64 * 1024],
        progress,
    )?;
    Ok(rows)
}

pub struct Draft {
    pub source: PathBuf,
    pub destination: PathBuf,
    pub files: usize,
    pub folders: usize,
    pub bytes: u64,
    source_id: Identity,
    parent_id: Identity,
    snapshot: Snapshot,
}

impl Draft {
    fn locations(
        store: &Path,
        source: &Path,
        parent: &Path,
        name: &str,
    ) -> Result<(Folder, Folder, PathBuf)> {
        ensure!(
            [source, parent].into_iter().all(|path| path.is_absolute() && matches!(
                path.components().next(),Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_))
            )),
            "Choose the original and destination parent."
        );
        ensure!(
            !name.contains(['\\', '/']) && name.encode_utf16().count() <= 255,
            "Choose a single folder name of up to 255 characters."
        );
        relative(Path::new(name))?;
        let original = Folder::open(source)?;
        ensure!(
            original.path.file_name().is_some(),
            "Choose a folder, not an entire drive."
        );
        let location = Folder::open(parent)?;
        let data = Folder::open(store)?;
        original.separate(&data)?;
        ensure!(
            !location.inside(&original) && !location.inside(&data),
            "The destination cannot be inside the original or app data."
        );
        let destination = location.path.join(name);
        ensure!(
            matches!(fs::symlink_metadata(&destination),Err(e) if e.kind()==io::ErrorKind::NotFound),
            "Choose a new, unused folder."
        );
        for project in project::list(store)?.projects {
            for (side, root) in project.roots.iter().enumerate() {
                let shared = side == 0 && *root == original.path;
                ensure!(
                    !destination.starts_with(root)
                        && !root.starts_with(&destination)
                        && (shared
                            || (!original.path.starts_with(root)
                                && !root.starts_with(&original.path))),
                    "This would overlap a saved project at {}.",
                    root.display()
                );
            }
        }
        Ok((original, location, destination))
    }

    pub fn inputs(store: &Path, paths: &[PathBuf], parent_only: bool) -> Result<Value> {
        ensure!(
            (1..=2).contains(&paths.len()),
            "Choose one original folder and optionally a parent for the new working copy."
        );
        ensure!(paths.iter().all(|p| p.to_str().is_some_and(|s| s.encode_utf16().count() <= 4096)
            && p.is_absolute() && matches!(p.components().next(),Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)))),
            "Choose local, full drive paths of up to 4,096 characters.");
        let source = &paths[0];
        ensure!(
            source.file_name().is_some(),
            "Choose an existing local folder, not a drive."
        );
        let destination = if let Some(destination) = paths.get(1).filter(|_| !parent_only) {
            destination.clone()
        } else {
            let original = Folder::open(source)?;
            let location = Folder::open(match paths.get(1) {
                Some(parent) => parent,
                None => original.path.parent().context("Choose a named folder.")?,
            })?;
            ensure!(
                !location.inside(&original),
                "Choose a parent outside the original."
            );
            let name = original
                .path
                .file_name()
                .context("Select a named folder.")?
                .to_string_lossy();
            let mut suffix = 1;
            loop {
                let label = if suffix == 1 {
                    format!("{name} - Fork")
                } else {
                    format!("{name} - Fork ({suffix})")
                };
                let candidate = location.path.join(label);
                match fs::symlink_metadata(&candidate) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => break candidate,
                    Err(error) => return Err(error.into()),
                    Ok(_) => suffix += 1,
                }
                ensure!(suffix <= 1000, "Specify a new working folder name.");
            }
        };
        let parent = destination
            .parent()
            .context("Choose a destination parent.")?;
        let name = destination
            .file_name()
            .and_then(|name| name.to_str())
            .context("Choose a named working folder.")?;
        let (original, parent, _) = Self::locations(store, source, parent, name)?;
        Ok(json!({"source":original.path,"parent":parent.path,"name":name}))
    }

    pub fn review(
        store: &Path,
        source: &Path,
        parent: &Path,
        name: &str,
        progress: &mut Progress,
    ) -> Result<Self> {
        let (original, location, destination) = Self::locations(store, source, parent, name)?;
        let snapshot = snapshot(&original.path, progress)?;
        let folders = snapshot
            .values()
            .filter(|node| node.digest.is_none())
            .count();
        let bytes = snapshot
            .values()
            .try_fold(0u64, |size, node| size.checked_add(node.size))
            .context("The selection is too large.")?;
        Ok(Self {
            source: original.path.clone(),
            destination,
            source_id: original.id(),
            parent_id: location.id(),
            files: snapshot.len() - folders,
            folders,
            bytes,
            snapshot,
        })
    }

    pub fn entries(&self, offset: usize) -> Vec<Value> {
        self.snapshot
            .iter()
            .skip(offset)
            .take(100)
            .map(|(path, stamp)| {
                let (action, status, details) = if let Some(hash) = stamp.digest {
                    (
                        "Copy",
                        crate::bytes(stamp.size),
                        format!("{} bytes · BLAKE3 {hash}", stamp.size),
                    )
                } else {
                    ("New folder", "Folder".to_owned(), "Folder".to_owned())
                };
                json!({"path":path,"action":action,"status":status,"automatic":false,"risk":false,
                "from":self.source.join(path),"to":self.destination.join(path),
                "before":"Missing","after":details,"base":"New project"})
            })
            .collect()
    }

    pub fn create(self, store: &Path, progress: &mut Progress) -> Result<Session> {
        let left = Folder::open(&self.source)?;
        let parent = Folder::open(
            self.destination
                .parent()
                .context("Choose a destination parent.")?,
        )?;
        ensure!(
            left.id() == self.source_id
                && parent.id() == self.parent_id
                && snapshot(&left.path, progress)? == self.snapshot,
            "Source or destination changed. Preview the copy again."
        );
        project::create(store, &self.source, &self.destination, progress)
    }
}

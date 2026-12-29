use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    ToOriginal,
    ToCopy,
}

impl Direction {
    pub fn receiver(self) -> usize {
        usize::from(self == Self::ToCopy)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ToOriginal => "Copy → Original",
            Self::ToCopy => "Original → Copy",
        }
    }

    pub fn safe(self, status: Status) -> bool {
        matches!(
            (self, status),
            (Self::ToOriginal, Status::Copy) | (Self::ToCopy, Status::Original)
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    AddFolder,
    Add,
    Replace,
    Remove,
    RemoveFolder,
}

pub struct Edit {
    pub key: PathBuf,
    pub status: Status,
    action: Action,
    pub automatic: bool,
}

impl Edit {
    pub fn label(&self) -> &'static str {
        match self.action {
            Action::AddFolder => "New folder",
            Action::Add => "Add",
            Action::Replace => "Replace",
            Action::Remove => "Remove",
            Action::RemoveFolder => "Remove folder",
        }
    }
}

pub struct Plan {
    pub scan: Arc<Scan>,
    pub direction: Direction,
    pub edits: Vec<Edit>,
    pub overrides: usize,
    pub removals: usize,
}

impl Plan {
    pub fn phrase(&self) -> &'static str {
        if self.overrides == 0 {
            "MERGE"
        } else {
            "OVERRIDE"
        }
    }
}

pub fn review(scan: Arc<Scan>, selected: &BTreeSet<PathBuf>, direction: Direction) -> Result<Plan> {
    ensure!(!selected.is_empty(), "Choose specific changes to review.");
    let receiver = direction.receiver();
    let (from, to) = (&scan.trees[1 - receiver], &scan.trees[receiver]);
    let mut keys = selected.clone();
    for key in selected {
        relative(key)?;
        for ancestor in key
            .ancestors()
            .skip(1)
            .take_while(|p| !p.as_os_str().is_empty())
        {
            match (content(from, ancestor), content(to, ancestor)) {
                (Some(Content::Directory), None) => {
                    keys.insert(ancestor.to_path_buf());
                }
                (Some(Content::File { .. }), _) | (_, Some(Content::File { .. })) => bail!(
                    "Resolve the file/folder conflict at {} manually.",
                    ancestor.display()
                ),
                _ => {}
            }
        }
    }
    for key in to.keys().filter(|key| !keys.contains(*key)) {
        if let Some(parent) = key
            .ancestors()
            .skip(1)
            .find(|p| keys.contains(*p) && !from.contains_key(*p))
        {
            bail!(
                "Select every item inside {} before removing that folder, including {}.",
                parent.display(),
                key.display()
            );
        }
    }
    let mut edits = Vec::new();
    let (mut overrides, mut removals) = (0, 0);
    for key in keys {
        let [left, right, base] = scan.values(&key);
        let status = status(left, right, base);
        ensure!(status != Status::Same, "No change at {}", key.display());
        let action = match (content(from, &key), content(to, &key)) {
            (Some(Content::Directory), None) => Action::AddFolder,
            (Some(Content::File { .. }), None) => Action::Add,
            (Some(Content::File { .. }), Some(Content::File { .. })) => Action::Replace,
            (None, Some(Content::File { .. })) => Action::Remove,
            (None, Some(Content::Directory)) => Action::RemoveFolder,
            _ => bail!(
                "Resolve the file/folder conflict at {} manually.",
                key.display()
            ),
        };
        if !direction.safe(status) {
            overrides += 1;
        }
        if matches!(action, Action::Remove | Action::RemoveFolder) {
            removals += 1;
        }
        edits.push(Edit {
            automatic: !selected.contains(&key),
            key,
            status,
            action,
        });
    }
    edits.sort_by_key(|edit| match edit.action {
        Action::AddFolder => (0, edit.key.components().count()),
        Action::RemoveFolder => (2, usize::MAX - edit.key.components().count()),
        _ => (1, 0),
    });
    Ok(Plan {
        scan,
        direction,
        edits,
        overrides,
        removals,
    })
}

fn backup_parents(previous: &Path, key: &Path, made: &mut Tree) -> Result<Vec<Node>> {
    let mut path = PathBuf::new();
    let mut pins = Vec::new();
    for part in key.parent().unwrap().components() {
        path.push(part);
        let dest = previous.join(&path);
        if !made.contains_key(&path) {
            fs::create_dir(&dest)?;
        }
        let folder = Node::folder(&dest)?;
        let known = made.entry(path.clone()).or_insert(Entry {
            id: folder.id,
            content: Content::Directory,
        });
        ensure!(known.id == folder.id, "Backup directory was replaced.");
        pins.push(folder);
    }
    Ok(pins)
}

fn receipt(root: &Path, plan: &Plan) -> Result<()> {
    let mut log = io::BufWriter::new(File::create_new(root.join("Review.txt"))?);
    writeln!(
        log,
        "Rusty Fork  ·  {}\nOriginal: {}\nCopy: {}\n",
        plan.direction.label(),
        plan.scan.project.roots[0].display(),
        plan.scan.project.roots[1].display()
    )?;
    writeln!(
        log,
        "Reviewed actions, not a completion log. Previous files: previous\\<relative path>.\nRemoved folders: folders\\<index>. Pending copies: staged\\<index>.\n"
    )?;
    for (i, edit) in plan.edits.iter().enumerate() {
        writeln!(
            log,
            "{i}\t{}\t{}\t{}",
            edit.label(),
            edit.status.label(),
            edit.key.display()
        )?;
    }
    log.flush()?;
    log.get_ref().sync_all()?;
    Ok(())
}

fn execute(
    store: &Folder,
    roots: &[Folder; 2],
    plan: &Plan,
    backup: &Path,
    progress: &mut Progress,
) -> Result<()> {
    let _backup = Node::folder(backup)?;
    let prepare = |name: &str| -> Result<(PathBuf, Node)> {
        let path = backup.join(name);
        fs::create_dir(&path)?;
        let pin = Node::folder(&path)?;
        Ok((path, pin))
    };
    let (staging, _staging) = prepare("staged")?;
    let (previous, _previous) = prepare("previous")?;
    let (folders, _folders) = prepare("folders")?;
    receipt(backup, plan)?;
    let scan = &plan.scan;
    let receiver = plan.direction.receiver();
    let from = &roots[1 - receiver].path;
    let to = &roots[receiver].path;
    let source = &scan.trees[1 - receiver];
    let mut destination = scan.trees[receiver].clone();
    let mut record = scan.record.clone();
    let mut staged = Tree::new();
    for (i, edit) in plan.edits.iter().enumerate() {
        if matches!(edit.action, Action::Add | Action::Replace) {
            let temp = staging.join(i.to_string());
            staged.insert(
                edit.key.clone(),
                copy_reviewed(from, &edit.key, source, &temp, progress)?,
            );
        }
    }
    // Staging can take minutes. Abort the whole batch if either side has changed.
    scan.unchanged(store, progress)?;
    let mut saved = Tree::new();
    for (i, edit) in plan.edits.iter().enumerate() {
        let key = &edit.key;
        let target = to.join(key);
        let _parents = parents(to, key, &destination)?;
        progress.step("Applying reviewed changes", &target)?;
        match edit.action {
            Action::AddFolder => {
                fs::create_dir(&target)
                    .with_context(|| format!("Cannot create {}", target.display()))?;
                destination.insert(
                    key.clone(),
                    Entry {
                        id: Node::folder(&target)?.id,
                        content: Content::Directory,
                    },
                );
            }
            Action::RemoveFolder => {
                let mut old = Node::open(&target, true)?;
                verify(&mut old, &destination[key], progress)?;
                ensure!(
                    fs::read_dir(&target)?.next().is_none(),
                    "Folder is no longer empty: {}",
                    target.display()
                );
                old.move_new(&folders.join(i.to_string()))?;
                destination.remove(key);
            }
            Action::Add | Action::Replace | Action::Remove => {
                let ready = if edit.action != Action::Remove {
                    let mut new = Node::open(&staging.join(i.to_string()), true)?;
                    verify(&mut new, &staged[key], progress)?;
                    Some(new)
                } else {
                    None
                };
                let old = if edit.action != Action::Add {
                    let mut old = Node::open(&target, true)?;
                    verify(&mut old, &destination[key], progress)?;
                    let _parents = backup_parents(&previous, key, &mut saved)?;
                    old.move_new(&previous.join(key))?;
                    Some(old)
                } else {
                    None
                };
                if let Some(new) = ready
                    && let Err(err) = new.move_new(&target)
                {
                    if let Some(old) = old {
                        old.move_new(&target).with_context(|| {
                            format!(
                                "Could not install ({err:#}) or restore. Prior file retained at {}",
                                previous.join(key).display()
                            )
                        })?;
                    }
                    return Err(err);
                }
            }
        }
        match source.get(key) {
            Some(value) => {
                record.base.insert(key.clone(), value.content.clone());
            }
            None => {
                record.base.remove(key);
            }
        }
    }
    record.last_backup = Some(backup.to_owned());
    ensure!(
        load(store, record.id)? == scan.record,
        "Record changed during merge. Existing base retained."
    );
    save(store, &record, true)?;
    Ok(())
}

pub fn apply(
    directory: &Path,
    plan: &Plan,
    confirmation: &str,
    progress: &mut Progress,
) -> Result<Session> {
    ensure!(confirmation == plan.phrase(), "Merge was not confirmed.");
    let store = Folder::open(directory)?;
    let roots = plan.scan.unchanged(&store, progress)?;
    let dest = &roots[plan.direction.receiver()].path;
    let backup = dest
        .parent()
        .unwrap()
        .join(format!("Rusty Fork backup {}", Uuid::new_v4()));
    fs::create_dir(&backup)
        .with_context(|| format!("Cannot create backup: {}", backup.display()))?;
    execute(&store, &roots, plan, &backup, progress).with_context(|| {
        format!(
            "Merge stopped. Some steps may have completed. Rescan; recovery files: {}",
            backup.display()
        )
    })?;
    open(directory, plan.scan.project.id, progress).with_context(|| {
        format!(
            "Merge saved but refresh failed. Backup: {}",
            backup.display()
        )
    })
}

pub fn discard(
    directory: &Path,
    scan: &Scan,
    confirmation: &str,
    progress: &mut Progress,
) -> Result<PathBuf> {
    ensure!(confirmation == "DISCARD", "Discard was not confirmed.");
    let store = Folder::open(directory)?;
    let [_left, right] = scan.unchanged(&store, progress)?;
    let path = right.path.clone();
    let parent = Folder::open(path.parent().unwrap())?;
    let recovery = parent
        .path
        .join(format!("Rusty Fork discarded {}", scan.record.id));
    let record = record_path(&store, scan.record.id);
    let metadata = Node::open(&record, true)?;
    drop(right);
    let copy = Node::open(&path, true)?;
    ensure!(
        copy.directory && copy.id == scan.record.roots[1].id,
        "The working copy was replaced."
    );
    copy.move_new(&recovery)?;
    metadata
        .move_new(&record.with_extension("retired"))
        .with_context(|| {
            format!(
                "Copy retained at {} but the project record could not be retired.",
                recovery.display()
            )
        })?;
    Ok(recovery)
}

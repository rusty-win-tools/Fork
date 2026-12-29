use super::*;
use tempfile::TempDir;

struct Fixture {
    _root: TempDir,
    store: PathBuf,
    left: PathBuf,
    right: PathBuf,
}

impl Fixture {
    fn new() -> Result<Self> {
        let target = std::env::current_dir()?.join("target");
        fs::create_dir_all(&target)?;
        let root = TempDir::new_in(target)?;
        let store = root.path().join("app data");
        let left = root.path().join("Original");
        let right = root.path().join("Fresh copy");
        fs::create_dir(&store)?;
        fs::create_dir(&left)?;
        Ok(Self {
            _root: root,
            store,
            left,
            right,
        })
    }

    fn create(&self) -> Result<Session> {
        create(
            &self.store,
            &self.left,
            &self.right,
            &mut Progress::default(),
        )
    }

    fn reopen(&self) -> Result<Arc<Scan>> {
        let id = list(&self.store)?.projects[0].id;
        Ok(open(&self.store, id, &mut Progress::default())?.scan)
    }
}

fn chosen(keys: &[&str]) -> BTreeSet<PathBuf> {
    keys.iter().map(PathBuf::from).collect()
}

fn state(scan: &Scan, key: &str) -> Status {
    scan.rows
        .iter()
        .find(|r| r.key == Path::new(key))
        .unwrap()
        .status
}

#[test]
fn independent_copy_persists_and_detects_separate_and_conflicting_edits() -> Result<()> {
    let f = Fixture::new()?;
    fs::create_dir_all(f.left.join(r"one\empty"))?;
    fs::write(f.left.join(r"one\α.txt"), b"base")?;
    fs::hard_link(f.left.join(r"one\α.txt"), f.left.join("link"))?;
    fs::write(f.left.join("conflict"), [0, 1, 255])?;
    let initial = f.create()?;
    assert!(initial.scan.rows.iter().all(|r| r.status == Status::Same));
    assert!(f.right.join(r"one\empty").is_dir());
    fs::write(f.right.join("link"), b"copy")?;
    assert_eq!(fs::read(f.right.join(r"one\α.txt"))?, b"base");
    assert_eq!(fs::read(f.left.join("link"))?, b"base");
    fs::write(f.left.join("external"), "new")?;
    fs::write(f.left.join("conflict"), [0, 2, 255])?;
    fs::write(f.right.join("conflict"), [0, 3, 255])?;
    let review = f.reopen()?;
    assert_eq!(state(&review, "link"), Status::Copy);
    assert_eq!(state(&review, "external"), Status::Original);
    assert_eq!(state(&review, "conflict"), Status::Conflict);
    let mut p = Progress::default();
    let _view = preview(&f.store, &review, Path::new("conflict"), &mut p)?;
    let plan = super::review(review, &chosen(&["conflict"]), Direction::ToOriginal)?;
    assert_eq!(plan.overrides, 1);
    assert!(apply(&f.store, &plan, "MERGE", &mut p).is_err());
    let result = apply(&f.store, &plan, "OVERRIDE", &mut p)?;
    let backup = result.scan.project.last_backup.as_ref().unwrap();
    assert_eq!(fs::read(backup.join(r"previous\conflict"))?, [0, 2, 255]);
    assert_eq!(fs::read(f.left.join("conflict"))?, [0, 3, 255]);
    assert_eq!(fs::read(f.left.join("link"))?, b"base");
    assert_eq!(state(&result.scan, "link"), Status::Copy);
    fs::write(f.right.join("conflict"), b"later")?;
    assert_eq!(state(f.reopen()?.as_ref(), "conflict"), Status::Copy);
    Ok(())
}

#[test]
fn current_snapshots_are_required_and_deletes_are_never_recursive() -> Result<()> {
    let f = Fixture::new()?;
    fs::create_dir(f.left.join("nested"))?;
    fs::write(f.left.join(r"nested\file"), "base")?;
    f.create()?;
    fs::remove_file(f.right.join(r"nested\file"))?;
    fs::remove_dir(f.right.join("nested"))?;
    let scan = f.reopen()?;
    assert!(review(scan.clone(), &chosen(&["nested"]), Direction::ToOriginal).is_err());
    let paths = chosen(&["nested", r"nested\file"]);
    let plan = review(scan.clone(), &paths, Direction::ToOriginal)?;
    fs::write(f.left.join(r"nested\file"), "external")?;
    let mut p = Progress::default();
    assert!(apply(&f.store, &plan, "MERGE", &mut p).is_err());
    assert_eq!(fs::read(f.left.join(r"nested\file"))?, b"external");
    let updated = f.reopen()?;
    assert_eq!(state(&updated, r"nested\file"), Status::Conflict);
    let plan = review(updated, &paths, Direction::ToOriginal)?;
    let merged = apply(&f.store, &plan, "OVERRIDE", &mut p)?;
    assert!(!f.left.join("nested").exists());
    assert_eq!(
        fs::read(
            merged
                .scan
                .project
                .last_backup
                .as_ref()
                .unwrap()
                .join(r"previous\nested\file")
        )?,
        b"external"
    );
    Ok(())
}

#[test]
fn reverse_merge_includes_only_required_parents_and_never_overwrites_an_unreviewed_add()
-> Result<()> {
    let f = Fixture::new()?;
    f.create()?;
    fs::create_dir_all(f.left.join(r"new\folder"))?;
    fs::write(f.left.join(r"new\folder\changed"), "data")?;
    fs::write(f.left.join("skip"), "keep")?;
    let paths = chosen(&[r"new\folder\changed"]);
    let plan = review(f.reopen()?, &paths, Direction::ToCopy)?;
    assert_eq!(plan.edits.iter().filter(|e| e.automatic).count(), 2);
    let mut p = Progress::default();
    apply(&f.store, &plan, "MERGE", &mut p)?;
    assert_eq!(fs::read(f.right.join(r"new\folder\changed"))?, b"data");
    assert!(!f.right.join("skip").exists());
    let stale = review(f.reopen()?, &chosen(&["skip"]), Direction::ToCopy)?;
    fs::write(f.right.join("skip"), "interloper")?;
    assert!(apply(&f.store, &stale, "MERGE", &mut p).is_err());
    assert_eq!(fs::read(f.right.join("skip"))?, b"interloper");
    assert_eq!(state(f.reopen()?.as_ref(), "skip"), Status::Conflict);
    Ok(())
}

#[test]
fn discard_requires_confirmation_freshness_and_the_owned_folder() -> Result<()> {
    let f = Fixture::new()?;
    fs::write(f.left.join("a"), "left")?;
    let first = f.create()?;
    let mut p = Progress::default();
    assert!(discard(&f.store, &first.scan, "", &mut p).is_err());
    fs::write(f.right.join("a"), "right")?;
    assert!(discard(&f.store, &first.scan, "DISCARD", &mut p).is_err());
    let scan = f.reopen()?;
    let parked = f.right.with_file_name("moved");
    fs::rename(&f.right, &parked)?;
    fs::create_dir(&f.right)?;
    fs::write(f.right.join("a"), "right")?;
    assert!(discard(&f.store, &scan, "DISCARD", &mut p).is_err());
    assert!(f.right.join("a").exists());
    fs::rename(&f.right, f.right.with_file_name("stranger"))?;
    fs::rename(parked, &f.right)?;
    let collision = f
        .right
        .with_file_name(format!("Rusty Fork discarded {}", scan.project.id));
    fs::create_dir(&collision)?;
    assert!(discard(&f.store, &scan, "DISCARD", &mut p).is_err());
    assert_eq!(fs::read(f.right.join("a"))?, b"right");
    fs::remove_dir(collision)?;
    let recovery = discard(&f.store, &scan, "DISCARD", &mut p)?;
    assert!(!f.right.exists());
    assert_eq!(fs::read(recovery.join("a"))?, b"right");
    assert_eq!(fs::read(f.left.join("a"))?, b"left");
    assert!(list(&f.store)?.projects.is_empty());
    Ok(())
}

#[test]
fn rejects_existing_nested_and_redirected_paths_as_well_as_traversal_in_records() -> Result<()> {
    let f = Fixture::new()?;
    let mut p = Progress::default();
    let existing = f.left.with_file_name("Existing");
    fs::create_dir(&existing)?;
    fs::write(existing.join("guard"), "safe")?;
    for bad in [
        &f.left,
        &existing,
        &f.left.join("sub"),
        &f.store.join("nested"),
        &f.left.join(r"..\escape"),
        &existing.join("CON.txt"),
        &existing.join("guard:stream"),
    ] {
        assert!(
            create(&f.store, &f.left, bad, &mut p).is_err(),
            "{}",
            bad.display()
        );
    }
    let redirect = f.left.join("junction");
    junction::create(&existing, &redirect)?;
    assert!(f.create().is_err());
    assert!(create(&f.store, &redirect, &f.right, &mut p).is_err());
    junction::delete(&redirect)?;
    let session = f.create()?;
    let id = session.scan.project.id;
    let mut malformed = session.scan.record.clone();
    malformed
        .base
        .insert(PathBuf::from(r"..\escape"), Content::Directory);
    save(&Folder::open(&f.store)?, &malformed, true)?;
    assert!(open(&f.store, id, &mut p).is_err());
    assert!(
        review(
            session.scan.clone(),
            &chosen(&[r"..\escape"]),
            Direction::ToOriginal
        )
        .is_err()
    );
    assert_eq!(fs::read(existing.join("guard"))?, b"safe");
    Ok(())
}

#[test]
fn watchers_signal_edits_and_a_redirect_after_review_cannot_retarget_a_merge() -> Result<()> {
    let f = Fixture::new()?;
    fs::create_dir(f.left.join("folder"))?;
    fs::write(f.left.join(r"folder\file"), "original")?;
    let initial = f.create()?;
    let watch = initial.watches[1]
        .as_ref()
        .context("No working-copy watcher")?;
    fs::write(f.right.join(r"folder\file"), "changed")?;
    for _ in 0..50 {
        if watch.changed() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(watch.changed());
    let plan = review(
        f.reopen()?,
        &chosen(&[r"folder\file"]),
        Direction::ToOriginal,
    )?;
    let old = f.left.with_file_name("parked");
    let link = f.left.join("folder");
    fs::rename(&link, &old)?;
    junction::create(&old, &link)?;
    assert!(apply(&f.store, &plan, "MERGE", &mut Progress::default()).is_err());
    junction::delete(&link)?;
    assert_eq!(fs::read(old.join("file"))?, b"original");
    Ok(())
}

#[test]
fn cannot_nest_a_second_project_or_accept_an_external_cross_link() -> Result<()> {
    let f = Fixture::new()?;
    fs::write(f.left.join("a"), "original")?;
    let project = f.create()?;
    let mut p = Progress::default();
    assert!(create(&f.store, &f.left, &f.right.join("nested"), &mut p).is_err());
    fs::hard_link(f.left.join("a"), f.right.join("linked"))?;
    assert!(open(&f.store, project.scan.project.id, &mut p).is_err());
    assert_eq!(fs::read(f.left.join("a"))?, b"original");
    Ok(())
}

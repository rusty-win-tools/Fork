use anyhow::{Context, Result, bail, ensure};
use rusty_fork_engine::{
    copy::Draft,
    guard::Folder,
    project::{self, Content, Direction, Plan, Scan, Session, Status},
    recovery,
    text::TextView,
    work::Progress,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::File,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread::{self, JoinHandle},
};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum Command {
    Projects,
    Inputs {
        paths: Vec<PathBuf>,
        #[serde(default)]
        parent: bool,
    },
    SavedFolder {
        project: Uuid,
        side: u8,
    },
    Receipt {
        path: PathBuf,
    },
    Section {
        path: PathBuf,
        section: String,
    },
    Retained,
    PreviewCopy {
        source: PathBuf,
        parent: PathBuf,
        name: String,
    },
    Open {
        project: Uuid,
    },
    Stale {
        revision: u64,
    },
    Folder {
        revision: u64,
        side: u8,
    },
    Changes {
        revision: u64,
        query: String,
        filter: u8,
        offset: usize,
    },
    Adjacent {
        revision: u64,
        query: String,
        filter: u8,
        index: usize,
        previous: bool,
    },
    Incoming {
        revision: u64,
        query: String,
        filter: u8,
        reverse: bool,
    },
    Inspect {
        revision: u64,
        index: usize,
    },
    Lines {
        offset: usize,
        #[serde(default)]
        column: usize,
    },
    FullLine {
        index: usize,
    },
    Review {
        revision: u64,
        reverse: bool,
        selected: Vec<usize>,
    },
    Actions {
        token: u64,
        offset: usize,
    },
    ReviewDiscard {
        revision: u64,
    },
    Commit {
        token: u64,
        phrase: String,
    },
    Cancel,
    Status,
}

enum Review {
    Create(Draft),
    Merge(Plan),
    Discard {
        scan: Arc<Scan>,
        target: PathBuf,
        retained: Vec<usize>,
    },
}

enum Output {
    Draft(Draft),
    Session(Session),
    Text(TextView),
    Retired(PathBuf),
}

struct Job {
    result: Receiver<Result<Output>>,
    progress: Progress,
    writing: bool,
}

type Work = Box<dyn FnOnce() + Send>;

#[derive(Default)]
pub struct Engine {
    profile: Option<PathBuf>,
    session: Option<Session>,
    revision: u64,
    preview: Option<TextView>,
    token: u64,
    pending: Option<Review>,
    job: Option<Job>,
    worker: Option<(Sender<Work>, JoinHandle<()>)>,
    retained: Option<PathBuf>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(job) = &self.job
            && !job.writing
        {
            job.progress.cancel();
        }
        if let Some((sender, worker)) = self.worker.take() {
            drop(sender);
            let _ = worker.join();
        }
    }
}

fn summary(project: &project::Project) -> Value {
    json!({"project":project.id,"source":project.roots[0],"copy":project.roots[1],"backup":project.last_backup})
}

fn folder(project: &project::Project, side: u8) -> Result<Value> {
    let path = match side {
        0 | 1 => &project.roots[usize::from(side)],
        2 => project
            .last_backup
            .as_ref()
            .context("No completed merge or backup yet.")?,
        _ => bail!("Choose a project folder."),
    };
    ensure!(path.is_absolute(), "Invalid saved folder.");
    Ok(json!(Folder::open(path)?.path))
}

fn direction(reverse: bool) -> Direction {
    if reverse {
        Direction::ToCopy
    } else {
        Direction::ToOriginal
    }
}

fn matches(row: &project::Row, filter: u8, needle: &str) -> bool {
    let show = match filter {
        0 => row.status != Status::Same,
        1 => row.status == Status::Copy,
        2 => row.status == Status::Original,
        3 => row.status.conflict(),
        4 => true,
        _ => false,
    };
    show && (needle.is_empty() || row.name.to_lowercase().contains(needle))
}

fn details(scan: &Scan, key: &Path) -> [String; 3] {
    scan.values(key).map(|value| match value {
        Some(Content::File { len, hash }) => format!("{len} bytes · BLAKE3 {hash}"),
        _ => project::describe(value),
    })
}

impl Engine {
    fn directory(&self) -> Result<PathBuf> {
        self.profile.clone().map_or_else(crate::data_dir, Ok)
    }

    fn session(&self, revision: u64) -> Result<&Session> {
        ensure!(
            revision == self.revision,
            "This result is out of date. Rescan first."
        );
        self.session.as_ref().context("Open a project first.")
    }

    fn fresh(&self, revision: u64) -> Result<Arc<Scan>> {
        let active = self.session(revision)?;
        ensure!(
            !active.watches.iter().flatten().any(|watch| watch.changed()),
            "Changes detected. Rescan the project before continuing."
        );
        Ok(active.scan.clone())
    }

    fn review(&mut self, plan: Review, mut description: Value) -> Value {
        self.token += 1;
        self.pending = Some(plan);
        description["token"] = json!(self.token);
        description
    }

    pub fn handle(&mut self, request: &Value) -> Result<Value> {
        let command = serde_json::from_value(request.clone())?;
        match command {
            Command::Cancel => {
                if let Some(job) = &self.job {
                    ensure!(!job.writing, "A verified write must finish before closing.");
                    job.progress.cancel();
                } else {
                    self.pending = None;
                }
                return Ok(json!(true));
            }
            Command::Status => return self.status(false),
            _ => ensure!(self.job.is_none(), "Wait for the current operation."),
        }
        match command {
            Command::Inputs { paths, parent } => Draft::inputs(&self.directory()?, &paths, parent),
            Command::SavedFolder { project, side } => {
                let library = project::list(&self.directory()?)?;
                let saved = library
                    .projects
                    .iter()
                    .find(|p| p.id == project)
                    .context("Refresh the project list.")?;
                folder(saved, side)
            }
            Command::Receipt { path } => recovery::receipt(&path),
            Command::Section { path, section } => Ok(json!(recovery::section(&path, &section)?)),
            Command::Retained => {
                let path = self
                    .retained
                    .as_ref()
                    .context("No copy was retained this session.")?;
                Ok(json!(Folder::open(path)?.path))
            }
            Command::Projects => {
                let library = project::list(&self.directory()?)?;
                Ok(
                    json!({"projects":library.projects.iter().map(summary).collect::<Vec<_>>(),"warnings":library.warnings}),
                )
            }
            Command::PreviewCopy {
                source,
                parent,
                name,
            } => {
                let store = self.directory()?;
                self.start(false, move |p| {
                    Draft::review(&store, &source, &parent, &name, p).map(Output::Draft)
                })
            }
            Command::Open { project } => {
                let store = self.directory()?;
                self.start(false, move |p| {
                    project::open(&store, project, p).map(Output::Session)
                })
            }
            Command::Stale { revision } => {
                let active = self.session(revision)?;
                Ok(json!(
                    active.watches.iter().flatten().any(|watch| watch.changed())
                ))
            }
            Command::Folder { revision, side } => {
                folder(&self.session(revision)?.scan.project, side)
            }
            Command::Changes {
                revision,
                query,
                filter,
                offset,
            } => {
                let scan = self.fresh(revision)?;
                let needle = query.trim().to_lowercase();
                let mut rows = vec![];
                let mut total = 0;
                for (index, row) in scan.rows.iter().enumerate() {
                    if !matches(row, filter, &needle) {
                        continue;
                    }
                    if total >= offset && rows.len() < 100 {
                        let inspect = scan.values(&row.key)[..2]
                            .iter()
                            .any(|v| matches!(v, Some(Content::File { .. })));
                        rows.push(json!({"index":index,"name":row.name,"status":row.status.label(),"sizes":row.sizes,
                            "selectable":!matches!(row.status,Status::TypeChange|Status::Same),"inspect":inspect,
                            "paths":scan.project.roots.each_ref().map(|root|root.join(&row.key)),
                            "hashes":scan.values(&row.key).map(|v| match v {Some(Content::File{hash,..})=>Some(hash), _=>None}),
                            "details":details(&scan,&row.key)}));
                    }
                    total += 1;
                }
                Ok(json!({"total":total,"rows":rows}))
            }
            Command::Incoming {
                revision,
                query,
                filter,
                reverse,
            } => {
                let scan = self.fresh(revision)?;
                let needle = query.trim().to_lowercase();
                let direction = direction(reverse);
                let indices: Vec<_> = scan
                    .rows
                    .iter()
                    .enumerate()
                    .filter_map(|(index, row)| {
                        (matches(row, filter, &needle) && direction.safe(row.status))
                            .then_some(index)
                    })
                    .collect();
                Ok(json!(indices))
            }
            Command::Adjacent {
                revision,
                query,
                filter,
                index,
                previous,
            } => {
                let scan = self.fresh(revision)?;
                let needle = query.trim().to_lowercase();
                let indexes: Vec<_> = scan
                    .rows
                    .iter()
                    .enumerate()
                    .filter_map(|(i, row)| matches(row, filter, &needle).then_some(i))
                    .collect();
                ensure!(!indexes.is_empty(), "No matching paths. Change the filter.");
                let position = if previous {
                    indexes
                        .partition_point(|&i| i < index)
                        .checked_sub(1)
                        .unwrap_or(indexes.len() - 1)
                } else {
                    indexes.partition_point(|&i| i <= index) % indexes.len()
                };
                Ok(json!(position))
            }
            Command::Inspect { revision, index } => {
                let scan = self.fresh(revision)?;
                let key = scan.rows.get(index).context("Select an item.")?.key.clone();
                let store = self.directory()?;
                self.start(false, move |p| {
                    project::preview(&store, &scan, &key, p).map(Output::Text)
                })
            }
            Command::Lines { offset, column } => {
                let view = self.preview.as_ref().context("Inspect a file first.")?;
                Ok(view.page(offset, column))
            }
            Command::FullLine { index } => {
                let view = self.preview.as_ref().context("Inspect a file first.")?;
                Ok(json!(view.rows.get(index).context("Select a line.")?))
            }
            Command::Review {
                revision,
                reverse,
                selected,
            } => {
                let scan = self.fresh(revision)?;
                let keys = selected
                    .into_iter()
                    .map(|i| {
                        scan.rows
                            .get(i)
                            .map(|r| r.key.clone())
                            .context("Invalid selection.")
                    })
                    .collect::<Result<BTreeSet<_>>>()?;
                let plan = project::review(scan, &keys, direction(reverse))?;
                let reply = json!({"phrase":plan.phrase(),"direction":plan.direction.label(),
                    "target":plan.scan.project.roots[plan.direction.receiver()],"count":plan.edits.len(),
                    "parents":plan.edits.iter().filter(|item|item.automatic).count(),
                    "overrides":plan.overrides,"removals":plan.removals});
                Ok(self.review(Review::Merge(plan), reply))
            }
            Command::Actions { token, offset } => {
                ensure!(token == self.token, "Review the merge again.");
                if let Some(Review::Create(draft)) = &self.pending {
                    return Ok(json!(draft.entries(offset)));
                }
                if let Some(Review::Discard {
                    scan,
                    target,
                    retained,
                }) = &self.pending
                {
                    let rows: Vec<_> = retained
                        .iter()
                        .skip(offset)
                        .take(100)
                        .map(|&index| {
                            let row = &scan.rows[index];
                            let values = details(scan, &row.key);
                            json!({"action":"Retain","path":row.key,"status":row.status.label(),
                                "from":scan.project.roots[1].join(&row.key),"to":target.join(&row.key),
                                "risk":false,"automatic":false,"before":"Unused destination",
                                "after":values[1],"base":values[2]})
                        })
                        .collect();
                    return Ok(json!(rows));
                }
                let Some(Review::Merge(plan)) = &self.pending else {
                    bail!("Review the operation first.")
                };
                let receiver = plan.direction.receiver();
                let rows:Vec<_> = plan.edits.iter().skip(offset).take(100).map(|edit| {
                    let values = details(&plan.scan,&edit.key);
                    json!({"action":edit.label(),"path":edit.key,"status":edit.status.label(),
                        "from":plan.scan.project.roots[1-receiver].join(&edit.key),
                        "to":plan.scan.project.roots[receiver].join(&edit.key),"risk":!plan.direction.safe(edit.status),
                        "automatic":edit.automatic,"before":values[receiver],"after":values[1-receiver],"base":values[2]})
                }).collect();
                Ok(json!(rows))
            }
            Command::ReviewDiscard { revision } => {
                let scan = self.fresh(revision)?;
                let recovery = scan.project.roots[1]
                    .with_file_name(format!("Rusty Fork discarded {}", scan.project.id));
                ensure!(
                    matches!(std::fs::symlink_metadata(&recovery),Err(error) if error.kind()==std::io::ErrorKind::NotFound),
                    "The recovery name is unavailable: {}",
                    recovery.display()
                );
                let retained: Vec<_> = scan
                    .rows
                    .iter()
                    .enumerate()
                    .filter_map(|(index, row)| scan.values(&row.key)[1].is_some().then_some(index))
                    .collect();
                let info = json!({"phrase":"DISCARD","source":scan.project.roots[0],"copy":scan.project.roots[1],
                    "target":recovery,"count":retained.len(),"changes":scan.rows.iter().filter(|r| r.status!=Status::Same).count(),
                    "conflicts":scan.rows.iter().filter(|r| r.status.conflict()).count()});
                Ok(self.review(
                    Review::Discard {
                        scan,
                        target: recovery,
                        retained,
                    },
                    info,
                ))
            }
            Command::Commit { token, phrase } => {
                ensure!(token == self.token, "This review expired.");
                let store = self.directory()?;
                match self
                    .pending
                    .as_ref()
                    .context("Review the operation first.")?
                {
                    Review::Create(_) => {
                        ensure!(phrase == "CREATE", "Confirm the full copy first.")
                    }
                    Review::Merge(plan) => {
                        self.fresh(self.revision)?;
                        ensure!(phrase == plan.phrase(), "Type {} exactly.", plan.phrase());
                    }
                    Review::Discard { .. } => {
                        self.fresh(self.revision)?;
                        ensure!(phrase == "DISCARD", "Type DISCARD exactly.");
                    }
                }
                let review = self.pending.take().context("Review the operation first.")?;
                self.session = None;
                self.preview = None;
                self.start(true, move |p| {
                    let profile = Folder::open(&store)?;
                    let _writer = File::options().write(true).create(true).truncate(false)
                        .custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT)
                        .share_mode(0).open(profile.path.join("writer.lock"))
                        .context("Cannot lock the project library. Finish any other Fork operation first.")?;
                    match review {
                        Review::Create(draft) => draft.create(&store, p).map(Output::Session),
                        Review::Merge(plan) => {
                            project::apply(&store, &plan, &phrase, p).map(Output::Session)
                        }
                        Review::Discard { scan, .. } => {
                            project::discard(&store, &scan, &phrase, p).map(Output::Retired)
                        }
                    }
                })
            }
            Command::Cancel | Command::Status => unreachable!(),
        }
    }

    fn start(
        &mut self,
        writing: bool,
        run: impl FnOnce(&mut Progress) -> Result<Output> + Send + 'static,
    ) -> Result<Value> {
        // Windows cancels outstanding directory notifications when the scanning
        // thread exits. Keep that thread alive across reads, reviews and writes.
        if self.worker.is_none() {
            let (sender, jobs) = mpsc::channel::<Work>();
            let worker = thread::Builder::new().spawn(move || {
                for job in jobs {
                    job();
                }
            })?;
            self.worker = Some((sender, worker));
        }
        let progress = Progress::default();
        let mut worker_progress = progress.clone();
        let (reply, result) = mpsc::channel();
        let work = move || {
            let output = run(&mut worker_progress);
            let _ = reply.send(worker_progress.check().and(output));
        };
        self.worker
            .as_ref()
            .context("No worker available.")?
            .0
            .send(Box::new(work))
            .map_err(|_| anyhow::anyhow!("Restart Fork to resume work."))?;
        self.job = Some(Job {
            result,
            progress,
            writing,
        });
        Ok(json!(true))
    }

    fn status(&mut self, wait: bool) -> Result<Value> {
        let job = self.job.as_ref().context("Nothing is running.")?;
        let result = if wait {
            job.result.recv().map_err(|_| TryRecvError::Disconnected)
        } else {
            job.result.try_recv()
        };
        if matches!(result, Err(TryRecvError::Empty)) {
            return Ok(json!({"running":true,"label":job.progress.label()}));
        }
        let cancelled = job.progress.check();
        self.job = None;
        cancelled?;
        let outcome = result.context("The worker stopped. Restart Fork.")??;
        Ok(match outcome {
            Output::Draft(draft) => {
                let info = json!({"running":false,"source":draft.source,"copy":draft.destination,
                    "phrase":"CREATE","count":draft.files+draft.folders,
                    "files":draft.files,"folders":draft.folders,"bytes":draft.bytes});
                self.review(Review::Create(draft), info)
            }
            Output::Session(session) => {
                self.revision += 1;
                self.pending = None;
                self.preview = None;
                let scan = &session.scan;
                let count = |status| scan.rows.iter().filter(|r| r.status == status).count();
                let info = json!({"running":false,"revision":self.revision,"info":summary(&scan.project),
                    "count":scan.rows.len(),"original":count(Status::Original),"copy":count(Status::Copy),
                    "conflicts":scan.rows.iter().filter(|r| r.status.conflict()).count(),
                    "watched":session.watches.iter().all(Option::is_some)});
                self.session = Some(session);
                info
            }
            Output::Text(view) => {
                let info = json!({"running":false,"label":view.label,"changes":view.changes,"count":view.rows.len(),"columns":view.columns()});
                self.preview = Some(view);
                info
            }
            Output::Retired(recovery) => {
                self.retained = Some(recovery.clone());
                json!({"running":false,"recovery":recovery})
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn fixture() -> Result<(Engine, TempDir, Value)> {
        let fixture = tempfile::tempdir_in(std::env::current_dir()?)?;
        let root = fixture.path();
        let profile = root.join("profile");
        let source = root.join("source");
        fs::create_dir(&profile)?;
        fs::create_dir(&source)?;
        fs::write(source.join("note"), "original")?;
        let mut engine = Engine::default();
        engine.profile.replace(profile);
        engine.handle(&json!({"op":"previewCopy","source":source,"parent":root,"name":"copy"}))?;
        let review = engine.status(true)?;
        Ok((engine, fixture, review))
    }

    #[test]
    fn handoff_stages_only_valid_folders_without_replacing_a_review() -> Result<()> {
        let (mut engine, dir, preview) = fixture()?;
        let root = dir.path();
        let source = root.join("source");
        let destination = root.join("new");
        fs::create_dir(root.join("source - Fork"))?;
        let approved = engine.handle(&json!({"op":"inputs","paths":[source]}))?;
        assert_eq!(approved["name"], "source - Fork (2)");
        let pair = engine.handle(&json!({"op":"inputs","paths":[source,destination]}))?;
        assert_eq!(pair["name"], "new");
        let handoff = engine.handle(&json!({"op":"inputs","paths":[source,root],"parent":true}))?;
        assert_eq!(handoff["name"], "source - Fork (2)");
        assert!(
            engine
                .handle(&json!({"op":"inputs","paths":[source,source],"parent":true}))
                .is_err()
        );
        for rejected in [
            json!([]),
            json!([source, destination, root]),
            json!([source.join("note")]),
            json!([source, source.join("nested")]),
            json!([source, root.join("profile")]),
            json!([source, "relative"]),
            json!([root, destination]),
        ] {
            assert!(
                engine
                    .handle(&json!({"op":"inputs","paths":rejected}))
                    .is_err()
            );
        }
        engine.handle(&json!({"op":"previewCopy","source":source,"parent":root,"name":"new"}))?;
        engine.handle(&json!({"op":"cancel"}))?;
        assert!(engine.status(true).is_err());
        let actions =
            engine.handle(&json!({"op":"actions","token":preview["token"],"offset":0}))?;
        assert_eq!(actions[0]["from"], json!(source.join("note")));
        assert_eq!(actions[0]["to"], json!(root.join(r"copy\note")));
        assert!(!destination.exists() && !root.join("copy").exists());
        Ok(())
    }

    #[test]
    fn preview_does_not_copy_and_rechecks_inputs_before_writing() -> Result<()> {
        let (mut engine, dir, preview) = fixture()?;
        let copy = dir.path().join("copy");
        assert!(!copy.exists());
        let source = dir.path().join(r"source\note");
        let modified = fs::metadata(&source)?.modified()?;
        fs::write(&source, "modified")?;
        File::options()
            .write(true)
            .open(&source)?
            .set_modified(modified)?;
        engine.handle(&json!({"op":"commit","token":preview["token"],"phrase":"CREATE"}))?;
        assert!(engine.status(true).is_err());
        assert!(!copy.exists());
        Ok(())
    }

    #[test]
    fn discard_review_lists_only_retained_copy_entries_and_cancels_without_moving() -> Result<()> {
        let (mut engine, dir, preview) = fixture()?;
        engine.handle(&json!({"op":"commit","token":preview["token"],"phrase":"CREATE"}))?;
        let info = engine.status(true)?;
        let working = dir.path().join("copy");
        fs::write(dir.path().join(r"source\original-only"), "external")?;
        fs::create_dir(working.join("empty"))?;
        fs::write(working.join("note"), "edited")?;
        engine.handle(&json!({"op":"open","project":info["info"]["project"]}))?;
        let scan = engine.status(true)?;
        let plan = engine.handle(&json!({"op":"reviewDiscard","revision":scan["revision"]}))?;
        assert_eq!(plan["count"], 2);
        let target = PathBuf::from(plan["target"].as_str().unwrap());
        let actions = engine.handle(&json!({"op":"actions","token":plan["token"],"offset":0}))?;
        assert_eq!(actions[0]["path"], "empty");
        assert_eq!(actions[1]["from"], json!(working.join("note")));
        assert_eq!(actions[1]["to"], json!(target.join("note")));
        assert_eq!(actions[1]["status"], "Copy changed");
        engine.handle(&json!({"op":"cancel"}))?;
        assert!(
            engine
                .handle(&json!({"op":"commit","token":plan["token"],"phrase":"DISCARD"}))
                .is_err()
        );
        assert!(!target.exists());
        assert!(working.join("empty").is_dir());
        assert_eq!(fs::read_to_string(working.join("note"))?, "edited");
        assert_eq!(
            fs::read_to_string(dir.path().join(r"source\note"))?,
            "original"
        );
        Ok(())
    }

    #[test]
    fn concurrent_writer_cannot_retire_a_project_during_another_operation() -> Result<()> {
        let (mut engine, dir, preview) = fixture()?;
        engine.handle(&json!({"op":"commit","token":preview["token"],"phrase":"CREATE"}))?;
        let info = engine.status(true)?;
        let plan = engine.handle(&json!({"op":"reviewDiscard","revision":info["revision"]}))?;
        let lock = File::options()
            .write(true)
            .share_mode(0)
            .open(dir.path().join(r"profile\writer.lock"))?;
        engine.handle(&json!({"op":"commit","token":plan["token"],"phrase":"DISCARD"}))?;
        assert!(engine.status(true).is_err());
        drop(lock);
        assert_eq!(
            fs::read_to_string(dir.path().join(r"copy\note"))?,
            "original"
        );
        engine.handle(&json!({"op":"open","project":info["info"]["project"]}))?;
        let reopened = engine.status(true)?;
        let plan = engine.handle(&json!({"op":"reviewDiscard","revision":reopened["revision"]}))?;
        engine.handle(&json!({"op":"commit","token":plan["token"],"phrase":"DISCARD"}))?;
        let result = engine.status(true)?;
        assert_eq!(result["recovery"], plan["target"]);
        let retained = PathBuf::from(result["recovery"].as_str().unwrap());
        assert_eq!(engine.handle(&json!({"op":"retained"}))?, json!(retained));
        assert_eq!(fs::read_to_string(retained.join("note"))?, "original");
        assert_eq!(
            fs::read_to_string(dir.path().join(r"source\note"))?,
            "original"
        );
        Ok(())
    }

    #[test]
    fn incoming_excludes_conflicts_and_override_preserves_a_backup() -> Result<()> {
        let (mut engine, dir, preview) = fixture()?;
        let source = dir.path().join(r"source\note");
        let copy = dir.path().join(r"copy\note");
        engine.handle(&json!({"op":"commit","token":preview["token"],"phrase":"CREATE"}))?;
        let info = engine.status(true)?;
        fs::write(&copy, "work")?;
        fs::write(&source, "external")?;
        engine.handle(&json!({"op":"open","project":info["info"]["project"]}))?;
        let scan = engine.status(true)?;
        let revision = &scan["revision"];
        let safe = engine.handle(
            &json!({"op":"incoming","revision":revision,"query":"","filter":0,"reverse":false}),
        )?;
        assert_eq!(safe, json!([]));
        let request = json!({"op":"review","revision":revision,"reverse":false,"selected":[0]});
        let plan = engine.handle(&request)?;
        assert_eq!(plan["phrase"], "OVERRIDE");
        let actions = engine.handle(&json!({"op":"actions","token":plan["token"],"offset":0}))?;
        assert_eq!(actions[0]["risk"], true);
        assert_eq!(actions[0]["to"], json!(source));
        assert_eq!(actions[0]["from"], json!(copy));
        assert_eq!(engine.handle(&json!({"op":"adjacent","revision":revision,"query":"NOTE","filter":3,"index":0,"previous":true}))?,0);
        assert!(
            engine
                .handle(&json!({"op":"commit","token":plan["token"],"phrase":"MERGE"}))
                .is_err()
        );
        assert_eq!(fs::read_to_string(&source)?, "external");
        let plan = engine.handle(&request)?;
        engine.handle(&json!({"op":"commit","token":plan["token"],"phrase":"OVERRIDE"}))?;
        let result = engine.status(true)?;
        assert_eq!(fs::read_to_string(source)?, "work");
        let backup = PathBuf::from(result["info"]["backup"].as_str().unwrap());
        let receipt = engine.handle(&json!({"op":"receipt","path":backup}))?;
        assert!(
            receipt["text"]
                .as_str()
                .unwrap()
                .contains("Replace\tConflict\tnote")
        );
        assert_eq!(
            engine.handle(&json!({"op":"section","path":backup,"section":"previous"}))?,
            json!(backup.join("previous"))
        );
        assert!(
            engine
                .handle(&json!({"op":"section","path":backup,"section":".."}))
                .is_err()
        );
        assert!(
            engine
                .handle(&json!({"op":"receipt","path":backup.join("previous")}))
                .is_err()
        );
        assert_eq!(
            fs::read_to_string(backup.join(r"previous\note"))?,
            "external"
        );
        Ok(())
    }
}

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod explorer;
mod guard;
mod panels;
mod project;
mod text;
mod work;

use anyhow::Result;
use project::{Direction, Library, Plan, Project, Scan, Session, Status};
use pulse_ui::{
    Shell, eframe,
    egui::{self, *},
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use text::TextView;
use uuid::Uuid;
use work::{Job, Progress};

fn main() {
    pulse_ui::run("Fork", |cc, shell| App::new(&cc.egui_ctx, shell));
}

const PROJECTS: usize = 0;
const CHANGES: usize = 1;
const INSPECT: usize = 2;
const EXPLORER: usize = 3;

enum Output {
    Library(Library),
    Scanned(Session, &'static str),
    Preview(usize, TextView),
    Review(Plan),
    Discarded(Uuid, PathBuf),
    Integrated(bool),
    Picked(bool, Option<PathBuf>),
    Opened,
}

enum Confirm {
    Merge(Plan),
    Discard(Arc<Scan>),
    Integration(bool),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    Differences,
    Copy,
    Original,
    Conflicts,
    All,
}

impl Filter {
    fn label(self) -> &'static str {
        match self {
            Self::Differences => "Differences",
            Self::Copy => "Copy changed",
            Self::Original => "Original changed",
            Self::Conflicts => "Conflicts",
            Self::All => "All paths",
        }
    }

    fn matches(self, status: Status) -> bool {
        match self {
            Self::Differences => status != Status::Same,
            Self::Copy => status == Status::Copy,
            Self::Original => status == Status::Original,
            Self::Conflicts => status.conflict(),
            Self::All => true,
        }
    }
}

struct App {
    shell: Shell,
    page: usize,
    source: String,
    destination: String,
    projects: Vec<Project>,
    session: Option<Session>,
    stale: bool,
    counts: [usize; 3],
    filter: Filter,
    query: String,
    visible: Vec<usize>,
    direction: Direction,
    selected: BTreeSet<PathBuf>,
    inspection: Option<(usize, TextView)>,
    confirmation: Option<Confirm>,
    phrase: String,
    recovery: Option<PathBuf>,
    job: Option<Job<Output>>,
    writing: bool,
    error: Option<String>,
}

fn suggested(source: &str) -> String {
    let path = Path::new(source);
    path.file_name().map_or_else(String::new, |name| {
        path.with_file_name(format!("{} - Fork", name.to_string_lossy()))
            .display()
            .to_string()
    })
}

impl App {
    fn new(ctx: &egui::Context, shell: Shell) -> Self {
        let mut args = std::env::args_os().skip(1).filter(|arg| arg != "--fork");
        let source = args
            .next()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let destination = args
            .next()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| suggested(&source));
        let mut app = Self {
            shell,
            page: PROJECTS,
            source,
            destination,
            projects: Vec::new(),
            session: None,
            stale: false,
            counts: [0; 3],
            filter: Filter::Differences,
            query: String::new(),
            visible: Vec::new(),
            direction: Direction::ToOriginal,
            selected: BTreeSet::new(),
            inspection: None,
            confirmation: None,
            phrase: String::new(),
            recovery: None,
            job: None,
            writing: false,
            error: None,
        };
        app.reload(ctx);
        app
    }

    fn start(
        &mut self,
        ctx: &Context,
        title: &str,
        writing: bool,
        work: impl FnOnce(&Path, &mut Progress) -> Result<Output> + Send + 'static,
    ) {
        if self.job.is_some() {
            return;
        }
        let dir = self.shell.dir.clone();
        self.error = None;
        self.writing = writing;
        self.job = Some(Job::start(ctx, title, !writing, move |p| work(&dir, p)));
        ctx.request_repaint();
    }

    fn reload(&mut self, ctx: &Context) {
        self.start(ctx, "Opening project records…", false, |dir, _| {
            project::list(dir).map(Output::Library)
        });
    }

    fn pick(&mut self, ctx: &Context, source: bool) {
        self.start(ctx, "Choose a local folder…", false, move |_, _| {
            let title = if source {
                "Choose the original folder"
            } else {
                "Choose the parent for a new copy"
            };
            Ok(Output::Picked(
                source,
                rfd::FileDialog::new().set_title(title).pick_folder(),
            ))
        });
    }

    fn set_source(&mut self, folder: &Path) {
        self.source = folder.display().to_string();
        self.destination = suggested(&self.source);
        self.page = PROJECTS;
    }

    fn create(&mut self, ctx: &Context) {
        let left = PathBuf::from(&self.source);
        let right = PathBuf::from(&self.destination);
        self.start(
            ctx,
            "Checking source and destination…",
            true,
            move |dir, p| {
                let session = project::create(dir, &left, &right, p)?;
                Ok(Output::Scanned(
                    session,
                    "Independent working copy created.",
                ))
            },
        );
    }

    fn open(&mut self, ctx: &Context, id: Uuid) {
        self.start(ctx, "Checking both folders…", false, move |dir, p| {
            Ok(Output::Scanned(project::open(dir, id, p)?, ""))
        });
    }

    fn show_folder(&mut self, ctx: &Context, folder: PathBuf) {
        self.start(ctx, "Opening Explorer…", false, move |_, _| {
            let folder = guard::Folder::open(&folder)?;
            let windows = std::env::var_os("WINDIR")
                .ok_or_else(|| anyhow::anyhow!("Windows folder unavailable."))?;
            std::process::Command::new(PathBuf::from(windows).join("explorer.exe"))
                .arg(folder.path)
                .spawn()?;
            Ok(Output::Opened)
        });
    }

    fn inspect(&mut self, ctx: &Context, scan: Arc<Scan>, index: usize) {
        self.start(
            ctx,
            "Checking selected contents…",
            false,
            move |dir, p| {
                let view = project::preview(dir, &scan, &scan.rows[index].key, p)?;
                Ok(Output::Preview(index, view))
            },
        );
    }

    fn review(&mut self, ctx: &Context, scan: Arc<Scan>) {
        if self.selected.is_empty() || self.stale {
            return;
        }
        let keys = self.selected.clone();
        let direction = self.direction;
        self.start(
            ctx,
            "Preparing the exact list of actions…",
            false,
            move |_, _| project::review(scan, &keys, direction).map(Output::Review),
        );
    }

    fn confirm(&mut self, action: Confirm) {
        self.phrase.clear();
        self.confirmation = Some(action);
    }

    fn execute(&mut self, ctx: &Context, action: Confirm) {
        let phrase = std::mem::take(&mut self.phrase);
        match action {
            Confirm::Merge(plan) => self.start(
                ctx,
                "Rechecking the reviewed folders…",
                true,
                move |dir, p| {
                    Ok(Output::Scanned(
                        project::apply(dir, &plan, &phrase, p)?,
                        "Merge complete. Backup available beside the destination.",
                    ))
                },
            ),
            Confirm::Discard(scan) => {
                self.start(ctx, "Verifying the working copy…", true, move |dir, p| {
                    Ok(Output::Discarded(
                        scan.project.id,
                        project::discard(dir, &scan, &phrase, p)?,
                    ))
                })
            }
            Confirm::Integration(enable) => {
                self.start(ctx, "Updating your Explorer menu…", true, move |_, _| {
                    explorer::integration(enable)?;
                    Ok(Output::Integrated(enable))
                })
            }
        }
    }

    fn filter_rows(&mut self) {
        self.visible.clear();
        let Some(session) = &self.session else { return };
        let mut filter = pulse_ui::TextFilter::new(&self.query);
        self.visible.extend(
            session
                .scan
                .rows
                .iter()
                .enumerate()
                .filter_map(|(index, row)| {
                    (self.filter.matches(row.status) && filter.matches(&row.name)).then_some(index)
                }),
        );
    }

    fn receive(&mut self, outcome: Result<Output>) {
        self.job = None;
        let writing = std::mem::take(&mut self.writing);
        let output = match outcome {
            Ok(result) => result,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                if writing && self.session.is_some() {
                    self.stale = true;
                }
                return;
            }
        };
        match output {
            Output::Library(library) => {
                self.projects = library.projects;
                if !library.warnings.is_empty() {
                    self.error = Some(library.warnings.join("\n"));
                }
            }
            Output::Scanned(session, message) => {
                self.counts = [0; 3];
                for row in &session.scan.rows {
                    match row.status {
                        Status::Original => self.counts[0] += 1,
                        Status::Copy => self.counts[1] += 1,
                        Status::Conflict | Status::TypeChange => self.counts[2] += 1,
                        Status::Same => {}
                    }
                }
                let project = session.scan.project.clone();
                self.projects.retain(|s| s.id != project.id);
                self.projects.insert(0, project);
                self.session = Some(session);
                self.stale = false;
                self.selected.clear();
                self.inspection = None;
                self.query.clear();
                self.filter = Filter::Differences;
                self.direction = Direction::ToOriginal;
                self.filter_rows();
                self.page = CHANGES;
                if !message.is_empty() {
                    self.shell.notice(message);
                }
            }
            Output::Preview(index, content) => {
                self.page = INSPECT;
                self.inspection = Some((index, content));
            }
            Output::Review(plan) => self.confirm(Confirm::Merge(plan)),
            Output::Discarded(id, path) => {
                self.projects.retain(|s| s.id != id);
                self.session = None;
                self.inspection = None;
                self.selected.clear();
                self.page = PROJECTS;
                self.recovery = Some(path);
            }
            Output::Integrated(enable) => self.shell.notice(if enable {
                "Explorer command added."
            } else {
                "Explorer command removed."
            }),
            Output::Picked(true, Some(path)) => self.set_source(&path),
            Output::Picked(false, Some(parent)) => {
                let name = Path::new(&self.destination)
                    .file_name()
                    .unwrap_or_else(|| std::ffi::OsStr::new("Working copy"));
                self.destination = parent.join(name).display().to_string();
            }
            Output::Opened | Output::Picked(_, None) => {}
        }
    }

    fn events(&mut self, ctx: &Context) {
        if let Some(outcome) = self.job.as_ref().and_then(Job::poll) {
            self.receive(outcome);
        }
        if self.writing && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.shell
                .notice("Wait for the operation to finish before closing Fork.");
        }
        if self.job.is_some() {
            return;
        }
        if let Some(session) = &self.session
            && !self.stale
        {
            self.stale = session.watches.iter().flatten().any(guard::Watch::changed);
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        if self.confirmation.is_some() {
            return;
        }
        if let Some(path) = pulse_ui::dropped(ctx).first() {
            self.set_source(path);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::O)) {
            self.pick(ctx, true);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5)) {
            if matches!(self.page, CHANGES | INSPECT)
                && let Some(session) = &self.session
            {
                self.open(ctx, session.scan.project.id);
            } else {
                self.reload(ctx);
            }
        }
        if self.page == INSPECT && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.page = CHANGES;
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.events(ctx);
        self.shell.nav(
            ctx,
            &mut self.page,
            &[
                ("\u{e8b7}", "Projects"),
                ("\u{e8aa}", "Changes"),
                ("\u{e721}", "Inspect"),
                ("\u{e713}", "Explorer"),
            ],
            "Ctrl+O  Choose folder\nF5  Rescan\nF7  Next difference",
        );
        let t = self.shell.t;
        pulse_ui::body(t).show(ctx, |ui| {
            if let Some(job) = &self.job {
                ui.heading(if self.writing {
                    "Working on your changes"
                } else {
                    "Working…"
                });
                pulse_ui::panel(ui, t, |ui| {
                    job.show(ui);
                    if self.writing {
                        ui.label(pulse_ui::small(
                            t,
                            "Keep Fork open until this operation finishes.",
                        ));
                    }
                });
                return;
            }
            if let Some(error) = self.error.clone() {
                ui.horizontal(|ui| {
                    if ui.small_button("Dismiss").clicked() {
                        self.error = None;
                    }
                    if ui.small_button("Copy").clicked() {
                        ctx.copy_text(error.clone());
                    }
                    ui.add(Label::new(RichText::new(&error).color(t.danger)).truncate())
                        .on_hover_text(error);
                });
            }
            match self.page {
                PROJECTS => self.projects_page(ui, t),
                EXPLORER => self.explorer_page(ui, t),
                _ => {
                    let Some(session) = &self.session else {
                        pulse_ui::empty(
                            ui,
                            t,
                            "\u{e8b7}",
                            "No project open",
                            "Choose a saved comparison or make an independent working copy first.",
                        );
                        if pulse_ui::primary(ui, t, "Projects").clicked() {
                            self.page = PROJECTS;
                        }
                        return;
                    };
                    let scan = session.scan.clone();
                    if self.stale || session.watches.iter().any(Option::is_none) {
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Rescan  F5").clicked() {
                                self.open(ctx, scan.project.id);
                            }
                            ui.colored_label(
                                t.warning,
                                if self.stale {
                                    "Files changed. Rescan to review a fresh selection."
                                } else {
                                    "Live alerts unavailable. Rescan after editing."
                                },
                            );
                        });
                    }
                    if self.page == CHANGES {
                        self.changes_page(ui, t, scan);
                    } else {
                        self.inspect_page(ui, t, scan);
                    }
                }
            }
        });
        self.dialog(ctx, t);
        self.shell.finish(ctx);
    }
}

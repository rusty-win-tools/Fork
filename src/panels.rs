use super::*;
use project::{Content, Row, describe};
use pulse_ui::{self as kit, Palette};

fn path_input(ui: &mut Ui, t: Palette, label: &str, value: &mut String, hint: &str) -> bool {
    ui.horizontal(|ui| {
        ui.add_sized(
            [82., kit::CONTROL],
            Label::new(kit::small(t, label)).halign(Align::Min),
        );
        ui.add_sized(
            [ui.available_width() - 46., kit::CONTROL],
            TextEdit::singleline(value).hint_text(hint),
        );
        kit::glyph_button(ui, "\u{e8b7}", hint).clicked()
    })
    .inner
}

fn short(value: Option<&Content>) -> String {
    match value {
        Some(Content::File { hash, len }) => format!(
            "{} · {}",
            kit::bytes(*len),
            hash.chars().take(9).collect::<String>()
        ),
        _ => describe(value),
    }
}

fn long(value: Option<&Content>) -> String {
    match value {
        Some(Content::File { hash, len }) => format!("{len} bytes\nBLAKE3: {hash}"),
        _ => describe(value),
    }
}

fn tint(t: Palette, status: Status) -> Color32 {
    match status {
        Status::Same => t.sub,
        Status::Copy => t.series[0],
        Status::Original => t.series[2],
        Status::Conflict | Status::TypeChange => t.danger,
    }
}

fn checkbox(ui: &mut Ui, row: &Row, selected: &mut BTreeSet<PathBuf>, label: &str) {
    let mut checked = selected.contains(&row.key);
    let available = !matches!(row.status, Status::Same | Status::TypeChange);
    let response = ui
        .add_enabled(available, Checkbox::new(&mut checked, label))
        .on_disabled_hover_text(if row.status == Status::Same {
            "No changes"
        } else {
            "Resolve file/folder conflicts manually."
        });
    if response.changed() {
        if checked {
            selected.insert(row.key.clone());
        } else {
            selected.remove(&row.key);
        }
    }
}

fn table_row(ui: &mut Ui, t: Palette, cells: [&str; 4], selected: bool, header: bool) -> Response {
    kit::row(
        ui,
        t,
        &[
            (cells[0], 0.43, Align::Min),
            (cells[1], 0.15, Align::Max),
            (cells[2], 0.15, Align::Max),
            (cells[3], 0.27, Align::Min),
        ],
        header,
        selected,
    )
}

fn show_review(ui: &mut Ui, t: Palette, plan: &Plan) {
    let dest = plan.direction.receiver();
    let path = plan.scan.project.roots[dest].display().to_string();
    ui.label(kit::section(format!(
        "Review {} actions  ·  {}",
        plan.edits.len(),
        plan.direction.label()
    )));
    ui.add(Label::new(format!("Destination: {path}")).truncate())
        .on_hover_text(path);
    ui.label(kit::small(t, "Files will be staged, then prior versions moved to a backup beside the destination. A failed batch may apply only some steps."));
    ui.colored_label(
        if plan.overrides > 0 || plan.removals > 0 {
            t.danger
        } else {
            t.sub
        },
        format!(
            "{} overrides of destination edits  ·  {} removals  ·  * required parent folder",
            plan.overrides, plan.removals
        ),
    );
    table_row(
        ui,
        t,
        ["Relative path", "Before", "After", "Action"],
        false,
        true,
    );
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 3.;
        let height = (ui.ctx().content_rect().height() - 345.).clamp(90., 420.);
        ScrollArea::vertical()
            .id_salt("review-actions")
            .max_height(height)
            .show_rows(ui, kit::ROW, plan.edits.len(), |ui, range| {
                for edit in &plan.edits[range] {
                    let values = plan.scan.values(&edit.key);
                    let path = edit.key.display().to_string();
                    let action =
                        format!("{}{}", edit.label(), if edit.automatic { " *" } else { "" });
                    let risk = !plan.direction.safe(edit.status);
                    let response = table_row(
                        ui,
                        t,
                        [
                            &path,
                            &describe(values[dest]),
                            &describe(values[1 - dest]),
                            &action,
                        ],
                        risk,
                        false,
                    );
                    if risk {
                        ui.painter().rect_filled(
                            response.rect.with_max_x(response.rect.left() + 3.),
                            2,
                            t.danger,
                        );
                    }
                    response.on_hover_text(format!(
                        "{path}\n{}\nBefore: {}\nAfter: {}",
                        edit.status.label(),
                        long(values[dest]),
                        long(values[1 - dest])
                    ));
                }
            });
    });
}

impl App {
    pub(super) fn projects_page(&mut self, ui: &mut Ui, t: Palette) {
        let ctx = ui.ctx().clone();
        kit::header(ui, "Working copies", |ui| {
            if kit::glyph_button(ui, "\u{e72c}", "Reload project records  (F5)").clicked() {
                self.reload(&ctx);
            }
        });
        if let Some(path) = self.recovery.clone() {
            ui.horizontal(|ui| {
                if kit::glyph_button(ui, "\u{e711}", "Dismiss recovery location").clicked() {
                    self.recovery = None;
                }
                if ui.button("Open retained copy").clicked() {
                    self.show_folder(&ctx, path.clone());
                }
                if ui.button("Copy path").clicked() {
                    ctx.copy_text(path.display().to_string());
                }
                ui.add(Label::new(kit::small(t, path.display().to_string())).truncate())
                    .on_hover_text(path.display().to_string());
            });
        }
        kit::panel(ui, t, |ui| {
            ui.label(kit::section("Start a fork"));
            let before = suggested(&self.source);
            if path_input(
                ui,
                t,
                "Original",
                &mut self.source,
                "Choose or drop an existing local folder",
            ) {
                self.pick(&ctx, true);
            }
            if before != suggested(&self.source)
                && (before == self.destination || self.destination.is_empty())
            {
                self.destination = suggested(&self.source);
            }
            if path_input(
                ui,
                t,
                "New copy",
                &mut self.destination,
                "Choose a parent, then enter a new folder name",
            ) {
                self.pick(&ctx, false);
            }
            ui.horizontal(|ui| {
                if ui.add_enabled_ui(!self.source.is_empty() && !self.destination.is_empty(),
                    |ui| kit::primary(ui, t, "Create full copy")).inner.clicked() {
                    self.create(&ctx);
                }
                ui.add(Label::new(kit::small(t, "Needs space for all files. No links. Nothing returns to the original until you approve a merge.")).wrap());
            });
        });
        ui.label(kit::section("Saved comparisons"));
        if self.projects.is_empty() {
            ui.label(kit::small(
                t,
                "Copies you create here can be compared again after restarting Fork.",
            ));
            return;
        }
        ScrollArea::vertical().id_salt("projects").show_rows(
            ui,
            62.,
            self.projects.len(),
            |ui, range| {
                for index in range {
                    let project = self.projects[index].clone();
                    let active = self
                        .session
                        .as_ref()
                        .is_some_and(|s| s.scan.project.id == project.id);
                    let names = project
                        .roots
                        .each_ref()
                        .map(|path| path.file_name().unwrap_or_default().to_string_lossy());
                    let row = kit::item(
                        ui,
                        t,
                        &format!("{}  →  {}", names[0], names[1]),
                        &project.roots[1].display().to_string(),
                        active,
                    )
                    .on_hover_text(format!(
                        "Original: {}\nCopy: {}",
                        project.roots[0].display(),
                        project.roots[1].display()
                    ));
                    if row.clicked() {
                        self.open(&ctx, project.id);
                    }
                    row.context_menu(|ui| {
                        if ui.button("Compare now").clicked() {
                            self.open(&ctx, project.id);
                            ui.close();
                        }
                        for (i, label) in ["Open original", "Open working copy"].iter().enumerate()
                        {
                            if ui.button(*label).clicked() {
                                self.show_folder(&ctx, project.roots[i].clone());
                                ui.close();
                            }
                        }
                        if let Some(path) = &project.last_backup
                            && ui.button("Open last backup").clicked()
                        {
                            self.show_folder(&ctx, path.clone());
                            ui.close();
                        }
                        if ui.button("Copy working path").clicked() {
                            ctx.copy_text(project.roots[1].display().to_string());
                            ui.close();
                        }
                    });
                }
            },
        );
    }

    fn direction_bar(&mut self, ui: &mut Ui, t: Palette, scan: &Arc<Scan>) {
        let prior = self.direction;
        ui.horizontal_wrapped(|ui| {
            for direction in [Direction::ToOriginal, Direction::ToCopy] {
                ui.selectable_value(&mut self.direction, direction, direction.label());
            }
            if self.direction != prior {
                self.selected.clear();
            }
            let enabled = !self.stale && !self.selected.is_empty();
            if ui
                .add_enabled_ui(enabled, |ui| {
                    kit::primary(ui, t, &format!("Review ({})", self.selected.len()))
                })
                .inner
                .on_hover_text("Review the selected actions  (Ctrl+Enter)")
                .clicked()
                || (enabled
                    && self.confirmation.is_none()
                    && ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Enter)))
            {
                self.review(ui.ctx(), scan.clone());
            }
            if ui
                .add_enabled(!self.selected.is_empty(), Button::new("Clear"))
                .clicked()
            {
                self.selected.clear();
            }
        });
    }

    pub(super) fn changes_page(&mut self, ui: &mut Ui, t: Palette, scan: Arc<Scan>) {
        let ctx = ui.ctx().clone();
        kit::header(ui, "Changes", |ui| {
            if ui
                .add_enabled(
                    !self.stale,
                    Button::new(RichText::new("Discard…").color(t.danger)),
                )
                .clicked()
            {
                self.confirm(Confirm::Discard(scan.clone()));
            }
            if ui
                .button("Rescan")
                .on_hover_text("Check both folders  (F5)")
                .clicked()
            {
                self.open(&ctx, scan.project.id);
            }
            if let Some(path) = &scan.project.last_backup
                && ui.button("Last backup").clicked()
            {
                self.show_folder(&ctx, path.clone());
            }
            kit::badge(ui, t, &format!("{} conflicts", self.counts[2]));
        });
        ui.columns(2, |cols| {
            for (i, col) in cols.iter_mut().enumerate() {
                let path = &scan.project.roots[i];
                kit::card(t)
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(col, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            if kit::glyph_button(ui, "\u{e8b7}", "Open this folder").clicked() {
                                self.show_folder(&ctx, path.clone());
                            }
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.;
                                ui.label(
                                    RichText::new(format!(
                                        "{}  ·  {} changed",
                                        ["Original", "Working copy"][i],
                                        self.counts[i]
                                    ))
                                    .color([t.series[2], t.series[0]][i])
                                    .font(kit::bold(kit::BODY)),
                                );
                                let full = path.display().to_string();
                                ui.add(Label::new(kit::small(t, &full)).truncate())
                                    .on_hover_text(&full)
                                    .context_menu(|ui| {
                                        if ui.button("Copy path").clicked() {
                                            ctx.copy_text(full);
                                            ui.close();
                                        }
                                    });
                            });
                        });
                    });
            }
        });
        let filter = self.filter;
        let old_query = self.query.clone();
        ui.horizontal_wrapped(|ui| {
            ComboBox::from_id_salt("changes-filter")
                .width(150.)
                .selected_text(self.filter.label())
                .show_ui(ui, |ui| {
                    for kind in [
                        Filter::Differences,
                        Filter::Copy,
                        Filter::Original,
                        Filter::Conflicts,
                        Filter::All,
                    ] {
                        ui.selectable_value(&mut self.filter, kind, kind.label());
                    }
                });
            kit::search(
                ui,
                &mut self.query,
                "Filter paths  ·  Ctrl+F",
                (ui.available_width() - 284.).max(80.),
            );
            if self.query != old_query || filter != self.filter {
                self.filter_rows();
            }
            if kit::glyph_button(ui, "\u{e711}", "Clear filter").clicked() {
                self.query.clear();
                self.filter_rows();
            }
            if ui
                .button("Select incoming")
                .on_hover_text(
                    "Select visible changes from the sending side, including removals but excluding conflicts.",
                )
                .clicked()
            {
                self.selected = self
                    .visible
                    .iter()
                    .map(|i| &scan.rows[*i])
                    .filter(|row| self.direction.safe(row.status))
                    .map(|row| row.key.clone())
                    .collect();
            }
            kit::badge(ui, t, &self.visible.len().to_string());
        });
        self.direction_bar(ui, t, &scan);
        if self.visible.is_empty() {
            let clean = self.counts == [0; 3];
            kit::empty(
                ui,
                t,
                if clean { "\u{e73e}" } else { "\u{e721}" },
                if clean {
                    "Folders match"
                } else {
                    "No matching changes"
                },
                if clean {
                    "Edit the working copy, then rescan. Choose All paths to inspect matching files."
                } else {
                    "Change the filter or clear the search text."
                },
            );
            return;
        }
        ui.spacing_mut().item_spacing.y = 4.;
        ui.horizontal(|ui| {
            ui.add_space(26.);
            table_row(
                ui,
                t,
                ["Relative path", "Original", "Copy", "Compared to base"],
                false,
                true,
            );
        });
        ScrollArea::vertical().id_salt("changes").show_rows(
            ui,
            kit::ROW,
            self.visible.len(),
            |ui, range| {
                for position in range {
                    let index = self.visible[position];
                    let row = &scan.rows[index];
                    ui.horizontal(|ui| {
                        checkbox(ui, row, &mut self.selected, "");
                        let r = table_row(
                            ui,
                            t,
                            [&row.name, &row.sizes[0], &row.sizes[1], row.status.label()],
                            self.selected.contains(&row.key),
                            false,
                        );
                        let color = tint(t, row.status);
                        ui.painter().rect_filled(
                            r.rect.with_max_x(r.rect.left() + 3.).shrink2(vec2(0., 8.)),
                            1,
                            color,
                        );
                        if r.clicked() {
                            self.inspect(&ctx, scan.clone(), index);
                        }
                        r.on_hover_text(format!("{}\nClick to inspect both sides", row.name))
                            .context_menu(|ui| {
                                if ui.button("Inspect both sides").clicked() {
                                    self.inspect(&ctx, scan.clone(), index);
                                    ui.close();
                                }
                                for (side, text) in ["Copy original path", "Copy working path"]
                                    .iter()
                                    .enumerate()
                                {
                                    if ui.button(*text).clicked() {
                                        ctx.copy_text(
                                            scan.project.roots[side]
                                                .join(&row.key)
                                                .display()
                                                .to_string(),
                                        );
                                        ui.close();
                                    }
                                }
                            });
                    });
                }
            },
        );
    }

    pub(super) fn inspect_page(&mut self, ui: &mut Ui, t: Palette, scan: Arc<Scan>) {
        let Some(index) = self.inspection.as_ref().map(|(i, _)| *i) else {
            kit::empty(
                ui,
                t,
                "\u{e721}",
                "Pick a path to inspect",
                "Click a row in Changes. Its checkbox adds it to your merge selection.",
            );
            if kit::primary(ui, t, "Show changes").clicked() {
                self.page = CHANGES;
            }
            return;
        };
        let row = &scan.rows[index];
        ui.horizontal_wrapped(|ui| {
            if ui.button("Back to changes").clicked() {
                self.page = CHANGES;
            }
            for (back, icon, help) in [
                (true, "\u{e76b}", "Previous visible path"),
                (false, "\u{e76c}", "Next visible path"),
            ] {
                if kit::glyph_button(ui, icon, help).clicked() && !self.visible.is_empty() {
                    let next = if back {
                        self.visible
                            .iter()
                            .rev()
                            .find(|&&i| i < index)
                            .or(self.visible.last())
                    } else {
                        self.visible
                            .iter()
                            .find(|&&i| i > index)
                            .or(self.visible.first())
                    };
                    if let Some(&i) = next {
                        self.inspect(ui.ctx(), scan.clone(), i);
                    }
                }
            }
            ui.colored_label(tint(t, row.status), row.status.label());
            checkbox(ui, row, &mut self.selected, "Select path");
        });
        ui.add(Label::new(kit::section(&row.name)).truncate())
            .on_hover_text(&row.name);
        self.direction_bar(ui, t, &scan);
        let values = scan.values(&row.key);
        ui.columns(2, |cols| {
            for (i, col) in cols.iter_mut().enumerate() {
                let label = format!(
                    "{}  ·  {}",
                    ["Original", "Working copy"][i],
                    short(values[i])
                );
                col.add(
                    Label::new(RichText::new(label).color([t.series[2], t.series[0]][i]))
                        .truncate(),
                )
                .on_hover_text(format!(
                    "{}\nBase: {}",
                    long(values[i]),
                    long(values[2])
                ));
            }
        });
        if values[..2]
            .iter()
            .any(|v| matches!(v, Some(Content::File { .. })))
        {
            self.inspection.as_mut().unwrap().1.show(ui, t);
        } else {
            ui.label(kit::small(t, "Folders are listed separately from their contents. Select individual children to include their changes."));
        }
    }

    pub(super) fn explorer_page(&mut self, ui: &mut Ui, t: Palette) {
        ui.heading("Explorer integration");
        kit::panel(ui, t, |ui| {
            ui.label(kit::section("Right-click a folder"));
            ui.label("Add “Create a Rusty Fork…” for this Windows user. It opens the selected path in Fork for review; it never starts a copy automatically.");
            ui.label(kit::small(t, "On Windows 11, look under Show more options. Close Fork before launching it again from Explorer. Remove this command before moving the executable."));
            ui.horizontal_wrapped(|ui| {
                if kit::primary(ui, t, "Add menu command…").clicked() {
                    self.confirm(Confirm::Integration(true));
                }
                if ui.button("Remove command…").clicked() {
                    self.confirm(Confirm::Integration(false));
                }
            });
        });
        kit::panel(ui, t, |ui| {
            ui.label(kit::section("Without a menu command"));
            ui.monospace("Fork.exe \"original folder\" [\"new copy folder\"]");
            ui.label(kit::small(t, "Or drop a folder into this window. Ctrl+O chooses the original, F5 rescans, and Ctrl+Enter reviews selected changes."));
        });
    }

    pub(super) fn dialog(&mut self, ctx: &Context, t: Palette) {
        let Some(action) = self.confirmation.take() else {
            return;
        };
        let mut yes = false;
        let mut cancel = false;
        let modal = Modal::new("confirm-action".into()).frame(kit::card(t)).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 96.).min(760.));
            let (phrase, label) = match &action {
                Confirm::Merge(plan) => {
                    show_review(ui, t, plan);
                    (plan.phrase(), "Apply reviewed changes")
                }
                Confirm::Discard(scan) => {
                    ui.label(kit::section("Discard this working copy?"));
                    ui.label(format!("Copy: {}", scan.project.roots[1].display()));
                    ui.label(format!("Original: {}", scan.project.roots[0].display()));
                    ui.colored_label(t.warning, format!("{} differences, including {} conflicts. No changes will be merged.", self.counts.iter().sum::<usize>(), self.counts[2]));
                    ui.label(format!("The project will close. The copy will be renamed “Rusty Fork discarded {}” alongside its current location for recovery. Nothing is permanently deleted.", scan.project.id));
                    ("DISCARD", "Discard and retain copy")
                }
                Confirm::Integration(add) => {
                    ui.label(kit::section(if *add { "Add Explorer command?" } else { "Remove Explorer command?" }));
                    ui.label("Only this per-user registry command will be changed:");
                    ui.monospace(format!("HKCU\\{}", explorer::KEY));
                    if *add { ("ADD", "Add command") } else { ("REMOVE", "Remove command") }
                }
            };
            let stale = self.stale && !matches!(action, Confirm::Integration(_));
            if stale { ui.colored_label(t.danger, "Files changed. Cancel and rescan."); }
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Type {phrase}"));
                ui.add(TextEdit::singleline(&mut self.phrase).desired_width(115.));
                if ui.add_enabled_ui(!stale && self.phrase == phrase, |ui| kit::primary(ui, t, label)).inner.clicked() {
                    yes = true;
                }
                cancel = ui.button("Cancel").clicked();
            });
        });
        if yes {
            self.execute(ctx, action);
        } else if !cancel && !modal.should_close() {
            self.confirmation = Some(action);
        }
    }
}

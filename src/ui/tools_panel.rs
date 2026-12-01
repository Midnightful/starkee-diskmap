use super::{Action, Canvas, theme};
use crate::engine::{arena::Arena, history::Change, inspect};
use crate::i18n::tr;
use eframe::egui::{self, Align2, FontId, RichText, Ui, vec2};
use std::path::Path;
use std::sync::{
    Arc,
    mpsc::{self, Receiver, TryRecvError},
};

#[derive(Default, PartialEq, Eq, Clone, Copy)]
pub enum View {
    #[default]
    Browse,
    Search,
    Changes,
    Radar,
    Duplicates,
}

type DuplicateResult = (Vec<Vec<u32>>, usize);

#[derive(Default)]
pub struct Tools {
    view: View,
    launch_minimum: Option<u64>,
    extensions: Option<Vec<(String, u64, Vec<u32>)>>,
    extension: Option<usize>,
    highlighted: Vec<bool>,
    export: Option<Receiver<String>>,
    export_message: String,
    selected: Option<u32>,
    growth_only: bool,
    min_delta: String,
    parent_totals: bool,
    delta_filter: Option<(u64, bool, bool)>,
    visible_changes: Vec<usize>,
    query: String,
    size: String,
    days: String,
    found: Vec<u32>,
    search_error: Option<&'static str>,
    radar: Vec<(u32, &'static str)>,
    radar_confirmed: bool,
    radar_warning: bool,
    duplicates: Option<DuplicateResult>,
    duplicate_job: Option<Receiver<DuplicateResult>>,
    duplicate_error: bool,
    discard_duplicates: bool,
}

impl Tools {
    pub fn clear_scan(&mut self) {
        self.view = View::Browse;
        self.extensions = None;
        self.extension = None;
        self.highlighted.clear();
        self.selected = None;
        self.delta_filter = None;
        self.visible_changes.clear();
        self.found.clear();
        self.radar.clear();
        self.radar_warning = false;
        self.duplicates = None;
        self.duplicate_error = false;
        self.discard_duplicates = self.duplicate_job.is_some();
    }

    pub fn working(&self) -> bool {
        self.duplicate_job.is_some() || self.export.is_some()
    }

    pub fn set_launch_minimum(&mut self, minimum: Option<u64>) {
        self.launch_minimum = minimum;
    }

    pub fn apply_launch_filter(&mut self, arena: &Arena) {
        if let Some(minimum) = self.launch_minimum.take() {
            self.size = minimum.to_string();
            self.view = View::Search;
            self.search(arena);
        }
    }

    pub fn highlight(&self) -> Option<&[bool]> {
        self.extension
            .is_some()
            .then_some(self.highlighted.as_slice())
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        if let Some(export) = &self.export {
            match export.try_recv() {
                Ok(message) => {
                    self.export_message = message;
                    self.export = None;
                }
                Err(TryRecvError::Disconnected) => {
                    self.export_message = tr("Export stopped").into();
                    self.export = None;
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(100))
                }
            }
        }
        let Some(job) = &self.duplicate_job else {
            return;
        };
        match job.try_recv() {
            Ok(result) => {
                if !self.discard_duplicates {
                    self.duplicates = Some(result);
                }
                self.duplicate_job = None;
            }
            Err(TryRecvError::Disconnected) => {
                self.duplicate_job = None;
                self.duplicate_error = !self.discard_duplicates;
            }
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(80))
            }
        }
    }

    fn search(&mut self, arena: &Arena) {
        self.selected = None;
        if [&self.query, &self.size, &self.days]
            .iter()
            .all(|text| text.trim().is_empty())
        {
            self.found.clear();
            self.search_error = None;
            return;
        }
        match inspect::find(arena, &self.query, &self.size, &self.days) {
            Ok(ids) => {
                self.found = ids;
                self.search_error = None;
            }
            Err(error) => {
                self.found.clear();
                self.search_error = Some(error);
            }
        }
    }

    pub fn open_radar(&mut self, arena: &Arena) {
        if self.radar_confirmed {
            self.radar = inspect::radar(arena);
            self.view = View::Radar;
        } else {
            self.radar_warning = true;
        }
    }

    pub fn browse(&mut self) {
        self.view = View::Browse;
    }

    pub fn export_report(
        &mut self,
        ctx: &egui::Context,
        arena: &Arc<Arena>,
        format: &'static str,
        label: &'static str,
    ) {
        if self.export.is_some() {
            return;
        }
        let (send, recv) = mpsc::channel();
        self.export = Some(recv);
        self.export_message = "Exporting report…".into();
        let arena = Arc::clone(arena);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let message = match rfd::FileDialog::new()
                .add_filter(label, &[format])
                .set_file_name(format!("starkee-diskmap-report.{format}"))
                .save_file()
            {
                Some(path) => crate::report::save(&arena, &path, format).map_or_else(
                    |error| format!("Export failed: {error}"),
                    |()| format!("Saved {}", path.display()),
                ),
                None => tr("Export cancelled").into(),
            };
            drop(arena);
            let _ = send.send(message);
            ctx.request_repaint();
        });
    }

    pub fn extensions_dock(&mut self, ui: &mut Ui, arena: Option<&Arena>) -> bool {
        let mut selected = false;
        ui.heading(tr("Extensions"));
        let Some(arena) = arena else {
            ui.label(
                RichText::new(tr("Scan a location to see file types."))
                    .small()
                    .color(theme::MUTED),
            );
            return false;
        };
        let entries = self.extensions.get_or_insert_with(|| {
            let mut groups = std::collections::HashMap::<String, (u64, Vec<u32>)>::new();
            for (id, node) in arena.nodes.iter().enumerate() {
                if !node.directory && !node.reparse && node.parent != crate::engine::arena::NONE {
                    let id = id as u32;
                    let entry = groups
                        .entry(crate::commands::extension(arena, id))
                        .or_default();
                    entry.0 += node.size;
                    entry.1.push(id);
                }
            }
            let mut entries: Vec<_> = groups
                .into_iter()
                .map(|(extension, (size, ids))| (extension, size, ids))
                .collect();
            entries.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            entries
        });
        if self.extension.is_some() && ui.small_button(tr("Clear highlight")).clicked() {
            self.extension = None;
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Type")).small().color(theme::MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(tr("Allocated")).small().color(theme::MUTED));
            });
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("extension-dock")
            .auto_shrink([false, false])
            .show_rows(ui, 32.0, entries.len(), |ui, range| {
                for index in range {
                    let (ext, bytes, ids) = &entries[index];
                    let ext = if ext.is_empty() {
                        tr("No extension").into()
                    } else {
                        format!(".{ext}")
                    };
                    let active = self.extension == Some(index);
                    let (rect, response) = ui.allocate_exact_size(
                        vec2(ui.available_width(), 32.0),
                        egui::Sense::click(),
                    );
                    if active || response.hovered() || response.has_focus() {
                        ui.painter().rect_filled(
                            rect,
                            6,
                            if active {
                                theme::SELECTED
                            } else {
                                theme::HOVER
                            },
                        );
                    }
                    let label = ui.painter().with_clip_rect(egui::Rect::from_min_max(
                        rect.min,
                        egui::pos2((rect.right() - 90.0).max(rect.left()), rect.bottom()),
                    ));
                    theme::single_line(
                        &label,
                        rect.left_top() + vec2(8.0, 8.0),
                        (rect.width() - 94.0).max(0.0),
                        ext.clone(),
                        FontId::proportional(14.0),
                        theme::TEXT,
                    );
                    ui.painter().text(
                        rect.right_center() - vec2(8.0, 0.0),
                        Align2::RIGHT_CENTER,
                        theme::size(*bytes),
                        FontId::monospace(13.0),
                        theme::SECONDARY,
                    );
                    if response.clicked() {
                        if active {
                            self.extension = None;
                        } else {
                            self.extension = Some(index);
                            self.highlighted = vec![false; arena.nodes.len()];
                            for &id in ids {
                                let mut current = id;
                                while !self.highlighted[current as usize] {
                                    self.highlighted[current as usize] = true;
                                    if current == 0 {
                                        break;
                                    }
                                    current = arena.node(current).parent;
                                }
                            }
                            self.view = View::Browse;
                            selected = true;
                        }
                    }
                    response
                        .on_hover_text(format!("{ext} · {} files", theme::count(ids.len() as u64)));
                }
            });
        selected
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        ctx: &egui::Context,
        arena: &Arc<Arena>,
        changes: Option<&[Change]>,
        action: &mut Option<Action>,
        canvas: &mut Canvas,
        export_available: bool,
    ) -> bool {
        let focus = ctx.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, egui::Key::F));
        let mut target = self.view;
        ui.horizontal_wrapped(|ui| {
            for (view, label) in [
                (View::Browse, tr("Browse")),
                (View::Search, tr("Search")),
                (View::Changes, tr("Compare with last scan")),
                (View::Radar, tr("Bloat Radar")),
                (View::Duplicates, tr("Duplicates")),
            ] {
                if ui.selectable_label(self.view == view, label).clicked() {
                    target = view;
                }
            }
            ui.menu_button(tr("Export Report"), |ui| {
                for (format, label) in [
                    ("html", tr("Interactive HTML")),
                    ("json", "JSON"),
                    ("csv", "CSV"),
                ] {
                    if ui
                        .add_enabled(
                            self.export.is_none() && export_available,
                            egui::Button::new(label),
                        )
                        .clicked()
                    {
                        self.export_report(ctx, arena, format, label);
                        ui.close_menu();
                    }
                }
            });
        });
        if !self.export_message.is_empty() {
            ui.label(&self.export_message);
        }
        if focus {
            target = View::Search;
        }
        if target != self.view {
            self.selected = None;
            match target {
                View::Search => self.search(arena),
                View::Radar if !self.radar_confirmed => {
                    self.radar_warning = true;
                    target = self.view;
                }
                View::Radar => self.radar = inspect::radar(arena),
                _ => {}
            }
            self.view = target;
        }
        if self.radar_warning {
            let mut open = true;
            egui::Window::new(tr("Bloat Radar")).collapsible(false).resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO).open(&mut open)
                .show(ctx, |ui| {
                    ui.set_max_width(420.0);
                    ui.label("A match is based on a folder name or path. It can contain important files, active projects or system data. Check the contents and use the application's cleanup tools before deleting anything.");
                    if ui.button(tr("Show flagged items")).clicked() {
                        self.radar_confirmed = true;
                        self.radar_warning = false;
                        self.view = View::Radar;
                        self.radar = inspect::radar(arena);
                    }
                });
            self.radar_warning &= open;
        }
        if self.view == View::Browse {
            return false;
        }
        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    self.selected.is_some(),
                    egui::Button::new(tr("Show in tree")),
                )
                .clicked()
            {
                *action = self.selected.map(Action::Select);
                self.view = View::Browse;
            }
            if let Some(id) = self.selected {
                ui.add(
                    egui::Label::new(RichText::new(arena.name(id)).color(theme::SECONDARY))
                        .truncate(),
                );
            }
        });
        if self.view == View::Browse {
            return true;
        }
        ui.add_space(4.0);
        let mut selection = None;
        match self.view {
            View::Browse => {}
            View::Search => {
                let mut changed = false;
                ui.horizontal_wrapped(|ui| {
                    let search = ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .hint_text(tr("Name or *.mp4"))
                            .desired_width(180.0),
                    );
                    if focus {
                        search.request_focus();
                    }
                    changed |= search.changed();
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut self.size)
                                .hint_text(tr("Min size · 1 GB"))
                                .desired_width(110.0),
                        )
                        .changed();
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut self.days)
                                .hint_text(tr("Modified in last N days"))
                                .desired_width(145.0),
                        )
                        .changed();
                });
                if changed {
                    self.search(arena);
                }
                if let Some(error) = self.search_error {
                    ui.colored_label(theme::DANGER, error);
                }
                ui.label(format!("{} matches", theme::count(self.found.len() as u64)));
                let height = (ui.available_height() * 0.42).max(62.0);
                egui::ScrollArea::vertical()
                    .id_salt("search-results")
                    .max_height(height)
                    .auto_shrink([false, true])
                    .show_rows(ui, RESULT_ROW, self.found.len(), |ui, range| {
                        for index in range {
                            let id = self.found[index];
                            result_row(
                                ui,
                                arena,
                                id,
                                &theme::size(arena.node(id).logical),
                                self.selected,
                                &mut selection,
                            );
                        }
                    });
                ui.separator();
                canvas.show_matches(ui, arena, &self.found, &mut selection);
            }
            View::Changes => match changes {
                None => {
                    ui.label(tr(
                        "Run another scan of this location to compare it with the saved snapshot.",
                    ));
                }
                Some(changes) => {
                    let mut filters_changed = false;
                    ui.horizontal_wrapped(|ui| {
                            filters_changed |= ui.checkbox(&mut self.growth_only, tr("Growth only")).changed();
                            filters_changed |= ui.add(egui::TextEdit::singleline(&mut self.min_delta)
                                .hint_text(tr("Min change · 1 MB")).desired_width(128.0)).changed();
                            let menu = ui.menu_button(tr("Folder totals"), |ui| {
                                filters_changed |= ui.checkbox(&mut self.parent_totals, tr("Include rollups")).changed();
                            });
                            menu.response.on_hover_text("Show folders whose change is fully explained by their immediate children");
                        });
                    if filters_changed {
                        self.selected = None;
                    }
                    let minimum = if self.min_delta.trim().is_empty() {
                        Some(0)
                    } else {
                        inspect::filesize(self.min_delta.trim())
                    };
                    let Some(minimum) = minimum else {
                        ui.colored_label(theme::DANGER, tr("Enter a size such as 1 MB"));
                        return true;
                    };
                    let filter = (minimum, self.growth_only, self.parent_totals);
                    if self.delta_filter != Some(filter) {
                        self.visible_changes.clear();
                        self.visible_changes
                            .extend(changes.iter().enumerate().filter_map(|(index, change)| {
                                ((self.parent_totals || !change.rollup)
                                    && (!self.growth_only || change.delta > 0)
                                    && change.delta.unsigned_abs() >= u128::from(minimum))
                                .then_some(index)
                            }));
                        self.delta_filter = Some(filter);
                    }
                    let visible = &self.visible_changes;
                    ui.label(format!(
                        "{} of {} changed folders",
                        theme::count(visible.len() as u64),
                        theme::count(changes.len() as u64)
                    ));
                    ui.add_space(8.0);
                    egui::ScrollArea::vertical()
                        .id_salt("delta-results")
                        .auto_shrink([false, false])
                        .show_rows(ui, RESULT_ROW, visible.len(), |ui, range| {
                            for index in range {
                                let change = &changes[visible[index]];
                                let path = Path::new(&change.path);
                                let name = path
                                    .file_name()
                                    .unwrap_or(path.as_os_str())
                                    .to_string_lossy();
                                let origin = path.parent().unwrap_or(path).display();
                                let size = format!(
                                    "{}{}",
                                    if change.delta > 0 { "+" } else { "−" },
                                    theme::size(change.delta.unsigned_abs() as u64)
                                );
                                let subtitle = if change.id.is_some() {
                                    origin.to_string()
                                } else {
                                    format!("{origin} · Removed")
                                };
                                let color = if change.delta > 0 {
                                    theme::ACCENT
                                } else {
                                    theme::SECONDARY
                                };
                                if result_item(
                                    ui,
                                    &name,
                                    &subtitle,
                                    &size,
                                    color,
                                    &change.path,
                                    change.id.is_some(),
                                    change.id.is_some() && self.selected == change.id,
                                    index,
                                )
                                .clicked()
                                {
                                    selection = change.id.map(Action::Select);
                                }
                            }
                        });
                }
            },
            View::Radar => {
                ui.strong(format!(
                    "{} matching locations",
                    theme::count(self.radar.len() as u64)
                ));
                if self.radar.is_empty() {
                    ui.label(tr(
                        "No known caches or project artifacts found in this scan.",
                    ));
                } else {
                    ui.label(
                        RichText::new(tr("Last access may be disabled or delayed by Windows."))
                            .small()
                            .color(theme::MUTED),
                    );
                    ui.add_space(8.0);
                    egui::ScrollArea::vertical()
                        .id_salt("radar-results")
                        .auto_shrink([false, false])
                        .show_rows(ui, RESULT_ROW, self.radar.len(), |ui, range| {
                            for index in range {
                                let (id, rule) = self.radar[index];
                                let node = arena.node(id);
                                let path = arena.path(id);
                                let parent = path.parent().unwrap_or(&path).display();
                                let age = inspect::days_since(node.accessed)
                                    .map_or("Last access unknown".to_owned(), |days| {
                                        format!("Last access {days}d ago")
                                    });
                                let tooltip = format!("{}\n{age}", path.display());
                                let subtitle = format!("{rule} · {parent}");
                                if result_item(
                                    ui,
                                    &arena.name(id),
                                    &subtitle,
                                    &theme::size(node.size),
                                    theme::SECONDARY,
                                    &tooltip,
                                    true,
                                    self.selected == Some(id),
                                    index,
                                )
                                .clicked()
                                {
                                    selection = Some(Action::Select(id));
                                }
                            }
                        });
                }
            }
            View::Duplicates => {
                ui.label(tr("Files ≥ 50 MB · compares the first and last 64 KB · system and app locations excluded"));
                if ui
                    .add_enabled(
                        !self.working(),
                        egui::Button::new(tr("Find possible duplicates")),
                    )
                    .clicked()
                {
                    self.selected = None;
                    self.duplicates = None;
                    self.duplicate_error = false;
                    self.discard_duplicates = false;
                    let (send, recv) = mpsc::channel();
                    let arena = Arc::clone(arena);
                    let ctx = ctx.clone();
                    self.duplicate_job = Some(recv);
                    std::thread::spawn(move || {
                        let found = inspect::duplicates(&arena);
                        drop(arena);
                        let _ = send.send(found);
                        ctx.request_repaint();
                    });
                }
                if self.working() {
                    ui.spinner();
                }
                if self.duplicate_error {
                    ui.colored_label(theme::DANGER, tr("Duplicate check stopped unexpectedly."));
                }
                if let Some((groups, skipped)) = &self.duplicates {
                    ui.label(format!(
                        "{} possible groups · {} files skipped · sample matches need verification",
                        groups.len(),
                        skipped
                    ));
                    ui.add_space(8.0);
                    egui::ScrollArea::vertical()
                        .id_salt("duplicate-results")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for group in groups {
                                egui::Frame::new()
                                    .fill(theme::SURFACE)
                                    .corner_radius(6)
                                    .inner_margin(8)
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        let title = format!(
                                            "{} · {} files · {}",
                                            theme::size(arena.node(group[0]).logical),
                                            theme::count(group.len() as u64),
                                            arena.name(group[0]),
                                        );
                                        egui::CollapsingHeader::new(title).id_salt(group[0]).show(
                                            ui,
                                            |ui| {
                                                for &id in group {
                                                    result_row(
                                                        ui,
                                                        arena,
                                                        id,
                                                        "",
                                                        self.selected,
                                                        &mut selection,
                                                    );
                                                }
                                            },
                                        );
                                    });
                            }
                        });
                }
            }
        }
        if let Some(Action::Select(id)) = selection {
            self.selected = Some(id);
        }
        true
    }
}

const RESULT_ROW: f32 = 48.0;

fn result_item(
    ui: &mut Ui,
    name: &str,
    subtitle: &str,
    amount: &str,
    amount_color: egui::Color32,
    tooltip: &str,
    clickable: bool,
    selected: bool,
    index: usize,
) -> egui::Response {
    let sense = if clickable {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, RESULT_ROW), sense);
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let painter = ui.painter();
    let background = if selected {
        theme::SELECTED
    } else if clickable && response.hovered() {
        theme::HOVER
    } else if index % 2 == 0 {
        theme::SURFACE
    } else {
        theme::BACKGROUND
    };
    painter.rect_filled(rect, 0, background);
    if selected {
        painter.rect_filled(
            egui::Rect::from_min_size(rect.min, vec2(2.0, rect.height())),
            0,
            theme::ACCENT,
        );
    }
    let left = rect.left() + 12.0;
    let right = rect.right() - 12.0;
    let main_right = if amount.is_empty() {
        right
    } else {
        (right - 112.0).max(left)
    };
    let clipped = painter.with_clip_rect(rect);
    theme::single_line(
        &clipped,
        egui::pos2(left, rect.top() + 4.0),
        main_right - left,
        name.to_owned(),
        FontId::proportional(15.0),
        theme::TEXT,
    );
    let font = FontId::proportional(13.0);
    let subtitle = middle_ellipsis(painter, subtitle, &font, right - left);
    theme::single_line(
        &clipped,
        egui::pos2(left, rect.top() + 24.0),
        right - left,
        subtitle,
        font,
        theme::MUTED,
    );
    if !amount.is_empty() {
        painter.text(
            egui::pos2(right, rect.top() + 6.0),
            Align2::RIGHT_TOP,
            amount,
            FontId::monospace(13.0),
            amount_color,
        );
    }
    response.on_hover_text(tooltip)
}

fn result_row(
    ui: &mut Ui,
    arena: &Arena,
    id: u32,
    amount: &str,
    selected: Option<u32>,
    action: &mut Option<Action>,
) {
    let path = arena.path(id);
    let parent = path.parent().unwrap_or(&path).to_string_lossy();
    if result_item(
        ui,
        &arena.name(id),
        &parent,
        amount,
        theme::SECONDARY,
        &path.to_string_lossy(),
        true,
        selected == Some(id),
        id as usize,
    )
    .clicked()
    {
        *action = Some(Action::Select(id));
    }
}

fn middle_ellipsis(painter: &egui::Painter, text: &str, font: &FontId, width: f32) -> String {
    let fits = |text: &str| {
        painter
            .layout_no_wrap(text.to_owned(), font.clone(), theme::MUTED)
            .size()
            .x
            <= width
    };
    if fits(text) {
        return text.to_owned();
    }
    let boundaries: Vec<_> = text
        .char_indices()
        .map(|(i, _)| i)
        .chain([text.len()])
        .collect();
    let len = boundaries.len() - 1;
    let candidate = |count: usize| {
        let head = count / 3;
        let tail = count - head;
        format!(
            "{}…{}",
            &text[..boundaries[head]],
            &text[boundaries[len - tail]..]
        )
    };
    let (mut low, mut high) = (0, len);
    while low < high {
        let mid = (low + high + 1) / 2;
        if fits(&candidate(mid)) {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    candidate(low)
}

pub fn breadcrumbs(ui: &mut Ui, arena: &Arena, mut id: u32, action: &mut Option<Action>) {
    let mut chain = vec![id];
    while id != 0 {
        id = arena.node(id).parent;
        chain.push(id);
    }
    let current = chain[0];
    let width = (ui.available_width() - 215.0).max(120.0);
    ui.allocate_ui_with_layout(
        vec2(width, 24.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_max_width(width);
            if current != 0 {
                if ui.link(arena.name(0)).clicked() {
                    *action = Some(Action::Select(0));
                }
                ui.label(RichText::new("›").color(theme::MUTED));
                if chain.len() > 2 {
                    ui.menu_button("…", |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(240.0)
                            .show(ui, |ui| {
                                for &ancestor in chain[1..chain.len() - 1].iter().rev() {
                                    if ui.button(arena.name(ancestor)).clicked() {
                                        *action = Some(Action::Select(ancestor));
                                        ui.close_menu();
                                    }
                                }
                            });
                    })
                    .response
                    .on_hover_text(tr("Parent folders"));
                    ui.label(RichText::new("›").color(theme::MUTED));
                }
            }
            ui.add(egui::Label::new(RichText::new(arena.name(current)).strong()).truncate())
                .on_hover_text(arena.path(current).to_string_lossy());
        },
    );
}

pub fn sparkline(ui: &mut Ui, values: &[u64], capacity: u64, color: egui::Color32) {
    if values.len() < 2 {
        return;
    }
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 20.0), egui::Sense::hover());
    if let Some(pointer) = response.hover_pos() {
        let ratio = ((pointer.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        let sample = (ratio * (values.len() - 1) as f32).round() as usize;
        response.on_hover_text(format!(
            "Free-space history · {} free · scan {} of {}",
            theme::size(values[sample]),
            sample + 1,
            values.len()
        ));
    }
    let min = *values.iter().min().unwrap();
    let max = *values.iter().max().unwrap();
    let span = (max - min).max(capacity / 40).max(1) as f64;
    let baseline = rect.center().y;
    ui.painter().hline(
        rect.x_range(),
        baseline,
        egui::Stroke::new(1.0, theme::BORDER),
    );
    let points = values
        .iter()
        .enumerate()
        .map(|(index, &bytes)| {
            let fraction = ((bytes - min) as f64 - (max - min) as f64 * 0.5) / span;
            egui::pos2(
                rect.left() + index as f32 / (values.len() - 1) as f32 * rect.width(),
                baseline - fraction as f32 * (rect.height() - 6.0),
            )
        })
        .collect();
    ui.painter()
        .add(egui::Shape::line(points, egui::Stroke::new(1.5, color)));
}

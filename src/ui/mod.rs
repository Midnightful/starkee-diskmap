use crate::i18n::tr;
mod advanced;
mod canvas;
mod chart_view;
mod insights;
mod migration;
mod operations;
mod shell;
pub(crate) mod theme;
mod tools_panel;
mod tree_view;

use crate::engine::{self, Progress, Scan, Update, arena::Arena, history};
use canvas::Canvas;
use eframe::egui::{self, Align, Frame, Layout, RichText, Stroke, Ui};
use std::{collections::HashMap, sync::Arc};
use std::{
    path::PathBuf,
    sync::{
        atomic::Ordering,
        mpsc::{self, Receiver, TryRecvError},
    },
    time::Duration,
};
use tools_panel::Tools;
use tree_view::Tree;

#[derive(Clone, Copy)]
enum Action {
    Select(u32),
    Reveal(u32),
    Copy(u32),
    Links(u32),
    Move(u32),
    Locks(u32),
    Compress(u32),
    Preview(u32),
    Delete(u32, Deletion),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Deletion {
    Recycle,
    Permanent,
}

impl Deletion {
    fn label(self) -> &'static str {
        match self {
            Self::Recycle => tr("Move to Recycle Bin"),
            Self::Permanent => tr("Delete permanently"),
        }
    }
}

fn menu(ui: &mut Ui, id: u32, directory: bool, action: &mut Option<Action>) {
    ui.set_min_width(168.0);
    for (label, command) in [
        (tr("Show in Explorer"), Action::Reveal(id)),
        (tr("Copy full path"), Action::Copy(id)),
        (tr("Inspect links"), Action::Links(id)),
        (tr("Find locking processes"), Action::Locks(id)),
        (
            Deletion::Recycle.label(),
            Action::Delete(id, Deletion::Recycle),
        ),
    ] {
        if ui
            .add_enabled(
                id != 0 || !matches!(command, Action::Delete(..)),
                egui::Button::new(label),
            )
            .clicked()
        {
            *action = Some(command);
            ui.close_menu();
        }
    }
    if !directory && ui.button(tr("Quick Preview")).clicked() {
        *action = Some(Action::Preview(id));
        ui.close_menu();
    }
    if directory && id != 0 {
        if ui.button(tr("Move to another drive…")).clicked() {
            *action = Some(Action::Move(id));
            ui.close_menu();
        }
        if ui.button(tr("Compress folder · LZX")).clicked() {
            *action = Some(Action::Compress(id));
            ui.close_menu();
        }
        ui.separator();
        if ui
            .button(RichText::new(Deletion::Permanent.label()).color(theme::DANGER))
            .clicked()
        {
            *action = Some(Action::Delete(id, Deletion::Permanent));
            ui.close_menu();
        }
    }
}

fn setting_choice(ui: &mut Ui, label: &str, selected: &mut u8, choices: &[&str]) {
    egui::ComboBox::new(label, label)
        .selected_text(
            choices
                .get(*selected as usize)
                .copied()
                .unwrap_or(choices[0]),
        )
        .show_ui(ui, |ui| {
            for (index, &choice) in choices.iter().enumerate() {
                ui.selectable_value(selected, index as u8, choice);
            }
        });
}

type ShellReply = (Option<(u32, Deletion)>, Result<bool, String>);
pub struct App {
    drives: Vec<shell::Drive>,
    advanced: advanced::Advanced,
    taskbar: Option<shell::Taskbar>,
    path: String,
    picked_path: Option<PathBuf>,
    picker: Option<Receiver<Option<PathBuf>>>,
    scan: Option<Scan>,
    pending_drive: Option<PathBuf>,
    pending_open: Option<crate::commands::Options>,
    shell_job: Option<Receiver<ShellReply>>,
    deletion_path: Option<PathBuf>,
    progress: Progress,
    arena: Option<Arc<Arena>>,
    active_root: Option<PathBuf>,
    cached: HashMap<PathBuf, (Arc<Arena>, Progress, Option<Vec<history::Change>>)>,
    free_history: HashMap<String, Vec<u64>>,
    changes: Option<Vec<history::Change>>,
    tools: Tools,
    tree: Tree,
    canvas: Canvas,
    selected: u32,
    focus: u32,
    hover: Option<u32>,
    show_map: bool,
    sunburst: bool,
    sunburst_view: chart_view::ChartView,
    insights: insights::Insights,
    settings_open: bool,
    config: crate::config::Settings,
    draft: crate::config::Settings,
    settings_tab: usize,
    settings_message: String,
    explorer_status: (&'static str, bool, bool),
    confirm: Option<(u32, Deletion)>,
    status: String,
}

impl App {
    pub fn new(ctx: &egui::Context, options: &crate::commands::Options, declined: bool) -> Self {
        theme::install(ctx);
        let mut config = crate::config::Settings::load();
        if declined && config.engine == 1 {
            config.engine = 2;
        }
        ctx.set_zoom_factor(f32::from(config.scale) * 0.009);
        theme::set_binary(config.binary);
        let drives = shell::drives();
        let path = drives
            .iter()
            .find(|drive| drive.total != 0)
            .or_else(|| drives.first())
            .map(|drive| drive.root.clone())
            .unwrap_or_default();
        let free_history = drives
            .iter()
            .map(|drive| (drive.root.clone(), history::free_history(&drive.root)))
            .collect();
        let mut app = Self {
            drives,
            advanced: advanced::Advanced::default(),
            taskbar: shell::Taskbar::new().ok(),
            free_history,
            path,
            picked_path: None,
            picker: None,
            scan: None,
            pending_drive: None,
            pending_open: None,
            shell_job: None,
            deletion_path: None,
            progress: Progress::default(),
            arena: None,
            active_root: None,
            cached: HashMap::new(),
            changes: None,
            tools: Tools::default(),
            tree: Tree::default(),
            canvas: Canvas::default(),
            selected: 0,
            focus: 0,
            hover: None,
            show_map: true,
            sunburst: false,
            sunburst_view: chart_view::ChartView::default(),
            insights: Default::default(),
            settings_open: false,
            draft: config.clone(),
            config,
            settings_tab: 0,
            settings_message: String::new(),
            explorer_status: (tr("Not checked"), false, false),
            confirm: None,
            status: tr("Choose a drive or folder to analyze.").into(),
        };
        app.canvas.configure(&app.config);
        app.open_external(options.clone());
        app
    }

    pub(crate) fn open_external(&mut self, options: crate::commands::Options) {
        let Some(path) = options.path.as_ref() else {
            return;
        };
        if let Some(scan) = &self.scan {
            scan.cancel.store(true, Ordering::Relaxed);
            self.pending_drive = None;
            self.pending_open = Some(options);
            return;
        }
        self.path = path.to_string_lossy().into_owned();
        self.picked_path = Some(path.clone());
        let engine = self.config.engine;
        if engine == 1 {
            self.config.engine = 0;
        }
        self.tools.set_launch_minimum(options.minimum);
        self.start();
        self.config.engine = engine;
    }

    fn start(&mut self) {
        let path = self
            .picked_path
            .clone()
            .unwrap_or_else(|| PathBuf::from(self.path.trim().trim_matches('"')));
        if path.as_os_str().is_empty() {
            self.status = tr("Enter a directory path.").into();
            return;
        }
        let path = match std::path::absolute(path) {
            Ok(path) => path,
            Err(error) => {
                self.status = error.to_string();
                return;
            }
        };
        self.begin_scan(path);
    }

    fn open_drive(&mut self, ctx: &egui::Context, root: String) {
        let already_selected = self
            .active_root
            .as_ref()
            .is_some_and(|path| path.to_string_lossy().eq_ignore_ascii_case(&root));
        self.path = root;
        self.picked_path = None;
        if let Some(scan) = &self.scan {
            if !already_selected || scan.cancel.load(Ordering::Relaxed) {
                self.pending_drive = Some(PathBuf::from(&self.path));
                scan.cancel.store(true, Ordering::Relaxed);
                self.status = "Switching drive…".into();
            }
        } else {
            self.switch_to(ctx, PathBuf::from(&self.path));
        }
    }

    fn switch_to(&mut self, ctx: &egui::Context, path: PathBuf) {
        if self.arena.as_ref().is_some_and(|arena| arena.root == path) {
            self.run_action(ctx, Action::Select(0));
            return;
        }
        self.park_current();
        self.tools.clear_scan();
        if let Some((arena, progress, changes)) = self.cached.remove(&path) {
            self.use_scan(arena, progress, changes);
            self.status = "Showing saved scan · Scan to refresh".into();
        } else {
            self.begin_scan(path);
            ctx.request_repaint();
        }
    }

    fn park_current(&mut self) {
        self.advanced.stop_live();
        if let Some(arena) = self.arena.take() {
            if arena.root.parent().is_none() && self.cached.len() < 8 {
                self.cached.insert(
                    arena.root.clone(),
                    (arena, self.progress.clone(), self.changes.take()),
                );
            }
        }
    }

    fn use_scan(
        &mut self,
        arena: Arc<Arena>,
        progress: Progress,
        changes: Option<Vec<history::Change>>,
    ) {
        self.insights.reset_scan();
        self.tree.set_filter(&arena, None);
        self.selected = 0;
        self.focus = 0;
        self.hover = None;
        self.canvas.invalidate();
        self.tree.reset(&arena);
        self.arena = Some(arena);
        self.progress = progress;
        self.changes = changes;
    }

    fn sidebar(&mut self, ctx: &egui::Context) {
        let mut selected = None;
        egui::SidePanel::left("drives")
            .exact_width(174.0)
            .resizable(false)
            .frame(Frame::new().fill(theme::SURFACE).inner_margin(12))
            .show(ctx, |ui| {
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    if ui
                        .add_sized(
                            [ui.available_width(), 32.0],
                            egui::Button::new(tr("Settings")),
                        )
                        .clicked()
                    {
                        self.settings_open = true;
                        self.draft = self.config.clone();
                        self.settings_message.clear();
                        self.explorer_status = crate::commands::explorer_status();
                    }
                    ui.separator();
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.heading(tr("Drives"));
                        ui.add_space(10.0);
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            ui.add_enabled_ui(
                                self.shell_job.is_none()
                                    && self.confirm.is_none()
                                    && self.picker.is_none(),
                                |ui| {
                                    for drive in &self.drives {
                                        let active =
                                            self.path.get(..drive.root.len()).is_some_and(|path| {
                                                path.eq_ignore_ascii_case(&drive.root)
                                            });
                                        let color =
                                            if active { theme::ACCENT } else { theme::MUTED };
                                        let button = egui::Button::new(
                                            RichText::new(&drive.root).size(15.0).strong().color(
                                                if active { theme::ACCENT } else { theme::TEXT },
                                            ),
                                        )
                                        .selected(active);
                                        let width = ui.available_width();
                                        let drive_button = ui
                                            .allocate_ui_with_layout(
                                                egui::vec2(width, 32.0),
                                                Layout::left_to_right(Align::Center),
                                                |ui| {
                                                    ui.add(button.min_size(egui::vec2(width, 32.0)))
                                                },
                                            )
                                            .inner;
                                        if drive_button.clicked() {
                                            selected = Some(drive.root.clone());
                                        }
                                        if drive.total > 0 {
                                            let used = drive.total.saturating_sub(drive.free);
                                            ui.add(
                                                egui::ProgressBar::new(
                                                    used as f32 / drive.total as f32,
                                                )
                                                .desired_height(5.0)
                                                .fill(color),
                                            )
                                            .on_hover_text(format!(
                                                "{} used of {}",
                                                theme::size(used),
                                                theme::size(drive.total)
                                            ));
                                            ui.label(
                                                RichText::new(format!(
                                                    "{} free",
                                                    theme::size(drive.free)
                                                ))
                                                .small()
                                                .color(theme::MUTED),
                                            )
                                            .on_hover_text(format!(
                                                "{} used of {}",
                                                theme::size(used),
                                                theme::size(drive.total)
                                            ));
                                        }
                                        if let Some(values) = self.free_history.get(&drive.root) {
                                            tools_panel::sparkline(ui, values, drive.total, color);
                                        }
                                        ui.add_space(8.0);
                                    }
                                },
                            );
                        });
                    });
                });
            });
        if let Some(root) = selected {
            self.open_drive(ctx, root);
        }
    }

    fn settings(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let response = egui::Modal::new(egui::Id::new("disk-settings"))
            .backdrop_color(egui::Color32::from_black_alpha(165))
            .show(ctx, |ui| {
                let width = 560.0_f32.min(ctx.screen_rect().width() - 48.0);
                let body_height = 340.0_f32.min((ctx.screen_rect().height() - 156.0).max(120.0));
                ui.set_width(width);
                ui.spacing_mut().slider_width = 128.0;
                ui.spacing_mut().slider_rail_height = 5.0;
                ui.visuals_mut().widgets.inactive.bg_fill = egui::Color32::from_rgb(79, 92, 111);
                ui.visuals_mut().slider_trailing_fill = true;
                ui.heading(tr("Starkee DiskMap Settings"));
                ui.horizontal_wrapped(|ui| {
                    for (index, name) in [tr("Scan & Engine"), tr("Exclusions"), tr("Display & Treemap"), tr("System & Safety")].into_iter().enumerate() {
                        ui.selectable_value(&mut self.settings_tab, index, name);
                    }
                });
                ui.separator();
                let draft = &mut self.draft;
                egui::ScrollArea::vertical().id_salt(("settings-tab", self.settings_tab))
                    .max_height(body_height).min_scrolled_height(body_height).auto_shrink([false, false]).show(ui, |ui| {
                    match self.settings_tab {
                        0 => {
                            setting_choice(ui, tr("Scan engine"), &mut draft.engine, &[tr("Auto"), tr("Force MFT"), tr("Force Standard Walker")]);
                            ui.label(RichText::new(tr("Force MFT requires an NTFS volume root. It requests elevation on the next launch.")).small().color(theme::MUTED));
                            let max = std::thread::available_parallelism().map_or(1, |n| n.get());
                            ui.add(egui::Slider::new(&mut draft.threads, 0..=max).text(tr("Worker threads"))
                                .custom_formatter(|n, _| if n == 0.0 { tr("Auto").into() } else { format!("{n:.0}") }));
                            ui.checkbox(&mut draft.ignore_links, tr("Ignore junctions and symlinks · count hard links once"));
                            ui.label(RichText::new(tr("When off, link entries are visible and hard links count separately. Link targets are skipped.")).small().color(theme::MUTED));
                            ui.checkbox(&mut draft.snapshots, tr("Save snapshot after each completed scan"));
                            ui.add(egui::Slider::new(&mut draft.retention, 1..=10).text(tr("Snapshots per location")));
                        }
                        1 => {
                            setting_choice(ui, tr("System metadata"), &mut draft.metadata, &[tr("Hide completely"), tr("Show without counting"), tr("Show normally")]);
                            ui.label(tr("Applies to volume metadata, Recycle Bin, System Volume Information and paging / hibernation files. Uncounted folders are shown as placeholders."));
                            ui.label(tr("Excluded paths or masks · one per line"));
                            ui.add(egui::TextEdit::multiline(&mut draft.exclusions).desired_rows(6).desired_width(f32::INFINITY)
                                .hint_text(r"C:\Windows\WinSxS"));
                        }
                        2 => {
                            ui.horizontal(|ui| {
                                ui.selectable_value(&mut draft.binary, false, tr("Decimal · KB, MB, GB"));
                                ui.selectable_value(&mut draft.binary, true, tr("Binary · KiB, MiB, GiB"));
                            });
                            ui.add(egui::Slider::new(&mut draft.tile, 2..=12).text(tr("Min tile size (px)")));
                            setting_choice(ui, tr("Max depth"), &mut draft.depth, &["1", "2", "3", tr("Full")]);
                            setting_choice(ui, tr("Color scheme"), &mut draft.palette, &[tr("Size · Monochrome"), tr("Types · Muted"), tr("Types · Pastel"), tr("Types · Monochrome"), tr("Age · Heatmap")]);
                            egui::ComboBox::new("ui-scale", tr("UI Scale")).selected_text(format!("{}%", draft.scale)).show_ui(ui, |ui| {
                                for scale in [90, 100, 110, 125] { ui.selectable_value(&mut draft.scale, scale, format!("{scale}%")); }
                            });
                        }
                        _ => {
                            ui.checkbox(&mut draft.permanent, tr("Delete key permanently removes folders"));
                            ui.label(tr("With this option off, Delete moves items to the Recycle Bin. Shift+Delete confirms permanent folder removal."));
                            ui.add(egui::Slider::new(&mut draft.confirm_gib, 0..=100).text(tr("Confirm recycle at GiB (0 = always)")));
                            ui.checkbox(&mut draft.portable, tr("Portable mode · save next to starkee-diskmap.exe"));
                            ui.separator();
                            ui.strong(tr("Windows Explorer integration"));
                            let (status, registered, current) = self.explorer_status;
                            ui.label(status);
                            ui.horizontal(|ui| {
                                if !current && ui.button(if registered { tr("Register this executable") } else { tr("Install") }).clicked() {
                                    self.settings_message = crate::commands::context_menu(true).err().unwrap_or_default();
                                    self.explorer_status = crate::commands::explorer_status();
                                }
                                if registered && ui.button(tr("Remove")).clicked() {
                                    self.settings_message = crate::commands::context_menu(false).err().unwrap_or_default();
                                    self.explorer_status = crate::commands::explorer_status();
                                }
                            });
                        }
                    }
                    if !self.settings_message.is_empty() { ui.colored_label(theme::DANGER, &self.settings_message); }
                });
                ui.separator();
                let mut close = false;
                ui.horizontal(|ui| {
                    if ui.button(tr("Cancel")).clicked() { close = true; }
                    if ui.add_enabled(self.scan.is_none(), egui::Button::new(tr("Apply"))).on_disabled_hover_text(tr("Wait for the running scan to finish")).clicked() {
                        match self.draft.save() {
                            Ok(()) => {
                                self.config = self.draft.clone();
                                self.cached.clear();
                                self.canvas.invalidate();
                                self.canvas.configure(&self.config);
                                theme::set_binary(self.config.binary);
                                ctx.set_zoom_factor(f32::from(self.config.scale) * 0.009);
                                self.status = tr("Settings saved · Scan to apply engine and exclusions").into();
                                close = true;
                            }
                            Err(error) => self.settings_message = error.to_string(),
                        }
                    }
                });
                close
            });
        if response.inner || response.should_close() {
            self.settings_open = false;
        }
    }

    fn begin_scan(&mut self, path: PathBuf) {
        self.advanced.stop_live();
        self.park_current();
        self.cached.remove(&path);
        self.tools.clear_scan();
        self.changes = None;
        self.active_root = Some(path.clone());
        self.scan = Some(engine::start_with(path, self.config.clone()));
        self.canvas.invalidate();
        self.canvas.reset_view();
        self.sunburst_view.reset();
        self.hover = None;
        self.progress = Progress::default();
        self.status = "Scanning…".into();
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(picker) = &self.picker {
            match picker.try_recv() {
                Ok(path) => {
                    if let Some(path) = path {
                        self.path = path.to_string_lossy().into_owned();
                        self.picked_path = Some(path);
                    }
                    self.picker = None;
                }
                Err(TryRecvError::Disconnected) => self.picker = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(scan) = &self.scan {
            loop {
                match scan.updates.try_recv() {
                    Ok(Update::Progress(progress)) => self.progress = progress,
                    Ok(Update::Complete(arena, progress, changes, history_error)) => {
                        if arena.root.parent().is_none() {
                            self.drives = shell::drives();
                            if let Some(drive) = self.drives.iter().find(|drive| {
                                arena.root == PathBuf::from(&drive.root) && drive.total > 0
                            }) {
                                let _ = history::record_free(&drive.root, drive.free);
                                self.free_history
                                    .insert(drive.root.clone(), history::free_history(&drive.root));
                            }
                        }
                        self.tools.apply_launch_filter(&arena);
                        self.use_scan(Arc::new(arena), progress, changes);
                        self.scan = None;
                        self.status = if self.progress.skipped == 0 {
                            tr("Scan complete").into()
                        } else {
                            format!(
                                "Scan complete · {} inaccessible entries",
                                self.progress.skipped
                            )
                        };
                        if let Some(error) = history_error {
                            self.status.push_str(&format!(" · Snapshot: {error}"));
                        }
                        break;
                    }
                    Ok(Update::Failed(error)) => {
                        self.scan = None;
                        self.status = format!("{} · {error}", tr("Scan failed"));
                        break;
                    }
                    Ok(Update::Cancelled) => {
                        self.scan = None;
                        self.progress = Progress::default();
                        self.status = tr("Scan stopped").into();
                        break;
                    }
                    Err(TryRecvError::Disconnected) => {
                        self.scan = None;
                        self.status = tr("Scan worker closed unexpectedly").into();
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }
        }
        if self.scan.is_none() {
            if let Some(options) = self.pending_open.take() {
                self.open_external(options);
            } else if let Some(path) = self.pending_drive.take() {
                self.switch_to(ctx, path);
            }
        }
        if let Some(job) = &self.shell_job {
            match job.try_recv() {
                Ok((id, result)) => {
                    self.shell_job = None;
                    if let Some((id, method)) = id
                        && !matches!(&result, Ok(true))
                        && let Some(path) = self.deletion_path.take()
                    {
                        self.insights.inspect_locks(ctx, path, Some((id, method)));
                    }
                    match (id, result) {
                        (Some((id, method)), Ok(true)) => {
                            if let Some(arena) = self.arena.as_mut().and_then(Arc::get_mut) {
                                let parent = arena.node(id).parent;
                                let removed = arena.remove(id);
                                if removed.contains(&self.selected) {
                                    self.selected = parent;
                                }
                                if removed.contains(&self.focus) {
                                    self.focus = parent;
                                }
                                self.tree.rebuild(arena);
                                self.tree.reveal(arena, self.selected, false);
                                self.canvas.invalidate();
                                self.hover = None;
                                self.progress.bytes = arena.node(0).size;
                                self.progress.files = arena.node(0).file_count;
                                self.tools.clear_scan();
                                self.insights.reset_scan();
                                self.tree.set_filter(arena, None);
                                self.changes = None;
                                self.cached.clear();
                            }
                            self.drives = shell::drives();
                            self.status = match method {
                                Deletion::Recycle => tr("Moved to Recycle Bin"),
                                Deletion::Permanent => tr("Folder deleted permanently"),
                            }
                            .into();
                        }
                        (Some(_), Ok(false)) => {
                            self.status = "Recycle operation did not complete".into()
                        }
                        (Some((_, Deletion::Permanent)), Err(error)) => {
                            if let Some(root) = self.arena.as_ref().map(|arena| arena.root.clone())
                            {
                                self.begin_scan(root);
                            }
                            self.status = format!("Delete incomplete · {error} · Refreshing scan");
                        }
                        (_, Err(error)) => self.status = error,
                        (None, Ok(_)) => {}
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.shell_job = None;
                    self.status = "Windows Shell operation closed unexpectedly".into();
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if self.picker.is_some() || self.scan.is_some() || self.shell_job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }

    fn run_action(&mut self, ctx: &egui::Context, action: Action) {
        let Some(arena) = &self.arena else { return };
        match action {
            Action::Select(id) => {
                self.selected = id;
                let directory = arena.node(id).directory;
                if directory {
                    self.focus = id;
                } else {
                    self.focus = arena.node(id).parent;
                }
                self.tree.reveal(arena, id, directory);
            }
            Action::Preview(id) if !arena.node(id).directory => {
                self.advanced.open_preview(ctx, arena.path(id))
            }
            Action::Compress(id)
                if id != 0
                    && arena.node(id).directory
                    && !arena.node(id).reparse
                    && self.shell_job.is_none()
                    && !self.advanced.mutating() =>
            {
                self.advanced.queue_compression(ctx, arena, id);
            }
            Action::Links(id) => self.insights.inspect_links(ctx, arena.path(id)),
            Action::Locks(id) => self.insights.inspect_locks(ctx, arena.path(id), None),
            Action::Move(id)
                if id != 0
                    && arena.node(id).directory
                    && !arena.node(id).reparse
                    && self.shell_job.is_none()
                    && !self.advanced.mutating()
                    && !self.insights.moving() =>
            {
                self.insights.plan_move(arena.path(id), arena.node(id).size);
            }
            Action::Copy(id) => {
                ctx.copy_text(arena.path(id).to_string_lossy().into_owned());
                self.status = tr("Path copied").into();
            }
            Action::Reveal(id) if self.shell_job.is_none() => {
                self.shell_command(ctx, arena.path(id), None);
            }
            Action::Delete(id, method)
                if id != 0
                    && self.shell_job.is_none()
                    && !self.tools.working()
                    && !self.advanced.mutating()
                    && !self.insights.moving()
                    && (method == Deletion::Recycle || arena.node(id).directory) =>
            {
                let node = arena.node(id);
                let threshold = u64::from(self.config.confirm_gib) * 1024 * 1024 * 1024;
                if method == Deletion::Permanent
                    || threshold == 0
                    || node.size.max(node.unaccounted) >= threshold
                {
                    self.confirm = Some((id, method));
                } else {
                    self.shell_command(ctx, arena.path(id), Some((id, method)));
                }
            }
            _ => {}
        }
    }

    fn shell_command(
        &mut self,
        ctx: &egui::Context,
        path: PathBuf,
        deletion: Option<(u32, Deletion)>,
    ) {
        let (send, recv) = mpsc::channel();
        self.shell_job = Some(recv);
        self.deletion_path = deletion.map(|_| path.clone());
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = match deletion {
                Some((_, Deletion::Permanent)) => std::fs::remove_dir_all(&path)
                    .map(|()| true)
                    .map_err(|error| error.to_string()),
                Some((_, Deletion::Recycle)) => {
                    shell::recycle(&path).map_err(|error| error.to_string())
                }
                None => shell::reveal(&path)
                    .map(|_| true)
                    .map_err(|error| error.to_string()),
            };
            let _ = send.send((deletion, result));
            ctx.request_repaint();
        });
    }

    fn chart_dock(&mut self, ctx: &egui::Context) -> Option<Action> {
        let mut action = None;
        let mut hover = None;
        let width = ctx.screen_rect().width();
        egui::SidePanel::right("charts-dock")
            .default_width((width * 0.26).clamp(245.0, 420.0))
            .width_range(228.0..=(width * 0.34).max(250.0))
            .frame(Frame::new().fill(theme::BACKGROUND).inner_margin(12))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(self.show_map && !self.sunburst, tr("Treemap"))
                        .clicked()
                    {
                        self.show_map = true;
                        self.sunburst = false;
                    }
                    if ui
                        .selectable_label(self.show_map && self.sunburst, tr("Sunburst"))
                        .clicked()
                    {
                        self.show_map = true;
                        self.sunburst = true;
                    }
                    if ui
                        .small_button("↺")
                        .on_hover_text(format!(
                            "{}\n{}",
                            tr("Reset chart zoom and position"),
                            tr("Wheel to zoom, drag to move")
                        ))
                        .clicked()
                    {
                        if self.sunburst {
                            self.sunburst_view.reset();
                        } else {
                            self.canvas.reset_view();
                        }
                    }
                });
                ui.separator();
                let Some(arena) = &self.arena else {
                    ui.label(
                        RichText::new(tr("Scan a location to see its storage chart."))
                            .small()
                            .color(theme::MUTED),
                    );
                    return;
                };
                if !self.show_map {
                    ui.label(
                        RichText::new(tr("Select a chart to show it."))
                            .small()
                            .color(theme::MUTED),
                    );
                    return;
                }
                ui.horizontal(|ui| tools_panel::breadcrumbs(ui, arena, self.focus, &mut action));
                ui.label(
                    RichText::new(theme::size(arena.node(self.focus).size))
                        .small()
                        .color(theme::MUTED),
                );
                ui.add_space(8.0);
                let height = ui.available_height().max(0.0);
                let highlight = self.insights.filter().or_else(|| self.tools.highlight());
                let (chart_hover, chart_action) = if self.sunburst {
                    insights::sunburst(
                        ui,
                        arena,
                        self.focus,
                        height,
                        highlight,
                        &mut self.sunburst_view,
                    )
                } else {
                    self.canvas
                        .show(ui, arena, self.focus, self.selected, height, highlight)
                };
                hover = chart_hover;
                action = chart_action.or(action);
            });
        if self.hover != hover {
            ctx.request_repaint();
        }
        self.hover = hover;
        action
    }

    fn toolbar(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        crate::startup::title_row(ui, true);
        Frame::new().inner_margin(12).show(ui, |ui| {
            ui.horizontal(|ui| {
                let available = self.scan.is_none()
                    && self.shell_job.is_none()
                    && self.confirm.is_none()
                    && self.picker.is_none()
                    && !self.advanced.mutating()
                    && !self.insights.moving();
                ui.add_enabled_ui(available, |ui| {
                    let edit = ui.add_sized(
                        [(ui.available_width() - 264.0).max(120.0), 32.0],
                        egui::TextEdit::singleline(&mut self.path)
                            .hint_text(tr("Folder path"))
                            .vertical_align(Align::Center),
                    );
                    if edit.changed() {
                        self.picked_path = None;
                    }
                    if edit.lost_focus() && ui.input(|state| state.key_pressed(egui::Key::Enter)) {
                        self.start();
                    }
                    if ui
                        .add_enabled(self.picker.is_none(), egui::Button::new(tr("Browse…")))
                        .clicked()
                    {
                        let (send, recv) = mpsc::channel();
                        self.picker = Some(recv);
                        let ctx = ctx.clone();
                        std::thread::spawn(move || {
                            let _ = send.send(rfd::FileDialog::new().pick_folder());
                            ctx.request_repaint();
                        });
                    }
                });
                if let Some(scan) = &self.scan {
                    let stopping = scan.cancel.load(Ordering::Relaxed);
                    if ui
                        .add_enabled(
                            !stopping || self.pending_drive.is_some(),
                            egui::Button::new(if stopping && self.pending_drive.is_none() {
                                tr("Stopping…")
                            } else {
                                tr("Stop")
                            })
                            .min_size(egui::vec2(72.0, 32.0)),
                        )
                        .clicked()
                    {
                        self.pending_drive = None;
                        self.pending_open = None;
                        scan.cancel.store(true, Ordering::Relaxed);
                        self.status = "Stopping scan…".into();
                    }
                } else {
                    let button =
                        egui::Button::new(RichText::new(tr("Scan")).color(egui::Color32::WHITE))
                            .fill(theme::ACCENT)
                            .min_size(egui::vec2(72.0, 32.0));
                    if ui
                        .add_enabled(available && self.picker.is_none(), button)
                        .clicked()
                    {
                        self.start();
                    }
                }
                if ui
                    .add_enabled(
                        self.confirm.is_none()
                            && !self.settings_open
                            && !self.advanced.keyboard_blocked()
                            && !self.insights.blocking(),
                        egui::Button::new(tr("Tools")).min_size(egui::vec2(68.0, 32.0)),
                    )
                    .on_hover_text(tr("Command Palette · Ctrl+K"))
                    .clicked()
                {
                    self.advanced.open_palette();
                }
            });
        });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.poll(ctx);
        self.tools.poll(ctx);
        self.poll_insights(ctx);
        self.poll_advanced(ctx);
        if let Some(taskbar) = &mut self.taskbar {
            taskbar.update(
                frame,
                self.scan.is_some()
                    || self.shell_job.is_some()
                    || self.advanced.mutating()
                    || self.insights.moving(),
                self.status.starts_with(tr("Scan failed")) || self.advanced.failed(),
                self.scan.is_none() && self.progress.skipped != 0,
            );
        }
        egui::TopBottomPanel::top("toolbar")
            .frame(Frame::new().fill(theme::SURFACE))
            .show(ctx, |ui| self.toolbar(ui, ctx));
        egui::TopBottomPanel::bottom("status")
            .frame(Frame::new().fill(theme::SURFACE).inner_margin(12))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(tr(&self.status)).small());
                    if self.scan.is_some() {
                        ui.spinner();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !self.progress.mode.is_empty() {
                            ui.label(
                                RichText::new(format!(
                                    "{}  ·  {} files  ·  {}  ·  {} ms",
                                    tr(self.progress.mode),
                                    theme::count(self.progress.files.into()),
                                    theme::size(self.progress.bytes),
                                    self.progress.millis
                                ))
                                .small()
                                .color(theme::MUTED),
                            );
                        }
                    });
                });
                if let Some(arena) = &self.arena {
                    let id = self.hover.unwrap_or(self.selected);
                    let path = arena.path(id);
                    let node = arena.node(id);
                    let kind =
                        tr(theme::FILE_TYPES[theme::category(arena.wide_name(id), node.directory)]);
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{}  ·  {}",
                                path.display(),
                                format_args!("{kind} · {}", theme::size(node.size))
                            ))
                            .small()
                            .color(theme::MUTED),
                        )
                        .truncate(),
                    )
                    .on_hover_text(path.to_string_lossy());
                }
            });

        self.sidebar(ctx);
        let mut action = self.chart_dock(ctx);
        let selected_extension = egui::SidePanel::right("extensions-dock")
            .exact_width(if ctx.screen_rect().width() < 950.0 {
                158.0
            } else {
                204.0
            })
            .resizable(false)
            .frame(Frame::new().fill(theme::SURFACE).inner_margin(12))
            .show(ctx, |ui| {
                self.tools.extensions_dock(ui, self.arena.as_deref())
            })
            .inner;
        if selected_extension {
            self.show_map = true;
            self.run_action(ctx, Action::Select(0));
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(theme::BACKGROUND).inner_margin(16))
            .show(ctx, |ui| {
                let Some(arena) = &self.arena else {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            RichText::new(if self.scan.is_some() {
                                "Reading file records…"
                            } else {
                                tr("Choose a drive or folder to scan")
                            })
                            .color(theme::MUTED),
                        );
                    });
                    return;
                };
                if self.tools.show(
                    ui,
                    ctx,
                    arena,
                    self.changes.as_deref(),
                    &mut action,
                    &mut self.canvas,
                    self.shell_job.is_none() && self.confirm.is_none(),
                ) {
                    self.hover = None;
                    return;
                }
                if let Some(drive) = self.drives.iter().find(|drive| {
                    drive.total > 0
                        && arena
                            .root
                            .to_string_lossy()
                            .get(..drive.root.len())
                            .is_some_and(|root| root.eq_ignore_ascii_case(&drive.root))
                }) {
                    let used = drive.total.saturating_sub(drive.free);
                    ui.add_space(8.0);
                    Frame::new()
                        .fill(theme::SURFACE)
                        .corner_radius(8)
                        .inner_margin(12)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.strong(format!("{} · {}", tr("Storage overview"), drive.root));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "{} · {}",
                                            tr("Free"),
                                            theme::size(drive.free)
                                        ))
                                        .color(theme::MUTED),
                                    );
                                });
                            });
                            ui.add_space(4.0);
                            ui.add(
                                egui::ProgressBar::new(used as f32 / drive.total as f32)
                                    .desired_height(8.0)
                                    .corner_radius(3)
                                    .fill(theme::ACCENT),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{} used of {}",
                                    theme::size(used),
                                    theme::size(drive.total)
                                ))
                                .small()
                                .color(theme::MUTED),
                            );
                        });
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.strong(tr("Files and folders"));
                    if ui
                        .add_enabled(
                            self.tree.has_expanded_folders(),
                            egui::Button::new(tr("Collapse all")),
                        )
                        .clicked()
                    {
                        self.tree.reset(arena);
                    }
                });
                let filter_changed = self.insights.matrix(ui, arena);
                if filter_changed {
                    self.tree.set_filter(arena, self.insights.filter());
                    self.focus = 0;
                    self.selected = 0;
                }
                ui.add_space(8.0);
                let tree_height = (ui.available_height() - 32.0).max(1.0);
                action = self
                    .tree
                    .show(ui, arena, self.selected, self.hover, tree_height)
                    .or(action);
            });
        if !self.settings_open
            && !self.advanced.keyboard_blocked()
            && !self.insights.blocking()
            && self.confirm.is_none()
            && !ctx.wants_keyboard_input()
            && ctx.input(|input| input.key_pressed(egui::Key::Delete))
        {
            let permanent = self.config.permanent || ctx.input(|input| input.modifiers.shift);
            action = Some(Action::Delete(
                self.selected,
                if permanent {
                    Deletion::Permanent
                } else {
                    Deletion::Recycle
                },
            ));
        }
        self.show_advanced(ctx, &mut action);
        self.show_insights(ctx);
        self.settings(ctx);
        if self.confirm.is_none() {
            if let Some(action) = action {
                self.run_action(ctx, action);
            }
        }

        if let (Some((id, method)), Some(arena)) = (self.confirm, &self.arena) {
            let path = arena.path(id);
            egui::Window::new(method.label())
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .frame(Frame::window(&ctx.style()).stroke(Stroke::new(1.0, theme::BORDER)))
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.set_max_width(500.0);
                    ui.label(path.to_string_lossy());
                    if method == Deletion::Permanent {
                        ui.label(tr(
                            "This deletes the folder and its contents. You cannot undo it.",
                        ));
                    }
                    ui.horizontal(|ui| {
                        if ui.button(tr("Cancel")).clicked()
                            || ui.input(|state| state.key_pressed(egui::Key::Escape))
                        {
                            self.confirm = None;
                        }
                        let label = RichText::new(method.label());
                        let button = if method == Deletion::Permanent {
                            egui::Button::new(label.color(theme::DANGER))
                        } else {
                            egui::Button::new(label)
                        };
                        if ui.add(button).clicked() && self.confirm.is_some() {
                            self.confirm = None;
                            self.status = format!("{}…", method.label());
                            self.shell_command(ctx, path.clone(), Some((id, method)));
                        }
                    });
                });
        }
    }
}

use super::{Action, App, Deletion, migration, theme};
use crate::engine::{
    arena::{Arena, NONE},
    inspect,
};
use crate::i18n::tr;
use eframe::egui::{self, RichText, Ui};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

struct MovePlan {
    source: PathBuf,
    target: Option<PathBuf>,
    allocated: u64,
    remove_backup: bool,
}

enum Retry {
    Delete {
        id: u32,
        path: PathBuf,
        method: Deletion,
    },
    Move(MovePlan),
}

#[derive(Default)]
pub struct Insights {
    links: Option<PathBuf>,
    links_job: Option<Receiver<Result<Vec<PathBuf>, String>>>,
    link_paths: Option<Result<Vec<PathBuf>, String>>,
    lock_path: Option<PathBuf>,
    lock_job: Option<Receiver<Result<migration::LockReport, String>>>,
    lock_report: Option<Result<migration::LockReport, String>>,
    retry: Option<Retry>,
    terminate: Option<windows::Win32::System::RestartManager::RM_PROCESS_INFO>,
    termination_job: Option<Receiver<Result<(), String>>>,
    move_plan: Option<MovePlan>,
    move_target: Option<Receiver<Option<PathBuf>>>,
    move_result: Option<Receiver<Result<String, String>>>,
    active_move: Option<MovePlan>,
    matrix: Option<[u64; 9]>,
    active_cell: Option<usize>,
    filtered: Vec<bool>,
}

fn worker<T: Send + 'static>(
    ctx: &egui::Context,
    run: impl FnOnce() -> T + Send + 'static,
) -> Receiver<T> {
    let (send, receive) = mpsc::channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = send.send(run());
        ctx.request_repaint();
    });
    receive
}

pub(super) fn invalidate_insights(app: &mut App) {
    app.insights.reset_scan();
    if let Some(arena) = &app.arena {
        app.tree.set_filter(arena, None);
    }
}

impl Insights {
    pub fn moving(&self) -> bool {
        self.active_move.is_some() || self.termination_job.is_some()
    }
    pub fn blocking(&self) -> bool {
        self.move_plan.is_some() || self.terminate.is_some()
    }

    pub fn reset_scan(&mut self) {
        self.matrix = None;
        self.active_cell = None;
        self.filtered.clear();
    }

    pub fn filter(&self) -> Option<&[bool]> {
        self.active_cell.is_some().then_some(&self.filtered)
    }

    pub fn inspect_links(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.links = Some(path.clone());
        self.link_paths = None;
        self.links_job = Some(worker(ctx, move || migration::link_paths(&path)));
    }

    fn inspect_locks_with_retry(
        &mut self,
        ctx: &egui::Context,
        path: PathBuf,
        retry: Option<Retry>,
    ) {
        self.lock_path = Some(path.clone());
        self.retry = retry;
        self.lock_report = None;
        self.lock_job = Some(worker(ctx, move || migration::locking_processes(&path)));
    }

    pub fn inspect_locks(
        &mut self,
        ctx: &egui::Context,
        path: PathBuf,
        delete: Option<(u32, Deletion)>,
    ) {
        let retry = delete.map(|(id, method)| Retry::Delete {
            id,
            path: path.clone(),
            method,
        });
        self.inspect_locks_with_retry(ctx, path, retry);
    }

    pub fn plan_move(&mut self, source: PathBuf, allocated: u64) {
        self.move_plan = Some(MovePlan {
            source,
            target: None,
            allocated,
            remove_backup: false,
        });
    }

    fn start_move(&mut self, ctx: &egui::Context, plan: MovePlan) {
        let source = plan.source.clone();
        let target = plan.target.clone().expect("destination chosen");
        let remove_backup = plan.remove_backup;
        self.move_result = Some(worker(ctx, move || {
            migration::move_folder(&source, &target, remove_backup)
        }));
        self.active_move = Some(plan);
    }

    pub fn matrix(&mut self, ui: &mut Ui, arena: &Arena) -> bool {
        let mut changed = false;
        egui::CollapsingHeader::new(tr("Size × Age")).default_open(true).show(ui, |ui| {
            let totals = self.matrix.get_or_insert_with(|| {
                let mut totals = [0u64; 9];
                for node in &arena.nodes {
                    if let Some(key) = bucket(node) { totals[key] = totals[key].saturating_add(node.size); }
                }
                totals
            });
            let column_width = ((ui.available_width() - 112.0) / 3.0).clamp(54.0, 130.0);
            egui::Grid::new("size-age-grid").spacing([6.0, 3.0]).show(ui, |ui| {
                ui.label(tr("File size"));
                for label in [tr("< 30 days"), tr("30–180 days"), tr("> 180 days")] {
                    ui.add_sized([column_width, 18.0], egui::Label::new(RichText::new(label).small().color(theme::MUTED)).truncate());
                }
                ui.end_row();
                for (row, label) in [tr("< 10 MB"), tr("10 MB–1 GB"), tr("> 1 GB")].into_iter().enumerate() {
                    ui.label(RichText::new(label).small());
                    for column in 0..3 {
                        let key = row * 3 + column;
                        let active = self.active_cell == Some(key);
                        if ui.add_sized([column_width, 21.0], egui::Button::new(theme::size(totals[key])).selected(active))
                            .on_hover_text(tr("Filter scanned files by allocated size and modification age")).clicked() {
                            self.active_cell = if active { None } else { Some(key) };
                            changed = true;
                        }
                    }
                    ui.end_row();
                }
            });
            if self.active_cell.is_some() && ui.small_button(tr("Clear size and age filter")).clicked() {
                self.active_cell = None;
                changed = true;
            }
        });
        if changed {
            self.filtered.clear();
            if let Some(key) = self.active_cell {
                self.filtered.resize(arena.nodes.len(), false);
                for (id, node) in arena.nodes.iter().enumerate() {
                    if bucket(node) != Some(key) {
                        continue;
                    }
                    let mut current = id as u32;
                    while current != NONE && !self.filtered[current as usize] {
                        self.filtered[current as usize] = true;
                        current = arena.node(current).parent;
                    }
                }
            }
        }
        changed
    }
}

fn bucket(node: &crate::engine::arena::FileNode) -> Option<usize> {
    if node.directory || node.reparse || node.parent == NONE || node.size == 0 {
        return None;
    }
    let age = inspect::days_since(node.modified)?;
    let row = if node.size < 10_000_000 {
        0
    } else if node.size <= 1_000_000_000 {
        1
    } else {
        2
    };
    let column = if age < 30 {
        0
    } else if age <= 180 {
        1
    } else {
        2
    };
    Some(row * 3 + column)
}

impl App {
    pub(super) fn poll_insights(&mut self, ctx: &egui::Context) {
        let data = &mut self.insights;
        if let Some(job) = &data.links_job {
            match job.try_recv() {
                Ok(result) => {
                    data.link_paths = Some(result);
                    data.links_job = None;
                }
                Err(TryRecvError::Disconnected) => data.links_job = None,
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(150)),
            }
        }
        if let Some(job) = &data.lock_job {
            match job.try_recv() {
                Ok(result) => {
                    data.lock_report = Some(result);
                    data.lock_job = None;
                }
                Err(TryRecvError::Disconnected) => data.lock_job = None,
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(150)),
            }
        }
        if let Some(job) = &data.move_target {
            match job.try_recv() {
                Ok(target) => {
                    if let Some(plan) = &mut data.move_plan {
                        if target.is_some() {
                            plan.target = target;
                        }
                    }
                    data.move_target = None;
                }
                Err(TryRecvError::Disconnected) => data.move_target = None,
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(150)),
            }
        }
        if let Some(job) = &data.move_result {
            match job.try_recv() {
                Ok(result) => {
                    data.move_result = None;
                    let plan = data.active_move.take();
                    self.cached.clear();
                    self.status = match result {
                        Ok(message) => message,
                        Err(error) => {
                            if let Some(plan) = plan.filter(|plan| plan.source.is_dir()) {
                                data.inspect_locks_with_retry(
                                    ctx,
                                    plan.source.clone(),
                                    Some(Retry::Move(plan)),
                                );
                            }
                            format!("Move failed · {error}")
                        }
                    };
                }
                Err(TryRecvError::Disconnected) => {
                    data.move_result = None;
                    data.active_move = None;
                    self.status = "Move worker stopped".into();
                }
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(150)),
            }
        }
        let terminated = data.termination_job.as_ref().map(Receiver::try_recv);
        match terminated {
            Some(Ok(Ok(()))) => {
                data.termination_job = None;
                match data.retry.take() {
                    Some(Retry::Move(plan)) => data.start_move(ctx, plan),
                    Some(Retry::Delete { id, path, method }) => {
                        let matched = self.arena.as_ref().and_then(|arena| {
                            let matches = |id: u32| {
                                arena
                                    .nodes
                                    .get(id as usize)
                                    .is_some_and(|node| node.parent != NONE)
                                    && arena.path(id) == path
                            };
                            if matches(id) {
                                Some(id)
                            } else {
                                arena
                                    .nodes
                                    .iter()
                                    .enumerate()
                                    .skip(1)
                                    .map(|(id, _)| id as u32)
                                    .find(|&id| matches(id))
                            }
                        });
                        if let Some(id) = matched.filter(|_| {
                            self.shell_job.is_none() && self.scan.is_none() && !self.tools.working()
                        }) {
                            self.shell_command(ctx, path, Some((id, method)));
                        } else {
                            self.status = "Process ended. Rescan or wait for the active job before retrying deletion.".into();
                        }
                    }
                    None => {
                        self.status = tr("Process ended").into();
                        if let Some(path) = data.lock_path.clone() {
                            data.inspect_locks_with_retry(ctx, path, None);
                        }
                    }
                }
            }
            Some(Ok(Err(error))) => {
                data.termination_job = None;
                data.lock_report = Some(Err(error));
            }
            Some(Err(TryRecvError::Disconnected)) => {
                data.termination_job = None;
            }
            Some(Err(TryRecvError::Empty)) => ctx.request_repaint_after(Duration::from_millis(150)),
            None => {}
        }
    }

    pub(super) fn show_insights(&mut self, ctx: &egui::Context) {
        let data = &mut self.insights;
        if let Some(path) = &data.links {
            let mut open = true;
            egui::Window::new(tr("Links")).open(&mut open).default_width(520.0).show(ctx, |ui| {
                ui.label(path.to_string_lossy());
                if data.links_job.is_some() { ui.spinner(); }
                else {
                    match &data.link_paths {
                        Some(Ok(paths)) => {
                            if paths.len() > 1 { ui.label(format!("{} paths share this file. Space is freed after the last hard link is removed.", paths.len())); }
                            if paths.is_empty() { ui.label(tr("No link target or hard-link paths found.")); }
                            egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                                for path in paths { ui.monospace(path.to_string_lossy()); }
                            });
                        }
                        Some(Err(error)) => { ui.colored_label(theme::DANGER, error); }
                        None => {}
                    }
                }
            });
            if !open {
                data.links = None;
            }
        }
        let can_end = !data.moving();
        if let Some(path) = &data.lock_path {
            let mut open = true;
            egui::Window::new(tr("File Lock Inspector")).open(&mut open).default_width(490.0).show(ctx, |ui| {
                ui.label(path.to_string_lossy());
                if data.lock_job.is_some() || data.termination_job.is_some() { ui.spinner(); }
                if let Some(result) = &data.lock_report {
                    match result {
                        Ok(report) => {
                            if report.limited { ui.label(tr("Folder query is limited to 4,096 regular files.")); }
                            if report.entries.is_empty() { ui.label(tr("Restart Manager found no locking processes for the queried files.")); }
                            egui::ScrollArea::vertical().max_height(250.0).show(ui, |ui| {
                                for process in &report.entries {
                                    ui.horizontal(|ui| {
                                        let name = String::from_utf16_lossy(&process.strAppName).trim_end_matches('\0').to_owned();
                                        ui.label(format!("{name} · PID {}", process.Process.dwProcessId));
                                        if ui.add_enabled(migration::can_terminate(process) && can_end,
                                            egui::Button::new(if data.retry.is_some() { tr("End and retry") } else { tr("End process") })).clicked() {
                                            data.terminate = Some(*process);
                                        }
                                    });
                                }
                            });
                        }
                        Err(error) => { ui.colored_label(theme::DANGER, error); }
                    }
                }
            });
            if !open {
                data.lock_path = None;
            }
        }
        if let Some(process) = data.terminate {
            let response = egui::Modal::new(egui::Id::new("confirm-end-locker")).show(ctx, |ui| {
                ui.heading(tr("End locking process?"));
                ui.label(format!(
                    "Unsaved work may be lost. PID {}",
                    process.Process.dwProcessId
                ));
                ui.button(tr("End process")).clicked()
            });
            if response.inner {
                data.terminate = None;
                data.termination_job = Some(worker(ctx, move || migration::terminate(process)));
            } else if response.should_close() {
                data.terminate = None;
            }
        }
        if let Some(plan) = &mut data.move_plan {
            let response = egui::Modal::new(egui::Id::new("move-assistant")).show(ctx, |ui| {
                ui.set_width(460.0);
                ui.heading(tr("Move with Junction"));
                ui.label(format!("{} · {}", plan.source.display(), theme::size(plan.allocated)));
                ui.label(tr("Close apps using this folder. Starkee DiskMap verifies the copy before replacing the old path with a junction."));
                if ui.add_enabled(data.move_target.is_none(), egui::Button::new(tr("Choose destination folder"))).clicked() {
                    data.move_target = Some(worker(ctx, || rfd::FileDialog::new().pick_folder()));
                }
                if let Some(target) = &plan.target { ui.label(target.to_string_lossy()); }
                ui.checkbox(&mut plan.remove_backup, tr("Remove the verified original after the move"));
                ui.horizontal(|ui| {
                    let cancel = ui.button(tr("Cancel")).clicked();
                    let go = ui.add_enabled(plan.target.is_some() && self.scan.is_none() && self.shell_job.is_none() && !self.advanced.mutating(),
                        egui::Button::new(tr("Copy and move"))).clicked();
                    (cancel, go)
                }).inner
            });
            if response.inner.1 {
                let plan = data.move_plan.take().unwrap();
                data.start_move(ctx, plan);
                self.status = tr("Copying and verifying folder…").into();
            } else if response.inner.0 || response.should_close() {
                data.move_plan = None;
            }
        }
    }
}

pub(super) fn sunburst(
    ui: &mut Ui,
    arena: &Arena,
    root: u32,
    height: f32,
    highlight: Option<&[bool]>,
    view: &mut super::chart_view::ChartView,
) -> (Option<u32>, Option<Action>) {
    use egui::{Color32, Mesh, Pos2, Sense, Shape, Vec2, pos2, vec2};
    let (rect, response) = ui.allocate_exact_size(
        vec2(
            ui.available_width(),
            height.min(ui.available_height()).max(0.0),
        ),
        Sense::click_and_drag(),
    );
    let painter = ui.painter_at(rect);
    let bounds = view.interact(ui, rect, &response, root);
    let center = bounds.center();
    let base_radius = (rect.height().min(rect.width()) / 2.0 - 4.0).max(0.0);
    if base_radius < 10.0 {
        return (None, None);
    }
    let radius = base_radius * view.scale();
    let step = radius / 7.0;
    let hub = step * 1.1;
    let mut mesh = Mesh::default();
    let mut labels = Vec::new();
    let mut hover = None;
    let pointer = response.hover_pos().map(|pos| {
        let delta = pos - center;
        (
            delta.length(),
            (delta.angle() + std::f32::consts::FRAC_PI_2).rem_euclid(std::f32::consts::TAU),
        )
    });
    if pointer.is_some_and(|(r, _)| r <= hub) {
        hover = Some(root);
    }
    let mut pending = vec![(root, 0usize, 0.0f32, std::f32::consts::TAU)];
    while let Some((parent, depth, start, end)) = pending.pop() {
        let total = arena.node(parent).size;
        if total == 0 || depth >= 6 {
            continue;
        }
        let inner = hub + step * depth as f32;
        let outer = (inner + step - 1.0).min(radius);
        let mut cursor = start;
        for id in arena.children(parent) {
            let node = arena.node(id);
            let width = (end - start) * (node.size as f64 / total as f64) as f32;
            if width * outer < 2.0 {
                break;
            }
            let edge = (cursor + width).min(end);
            let hovered = pointer.is_some_and(|(r, angle)| {
                r > inner && r <= outer && angle >= cursor && angle < edge
            });
            if hovered {
                hover = Some(id);
            }
            let dim =
                highlight.is_some_and(|mask| !mask.get(id as usize).copied().unwrap_or(false));
            let ink = if hovered {
                Color32::WHITE
            } else if dim {
                theme::BORDER
            } else {
                theme::size_color(
                    (0.2 + ((id.wrapping_mul(2654435761) >> 28) as f32 / 22.0)).min(1.0),
                )
            };
            let middle = (cursor + edge) * 0.5 - std::f32::consts::FRAC_PI_2;
            let label_radius = (inner + outer) * 0.5;
            let label_center = center + Vec2::angled(middle) * label_radius;
            let clearance = ((outer - inner) * 0.5).min(
                label_radius
                    * ((edge - cursor) * 0.5)
                        .min(std::f32::consts::FRAC_PI_2)
                        .sin(),
            );
            if clearance >= 34.0 && rect.expand(clearance).contains(label_center) {
                labels.push((id, label_center, clearance * 1.65, ink));
            }
            let segments = ((edge - cursor) * outer / 6.0).ceil().clamp(1.0, 120.0) as usize;
            let base = mesh.vertices.len() as u32;
            for step in 0..=segments {
                let angle = cursor + (edge - cursor) * step as f32 / segments as f32
                    - std::f32::consts::FRAC_PI_2;
                let unit = Vec2::angled(angle);
                mesh.colored_vertex(
                    pos2(center.x + unit.x * inner, center.y + unit.y * inner),
                    ink,
                );
                mesh.colored_vertex(
                    pos2(center.x + unit.x * outer, center.y + unit.y * outer),
                    ink,
                );
                if step != 0 {
                    let index = base + (step as u32 - 1) * 2;
                    mesh.add_triangle(index, index + 1, index + 2);
                    mesh.add_triangle(index + 1, index + 3, index + 2);
                }
            }
            if node.directory {
                pending.push((id, depth + 1, cursor, edge));
            }
            cursor = edge;
        }
    }
    painter.add(Shape::mesh(mesh));
    for (id, center, width, fill) in labels {
        let ink = if fill.g() >= 135 {
            Color32::BLACK
        } else {
            theme::TEXT
        };
        for (dy, text) in [
            (-15.0, arena.name(id)),
            (1.0, theme::size(arena.node(id).size)),
        ] {
            theme::single_line(
                &painter,
                center + vec2(-width * 0.5, dy),
                width,
                text,
                egui::FontId::proportional(13.0),
                ink,
            );
        }
    }
    painter.circle_filled(Pos2::new(center.x, center.y), hub - 1.0, theme::SURFACE);
    painter.text(
        center,
        egui::Align2::CENTER_CENTER,
        if root == 0 { tr("Root") } else { tr("Up") },
        egui::FontId::proportional(11.0),
        theme::TEXT,
    );
    let action = if response.clicked() {
        hover.and_then(|id| {
            if id == root {
                (root != 0).then(|| Action::Select(arena.node(root).parent))
            } else {
                Some(Action::Select(id))
            }
        })
    } else {
        None
    };
    if let Some(id) = hover {
        response.on_hover_text(format!(
            "{} · {}",
            arena.path(id).display(),
            theme::size(arena.node(id).size)
        ));
    }
    (hover, action)
}

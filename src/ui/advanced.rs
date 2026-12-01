use super::{Action, App, operations, theme};
use crate::engine::{
    self,
    arena::{Arena, NONE},
    journal,
};
use crate::i18n::tr;
use eframe::egui::{self, Key, RichText};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

struct Mutation {
    path: PathBuf,
    description: String,
    vhd: bool,
    sample: Option<Receiver<Option<(u64, u64)>>>,
    estimate: Option<String>,
}

#[derive(Default)]
pub struct Advanced {
    palette: bool,
    palette_query: String,
    palette_first: bool,
    palette_index: usize,
    preview: Option<PathBuf>,
    preview_job: Option<Receiver<Result<operations::Preview, String>>>,
    preview_text: String,
    image: Option<egui::TextureHandle>,
    reserves: bool,
    shadows: Option<Receiver<Result<String, String>>>,
    reserve_text: String,
    reserve_disks: Option<Vec<u32>>,
    mutation: Option<Mutation>,
    job: Option<Receiver<Result<String, String>>>,
    failed: bool,
    watch: Option<journal::Watch>,
    watch_open: bool,
    references: HashMap<u64, u32>,
    touched: HashSet<u64>,
    structural: Vec<journal::Record>,
    latest_names: Vec<String>,
    events: usize,
    stale: bool,
    watch_message: String,
}

fn work<T: Send + 'static>(
    ctx: &egui::Context,
    job: impl FnOnce() -> T + Send + 'static,
) -> Receiver<T> {
    let (send, receive) = mpsc::channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = send.send(job());
        ctx.request_repaint();
    });
    receive
}

impl Advanced {
    pub fn open_palette(&mut self) {
        self.palette = true;
        self.palette_first = true;
        self.palette_query.clear();
        self.palette_index = 0;
    }

    pub fn mutating(&self) -> bool {
        self.job.is_some()
    }
    pub fn failed(&self) -> bool {
        self.failed
    }
    pub fn keyboard_blocked(&self) -> bool {
        self.palette || self.mutation.is_some()
    }

    pub fn stop_live(&mut self) {
        self.watch = None;
        self.reserve_disks = None;
        self.references.clear();
        self.touched.clear();
        self.structural.clear();
        self.latest_names.clear();
        self.events = 0;
        self.stale = false;
        self.watch_message.clear();
    }

    pub fn open_preview(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.image = None;
        self.preview_text.clear();
        self.preview = Some(path.clone());
        self.preview_job = Some(work(ctx, move || operations::preview(&path)));
    }

    pub fn queue_compression(&mut self, ctx: &egui::Context, arena: &Arena, id: u32) {
        let path = arena.path(id);
        let mut logical = 0u64;
        let mut paths = Vec::new();
        let mut stack = vec![id];
        while let Some(current) = stack.pop() {
            let node = arena.node(current);
            if node.reparse {
                continue;
            }
            if node.directory {
                stack.extend(arena.children(current));
            } else {
                logical = logical.saturating_add(node.logical);
                if paths.len() < 24 && node.logical >= 4096 {
                    paths.push(arena.path(current));
                }
            }
        }
        let allocated = arena.node(id).size;
        self.mutation = Some(Mutation {
            path,
            vhd: false,
            sample: Some(work(ctx, move || operations::estimate(&paths))),
            estimate: None,
            description: format!(
                "Logical size {}\nAllocated on disk {}\nActual LZX savings depend on the files. Close apps using this folder before compressing.",
                theme::size(logical),
                theme::size(allocated)
            ),
        });
    }
}

impl App {
    pub fn poll_advanced(&mut self, ctx: &egui::Context) {
        let mut repaint = false;
        let advanced = &mut self.advanced;
        if let Some(pending) = &mut advanced.mutation
            && let Some(sample) = &pending.sample
        {
            match sample.try_recv() {
                Ok(result) => {
                    pending.estimate = Some(result.map_or_else(|| "No readable samples.".into(),
                        |(full, packed)| format!("Sample shrank by {}% with a reference codec. Folder-wide LZX savings may differ.",
                            (full - packed) * 100 / full)));
                    pending.sample = None;
                }
                Err(TryRecvError::Disconnected) => pending.sample = None,
                Err(TryRecvError::Empty) => repaint = true,
            }
        }
        if let Some(job) = &advanced.job {
            match job.try_recv() {
                Ok(result) => {
                    advanced.failed = result.is_err();
                    self.status = match result {
                        Ok(message) => message.lines().next().unwrap_or("").into(),
                        Err(error) => format!("Disk operation failed · {error}"),
                    };
                    advanced.job = None;
                    self.cached.clear();
                    advanced.stale = true;
                }
                Err(TryRecvError::Disconnected) => {
                    advanced.failed = true;
                    advanced.job = None;
                    self.status = "Disk operation stopped".into();
                }
                Err(TryRecvError::Empty) => repaint = true,
            }
        }
        if let Some(job) = &advanced.preview_job {
            match job.try_recv() {
                Ok(result) => {
                    match result {
                        Ok(preview) => {
                            advanced.preview_text = preview.text;
                            if let Some(frame) = preview.frame.and_then(|data| {
                                image::load_from_memory_with_format(&data, image::ImageFormat::Png)
                                    .ok()
                            }) {
                                let frame = frame.to_rgba8();
                                let size = [frame.width() as usize, frame.height() as usize];
                                advanced.image = Some(ctx.load_texture(
                                    "quick-preview",
                                    egui::ColorImage::from_rgba_unmultiplied(size, frame.as_raw()),
                                    egui::TextureOptions::LINEAR,
                                ));
                            }
                        }
                        Err(error) => advanced.preview_text = error,
                    }
                    advanced.preview_job = None;
                }
                Err(TryRecvError::Disconnected) => {
                    advanced.preview_job = None;
                    advanced.preview_text = "Preview stopped".into();
                }
                Err(TryRecvError::Empty) => repaint = true,
            }
        }
        if let Some(job) = &advanced.shadows {
            match job.try_recv() {
                Ok(result) => {
                    advanced.reserve_text =
                        result.unwrap_or_else(|error| format!("VSS query unavailable · {error}"));
                    advanced.shadows = None;
                }
                Err(TryRecvError::Disconnected) => {
                    advanced.shadows = None;
                    advanced.reserve_text = "VSS query stopped".into();
                }
                Err(TryRecvError::Empty) => repaint = true,
            }
        }
        if let Some(watch) = &advanced.watch {
            repaint = true;
            let mut failed = false;
            for batch in watch.updates.try_iter().take(4) {
                match batch {
                    Ok(batch) => {
                        advanced.events = advanced.events.saturating_add(batch.count);
                        advanced.latest_names = batch.names;
                        advanced.stale |= batch.count != batch.records.len();
                        for record in batch.records {
                            if record.reason & 0x0001_3800 != 0 {
                                advanced.stale = true;
                            } else if record.reason & 0x300 != 0 {
                                if advanced.structural.len() < 2048 {
                                    advanced.structural.push(record);
                                } else {
                                    advanced.stale = true;
                                }
                            } else if record.reason & 7 != 0 {
                                if advanced.references.contains_key(&record.reference)
                                    && advanced.touched.len() < 2048
                                {
                                    advanced.touched.insert(record.reference);
                                } else {
                                    advanced.stale = true;
                                }
                            }
                        }
                    }
                    Err(error) => {
                        advanced.watch_message = error;
                        failed = true;
                        break;
                    }
                }
            }
            if failed {
                advanced.watch = None;
            }
        }
        if (!advanced.touched.is_empty() || !advanced.structural.is_empty())
            && self.shell_job.is_none()
            && self.confirm.is_none()
            && let Some(arena) = self.arena.as_mut().and_then(std::sync::Arc::get_mut)
        {
            let batch: Vec<_> = advanced.touched.iter().copied().take(24).collect();
            let mut changed = false;
            use std::os::windows::ffi::OsStringExt;
            let count = advanced.structural.len().min(24);
            for record in advanced.structural.drain(..count) {
                let reference = record.reference;
                if record.reason & 0x200 != 0 {
                    let Some(&id) = advanced.references.get(&reference) else {
                        continue;
                    };
                    let node = arena.node(id);
                    if id == 0
                        || node.directory
                        || node.reparse
                        || node.unaccounted != 0
                        || arena.tracks_hardlink(id)
                        || !std::fs::symlink_metadata(arena.path(id))
                            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                    {
                        advanced.stale = true;
                        continue;
                    }
                    let parent = node.parent;
                    arena.remove(id);
                    advanced.references.remove(&reference);
                    if self.selected == id {
                        self.selected = parent;
                    }
                    if self.hover == Some(id) {
                        self.hover = None;
                    }
                    changed = true;
                    continue;
                }
                if advanced.references.contains_key(&reference) {
                    advanced.touched.insert(reference);
                    continue;
                }
                let Some(&parent) = advanced.references.get(&record.parent) else {
                    advanced.stale = true;
                    continue;
                };
                if !arena.node(parent).directory
                    || arena.node(parent).reparse
                    || !self.config.exclusions.trim().is_empty()
                    || (self.config.metadata != 2 && parent == 0)
                    || record.name.is_empty()
                    || record
                        .name
                        .iter()
                        .any(|unit| matches!(*unit, 0 | 47 | 58 | 92))
                    || record.name == [46]
                    || record.name == [46, 46]
                {
                    advanced.stale = true;
                    continue;
                }
                let path = arena
                    .path(parent)
                    .join(std::ffi::OsString::from_wide(&record.name));
                if let Some((bytes, logical, modified)) = engine::live_details(&path) {
                    if arena
                        .children(parent)
                        .any(|id| arena.wide_name(id) == record.name)
                    {
                        advanced.stale = true;
                        continue;
                    }
                    let id = arena.add_live_file(
                        parent,
                        &record.name,
                        reference,
                        bytes,
                        logical,
                        modified,
                    );
                    advanced.references.insert(reference, id);
                    changed = true;
                } else {
                    advanced.stale = true;
                }
            }
            for reference in batch {
                advanced.touched.remove(&reference);
                let Some(&id) = advanced.references.get(&reference) else {
                    continue;
                };
                if arena.node(id).parent == NONE {
                    advanced.stale = true;
                    continue;
                }
                let path = arena.path(id);
                if let Some((bytes, logical, modified)) = engine::live_details(&path)
                    && arena.update_allocation(id, bytes, logical, modified)
                {
                    changed = true;
                } else {
                    advanced.stale = true;
                }
            }
            if changed {
                advanced.reserve_disks = None;
                self.tree.rebuild(arena);
                self.canvas.invalidate();
                self.tools.clear_scan();
                self.progress.bytes = arena.node(0).size;
                self.progress.files = arena.node(0).file_count;
            }
        }
        if self.advanced.watch.is_some()
            && self.insights.filter().is_some()
            && self.arena.as_ref().is_some_and(|arena| {
                self.insights
                    .filter()
                    .is_some_and(|filter| filter.len() != arena.nodes.len())
            })
        {
            super::insights::invalidate_insights(self);
        }
        if repaint {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    pub(super) fn show_advanced(&mut self, ctx: &egui::Context, action: &mut Option<Action>) {
        if self.settings_open {
            return;
        }
        let shortcut = ctx.input_mut(|input| input.consume_key(egui::Modifiers::CTRL, Key::K));
        if self.confirm.is_none() && shortcut && self.advanced.mutation.is_none() {
            self.advanced.open_palette();
        }
        if self.confirm.is_none()
            && !self.advanced.keyboard_blocked()
            && !ctx.wants_keyboard_input()
        {
            if let Some(arena) = &self.arena {
                for key in [
                    Key::ArrowUp,
                    Key::ArrowDown,
                    Key::ArrowLeft,
                    Key::ArrowRight,
                ] {
                    if ctx.input(|input| input.key_pressed(key)) {
                        self.tools.browse();
                        self.selected = self.tree.navigate(arena, self.selected, key);
                    }
                }
                if ctx.input(|input| input.key_pressed(Key::Enter)) {
                    *action = Some(Action::Select(self.selected));
                    self.tools.browse();
                }
                if ctx.input(|input| input.key_pressed(Key::Backspace)) {
                    let parent = arena.node(self.focus).parent;
                    if parent != NONE {
                        *action = Some(Action::Select(parent));
                    }
                }
                if ctx.input(|input| input.key_pressed(Key::Space))
                    && !arena.node(self.selected).directory
                {
                    self.advanced.open_preview(ctx, arena.path(self.selected));
                }
            }
        }
        if self.advanced.palette {
            let mut command = None;
            let dialog = egui::Modal::new(egui::Id::new("commands")).show(ctx, |ui| {
                ui.set_width(480.0);
                ui.heading(tr("Command Palette"));
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.advanced.palette_query)
                        .hint_text(tr("Search commands or scanned folders"))
                        .desired_width(f32::INFINITY),
                );
                if std::mem::take(&mut self.advanced.palette_first) {
                    field.request_focus();
                }
                let enter = ctx.input(|i| i.key_pressed(Key::Enter));
                let query = self.advanced.palette_query.trim().to_lowercase();
                let mut options = Vec::new();
                for (id, label) in [
                    tr("Rescan location"),
                    tr("Toggle Treemap"),
                    tr("Settings"),
                    tr("Export HTML report"),
                    tr("Live NTFS activity"),
                    tr("Hidden storage reserves"),
                    tr("Quick Preview"),
                    tr("Bloat Radar"),
                ]
                .into_iter()
                .enumerate()
                {
                    let enabled = match id {
                        0 => {
                            self.scan.is_none()
                                && self.shell_job.is_none()
                                && !self.advanced.mutating()
                        }
                        3 => {
                            self.arena.is_some()
                                && self.shell_job.is_none()
                                && !self.advanced.mutating()
                        }
                        4 | 5 | 7 => self.arena.is_some(),
                        6 => self
                            .arena
                            .as_ref()
                            .is_some_and(|arena| !arena.node(self.selected).directory),
                        _ => true,
                    };
                    if enabled && label.to_lowercase().contains(&query) {
                        options.push((label.to_owned(), (id, None)));
                    }
                }
                if !query.is_empty()
                    && let Some(arena) = &self.arena
                {
                    let path_query = query.contains(['\\', '/', ':']);
                    let normalized = query.replace('/', "\\");
                    for id in arena
                        .nodes
                        .iter()
                        .enumerate()
                        .skip(1)
                        .filter(|(_, n)| n.directory && n.parent != NONE)
                        .map(|(id, _)| id as u32)
                        .filter(|&id| {
                            if path_query {
                                arena
                                    .path(id)
                                    .to_string_lossy()
                                    .to_lowercase()
                                    .contains(&normalized)
                            } else {
                                arena.name(id).to_lowercase().contains(&query)
                            }
                        })
                        .take(8)
                    {
                        options
                            .push((arena.path(id).to_string_lossy().into_owned(), (8, Some(id))));
                    }
                }
                if field.changed() {
                    self.advanced.palette_index = 0;
                }
                let index = &mut self.advanced.palette_index;
                if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) {
                    *index = index.saturating_sub(1);
                }
                if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::ArrowDown)) {
                    *index = index.saturating_add(1);
                }
                *index = (*index).min(options.len().saturating_sub(1));
                for (row, (label, target)) in options.into_iter().enumerate() {
                    if ui.selectable_label(*index == row, label).clicked()
                        || (enter && *index == row)
                    {
                        command = Some(target);
                    }
                }
            });
            if command.is_some() || dialog.should_close() {
                self.advanced.palette = false;
            }
            if let Some((id, node)) = command {
                match id {
                    0 => self.start(),
                    1 => self.show_map = !self.show_map,
                    2 => {
                        self.settings_open = true;
                        self.draft = self.config.clone();
                        self.settings_message.clear();
                        self.explorer_status = crate::commands::explorer_status();
                    }
                    3 => {
                        if let Some(arena) = &self.arena {
                            self.tools
                                .export_report(ctx, arena, "html", tr("Interactive HTML"));
                        }
                    }
                    4 => self.advanced.watch_open = true,
                    5 => self.advanced.reserves = true,
                    6 => *action = Some(Action::Preview(self.selected)),
                    7 => {
                        if let Some(arena) = &self.arena {
                            self.tools.open_radar(arena);
                        }
                    }
                    8 => {
                        if let Some(id) = node {
                            self.tools.browse();
                            *action = Some(Action::Select(id));
                        }
                    }
                    _ => {}
                }
            }
        }

        if let Some(path) = self.advanced.preview.clone() {
            let mut open = true;
            egui::Window::new(tr("Quick Preview"))
                .open(&mut open)
                .default_width(560.0)
                .show(ctx, |ui| {
                    ui.label(path.to_string_lossy());
                    if self.advanced.preview_job.is_some() {
                        ui.spinner();
                    }
                    if let Some(image) = &self.advanced.image {
                        ui.image(image);
                    }
                    egui::ScrollArea::vertical()
                        .max_height(380.0)
                        .show(ui, |ui| {
                            ui.monospace(&self.advanced.preview_text);
                        });
                });
            if !open {
                self.advanced.preview = None;
                self.advanced.preview_job = None;
                self.advanced.image = None;
            }
        }

        self.show_disk_tools(ctx);
        if let Some(pending) = &self.advanced.mutation {
            let reply = egui::Modal::new(egui::Id::new("disk-mutation")).show(ctx, |ui| {
                ui.set_width(440.0);
                ui.heading(if pending.vhd {
                    tr("Compact VHDX")
                } else {
                    tr("Compress folder with LZX")
                });
                ui.label(pending.path.to_string_lossy());
                ui.label(&pending.description);
                if let Some(estimate) = &pending.estimate {
                    ui.label(RichText::new(estimate).small().color(theme::MUTED));
                } else if pending.sample.is_some() {
                    ui.label(tr("Sampling files…"));
                }
                ui.horizontal(|ui| {
                    (
                        ui.button(tr("Cancel")).clicked(),
                        ui.button(tr("Continue")).clicked(),
                    )
                })
                .inner
            });
            if reply.inner.1 {
                let mutation = self.advanced.mutation.take().unwrap();
                self.advanced.failed = false;
                self.advanced.job = Some(work(ctx, move || {
                    if mutation.vhd {
                        operations::compact_vhd(&mutation.path)
                    } else {
                        operations::compress(&mutation.path)
                    }
                }));
                self.status = "Disk operation running…".into();
            } else if reply.inner.0 || reply.should_close() {
                self.advanced.mutation = None;
            }
        }
    }

    fn show_disk_tools(&mut self, ctx: &egui::Context) {
        let Some(arena) = &self.arena else {
            return;
        };
        let advanced = &mut self.advanced;
        if advanced.watch_open {
            let mut open = true;
            let mut refresh = false;
            egui::Window::new(tr("Live NTFS activity")).default_width(420.0).open(&mut open).show(ctx, |ui| {
                if advanced.watch.is_some() {
                    if ui.button(tr("Stop monitoring")).clicked() { advanced.stop_live(); }
                } else if ui.button(tr("Start USN monitoring")).clicked() {
                    advanced.stop_live();
                    match journal::start(&arena.root) {
                        Ok(watch) => {
                            advanced.references.extend(arena.nodes.iter().enumerate().filter(|(_,node)|
                                node.reference != 0 && !node.reparse && (node.parent != NONE || node.directory))
                                .map(|(id,node)| (node.reference,id as u32)));
                            advanced.watch = Some(watch);
                            advanced.watch_message = tr("Watching for changes. For live sizes, scan with NTFS MFT first.").into();
                        }
                        Err(error) => advanced.watch_message = error,
                    }
                }
                ui.label(&advanced.watch_message);
                ui.label(format!("{} events", theme::count(advanced.events as u64)));
                if advanced.stale {
                    ui.label(tr("The scan has structural or untracked changes."));
                    refresh = ui.add_enabled(!advanced.mutating() && self.shell_job.is_none(), egui::Button::new(tr("Refresh scan"))).clicked();
                }
                for name in &advanced.latest_names { ui.label(name); }
            });
            advanced.watch_open = open;
            if refresh {
                let root = arena.root.clone();
                self.path = root.to_string_lossy().into_owned();
                self.picked_path = Some(root);
                self.start();
                return;
            }
        }
        if advanced.reserves {
            let mut open = true;
            egui::Window::new(tr("Hidden storage reserves")).default_width(580.0).open(&mut open).show(ctx, |ui| {
                if let Some(drive) = self.drives.iter().find(|drive| arena.root == PathBuf::from(&drive.root) && drive.total > 0) {
                    let used = drive.total.saturating_sub(drive.free);
                    ui.label(format!("Volume used {} · scan allocated {} · gap {}",
                        theme::size(used), theme::size(arena.node(0).size), theme::size(used.saturating_sub(arena.node(0).size))));
                    ui.label(RichText::new(tr("The gap also includes exclusions and inaccessible files.")).small().color(theme::MUTED));
                }
                if ui.add_enabled(advanced.shadows.is_none(), egui::Button::new(tr("Query shadow storage and copies"))).clicked() {
                    let root = arena.root.clone();
                    advanced.shadows = Some(work(ctx, move || operations::shadows(&root)));
                }
                if advanced.shadows.is_some() { ui.spinner(); }
                egui::ScrollArea::vertical().id_salt("shadow-output").max_height(180.0).show(ui, |ui| { ui.monospace(&advanced.reserve_text); });
                ui.separator();
                ui.strong(tr("Virtual disks in this scan"));
                let disks = advanced.reserve_disks.get_or_insert_with(|| {
                    let mut disks: Vec<_> = arena.nodes.iter().enumerate()
                        .filter(|(_, n)| !n.directory && !n.reparse && n.parent != NONE)
                        .filter(|(id,_)| arena.wide_name(*id as u32).iter().rev().take(5)
                            .map(|&c| u8::try_from(c).unwrap_or(0).to_ascii_lowercase())
                            .eq(b"xhdv.".iter().copied()))
                        .map(|(id,_)| id as u32).collect();
                    disks.sort_unstable_by_key(|&id| std::cmp::Reverse(arena.node(id).size));
                    disks.truncate(60);
                    disks
                });
                if disks.is_empty() { ui.label(tr("No VHDX files in this scan.")); }
                egui::ScrollArea::vertical().id_salt("vhdx-list").max_height(220.0).show(ui, |ui| {
                    for &id in disks.iter() {
                        let node = arena.node(id);
                        let path = arena.path(id);
                        ui.horizontal(|ui| {
                            if ui.add_enabled(advanced.job.is_none() && self.shell_job.is_none(), egui::Button::new(tr("Compact"))).clicked() {
                                advanced.mutation = Some(Mutation { path: path.clone(), vhd: true, sample: None, estimate: None, description:
                                    "Shut down WSL, Docker or the VM first. DiskPart can compact a dynamically expanding disk only when it is detached or attached read-only. This action will not detach the disk.".into() });
                            }
                            ui.label(format!("{} · {}", theme::size(node.size), path.display()));
                        });
                    }
                });
            });
            advanced.reserves = open;
        }
    }
}

use super::{Action, menu, theme};
use crate::i18n::tr;
use crate::{
    engine::arena::{Arena, NONE},
    treemap::squarify::{self, Rect as Area},
};
use eframe::egui::{self, Align2, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, vec2};

#[derive(Default)]
pub struct Canvas {
    view: super::chart_view::ChartView,
    key: Option<(u32, Vec2)>,
    cells: Vec<(u32, Rect, egui::Color32, bool)>,
    menu_target: Option<u32>,
    groups: Vec<FileGroup>,
    open_group: Option<usize>,
    tile: u8,
    max_depth: Option<usize>,
    palette: u8,
}

struct FileGroup {
    label: String,
    bytes: u64,
    members: Vec<u32>,
}

fn part_family(name: &str) -> Option<String> {
    let (stem, extension) = name.rsplit_once('.')?;
    let prefix = stem.trim_end_matches(|c: char| c.is_ascii_digit());
    if extension.is_empty()
        || prefix.len() == stem.len()
        || stem.len() - prefix.len() < 2
        || !prefix.ends_with(['_', '-', '.'])
    {
        return None;
    }
    Some(format!("{prefix}*.{extension}").to_ascii_lowercase())
}

// Seven visual weights from 1 to 64. Actual byte counts remain in the labels.
fn tile_weight(bytes: u64, largest: u64) -> u64 {
    let normalized =
        (u128::from(bytes) * 64 + u128::from(largest) / 2) / u128::from(largest.max(1));
    (normalized.clamp(1, 64) as u64).next_power_of_two()
}

impl Canvas {
    pub fn reset_view(&mut self) {
        self.view.reset();
    }
    pub fn configure(&mut self, settings: &crate::config::Settings) {
        self.tile = settings.tile;
        self.max_depth = if settings.depth >= 3 {
            None
        } else {
            Some(usize::from(settings.depth) + 1)
        };
        self.palette = settings.palette;
        self.invalidate();
    }

    fn color(&self, arena: &Arena, id: u32, position: f32) -> egui::Color32 {
        let representative = self.group(id, arena).map_or(id, |group| group.members[0]);
        let node = arena.node(representative);
        if self.palette == 0 {
            return theme::size_color(position);
        }
        if self.palette == 4 {
            let age = crate::engine::inspect::days_since(node.modified);
            return match age {
                Some(0..=7) => egui::Color32::from_rgb(193, 100, 64),
                Some(8..=90) => egui::Color32::from_rgb(147, 111, 71),
                Some(_) => egui::Color32::from_rgb(62, 107, 153),
                None => theme::SURFACE,
            };
        }
        let kind = theme::category(arena.wide_name(representative), node.directory);
        let palette = [
            [99, 141, 192],
            [133, 111, 174],
            [165, 110, 82],
            [79, 147, 132],
            [103, 119, 145],
            [124, 135, 153],
            [66, 103, 149],
        ];
        let [r, g, b] = palette[kind];
        if self.palette == 3 {
            let shade = 60 + kind as u8 * 13;
            return egui::Color32::from_rgb(shade, shade + 8, shade + 17);
        }
        let tone = |c: u8| {
            if self.palette == 2 {
                (u16::from(c) * 2 / 3 + 80) as u8
            } else {
                c
            }
        };
        egui::Color32::from_rgb(tone(r), tone(g), tone(b))
    }

    pub fn invalidate(&mut self) {
        self.key = None;
        self.menu_target = None;
        self.open_group = None;
    }

    fn prepare(&mut self, arena: &Arena, folder: u32, size: Vec2) {
        if self.key == Some((folder, size)) {
            return;
        }
        self.key = Some((folder, size));
        self.menu_target = None;
        self.cells.clear();
        self.groups.clear();
        self.open_group = None;
        let largest = arena
            .children(folder)
            .next()
            .map_or(0, |id| arena.node(id).size);
        if largest > 0 {
            self.layout_folder(
                arena,
                folder,
                Rect::from_min_size(Pos2::ZERO, size),
                largest,
                0,
            );
        }
    }

    fn layout_folder(
        &mut self,
        arena: &Arena,
        folder: u32,
        bounds: Rect,
        largest: u64,
        depth: usize,
    ) {
        let total = arena.node(folder).size;
        let area = bounds.area().max(1.0) as f64;
        let tile = f64::from(if self.tile == 0 { 6 } else { self.tile });
        let minimum = (total as f64 * 80.0 * (tile / 6.0).powi(2) / area).ceil() as u64;
        let mut items = Vec::new();
        let mut families = std::collections::BTreeMap::<String, Vec<(u32, u64)>>::new();
        for id in arena.children(folder).take(12_000) {
            let node = arena.node(id);
            if node.size == 0 {
                break;
            }
            let tile_area = (node.size as f64 / total as f64) * area;
            if !node.directory && tile_area < 2600.0 {
                if let Some(family) = part_family(&arena.name(id)) {
                    families.entry(family).or_default().push((id, node.size));
                    continue;
                }
            }
            if node.size >= minimum {
                items.push((id, node.size));
            }
        }
        for (family, members) in families {
            let bytes: u64 = members.iter().map(|&(_, size)| size).sum();
            if members.len() >= 4 && bytes >= minimum {
                let id = NONE - 1 - self.groups.len() as u32;
                self.groups.push(FileGroup {
                    label: family,
                    bytes,
                    members: members.into_iter().map(|(id, _)| id).collect(),
                });
                items.push((id, bytes));
            } else {
                items.extend(members.into_iter().filter(|&(_, size)| size >= minimum));
            }
        }
        items.sort_unstable_by_key(|&(id, bytes)| (std::cmp::Reverse(bytes), id));
        items.truncate(if depth == 0 { 144 } else { 48 });
        let represented: u64 = items.iter().map(|&(_, bytes)| bytes).sum();
        let largest = items
            .first()
            .map_or(largest, |&(_, bytes)| largest.max(bytes));
        let rest = total.saturating_sub(represented);
        if rest != 0 {
            let index = items.partition_point(|&(_, bytes)| bytes >= rest);
            items.insert(index, (NONE, rest));
        }
        let scale = items.first().map_or(1, |&(_, bytes)| bytes);
        for (_, bytes) in &mut items {
            *bytes = tile_weight(*bytes, scale);
        }
        squarify::layout(
            Area {
                x: bounds.min.x,
                y: bounds.min.y,
                w: bounds.width(),
                h: bounds.height(),
            },
            &items,
            |id, area| {
                if area.w < 0.75 || area.h < 0.75 {
                    return;
                }
                let rect = Rect::from_min_size(Pos2::new(area.x, area.y), vec2(area.w, area.h));
                let color = if id == NONE {
                    theme::SURFACE
                } else {
                    // A shared soft logarithmic scale preserves differences between large tiles.
                    let bytes = self
                        .group(id, arena)
                        .map_or_else(|| arena.node(id).size, |group| group.bytes);
                    let ratio = bytes as f64 / largest as f64;
                    let position = (32.0 * ratio).ln_1p() / 32.0_f64.ln_1p();
                    self.color(arena, id, position as f32)
                };
                let expanded = id != NONE
                    && self.group(id, arena).is_none()
                    && self.max_depth.is_none_or(|limit| depth + 1 < limit)
                    && area.w >= 130.0
                    && area.h >= 76.0
                    && area.w * area.h >= 11_000.0
                    && arena.node(id).directory
                    && arena
                        .children(id)
                        .take(2)
                        .filter(|&child| arena.node(child).size > 0)
                        .count()
                        == 2;
                self.cells.push((id, rect, color, expanded));
                if expanded {
                    let inner =
                        Rect::from_min_max(rect.min + vec2(2.0, 23.0), rect.max - vec2(2.0, 2.0));
                    self.layout_folder(arena, id, inner, largest, depth + 1);
                }
            },
        );
    }

    fn group_index(id: u32, arena: &Arena) -> Option<usize> {
        (id != NONE && id as usize >= arena.nodes.len()).then(|| (NONE - 1 - id) as usize)
    }

    fn group(&self, id: u32, arena: &Arena) -> Option<&FileGroup> {
        Self::group_index(id, arena).and_then(|index| self.groups.get(index))
    }

    pub fn show_matches(
        &mut self,
        ui: &mut Ui,
        arena: &Arena,
        ids: &[u32],
        action: &mut Option<Action>,
    ) {
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click());
        if ids.is_empty() {
            return;
        }
        let total: u128 = ids
            .iter()
            .map(|&id| u128::from(arena.node(id).logical.max(1)))
            .sum();
        let minimum = ((total as f64 / rect.area().max(1.0) as f64) * 1.5).ceil() as u64;
        let mut items: Vec<_> = ids
            .iter()
            .take(6000)
            .map(|&id| (id, arena.node(id).logical.max(1)))
            .take_while(|&(_, bytes)| bytes >= minimum)
            .collect();
        let represented: u128 = items.iter().map(|&(_, size)| u128::from(size)).sum();
        let rest = (total - represented).min(u128::from(u64::MAX)) as u64;
        if rest > 0 {
            let index = items.partition_point(|&(_, size)| size >= rest);
            items.insert(index, (NONE, rest));
        }
        let largest = arena.node(ids[0]).logical.max(1) as f64;
        let painter = ui.painter_at(rect);
        let mut hover = None;
        squarify::layout(
            Area {
                x: rect.left(),
                y: rect.top(),
                w: rect.width(),
                h: rect.height(),
            },
            &items,
            |id, tile| {
                if tile.w < 1.0 || tile.h < 1.0 {
                    return;
                }
                let cell = Rect::from_min_size(Pos2::new(tile.x, tile.y), vec2(tile.w, tile.h));
                let is_hovered = response
                    .hover_pos()
                    .is_some_and(|point| cell.contains(point));
                let color = if id == NONE {
                    theme::SURFACE
                } else {
                    theme::size_color(
                        ((32.0 * arena.node(id).logical as f64 / largest).ln_1p()
                            / 32.0_f64.ln_1p()) as f32,
                    )
                };
                painter.rect_filled(cell.shrink(0.4), 2, color);
                if is_hovered && id != NONE {
                    hover = Some(id);
                    painter.rect_stroke(
                        cell,
                        2,
                        Stroke::new(
                            2.0,
                            if color.g() >= 135 {
                                theme::ACCENT
                            } else {
                                egui::Color32::WHITE
                            },
                        ),
                        StrokeKind::Inside,
                    );
                }
                if tile.w >= 60.0 && tile.h >= 21.0 {
                    let label = if id == NONE {
                        tr("Smaller matches").into()
                    } else {
                        arena.name(id)
                    };
                    let ink = if color.g() >= 135 {
                        egui::Color32::BLACK
                    } else {
                        egui::Color32::WHITE
                    };
                    theme::single_line(
                        &painter.with_clip_rect(cell.shrink(2.0)),
                        cell.min + vec2(4.0, 2.0),
                        cell.width() - 8.0,
                        label,
                        FontId::proportional(13.0),
                        ink,
                    );
                }
            },
        );
        if let Some(id) = hover {
            if response.clicked() {
                *action = Some(Action::Select(id));
            }
            response.on_hover_text(arena.path(id).to_string_lossy());
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        arena: &Arena,
        folder: u32,
        selected: u32,
        height: f32,
        highlight: Option<&[bool]>,
    ) -> (Option<u32>, Option<Action>) {
        let size = vec2(
            ui.available_width(),
            height.min(ui.available_height()).max(0.0),
        );
        let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        self.prepare(arena, folder, rect.size());
        let bounds = self.view.interact(ui, rect, &response, folder);
        let zoom = self.view.scale();
        let origin = bounds.min.to_vec2();
        let hovered = response.hover_pos().and_then(|p| {
            self.cells
                .iter()
                .rev()
                .find(|(_, cell, _, _)| cell.contains(Pos2::ZERO + (p.to_vec2() - origin) / zoom))
                .map(|&(id, _, _, _)| id)
        });
        let mut action = None;
        let painter = ui.painter_at(rect);
        if self.cells.is_empty() {
            painter.rect_filled(rect, 7, theme::SURFACE);
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                tr("No allocated space in this folder"),
                FontId::proportional(14.0),
                theme::MUTED,
            );
        }
        for &(id, cell, color, expanded) in &self.cells {
            let cell = Rect::from_min_size(
                Pos2::ZERO + origin + cell.min.to_vec2() * zoom,
                cell.size() * zoom,
            );
            if !rect.intersects(cell) {
                continue;
            }
            let highlighted = highlight.is_none_or(|mask| {
                if let Some(group) = self.group(id, arena) {
                    group
                        .members
                        .iter()
                        .any(|&member| mask.get(member as usize).copied().unwrap_or(false))
                } else {
                    id != NONE && mask.get(id as usize).copied().unwrap_or(false)
                }
            });
            let color = if highlighted {
                color
            } else {
                egui::Color32::from_rgb(37, 43, 52)
            };
            let side = cell.width().min(cell.height());
            let gap = if side >= 8.0 { 0.5 } else { 0.0 };
            let cell = cell.shrink(gap);
            let radius = 0;
            let ink = if id == NONE {
                theme::MUTED
            } else if color.g() >= 135 {
                egui::Color32::BLACK
            } else {
                egui::Color32::WHITE
            };
            painter.rect_filled(cell, radius, color);
            if id != NONE && (id == selected || Some(id) == hovered) {
                painter.rect_stroke(
                    cell,
                    radius,
                    Stroke::new(
                        2.0,
                        if color.g() >= 135 {
                            theme::ACCENT
                        } else {
                            egui::Color32::WHITE
                        },
                    ),
                    StrokeKind::Inside,
                );
            }
            if cell.width() >= 54.0 && cell.height() >= 22.0 {
                let text = painter.with_clip_rect(rect.intersect(cell.shrink(3.0)));
                let label = if id == NONE {
                    tr("Smaller items").to_owned()
                } else {
                    if let Some(group) = self.group(id, arena) {
                        group.label.clone()
                    } else if expanded {
                        format!("{} · {}", arena.name(id), theme::size(arena.node(id).size))
                    } else {
                        arena.name(id)
                    }
                };
                theme::single_line(
                    &text,
                    cell.left_top() + vec2(5.0, 3.0),
                    cell.width() - 8.0,
                    label,
                    FontId::proportional(14.0),
                    ink,
                );
                if id != NONE && !expanded && cell.height() >= 39.0 {
                    let (bytes, kind) = if let Some(group) = self.group(id, arena) {
                        (
                            theme::size(group.bytes),
                            format!("{} files", theme::count(group.members.len() as u64)),
                        )
                    } else {
                        let node = arena.node(id);
                        (
                            theme::size(node.size),
                            theme::FILE_TYPES[theme::category(arena.wide_name(id), node.directory)]
                                .to_owned(),
                        )
                    };
                    let meta = if cell.width() >= 132.0 {
                        format!("{bytes} · {kind}")
                    } else {
                        bytes
                    };
                    theme::single_line(
                        &text,
                        cell.left_top() + vec2(5.0, 20.0),
                        cell.width() - 8.0,
                        meta,
                        FontId::proportional(13.0),
                        ink,
                    );
                    if cell.width() < 132.0 && cell.height() >= 54.0 {
                        text.text(
                            cell.left_top() + vec2(5.0, 35.0),
                            Align2::LEFT_TOP,
                            kind,
                            FontId::proportional(13.0),
                            ink,
                        );
                    }
                }
            }
        }
        let hovered_id = hovered.filter(|&id| id != NONE && Self::group_index(id, arena).is_none());
        if response.clicked() {
            if let Some(index) = hovered.and_then(|id| Self::group_index(id, arena)) {
                self.open_group = Some(index);
            } else {
                action = hovered_id.map(Action::Select);
            }
        }
        if response.secondary_clicked() {
            self.menu_target = hovered_id;
        }
        if let Some(id) = self.menu_target {
            response.context_menu(|ui| menu(ui, id, arena.node(id).directory, &mut action));
        }
        if let Some(group) = hovered.and_then(|id| self.group(id, arena)) {
            response.on_hover_text(format!(
                "{} · {} files · {}\nClick to view files",
                group.label,
                theme::count(group.members.len() as u64),
                theme::size(group.bytes)
            ));
        } else if let Some(id) = hovered_id {
            response.on_hover_text(format!(
                "{}\n{}",
                arena.path(id).display(),
                theme::size(arena.node(id).size)
            ));
        }
        if let Some(group) = self.open_group.and_then(|index| self.groups.get(index)) {
            let mut open = true;
            egui::Window::new(&group.label)
                .id(egui::Id::new("treemap-file-group"))
                .default_width(440.0)
                .collapsible(false)
                .open(&mut open)
                .show(ui.ctx(), |ui| {
                    ui.label(format!(
                        "{} files · {}",
                        theme::count(group.members.len() as u64),
                        theme::size(group.bytes)
                    ));
                    egui::ScrollArea::vertical().max_height(320.0).show_rows(
                        ui,
                        28.0,
                        group.members.len(),
                        |ui, range| {
                            for index in range {
                                let id = group.members[index];
                                if ui
                                    .add_sized(
                                        [ui.available_width(), 28.0],
                                        egui::Button::new(format!(
                                            "{} · {}",
                                            arena.name(id),
                                            theme::size(arena.node(id).size)
                                        ))
                                        .truncate(),
                                    )
                                    .clicked()
                                {
                                    action = Some(Action::Select(id));
                                }
                            }
                        },
                    );
                });
            if !open || action.is_some() {
                self.open_group = None;
            }
        }
        (hovered_id, action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_steps_are_bounded_and_nearby_sizes_share_a_step() {
        assert_eq!(tile_weight(99, 1000), tile_weight(101, 1000));
        let unique: std::collections::BTreeSet<_> =
            (1..=1000).map(|bytes| tile_weight(bytes, 1000)).collect();
        assert_eq!(unique, [1, 2, 4, 8, 16, 32, 64].into());
        assert_eq!(tile_weight(u64::MAX, u64::MAX), 64);
    }

    #[test]
    fn numbered_parts_share_one_tile_and_keep_their_bytes() {
        let mut arena = Arena::new(r"D:\".into());
        for index in 0..500 {
            let name: Vec<_> = format!("pak01_{index:03}.vpk").encode_utf16().collect();
            arena.push(0, &name, false, false, 106 * 1024 * 1024);
        }
        let folder = arena.push(0, &[77], true, false, 0);
        arena.push(folder, &[70], false, false, 8 * 1024 * 1024 * 1024);
        arena.finalize();

        let mut canvas = Canvas::default();
        canvas.prepare(&arena, 0, vec2(1200.0, 300.0));
        let group = canvas.group(NONE - 1, &arena).unwrap();
        assert_eq!(group.label, "pak01_*.vpk");
        assert_eq!(group.members.len(), 500);
        assert_eq!(group.bytes, 500 * 106 * 1024 * 1024);
        assert_eq!(canvas.cells.len(), 2);
    }

    #[test]
    fn large_folder_shows_children_and_color_tracks_size() {
        let mut arena = Arena::new("C:\\".into());
        let users = arena.push(0, &[85], true, false, 0);
        let profile = arena.push(users, &[80], false, false, 800);
        let downloads = arena.push(users, &[68], false, false, 200);
        let system = arena.push(0, &[83], false, false, 200);
        arena.finalize();

        let mut canvas = Canvas::default();
        canvas.prepare(&arena, 0, vec2(1200.0, 300.0));
        let cell = |id| canvas.cells.iter().find(|cell| cell.0 == id).unwrap();
        assert!(cell(users).3);
        assert!(cell(users).1.contains_rect(cell(profile).1));
        assert!(cell(users).1.contains_rect(cell(downloads).1));
        assert_ne!(cell(profile).2, cell(system).2);
        assert_eq!(cell(downloads).2, cell(system).2);
    }
}

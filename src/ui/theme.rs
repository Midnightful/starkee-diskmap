use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Visuals};

pub const BACKGROUND: Color32 = Color32::from_rgb(20, 23, 29);
pub const SURFACE: Color32 = Color32::from_rgb(27, 32, 40);
pub const BORDER: Color32 = Color32::from_rgb(47, 55, 68);
pub const TEXT: Color32 = Color32::from_rgb(235, 240, 249);
pub const MUTED: Color32 = Color32::from_rgb(161, 173, 191);
pub const SECONDARY: Color32 = Color32::from_rgb(196, 208, 226);
pub const DANGER: Color32 = Color32::from_rgb(246, 153, 155);
pub const ACCENT: Color32 = Color32::from_rgb(52, 105, 210);
pub const SELECTED: Color32 = Color32::from_rgb(34, 55, 88);
pub const HOVER: Color32 = Color32::from_rgb(35, 44, 59);

pub const SIZE_SCALE: [Color32; 5] = [
    Color32::from_rgb(38, 53, 71),
    Color32::from_rgb(47, 72, 103),
    Color32::from_rgb(58, 95, 139),
    Color32::from_rgb(85, 137, 194),
    Color32::from_rgb(130, 176, 226),
];

pub fn size_color(position: f32) -> Color32 {
    let index = position.clamp(0.0, 1.0) * (SIZE_SCALE.len() - 1) as f32;
    let lower = index as usize;
    let upper = (lower + 1).min(SIZE_SCALE.len() - 1);
    let blend = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * index.fract()).round() as u8;
    let [r1, g1, b1, _] = SIZE_SCALE[lower].to_array();
    let [r2, g2, b2, _] = SIZE_SCALE[upper].to_array();
    Color32::from_rgb(blend(r1, r2), blend(g1, g2), blend(b1, b2))
}

pub const FILE_TYPES: [&str; 7] = [
    "Video",
    "Archive",
    "Program",
    "Code",
    "System file",
    "File",
    "Folder",
];
pub fn install(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.hyperlink_color = Color32::from_rgb(128, 173, 249);
    visuals.panel_fill = BACKGROUND;
    visuals.window_fill = SURFACE;
    visuals.widgets.open.weak_bg_fill = SELECTED;
    visuals.extreme_bg_color = BACKGROUND;
    visuals.override_text_color = Some(TEXT);
    visuals.selection.bg_fill = SELECTED;
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.window_shadow = egui::epaint::Shadow::NONE;
    visuals.popup_shadow = egui::epaint::Shadow::NONE;
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.widgets.inactive.bg_fill = SURFACE;
    for (state, fill) in [
        (&mut visuals.widgets.inactive, SURFACE),
        (&mut visuals.widgets.hovered, HOVER),
        (&mut visuals.widgets.active, SELECTED),
    ] {
        state.weak_bg_fill = fill;
        state.bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, BORDER);
        state.corner_radius = CornerRadius::same(8);
        state.expansion = 0.0;
    }
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.open.corner_radius = CornerRadius::same(8);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    ctx.set_visuals(visuals);
    ctx.style_mut(|style| {
        style
            .text_styles
            .insert(TextStyle::Small, FontId::proportional(13.0));
        style.spacing.item_spacing = egui::vec2(8.0, 4.0);
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        style.spacing.interact_size.y = 28.0;
        style
            .text_styles
            .insert(TextStyle::Body, FontId::new(14.0, FontFamily::Proportional));
        style.text_styles.insert(
            TextStyle::Button,
            FontId::new(13.0, FontFamily::Proportional),
        );
    });
}

static BINARY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_binary(binary: bool) {
    BINARY.store(binary, std::sync::atomic::Ordering::Relaxed);
}

pub fn size(bytes: u64) -> String {
    let binary = BINARY.load(std::sync::atomic::Ordering::Relaxed);
    let factor = if binary { 1024 } else { 1000 };
    if bytes < factor {
        return format!("{bytes} B");
    }
    let units = if binary {
        ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"]
    } else {
        ["KB", "MB", "GB", "TB", "PB", "EB"]
    };
    let mut value = bytes as f64 / factor as f64;
    for (index, unit) in units.into_iter().enumerate() {
        if value < factor as f64 || index == 5 {
            return format!("{value:.1} {unit}");
        }
        value /= factor as f64;
    }
    unreachable!()
}

pub fn category(name: &[u16], directory: bool) -> usize {
    if directory {
        return 6;
    }
    let Some(dot) = name.iter().rposition(|&unit| unit == b'.' as u16) else {
        return 5;
    };
    let ext = &name[dot + 1..];
    if ext.len() > 8 {
        return 5;
    }
    let mut ascii = [0; 8];
    for (dest, &unit) in ascii.iter_mut().zip(ext) {
        if unit > 127 {
            return 5;
        }
        *dest = (unit as u8).to_ascii_lowercase();
    }
    match &ascii[..ext.len()] {
        b"mp4" | b"mkv" | b"mov" | b"avi" | b"webm" | b"m4v" => 0,
        b"zip" | b"rar" | b"7z" | b"gz" | b"tar" | b"xz" | b"bz2" | b"zst" => 1,
        b"exe" | b"msi" | b"msix" | b"com" => 2,
        b"rs" | b"py" | b"js" | b"ts" | b"cpp" | b"c" | b"h" | b"go" | b"json" | b"toml"
        | b"cs" => 3,
        b"sys" | b"dll" | b"drv" | b"efi" | b"mui" => 4,
        _ => 5,
    }
}

pub fn count(number: u64) -> String {
    let digits = number.to_string();
    let mut result = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.bytes().enumerate() {
        if index != 0 && (digits.len() - index) % 3 == 0 {
            result.push(' ');
        }
        result.push(char::from(digit));
    }
    result
}

pub fn single_line(
    painter: &egui::Painter,
    position: egui::Pos2,
    width: f32,
    value: String,
    font: FontId,
    color: Color32,
) {
    let mut job = egui::text::LayoutJob::simple_singleline(value, font, color);
    job.wrap.max_width = width.max(0.0);
    job.wrap.max_rows = 1;
    painter.galley(position, painter.layout_job(job), color);
}

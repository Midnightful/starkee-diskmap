use crate::i18n::tr;
use crate::ui::{self, theme};
use eframe::egui::{self, RichText, ViewportCommand, vec2};
use std::{fs, os::windows::ffi::OsStrExt, path::PathBuf};
use windows::{
    Win32::{
        Foundation::ERROR_CANCELLED,
        UI::Shell::{
            IsUserAnAdmin, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
            ShellExecuteExW,
        },
    },
    core::{PCWSTR, w},
};

pub const WINDOW_SIZE: [f32; 2] = [1220.0, 825.0];
pub const MIN_WINDOW_SIZE: [f32; 2] = [980.0, 570.0];

#[derive(Clone, Copy)]
enum Choice {
    Elevate,
    Skip,
}

fn preference_path() -> Option<PathBuf> {
    Some(crate::config::data_dir()?.join("startup.txt"))
}

fn preference() -> Option<Choice> {
    match fs::read_to_string(preference_path()?).ok()?.trim() {
        "elevate" => Some(Choice::Elevate),
        "skip" => Some(Choice::Skip),
        _ => None,
    }
}

fn save_preference(choice: Option<Choice>) -> std::io::Result<()> {
    let Some(choice) = choice else {
        if let Some(path) = preference_path() {
            match fs::remove_file(path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        return Ok(());
    };
    let path =
        preference_path().ok_or_else(|| std::io::Error::other("LOCALAPPDATA is unavailable"))?;
    fs::create_dir_all(path.parent().expect("preference directory"))?;
    fs::write(
        path,
        match choice {
            Choice::Elevate => "elevate",
            Choice::Skip => "skip",
        },
    )
}

fn relaunch() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let exe: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    // Re-encode arguments for the Windows command line, including trailing backslashes.
    let mut parameters = Vec::new();
    for arg in std::env::args_os().skip(1) {
        if !parameters.is_empty() {
            parameters.push(32);
        }
        parameters.push(34);
        let mut slashes = 0;
        for unit in arg.encode_wide() {
            if unit == 92 {
                slashes += 1;
                continue;
            }
            parameters.extend(std::iter::repeat_n(
                92,
                if unit == 34 { slashes * 2 + 1 } else { slashes },
            ));
            slashes = 0;
            parameters.push(unit);
        }
        parameters.extend(std::iter::repeat_n(92, slashes * 2));
        parameters.push(34);
    }
    parameters.push(0);
    let mut launch = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("runas"),
        lpParameters: PCWSTR(parameters.as_ptr()),
        lpFile: PCWSTR(exe.as_ptr()),
        nShow: 1,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut launch) }.map_err(|error| {
        if error.code() == ERROR_CANCELLED.to_hresult() {
            tr("Administrator request was cancelled.").into()
        } else {
            format!("Не удалось запустить с правами администратора. {error}")
        }
    })
}

pub enum Launch {
    Main,
    Prompt {
        remember: bool,
        error: Option<String>,
    },
    Relaunched,
}

pub fn prepare(
    settings: &crate::config::Settings,
    folder_launch: bool,
    release: impl FnOnce(),
) -> Launch {
    if folder_launch {
        return Launch::Main;
    }
    if unsafe { IsUserAnAdmin() }.as_bool() {
        return Launch::Main;
    }
    if settings.engine == 2 {
        return Launch::Main;
    }
    if settings.engine == 1 {
        release();
        return match relaunch() {
            Ok(()) => Launch::Relaunched,
            Err(error) => Launch::Prompt {
                remember: false,
                error: Some(error),
            },
        };
    }
    match preference() {
        Some(Choice::Skip) => Launch::Main,
        Some(Choice::Elevate) => {
            release();
            match relaunch() {
                Ok(()) => Launch::Relaunched,
                Err(error) => Launch::Prompt {
                    remember: true,
                    error: Some(error),
                },
            }
        }
        None => Launch::Prompt {
            remember: false,
            error: None,
        },
    }
}

pub struct Window {
    updates: crate::updates::Updates,
    instance: Option<crate::instance::Instance>,
    options: crate::commands::Options,
    app: Option<ui::App>,
    remember: bool,
    error: Option<String>,
    window_shape: Option<(i32, i32, i32)>,
}

impl Window {
    pub fn new(
        ctx: &egui::Context,
        launch: Launch,
        options: crate::commands::Options,
        instance: crate::instance::Instance,
    ) -> Self {
        match launch {
            Launch::Main => Self {
                updates: crate::updates::Updates::start(),
                instance: Some(instance),
                app: Some(ui::App::new(ctx, &options, false)),
                options,
                remember: false,
                error: None,
                window_shape: None,
            },
            Launch::Prompt { remember, error } => {
                theme::install(ctx);
                Self {
                    updates: crate::updates::Updates::start(),
                    instance: Some(instance),
                    app: None,
                    options,
                    remember,
                    error,
                    window_shape: None,
                }
            }
            Launch::Relaunched => unreachable!("relaunch exits before opening a window"),
        }
    }
}

pub(crate) fn title_row(ui: &mut egui::Ui, main: bool) {
    use egui::{Align2, FontId, Sense};
    let ctx = ui.ctx();
    let maximized = ctx.input(|input| input.viewport().maximized.unwrap_or(false));
    let width = ui.available_width();
    let origin = ui.next_widget_position();
    let buttons = if main { 3 } else { 2 };
    let drag_width = (width - 42.0 * buttons as f32).max(0.0);
    let drag = egui::Rect::from_min_size(origin, vec2(drag_width, 34.0));
    let response = ui.interact(drag, ui.id().with("caption-drag"), Sense::click_and_drag());
    if main && response.double_clicked() {
        ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
    } else if response.drag_started() {
        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
    }
    ui.painter().text(
        drag.left_center() + vec2(14.0, 0.0),
        Align2::LEFT_CENTER,
        if main {
            "Starkee DiskMap"
        } else {
            tr("Starkee DiskMap · Request permissions")
        },
        FontId::proportional(14.0),
        theme::TEXT,
    );
    let mut x = drag.right();
    let mut button = |id, icon, label, command, danger| {
        let rect = egui::Rect::from_min_size(egui::pos2(x, origin.y), vec2(42.0, 34.0));
        x += 42.0;
        let response = ui.interact(rect, ui.id().with(id), Sense::click());
        let highlighted = response.hovered() || response.has_focus();
        if highlighted {
            let color = if danger {
                egui::Color32::from_rgb(162, 43, 53)
            } else if response.is_pointer_button_down_on() {
                theme::SELECTED
            } else {
                theme::HOVER
            };
            ui.painter().rect_filled(rect, 8, color);
        }
        if danger {
            let center = rect.center();
            let stroke = egui::Stroke::new(1.0, theme::TEXT);
            for diagonal in [vec2(4.5, 4.5), vec2(4.5, -4.5)] {
                ui.painter()
                    .line_segment([center - diagonal, center + diagonal], stroke);
            }
        } else {
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                icon,
                FontId::proportional(17.0),
                theme::TEXT,
            );
        }
        if response.clicked() {
            ctx.send_viewport_cmd(command);
        }
        response.on_hover_text(label);
    };
    button(
        "min",
        "−",
        tr("Minimize"),
        ViewportCommand::Minimized(true),
        false,
    );
    if main {
        button(
            "max",
            if maximized { "❐" } else { "□" },
            if maximized {
                tr("Restore")
            } else {
                tr("Maximize")
            },
            ViewportCommand::Maximized(!maximized),
            false,
        );
    }
    button("close", "×", tr("Close"), ViewportCommand::Close, true);
    ui.advance_cursor_after_rect(egui::Rect::from_min_size(origin, vec2(width, 34.0)));
}

fn resize_edges(ctx: &egui::Context, main: bool) {
    use egui::{CursorIcon, ResizeDirection as Edge};
    let maximized = ctx.input(|input| input.viewport().maximized.unwrap_or(false));
    if main && !maximized {
        let screen = ctx.screen_rect();
        let (pointer, pressed) =
            ctx.input(|input| (input.pointer.hover_pos(), input.pointer.primary_pressed()));
        if let Some(point) = pointer.filter(|point| screen.contains(*point)) {
            if point.y < screen.top() + 34.0 && point.x >= screen.right() - 126.0 {
                return;
            }
            let left = point.x < screen.left() + 5.0;
            let right = point.x > screen.right() - 5.0;
            let top = point.y < screen.top() + 5.0;
            let bottom = point.y > screen.bottom() - 5.0;
            let resize = match (left, right, top, bottom) {
                (true, _, true, _) => Some((Edge::NorthWest, CursorIcon::ResizeNwSe)),
                (_, true, true, _) => Some((Edge::NorthEast, CursorIcon::ResizeNeSw)),
                (true, _, _, true) => Some((Edge::SouthWest, CursorIcon::ResizeNeSw)),
                (_, true, _, true) => Some((Edge::SouthEast, CursorIcon::ResizeNwSe)),
                (true, _, _, _) => Some((Edge::West, CursorIcon::ResizeHorizontal)),
                (_, true, _, _) => Some((Edge::East, CursorIcon::ResizeHorizontal)),
                (_, _, true, _) => Some((Edge::North, CursorIcon::ResizeVertical)),
                (_, _, _, true) => Some((Edge::South, CursorIcon::ResizeVertical)),
                _ => None,
            };
            if let Some((edge, cursor)) = resize {
                ctx.set_cursor_icon(cursor);
                if pressed {
                    ctx.send_viewport_cmd(ViewportCommand::BeginResize(edge));
                }
            }
        }
    }
}

fn round_window(ctx: &egui::Context, frame: &eframe::Frame, applied: &mut Option<(i32, i32, i32)>) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::{
        Foundation::{HWND, RECT},
        Graphics::Gdi::{CreateRoundRectRgn, DeleteObject, SetWindowRgn},
        UI::WindowsAndMessaging::GetWindowRect,
    };
    let Ok(handle) = frame.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(handle.hwnd.get() as *mut _);
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return;
    }
    let diameter = if ctx.input(|i| i.viewport().maximized.unwrap_or(false)) {
        0
    } else {
        (16.0 * ctx.pixels_per_point()).round() as i32
    };
    let shape = (rect.right - rect.left, rect.bottom - rect.top, diameter);
    if *applied == Some(shape) || shape.0 < 1 || shape.1 < 1 {
        return;
    }
    if diameter == 0 {
        if unsafe { SetWindowRgn(hwnd, None, true) } != 0 {
            *applied = Some(shape);
        }
        return;
    }
    unsafe {
        let region = CreateRoundRectRgn(0, 0, shape.0 + 1, shape.1 + 1, diameter, diameter);
        if region.is_invalid() {
            return;
        }
        if SetWindowRgn(hwnd, Some(region), true) != 0 {
            // Windows owns the region after a successful call.
            *applied = Some(shape);
        } else {
            let _ = DeleteObject(region.into());
        }
    }
}

impl eframe::App for Window {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        ctx.request_repaint_after(std::time::Duration::from_millis(450));
        if let Some(instance) = &self.instance {
            for request in instance.requests() {
                if self.app.is_none() && request.path.is_some() {
                    self.app = Some(ui::App::new(ctx, &request, false));
                    ctx.send_viewport_cmd(ViewportCommand::Resizable(true));
                    ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(MIN_WINDOW_SIZE.into()));
                    ctx.send_viewport_cmd(ViewportCommand::InnerSize(WINDOW_SIZE.into()));
                } else if let Some(app) = &mut self.app {
                    app.open_external(request);
                }
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
        }
        round_window(ctx, frame, &mut self.window_shape);
        resize_edges(ctx, self.app.is_some());
        if let Some(app) = &mut self.app {
            app.update(ctx, frame);
            self.updates.show(ctx);
            return;
        }
        let mut choice = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BACKGROUND).inner_margin(22))
            .show(ctx, |ui| {
                title_row(ui, false);
                ui.vertical_centered(|ui| {
                    ui.heading(tr("Fast scanning"));
                    ui.add_space(8.0);
                    ui.label(RichText::new(tr("Fast scanning needs administrator permissions. Restart with elevated permissions?")).size(15.0));
                    ui.add_space(14.0);
                    let yes = egui::Button::new(RichText::new(tr("Yes")).color(egui::Color32::WHITE)).fill(theme::ACCENT);
                    let skip = egui::Button::new(tr("Skip"));
                    ui.horizontal(|ui| {
                        let button_width = 112.0;
                        let spacing = ui.spacing().item_spacing.x;
                        ui.add_space(((ui.available_width() - 2.0 * button_width - spacing) * 0.5 - spacing).max(0.0));
                        if ui.add_sized([button_width, 32.0], yes).clicked() {
                            choice = Some(Choice::Elevate);
                        }
                        if ui.add_sized([button_width, 32.0], skip).clicked() {
                            choice = Some(Choice::Skip);
                        }
                    });
                    ui.add_space(9.0);
                    ui.checkbox(&mut self.remember, tr("Don't show again"));
                    if let Some(error) = &self.error {
                        ui.add(egui::Label::new(RichText::new(error).color(theme::DANGER)).truncate())
                            .on_hover_text(error);
                    }
                });
            });
        match choice {
            Some(Choice::Elevate) => {
                self.instance = None;
                match relaunch() {
                    Ok(()) => {
                        let _ = save_preference(self.remember.then_some(Choice::Elevate));
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                    Err(error) => {
                        self.instance = crate::instance::Instance::enter(&self.options)
                            .ok()
                            .flatten();
                        self.error = Some(error);
                    }
                }
            }
            Some(Choice::Skip) => {
                if let Err(error) = save_preference(self.remember.then_some(Choice::Skip)) {
                    if self.remember {
                        self.error = Some(format!("Не удалось сохранить выбор. {error}"));
                        self.remember = false;
                        return;
                    }
                }
                self.app = Some(ui::App::new(ctx, &self.options, true));
                let (outer, monitor) =
                    ctx.input(|input| (input.viewport().outer_rect, input.viewport().monitor_size));
                let mut size = egui::Vec2::from(WINDOW_SIZE);
                if let Some(monitor) = monitor {
                    size = size
                        .min(monitor - vec2(60.0, 100.0))
                        .max(MIN_WINDOW_SIZE.into());
                }
                if let Some(outer) = outer {
                    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(
                        outer.center() - size / 2.0,
                    ));
                }
                ctx.send_viewport_cmd(ViewportCommand::Resizable(true));
                ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(MIN_WINDOW_SIZE.into()));
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
                ctx.request_repaint();
            }
            None => {}
        }
    }
}

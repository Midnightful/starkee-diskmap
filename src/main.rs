#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod config;
mod engine;
mod i18n;
mod instance;
mod report;
mod startup;
mod treemap;
mod ui;
mod updates;

fn main() -> eframe::Result {
    i18n::init();
    let options = match commands::parse() {
        Ok(options) => options,
        Err(error) => {
            commands::attach_console();
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    if options.mode.is_some() {
        commands::attach_console();
        if let Err(error) = commands::run(&options) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let settings = config::Settings::load();
    let mut instance = match instance::Instance::enter(&options) {
        Ok(Some(instance)) => Some(instance),
        Ok(None) => return Ok(()),
        Err(error) => return Err(eframe::Error::AppCreation(Box::new(error))),
    };
    let launch = startup::prepare(&settings, options.path.is_some(), || {
        instance.take();
    });
    if matches!(launch, startup::Launch::Relaunched) {
        return Ok(());
    }
    let instance = match instance
        .map(Some)
        .map_or_else(|| instance::Instance::enter(&options), Ok)
    {
        Ok(Some(instance)) => instance,
        Ok(None) => return Ok(()),
        Err(error) => return Err(eframe::Error::AppCreation(Box::new(error))),
    };
    let show_prompt = matches!(launch, startup::Launch::Prompt { .. });
    commands::refresh_explorer_registration();
    let viewport = if show_prompt {
        eframe::egui::ViewportBuilder::default()
            .with_inner_size([460.0, 270.0])
            .with_resizable(false)
    } else {
        eframe::egui::ViewportBuilder::default()
            .with_inner_size(startup::WINDOW_SIZE)
            .with_min_inner_size(startup::MIN_WINDOW_SIZE)
    };
    let native_options = eframe::NativeOptions {
        viewport: viewport.with_decorations(false).with_icon(
            eframe::icon_data::from_png_bytes(include_bytes!("../appicon.png"))
                .expect("valid application icon"),
        ),
        centered: show_prompt,
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native(
        "Starkee DiskMap",
        native_options,
        Box::new(|cc| {
            Ok(Box::new(startup::Window::new(
                &cc.egui_ctx,
                launch,
                options,
                instance,
            )))
        }),
    )
}

use crate::engine::{
    self,
    arena::{Arena, NONE},
    inspect,
};
use std::{
    ffi::OsString,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Default)]
pub struct Options {
    pub path: Option<PathBuf>,
    pub minimum: Option<u64>,
    pub mode: Option<String>,
}

pub fn parse() -> Result<Options, String> {
    let mut output = Options::default();
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some(
                "--cli" | "--help" | "-h" | "--install-context-menu" | "--remove-context-menu",
            ) if output.mode.is_none() => {
                output.mode = arg.into_string().ok();
            }
            Some("--min-size") if output.minimum.is_none() => {
                let value = args
                    .next()
                    .ok_or("--min-size requires a size, such as 100MB")?;
                output.minimum =
                    Some(inspect::filesize(&value.to_string_lossy()).ok_or("Invalid --min-size")?);
            }
            Some(value) if value.starts_with('-') => {
                return Err(format!("Unknown or repeated option: {value}"));
            }
            _ if output.path.is_none() => output.path = Some(PathBuf::from(arg)),
            _ => return Err("Only one folder may be specified".into()),
        }
    }
    Ok(output)
}

pub fn explorer_status() -> (&'static str, bool, bool) {
    explorer_registration(false)
}

pub fn refresh_explorer_registration() {
    explorer_registration(true);
}

fn explorer_registration(refresh: bool) -> (&'static str, bool, bool) {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW},
        core::{PCWSTR, w},
    };
    let mut command = [0u16; 32768];
    let mut bytes = std::mem::size_of_val(&command) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Classes\Directory\shell\DiskScope\command"),
            PCWSTR::null(),
            RRF_RT_REG_SZ,
            None,
            Some(command.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if result.0 == 2 || result.0 == 3 {
        return ("Not installed", false, false);
    }
    if result.0 != 0 {
        return ("Could not read registration", false, false);
    }
    let actual = &command[..(bytes as usize / 2).saturating_sub(1)];
    let matches_exe = |exe: &Path| {
        let expected: Vec<u16> = [34]
            .into_iter()
            .chain(exe.as_os_str().encode_wide())
            .chain("\" \"%1\"".encode_utf16())
            .collect();
        String::from_utf16_lossy(actual).eq_ignore_ascii_case(&String::from_utf16_lossy(&expected))
    };
    let Ok(exe) = std::env::current_exe() else {
        return ("Registered to a different executable", true, false);
    };
    let current = matches_exe(&exe);
    if refresh && (current || matches_exe(&exe.with_file_name("disk-scope.exe"))) {
        let _ = context_menu(true);
    }
    if current {
        ("Installed", true, true)
    } else {
        ("Registered to a different executable", true, false)
    }
}

pub fn context_menu(install: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const KEY: &str = r"HKCU\Software\Classes\Directory\shell\DiskScope";
    let reg = |args: &[OsString]| -> Result<(), String> {
        let system = std::env::var_os("SystemRoot").ok_or("SystemRoot is unavailable")?;
        let output = Command::new(PathBuf::from(system).join("System32").join("reg.exe"))
            .args(args)
            .creation_flags(0x08000000)
            .output()
            .map_err(|e| e.to_string())?;
        if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().into())
        }
    };
    if !install {
        return reg(&["delete".into(), KEY.into(), "/f".into()]);
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut launch = OsString::from("\"");
    launch.push(exe.as_os_str());
    launch.push("\" \"%1\"");
    reg(&[
        "add".into(),
        format!(r"{KEY}\command").into(),
        "/ve".into(),
        "/d".into(),
        launch,
        "/f".into(),
    ])?;
    reg(&[
        "add".into(),
        KEY.into(),
        "/ve".into(),
        "/d".into(),
        crate::i18n::tr("Inspect with Starkee DiskMap").into(),
        "/f".into(),
    ])?;
    let mut icon = OsString::from("\"");
    icon.push(exe);
    icon.push("\",-2");
    reg(&[
        "add".into(),
        KEY.into(),
        "/v".into(),
        "Icon".into(),
        "/d".into(),
        icon,
        "/f".into(),
    ])
}

pub fn attach_console() {
    use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

pub fn run(options: &Options) -> Result<(), String> {
    match options.mode.as_deref() {
        Some("--install-context-menu") => return context_menu(true),
        Some("--remove-context-menu") => return context_menu(false),
        Some("--help" | "-h") => {
            println!(
                "starkee-diskmap.exe [folder] [--min-size 100MB] [--cli]\n--cli prints the 20 largest folders\n--install-context-menu / --remove-context-menu"
            );
            return Ok(());
        }
        _ => {}
    }
    let path = options
        .path
        .clone()
        .unwrap_or(std::env::current_dir().map_err(|e| e.to_string())?);
    let scan = engine::start(std::path::absolute(path).map_err(|e| e.to_string())?);
    while let Ok(update) = scan.updates.recv() {
        match update {
            engine::Update::Complete(arena, progress, _, _) => {
                let mut folders: Vec<_> = arena
                    .nodes
                    .iter()
                    .enumerate()
                    .skip(1)
                    .filter(|(_, node)| {
                        node.directory
                            && !node.reparse
                            && node.parent != NONE
                            && node.size >= options.minimum.unwrap_or(0)
                    })
                    .collect();
                folders.sort_unstable_by_key(|(id, node)| (std::cmp::Reverse(node.size), *id));
                let mut stdout = io::stdout().lock();
                writeln!(stdout, "BYTES\tFOLDER").map_err(|e| e.to_string())?;
                for (id, node) in folders.into_iter().take(20) {
                    writeln!(stdout, "{}\t{}", node.size, arena.path(id as u32).display())
                        .map_err(|e| e.to_string())?;
                }
                if progress.skipped != 0 {
                    eprintln!("Skipped {} inaccessible entries", progress.skipped);
                }
                return Ok(());
            }
            engine::Update::Failed(error) => return Err(error),
            engine::Update::Cancelled => return Err("Scan cancelled".into()),
            _ => {}
        }
    }
    Err("Scan worker stopped".into())
}

pub fn extension(arena: &Arena, id: u32) -> String {
    let name = arena.name(id);
    Path::new(&name)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_lowercase()
}

use crate::i18n::tr;
use eframe::egui;
use std::{
    io,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver},
};

#[derive(Clone)]
struct Release {
    tag: String,
    hash: String,
}

pub struct Updates {
    check: Option<Receiver<Option<Release>>>,
    release: Option<Release>,
    download: Option<Receiver<io::Result<tempfile::TempDir>>>,
    error: bool,
}

fn powershell(action: &str) -> io::Result<Command> {
    let system =
        std::env::var_os("SystemRoot").ok_or_else(|| io::Error::other("Missing SystemRoot"))?;
    let mut command =
        Command::new(Path::new(&system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
    command
        .creation_flags(0x08000000)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("update.ps1"),
        ])
        .env("DISKMAP_UPDATE_ACTION", action);
    Ok(command)
}

fn check() -> Option<Release> {
    let output = powershell("check")
        .ok()?
        .env("DISKMAP_UPDATE_VERSION", env!("CARGO_PKG_VERSION"))
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let mut lines = std::str::from_utf8(&output.stdout).ok()?.lines();
    let (tag, hash) = (lines.next()?.trim(), lines.next()?.trim());
    if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some(Release {
        tag: tag.into(),
        hash: hash.into(),
    })
}

fn download(release: Release) -> io::Result<tempfile::TempDir> {
    let exe = std::env::current_exe()?;
    let folder = tempfile::Builder::new()
        .prefix(".starkee-update-")
        .tempdir_in(
            exe.parent()
                .ok_or_else(|| io::Error::other("Missing executable directory"))?,
        )?;
    let output = powershell("download")?
        .env("DISKMAP_UPDATE_STAGE", folder.path().join("update.exe"))
        .env("DISKMAP_UPDATE_TAG", release.tag)
        .env("DISKMAP_UPDATE_HASH", release.hash)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other("Could not verify the release download"));
    }
    Ok(folder)
}

fn install(directory: tempfile::TempDir, release: &Release) -> io::Result<PathBuf> {
    powershell("install")?
        .env("DISKMAP_UPDATE_EXE", std::env::current_exe()?)
        .env("DISKMAP_UPDATE_STAGE", directory.path().join("update.exe"))
        .env("DISKMAP_UPDATE_HASH", &release.hash)
        .env("DISKMAP_UPDATE_PID", std::process::id().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(directory.keep())
}

impl Updates {
    pub fn start() -> Self {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(check());
        });
        Self {
            check: Some(receiver),
            release: None,
            download: None,
            error: false,
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        if let Some(result) = self.check.as_ref().and_then(|job| job.try_recv().ok()) {
            self.release = result;
            self.check = None;
        }
        let Some(release) = &self.release else { return };
        if let Some(result) = self.download.as_ref().and_then(|job| job.try_recv().ok()) {
            self.download = None;
            if result.and_then(|stage| install(stage, release)).is_ok() {
                self.release = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            self.error = true;
        }
        let mut open = true;
        egui::Window::new(tr("Update available"))
            .open(&mut open)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.label(format!("Starkee DiskMap {}", release.tag));
                if self.error {
                    ui.label(tr("Could not download or install the update."));
                }
                if self.download.is_some() {
                    ui.spinner();
                    ui.label(tr("Downloading and verifying the update…"));
                } else if ui.button(tr("Update and restart")).clicked() {
                    self.error = false;
                    let release = release.clone();
                    let (sender, receiver) = mpsc::channel();
                    self.download = Some(receiver);
                    std::thread::spawn(move || {
                        let _ = sender.send(download(release));
                    });
                }
                ui.hyperlink_to(
                    "GitHub Releases",
                    "https://github.com/Midnightful/starkee-diskmap/releases",
                );
            });
        if !open && self.download.is_none() {
            self.release = None;
        }
    }
}

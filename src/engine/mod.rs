pub mod arena;
pub mod history;
pub mod inspect;
pub mod journal;
mod mft;
mod walker;
pub use walker::live_details;

use arena::Arena;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::Instant,
};

#[derive(Default, Clone)]
pub struct Progress {
    pub files: u32,
    pub bytes: u64,
    pub skipped: u32,
    pub millis: u128,
    pub mode: &'static str,
}

pub enum Update {
    Progress(Progress),
    Complete(
        Arena,
        Progress,
        Option<Vec<history::Change>>,
        Option<String>,
    ),
    Failed(String),
    Cancelled,
}

pub struct Scan {
    pub updates: Receiver<Update>,
    pub cancel: Arc<AtomicBool>,
}

pub struct Reporter {
    cancel: Arc<AtomicBool>,
    sender: Sender<Update>,
    started: Instant,
    last: Instant,
    pub progress: Progress,
    settings: crate::config::Settings,
    exclusions: Vec<(bool, Vec<u16>)>,
}

impl Reporter {
    fn classify(&self, arena: &Arena, parent: u32, name: &[u16], reparse: bool) -> Option<bool> {
        if reparse && self.settings.ignore_links {
            return None;
        }
        if !self.exclusions.is_empty() {
            let mut path = None;
            for (full, pattern) in &self.exclusions {
                let subject = if *full {
                    use std::os::windows::ffi::{OsStrExt, OsStringExt};
                    path.get_or_insert_with(|| {
                        arena
                            .path(parent)
                            .join(std::ffi::OsString::from_wide(name))
                            .as_os_str()
                            .encode_wide()
                            .collect::<Vec<_>>()
                    })
                    .as_slice()
                } else {
                    name
                };
                if inspect::wildcard(pattern, subject) {
                    return None;
                }
            }
        }
        if self.settings.metadata == 2 || parent != 0 || arena.root.parent().is_some() {
            return Some(false);
        }
        let name = String::from_utf16_lossy(name).to_ascii_lowercase();
        let metadata = matches!(
            name.as_str(),
            "$extend"
                | "$recycle.bin"
                | "system volume information"
                | "pagefile.sys"
                | "hiberfil.sys"
                | "swapfile.sys"
        );
        if metadata && self.settings.metadata == 0 {
            None
        } else {
            Some(metadata)
        }
    }

    pub fn check(&mut self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err("Scan cancelled".into());
        }
        if self.last.elapsed().as_millis() >= 80 {
            self.last = Instant::now();
            self.progress.millis = self.started.elapsed().as_millis();
            let _ = self.sender.send(Update::Progress(self.progress.clone()));
        }
        Ok(())
    }
}

pub fn start(path: PathBuf) -> Scan {
    start_with(path, crate::config::Settings::load())
}

pub fn start_with(path: PathBuf, settings: crate::config::Settings) -> Scan {
    let (sender, updates) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = Arc::clone(&cancel);
    std::thread::spawn(move || {
        let now = Instant::now();
        let mut reporter = Reporter {
            cancel: worker_cancel,
            sender,
            started: now,
            last: now,
            progress: Progress::default(),
            exclusions: settings
                .exclusions
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(|line| {
                    let pattern = line.replace('/', "\\");
                    let pattern = pattern.trim_end_matches('\\');
                    (
                        pattern.contains('\\') || pattern.contains(':'),
                        pattern.encode_utf16().collect(),
                    )
                })
                .collect(),
            settings,
        };
        reporter.progress.mode = "NTFS MFT";
        let result = if reporter.settings.engine == 2 {
            Err("Standard walker selected".into())
        } else {
            if reporter.settings.engine == 1 && path.parent().is_some() {
                Err("Force MFT requires a volume root, such as C:\\".into())
            } else {
                mft::scan(&path, &mut reporter)
            }
        };
        let result = match result {
            Err(_) if reporter.settings.engine != 1 && !reporter.cancel.load(Ordering::Relaxed) => {
                reporter.progress = Progress {
                    mode: "Directory walk",
                    ..Progress::default()
                };
                let threads = reporter.settings.threads;
                if threads == 0 {
                    walker::scan(&path, &mut reporter)
                } else {
                    rayon::ThreadPoolBuilder::new()
                        .num_threads(threads)
                        .build()
                        .map_err(|error| error.to_string())
                        .and_then(|pool| pool.install(|| walker::scan(&path, &mut reporter)))
                }
            }
            other => other,
        };
        let update = match result {
            _ if reporter.cancel.load(Ordering::Relaxed) => Update::Cancelled,
            Ok(mut arena) => {
                arena.finalize();
                if reporter.cancel.load(Ordering::Relaxed) {
                    Update::Cancelled
                } else {
                    reporter.progress.millis = now.elapsed().as_millis();
                    reporter.progress.files = arena.node(0).file_count;
                    reporter.progress.bytes = arena.node(0).size;
                    let (changes, mut history_error) = match history::load(&arena) {
                        Ok(Some(previous)) => (Some(history::compare(&arena, previous)), None),
                        Ok(_) => (None, None),
                        Err(error) => (None, Some(error.to_string())),
                    };
                    if reporter.settings.snapshots && !reporter.cancel.load(Ordering::Relaxed) {
                        if let Err(error) = history::save(&arena, reporter.settings.retention) {
                            history_error = Some(error.to_string());
                        }
                    }
                    if reporter.cancel.load(Ordering::Relaxed) {
                        Update::Cancelled
                    } else {
                        Update::Complete(arena, reporter.progress, changes, history_error)
                    }
                }
            }
            Err(error) => Update::Failed(error),
        };
        let _ = reporter.sender.send(update);
    });
    Scan { updates, cancel }
}

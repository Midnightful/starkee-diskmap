use std::{
    fs, io,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

static PORTABLE: AtomicBool = AtomicBool::new(false);

#[derive(Clone, PartialEq, Eq)]
pub struct Settings {
    pub engine: u8,
    pub threads: usize,
    pub ignore_links: bool,
    pub snapshots: bool,
    pub retention: u8,
    pub metadata: u8,
    pub exclusions: String,
    pub binary: bool,
    pub tile: u8,
    pub depth: u8,
    pub palette: u8,
    pub scale: u8,
    pub permanent: bool,
    pub confirm_gib: u32,
    pub portable: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            engine: 0,
            threads: 0,
            ignore_links: true,
            snapshots: true,
            retention: 5,
            metadata: 2,
            exclusions: String::new(),
            binary: false,
            tile: 6,
            depth: 2,
            palette: 0,
            scale: 100,
            permanent: false,
            confirm_gib: 0,
            portable: false,
        }
    }
}

fn local() -> Option<PathBuf> {
    let base = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    let legacy = base.join("Disk Scope");
    Some(if legacy.is_dir() {
        legacy
    } else {
        base.join("Starkee DiskMap")
    })
}

fn portable_dir() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.to_owned())
}

pub fn data_dir() -> Option<PathBuf> {
    if PORTABLE.load(Ordering::Relaxed) {
        portable_dir()
    } else {
        local()
    }
}

impl Settings {
    fn read(path: PathBuf) -> Option<Self> {
        let input = fs::read_to_string(path).ok()?;
        let mut settings = Self::default();
        let mut lines = input.lines();
        while let Some(line) = lines.next() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            macro_rules! read {
                ($field:ident) => {
                    settings.$field = value.parse().unwrap_or(settings.$field)
                };
            }
            match key.trim() {
                "engine" => read!(engine),
                "threads" => read!(threads),
                "ignore_links" => read!(ignore_links),
                "snapshots" => read!(snapshots),
                "retention" => read!(retention),
                "metadata" => read!(metadata),
                "binary" => read!(binary),
                "tile" => read!(tile),
                "depth" => read!(depth),
                "palette" => read!(palette),
                "scale" => read!(scale),
                "permanent" => read!(permanent),
                "confirm_gib" => read!(confirm_gib),
                "portable" => read!(portable),
                "exclusions" if value == "'''" => {
                    settings.exclusions = lines
                        .by_ref()
                        .take_while(|line| *line != "'''")
                        .collect::<Vec<_>>()
                        .join("\n");
                }
                _ => {}
            }
        }
        settings.engine = settings.engine.min(2);
        settings.metadata = settings.metadata.min(2);
        settings.palette = settings.palette.min(4);
        settings.depth = settings.depth.min(3);
        settings.tile = settings.tile.clamp(2, 12);
        settings.retention = settings.retention.clamp(1, 10);
        settings.threads = settings
            .threads
            .min(std::thread::available_parallelism().map_or(1, |n| n.get()));
        if ![90, 100, 110, 125].contains(&settings.scale) {
            settings.scale = 100;
        }
        Some(settings)
    }

    pub fn load() -> Self {
        let settings = portable_dir()
            .and_then(|dir| Self::read(dir.join("config.toml")))
            .filter(|settings| settings.portable)
            .or_else(|| local().and_then(|dir| Self::read(dir.join("config.toml"))))
            .unwrap_or_default();
        PORTABLE.store(settings.portable, Ordering::Relaxed);
        settings
    }

    pub fn save(&self) -> io::Result<()> {
        let dir = if self.portable {
            portable_dir()
        } else {
            local()
        }
        .ok_or_else(|| io::Error::other("Configuration directory unavailable"))?;
        if self.exclusions.contains("'''")
            || self
                .exclusions
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            return Err(io::Error::other("Unsupported characters in exclusions"));
        }
        fs::create_dir_all(&dir)?;
        let path = dir.join("config.toml");
        let temporary = dir.join(format!("config.{}.tmp", std::process::id()));
        let mut text = String::new();
        use std::fmt::Write;
        macro_rules! write { ($($field:ident),+) => { $(writeln!(text, "{} = {}", stringify!($field), self.$field).unwrap();)+ }; }
        write!(
            engine,
            threads,
            ignore_links,
            snapshots,
            retention,
            metadata,
            binary,
            tile,
            depth,
            palette,
            scale,
            permanent,
            confirm_gib,
            portable
        );
        writeln!(
            text,
            "exclusions = '''\n{}\n'''",
            self.exclusions.replace('\r', "")
        )
        .unwrap();
        fs::write(&temporary, text)?;
        fs::rename(&temporary, path)?;
        if !self.portable && PORTABLE.load(Ordering::Relaxed) {
            if let Some(old) = portable_dir().map(|dir| dir.join("config.toml")) {
                if let Err(error) = fs::remove_file(old) {
                    if error.kind() != io::ErrorKind::NotFound {
                        return Err(error);
                    }
                }
            }
        }
        PORTABLE.store(self.portable, Ordering::Relaxed);
        Ok(())
    }
}

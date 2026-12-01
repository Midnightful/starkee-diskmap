use crate::commands::Options;
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

pub struct Instance {
    directory: PathBuf,
    _lock: File,
}

impl Instance {
    pub fn enter(options: &Options) -> io::Result<Option<Self>> {
        let directory = PathBuf::from(
            std::env::var_os("LOCALAPPDATA")
                .ok_or_else(|| io::Error::other("LOCALAPPDATA is unavailable"))?,
        )
        .join("Starkee DiskMap")
        .join("requests");
        fs::create_dir_all(&directory)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("instance.lock"))?;
        match lock.try_lock() {
            Ok(()) => Ok(Some(Self {
                directory,
                _lock: lock,
            })),
            Err(std::fs::TryLockError::WouldBlock) => {
                let path = options.path.as_ref().map(std::path::absolute).transpose()?;
                let name = format!(
                    "{:032x}-{}",
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos(),
                    std::process::id()
                );
                let temporary = directory.join(format!("{name}.tmp"));
                let mut payload = options.minimum.unwrap_or(u64::MAX).to_le_bytes().to_vec();
                if let Some(path) = path {
                    payload.extend(path.as_os_str().encode_wide().flat_map(u16::to_le_bytes));
                }
                fs::write(&temporary, payload)?;
                fs::rename(&temporary, directory.join(format!("{name}.open")))?;
                Ok(None)
            }
            Err(std::fs::TryLockError::Error(error)) => Err(error),
        }
    }

    pub fn requests(&self) -> Vec<Options> {
        let mut files: Vec<_> = fs::read_dir(&self.directory)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "open"))
            .collect();
        files.sort_unstable();
        files
            .into_iter()
            .filter_map(|file| {
                let bytes = fs::read(&file).ok()?;
                fs::remove_file(file).ok()?;
                let minimum = u64::from_le_bytes(bytes.get(..8)?.try_into().ok()?);
                let path = bytes[8..]
                    .chunks_exact(2)
                    .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
                    .collect::<Vec<_>>();
                Some(Options {
                    path: (!path.is_empty()).then(|| std::ffi::OsString::from_wide(&path).into()),
                    minimum: (minimum != u64::MAX).then_some(minimum),
                    ..Options::default()
                })
            })
            .collect()
    }
}

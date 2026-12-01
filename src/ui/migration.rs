use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read},
    os::windows::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
};

#[derive(PartialEq, Eq)]
enum Entry {
    Directory,
    File { len: u64, stamp: u64 },
}

fn manifest(root: &Path) -> io::Result<BTreeMap<PathBuf, Entry>> {
    let mut result = BTreeMap::new();
    let mut stack = vec![root.to_owned()];
    while let Some(folder) = stack.pop() {
        for entry in fs::read_dir(&folder)? {
            let path = entry?.path();
            let meta = fs::symlink_metadata(&path)?;
            if meta.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000 | 0x4000) != 0 {
                return Err(io::Error::other(format!(
                    "Link, encrypted or offline item: {}",
                    path.display()
                )));
            }
            let relative = path.strip_prefix(root).unwrap().to_owned();
            if meta.is_dir() {
                result.insert(relative, Entry::Directory);
                stack.push(path);
            } else if meta.is_file() {
                result.insert(
                    relative,
                    Entry::File {
                        len: meta.len(),
                        stamp: meta.last_write_time(),
                    },
                );
            } else {
                return Err(io::Error::other("Unsupported folder entry"));
            }
        }
    }
    Ok(result)
}

fn verify(
    source: &Path,
    destination: &Path,
    original: &BTreeMap<PathBuf, Entry>,
) -> io::Result<()> {
    if &manifest(source)? != original || &manifest(destination)? != original {
        return Err(io::Error::other("Folder contents or timestamps differ"));
    }
    let mut left = vec![0; 1024 * 1024];
    let mut right = vec![0; left.len()];
    for (name, entry) in original {
        let Entry::File { len, .. } = entry else {
            continue;
        };
        let mut a = File::open(source.join(name))?;
        let mut b = File::open(destination.join(name))?;
        let mut remaining = *len;
        while remaining != 0 {
            let count = remaining.min(left.len() as u64) as usize;
            a.read_exact(&mut left[..count])?;
            b.read_exact(&mut right[..count])?;
            if left[..count] != right[..count] {
                return Err(io::Error::other(format!(
                    "File verification failed: {}",
                    name.display()
                )));
            }
            remaining -= count as u64;
        }
    }
    Ok(())
}

fn ordinary_path(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(|s| s.strip_prefix(r"\\?\").unwrap_or(s).to_owned())
        .ok_or_else(|| "Path is not representable in Windows command arguments".into())
}

pub fn move_folder(
    source: &Path,
    target_dir: &Path,
    remove_backup: bool,
) -> Result<String, String> {
    fn check_path(path: &Path) -> io::Result<()> {
        for component in path.ancestors() {
            if fs::symlink_metadata(component)?.file_attributes() & 0x400 != 0 {
                return Err(io::Error::other(
                    "Junctions or symbolic links in the source or target path",
                ));
            }
        }
        Ok(())
    }
    check_path(source).map_err(|e| e.to_string())?;
    check_path(target_dir).map_err(|e| e.to_string())?;
    let source = fs::canonicalize(source).map_err(|e| e.to_string())?;
    let target_dir = fs::canonicalize(target_dir).map_err(|e| e.to_string())?;
    let drive = |path: &Path| match path.components().next() {
        Some(std::path::Component::Prefix(prefix)) => match prefix.kind() {
            std::path::Prefix::Disk(drive) | std::path::Prefix::VerbatimDisk(drive) => {
                Some(drive.to_ascii_uppercase())
            }
            _ => None,
        },
        _ => None,
    };
    if drive(&source).is_none()
        || drive(&target_dir).is_none()
        || drive(&source) == drive(&target_dir)
    {
        return Err("Select a folder on a different local drive.".into());
    }
    let name = source
        .file_name()
        .ok_or("The source must be a folder below the drive root.")?;
    let destination = target_dir.join(name);
    let backup = source.with_file_name(format!(
        ".starkee-diskmap-backup-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let files = manifest(&source).map_err(|e| e.to_string())?;
    if !fs::symlink_metadata(&destination).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
        return Err("Destination already exists or could not be checked".into());
    }
    let stage = target_dir
        .join(backup.file_name().unwrap())
        .with_extension("staging");
    fs::create_dir(&stage).map_err(|e| format!("Could not create staging folder: {e}"))?;
    let system = PathBuf::from(std::env::var_os("SystemRoot").ok_or("SystemRoot unavailable")?)
        .join("System32");
    let result = Command::new(system.join("robocopy.exe"))
        .arg(ordinary_path(&source)?)
        .arg(ordinary_path(&stage)?)
        .args([
            "/E",
            "/COPY:DATS",
            "/DCOPY:DAT",
            "/XJ",
            "/XJD",
            "/XJF",
            "/R:0",
            "/W:0",
            "/NFL",
            "/NDL",
            "/NJH",
            "/NJS",
        ])
        .creation_flags(0x08000000)
        .output()
        .map_err(|e| e.to_string())?;
    if !matches!(result.status.code(), Some(0..=7)) {
        return Err(format!(
            "Robocopy failed ({}) · {}",
            result.status,
            String::from_utf8_lossy(&result.stdout).trim()
        ));
    }
    verify(&source, &stage, &files).map_err(|e| format!("{e} · source kept"))?;
    fs::rename(&source, &backup).map_err(|e| format!("Could not rename source: {e}"))?;
    // Pass paths via environment variables rather than embedding them in a command.
    let junction = (|| -> Result<(), String> {
        fs::rename(&stage, &destination).map_err(|e| e.to_string())?;
        verify(&backup, &destination, &files).map_err(|e| e.to_string())?;
        let from = ordinary_path(&source)?;
        let to = ordinary_path(&destination)?;
        if from.contains(['[', ']', '*', '?']) || to.contains(['[', ']', '*', '?']) {
            return Err("Junction paths containing wildcard characters are unsupported".into());
        }
        let reply = Command::new(system.join(r"WindowsPowerShell\v1.0\powershell.exe"))
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path $env:DISKSCOPE_FROM -Target $env:DISKSCOPE_TO | Out-Null"])
            .env("DISKSCOPE_FROM", from).env("DISKSCOPE_TO", to).creation_flags(0x08000000)
            .output().map_err(|e| e.to_string())?;
        if !reply.status.success() {
            return Err(String::from_utf8_lossy(&reply.stderr).trim().to_owned());
        }
        let via_link = fs::canonicalize(&source).map_err(|e| e.to_string())?;
        let expected = fs::canonicalize(&destination).map_err(|e| e.to_string())?;
        if via_link != expected {
            return Err("Junction target did not verify".into());
        }
        Ok(())
    })();
    if let Err(error) = junction {
        if fs::symlink_metadata(&source)
            .is_ok_and(|m| m.is_dir() && m.file_attributes() & 0x400 != 0)
        {
            let _ = fs::remove_dir(&source);
        }
        return match fs::rename(&backup, &source) {
            Ok(()) => Err(format!("{error} · original restored")),
            Err(rollback) => Err(format!(
                "{error} · restore failed: {rollback} · original at {}",
                backup.display()
            )),
        };
    }
    if remove_backup {
        verify(&backup, &destination, &files)
            .map_err(|e| format!("{e} · backup kept at {}", backup.display()))?;
        fs::remove_dir_all(&backup).map_err(|e| {
            format!(
                "Junction active, backup cleanup incomplete: {e} · {}",
                backup.display()
            )
        })?;
        Ok(format!(
            "Moved to {} · junction verified · original removed",
            destination.display()
        ))
    } else {
        Ok(format!(
            "Moved to {} · backup kept at {}",
            destination.display(),
            backup.display()
        ))
    }
}

pub fn link_paths(path: &Path) -> Result<Vec<PathBuf>, String> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows::{
        Win32::Storage::FileSystem::{FindClose, FindFirstFileNameW, FindNextFileNameW},
        core::{PCWSTR, PWSTR},
    };
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if meta.file_attributes() & 0x400 != 0 {
        return fs::read_link(path)
            .map(|target| vec![target])
            .map_err(|e| e.to_string());
    }
    if !meta.is_file() {
        return Ok(Vec::new());
    }
    let absolute = fs::canonicalize(path).map_err(|e| e.to_string())?;
    let root = absolute.ancestors().last().ok_or("Volume root not found")?;
    let wide: Vec<_> = absolute.as_os_str().encode_wide().chain([0]).collect();
    let mut buffer = vec![0u16; 32_768];
    let mut length = buffer.len() as u32;
    let handle = unsafe {
        FindFirstFileNameW(
            PCWSTR(wide.as_ptr()),
            0,
            &mut length,
            PWSTR(buffer.as_mut_ptr()),
        )
    }
    .map_err(|e| e.to_string())?;
    let result = (|| {
        let mut paths = Vec::new();
        loop {
            let end = buffer.iter().position(|&n| n == 0).unwrap_or(buffer.len());
            let name = &buffer[..end];
            let relative = name.strip_prefix(&[92]).unwrap_or(name);
            paths.push(root.join(std::ffi::OsString::from_wide(relative)));
            length = buffer.len() as u32;
            match unsafe { FindNextFileNameW(handle, &mut length, PWSTR(buffer.as_mut_ptr())) } {
                Ok(()) => {}
                Err(error)
                    if error.code()
                        == windows::Win32::Foundation::ERROR_HANDLE_EOF.to_hresult() =>
                {
                    return Ok(paths);
                }
                Err(error) => return Err(error.to_string()),
            }
        }
    })();
    unsafe {
        let _ = FindClose(handle);
    }
    result
}

pub struct LockReport {
    pub entries: Vec<windows::Win32::System::RestartManager::RM_PROCESS_INFO>,
    pub limited: bool,
}

pub fn locking_processes(path: &Path) -> Result<LockReport, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        Win32::{Foundation::ERROR_MORE_DATA, System::RestartManager::*},
        core::{PCWSTR, PWSTR},
    };
    let mut files = Vec::new();
    let mut stack = vec![path.to_owned()];
    let mut visited = 0usize;
    while let Some(entry) = stack.pop() {
        visited += 1;
        if files.len() == 4096 || visited > 16_384 {
            stack.push(entry);
            break;
        }
        let Ok(meta) = fs::symlink_metadata(&entry) else {
            continue;
        };
        if meta.file_attributes() & 0x400 != 0 {
            continue;
        }
        if meta.is_file() {
            files.push(
                entry
                    .as_os_str()
                    .encode_wide()
                    .chain([0])
                    .collect::<Vec<_>>(),
            );
        }
        if meta.is_dir() {
            if let Ok(entries) = fs::read_dir(entry) {
                for child in entries
                    .flatten()
                    .take(16_384usize.saturating_sub(stack.len()))
                {
                    stack.push(child.path());
                }
            }
        }
    }
    let limited = !stack.is_empty() || visited >= 16_384;
    if files.is_empty() {
        return Ok(LockReport {
            entries: Vec::new(),
            limited,
        });
    }
    let mut key = [0u16; 33];
    let mut session = 0;
    unsafe { RmStartSession(&mut session, None, PWSTR(key.as_mut_ptr())).ok() }
        .map_err(|e| e.to_string())?;
    let result = (|| {
        for batch in files.chunks(256) {
            let paths: Vec<_> = batch.iter().map(|name| PCWSTR(name.as_ptr())).collect();
            unsafe { RmRegisterResources(session, Some(&paths), None, None).ok() }
                .map_err(|e| e.to_string())?;
        }
        let mut entries = Vec::<RM_PROCESS_INFO>::new();
        for _ in 0..5 {
            let mut required = 0;
            let mut count = entries.len() as u32;
            let mut reason = 0;
            let buffer = (!entries.is_empty()).then_some(entries.as_mut_ptr());
            let result =
                unsafe { RmGetList(session, &mut required, &mut count, buffer, &mut reason) };
            if result.0 == 0 {
                entries.truncate(count as usize);
                return Ok(LockReport { entries, limited });
            }
            if result != ERROR_MORE_DATA || required > 65_536 {
                return Err(result.to_hresult().message().to_string());
            }
            entries.resize(required as usize, Default::default());
        }
        Err("The process list changed during enumeration".into())
    })();
    unsafe {
        let _ = RmEndSession(session);
    }
    result
}

pub fn can_terminate(process: &windows::Win32::System::RestartManager::RM_PROCESS_INFO) -> bool {
    use windows::Win32::System::RestartManager::{RmConsole, RmMainWindow, RmOtherWindow};
    process.Process.dwProcessId != std::process::id()
        && [RmMainWindow, RmOtherWindow, RmConsole].contains(&process.ApplicationType)
}

pub fn terminate(
    process: windows::Win32::System::RestartManager::RM_PROCESS_INFO,
) -> Result<(), String> {
    use windows::Win32::{
        Foundation::{CloseHandle, FILETIME},
        System::Threading::*,
    };
    if !can_terminate(&process) {
        return Err("Process termination is unavailable for this entry".into());
    }
    let handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE,
            false,
            process.Process.dwProcessId,
        )
    }
    .map_err(|e| e.to_string())?;
    let result = (|| {
        let (mut created, mut exit, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        unsafe { GetProcessTimes(handle, &mut created, &mut exit, &mut kernel, &mut user) }
            .map_err(|e| e.to_string())?;
        if created != process.Process.ProcessStartTime {
            return Err("The process ID was reused".into());
        }
        let mut critical = windows::core::BOOL(0);
        unsafe { IsProcessCritical(handle, &mut critical) }.map_err(|e| e.to_string())?;
        if critical.as_bool() {
            return Err("Windows marks the process as critical".into());
        }
        unsafe { TerminateProcess(handle, 1) }.map_err(|e| e.to_string())?;
        if unsafe { WaitForSingleObject(handle, 5_000) }.0 != 0 {
            return Err("The process has not exited yet".into());
        }
        Ok(())
    })();
    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_verification_checks_contents_and_folder_structure() {
        let root =
            std::env::temp_dir().join(format!("starkee-diskmap-verify-{}", std::process::id()));
        let left = root.join("source");
        let right = root.join("target");
        fs::create_dir_all(left.join("nested")).unwrap();
        fs::create_dir_all(right.join("nested")).unwrap();
        let source = left.join("nested").join("file");
        let copied = right.join("nested").join("file");
        fs::write(&source, b"data").unwrap();
        fs::copy(&source, &copied).unwrap();
        let expected = manifest(&left).unwrap();
        assert!(verify(&left, &right, &expected).is_ok());
        fs::write(&copied, b"fake").unwrap();
        assert!(verify(&left, &right, &expected).is_err());
        fs::remove_dir_all(&root).unwrap();
    }
}

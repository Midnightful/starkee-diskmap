use super::{Reporter, arena::Arena};
use std::{collections::HashMap, os::windows::ffi::OsStrExt, path::Path};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_EXTD_DIR_INFO, FILE_ID_INFO, FILE_LIST_DIRECTORY,
            FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            FILE_STANDARD_INFO, FIND_FIRST_EX_FLAGS, FIND_FIRST_EX_LARGE_FETCH,
            FileIdExtdDirectoryInfo, FileIdInfo, FileStandardInfo, FindClose, FindExInfoBasic,
            FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, GetFileInformationByHandle,
            GetFileInformationByHandleEx, OPEN_EXISTING, WIN32_FIND_DATAW,
        },
    },
    core::PCWSTR,
};

pub(super) struct Handle(pub HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
enum Identity {
    Extended([u8; 16]),
    Legacy(u32, u32, u32),
}

fn details(path: &Path) -> Option<(u64, Option<Identity>)> {
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let handle = Handle(
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_READ_ATTRIBUTES.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
            .ok()?,
        );
        let mut standard = FILE_STANDARD_INFO::default();
        GetFileInformationByHandleEx(
            handle.0,
            FileStandardInfo,
            (&mut standard as *mut FILE_STANDARD_INFO).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
        .ok()?;
        let identity = if standard.NumberOfLinks > 1 {
            let mut id = FILE_ID_INFO::default();
            if GetFileInformationByHandleEx(
                handle.0,
                FileIdInfo,
                (&mut id as *mut FILE_ID_INFO).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
            .is_ok()
            {
                return Some((
                    standard.AllocationSize.max(0) as u64,
                    Some(Identity::Extended(id.FileId.Identifier)),
                ));
            }
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            GetFileInformationByHandle(handle.0, &mut info).ok()?;
            Some(Identity::Legacy(
                info.dwVolumeSerialNumber,
                info.nFileIndexHigh,
                info.nFileIndexLow,
            ))
        } else {
            None
        };
        Some((standard.AllocationSize.max(0) as u64, identity))
    }
}

pub fn live_details(path: &Path) -> Option<(u64, u64, u64)> {
    use std::os::windows::fs::MetadataExt;
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.file_attributes() & 0x400 != 0 {
        return None;
    }
    let (bytes, identity) = details(path)?;
    if identity.is_some() {
        return None;
    }
    Some((bytes, metadata.file_size(), metadata.last_write_time()))
}

struct FindHandle(HANDLE);
impl Drop for FindHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = FindClose(self.0);
        }
    }
}

struct Entry {
    name: std::ops::Range<usize>,
    directory: bool,
    reparse: bool,
    size: u64,
    identity: Option<Identity>,
    logical: u64,
    modified: u64,
    accessed: u64,
}

#[derive(Default)]
struct DirectoryEntries {
    entries: Vec<Entry>,
    names: Vec<u16>,
}

impl DirectoryEntries {
    fn store_name(&mut self, units: impl IntoIterator<Item = u16>) -> std::ops::Range<usize> {
        let start = self.names.len();
        self.names.extend(units);
        start..self.names.len()
    }
}

thread_local! {
    static DIRECTORY_BUFFER: std::cell::RefCell<Vec<u64>> =
        std::cell::RefCell::new(vec![0; 8192]);
}

fn list(
    path: &Path,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<(DirectoryEntries, u32), String> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, sync::atomic::Ordering};
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_FILES};
    let wildcard: Vec<_> = path
        .join("*")
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let mut data = WIN32_FIND_DATAW::default();
    let handle = [FIND_FIRST_EX_LARGE_FETCH, FIND_FIRST_EX_FLAGS(0)]
        .into_iter()
        .find_map(|flags| {
            match unsafe {
                FindFirstFileExW(
                    PCWSTR(wildcard.as_ptr()),
                    FindExInfoBasic,
                    (&mut data as *mut WIN32_FIND_DATAW).cast(),
                    FindExSearchNameMatch,
                    None,
                    flags,
                )
            } {
                Ok(handle) => Some(Ok(FindHandle(handle))),
                Err(error) if flags == FIND_FIRST_EX_FLAGS(0) => Some(Err(error)),
                Err(_) => None,
            }
        })
        .expect("Two enumeration attempts");
    let handle = match handle {
        Ok(handle) => handle,
        Err(error) if error.code() == ERROR_FILE_NOT_FOUND.to_hresult() => {
            return Ok((DirectoryEntries::default(), 0));
        }
        Err(error) => return Err(error.to_string()),
    };
    let mut entries = DirectoryEntries::default();
    let mut skipped = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let end = data
            .cFileName
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(data.cFileName.len());
        let name = &data.cFileName[..end];
        if name != [46] && name != [46, 46] {
            let directory = data.dwFileAttributes & 0x10 != 0;
            let reparse = data.dwFileAttributes & 0x400 != 0;
            let (size, identity) = if directory || reparse {
                (0, None)
            } else {
                match details(&path.join(OsString::from_wide(name))) {
                    Some(value) => value,
                    None => {
                        skipped += 1;
                        (0, None)
                    }
                }
            };
            let name = entries.store_name(name.iter().copied());
            entries.entries.push(Entry {
                name,
                directory,
                reparse,
                size,
                identity,
                logical: (u64::from(data.nFileSizeHigh) << 32) | u64::from(data.nFileSizeLow),
                modified: (u64::from(data.ftLastWriteTime.dwHighDateTime) << 32)
                    | u64::from(data.ftLastWriteTime.dwLowDateTime),
                accessed: (u64::from(data.ftLastAccessTime.dwHighDateTime) << 32)
                    | u64::from(data.ftLastAccessTime.dwLowDateTime),
            });
        }
        if let Err(error) = unsafe { FindNextFileW(handle.0, &mut data) } {
            skipped += u32::from(error.code() != ERROR_NO_MORE_FILES.to_hresult());
            break;
        }
    }
    Ok((entries, skipped))
}

fn list_batched(
    path: &Path,
    cancel: &std::sync::atomic::AtomicBool,
    buffer: &mut [u64],
) -> Option<DirectoryEntries> {
    use std::{mem::offset_of, sync::atomic::Ordering};
    use windows::Win32::Foundation::ERROR_NO_MORE_FILES;
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let handle = Handle(
        unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
        }
        .ok()?,
    );
    let bytes = unsafe {
        // The initialized u64 buffer also provides the alignment required by the directory API.
        std::slice::from_raw_parts_mut(
            buffer.as_mut_ptr().cast::<u8>(),
            std::mem::size_of_val(buffer),
        )
    };
    const NAME: usize = offset_of!(FILE_ID_EXTD_DIR_INFO, FileName);
    const ID: usize = offset_of!(FILE_ID_EXTD_DIR_INFO, FileId);
    const SIZE: usize = offset_of!(FILE_ID_EXTD_DIR_INFO, AllocationSize);
    const ATTR: usize = offset_of!(FILE_ID_EXTD_DIR_INFO, FileAttributes);
    const LENGTH: usize = offset_of!(FILE_ID_EXTD_DIR_INFO, FileNameLength);
    let mut entries = DirectoryEntries::default();
    while !cancel.load(Ordering::Relaxed) {
        let read = unsafe {
            GetFileInformationByHandleEx(
                handle.0,
                FileIdExtdDirectoryInfo,
                bytes.as_mut_ptr().cast(),
                bytes.len() as u32,
            )
        };
        match read {
            Err(error) if error.code() == ERROR_NO_MORE_FILES.to_hresult() => break,
            Err(_) => return None,
            Ok(()) => {}
        }

        let mut record = &bytes[..];
        loop {
            let u32_at = |offset| {
                Some(u32::from_le_bytes(
                    record.get(offset..offset + 4)?.try_into().ok()?,
                ))
            };
            let next = u32_at(0)? as usize;
            let length = u32_at(LENGTH)? as usize;
            if length % 2 != 0 || (next != 0 && next < NAME.checked_add(length)?) {
                return None;
            }
            let name = record.get(NAME..NAME.checked_add(length)?)?;
            if name != [46, 0] && name != [46, 0, 46, 0] {
                let attributes = u32_at(ATTR)?;
                let directory = attributes & 0x10 != 0;
                let reparse = attributes & 0x400 != 0;
                let (size, identity) = if directory || reparse {
                    (0, None)
                } else {
                    let id: [u8; 16] = record.get(ID..ID + 16)?.try_into().ok()?;
                    if id == [0; 16] {
                        return None;
                    }
                    let size = i64::from_le_bytes(record.get(SIZE..SIZE + 8)?.try_into().ok()?);
                    (size.max(0) as u64, Some(Identity::Extended(id)))
                };
                let name = entries.store_name(
                    name.chunks_exact(2)
                        .map(|unit| u16::from_le_bytes([unit[0], unit[1]])),
                );
                let field = |offset| {
                    Some(u64::from_le_bytes(
                        record.get(offset..offset + 8)?.try_into().ok()?,
                    ))
                };
                entries.entries.push(Entry {
                    name,
                    directory,
                    reparse,
                    size,
                    identity,
                    logical: field(offset_of!(FILE_ID_EXTD_DIR_INFO, EndOfFile))?,
                    modified: field(offset_of!(FILE_ID_EXTD_DIR_INFO, LastWriteTime))?,
                    accessed: field(offset_of!(FILE_ID_EXTD_DIR_INFO, LastAccessTime))?,
                });
            }
            if next == 0 {
                break;
            }
            record = record.get(next..)?;
        }
    }
    Some(entries)
}

pub fn scan(path: &Path, reporter: &mut Reporter) -> Result<Arena, String> {
    use rayon::prelude::*;
    use std::{
        collections::VecDeque,
        ffi::OsString,
        os::windows::{ffi::OsStringExt, fs::MetadataExt},
    };
    let metadata = std::fs::symlink_metadata(path).map_err(|error| error.to_string())?;
    if !metadata.is_dir() || metadata.file_attributes() & 0x400 != 0 {
        return Err("Choose a regular directory or a volume root.".into());
    }
    let long_root = path.canonicalize().map_err(|error| error.to_string())?;
    let mut arena = Arena::new(path.to_owned());
    let mut queue = VecDeque::from([(0, long_root)]);
    let mut seen = HashMap::new();
    while !queue.is_empty() {
        reporter.check()?;
        let count = queue
            .len()
            .min(rayon::current_num_threads().saturating_mul(4));
        let batch: Vec<_> = queue.drain(..count).collect();
        let cancel = &reporter.cancel;
        let results: Vec<_> = batch
            .par_iter()
            .map(|(_, path)| {
                let entries = DIRECTORY_BUFFER
                    .with(|buffer| list_batched(path, cancel, &mut buffer.borrow_mut()));
                match entries {
                    Some(entries) => Ok((entries, 0)),
                    None => list(path, cancel),
                }
            })
            .collect();
        for ((parent, path), result) in batch.into_iter().zip(results) {
            let (entries, skipped) = match result {
                Ok(value) => value,
                Err(error) if parent == 0 => return Err(error),
                Err(_) => {
                    reporter.progress.skipped += 1;
                    continue;
                }
            };
            reporter.progress.skipped += skipped;
            for (index, entry) in entries.entries.into_iter().enumerate() {
                if index % 256 == 0 {
                    reporter.check()?;
                }
                let name = &entries.names[entry.name];
                let Some(meta) = reporter.classify(&arena, parent, name, entry.reparse) else {
                    continue;
                };
                let id = arena.push(
                    parent,
                    name,
                    entry.directory,
                    entry.reparse,
                    if meta { 0 } else { entry.size },
                );
                if meta {
                    arena.nodes[id as usize].unaccounted = entry.size;
                }
                arena.set_metadata(id, entry.logical, entry.modified, entry.accessed);
                if entry.directory {
                    if !entry.reparse && !meta {
                        queue.push_back((id, path.join(OsString::from_wide(name))));
                    }
                    continue;
                }
                reporter.progress.files += 1;
                if !meta && let Some(identity) = entry.identity {
                    match seen.entry(identity) {
                        std::collections::hash_map::Entry::Occupied(entry) => {
                            let first = *entry.get();
                            if reporter.settings.ignore_links {
                                arena.register_link(first, id);
                                continue;
                            }
                            arena.nodes[first as usize].hardlinked = true;
                            arena.nodes[id as usize].hardlinked = true;
                        }
                        std::collections::hash_map::Entry::Vacant(entry) => {
                            entry.insert(id);
                        }
                    }
                }
                reporter.progress.bytes += entry.size;
            }
        }
    }
    Ok(arena)
}

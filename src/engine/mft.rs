use super::{Reporter, arena::Arena, walker::Handle};
use std::{collections::HashMap, ffi::OsStr, os::windows::ffi::OsStrExt, path::Path};
use windows::{
    Win32::{
        Foundation::GENERIC_READ,
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_BEGIN, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile, SetFilePointerEx,
        },
        System::{
            IO::DeviceIoControl,
            Ioctl::{FSCTL_GET_NTFS_VOLUME_DATA, NTFS_VOLUME_DATA_BUFFER},
        },
    },
    core::PCWSTR,
};

const MASK: u64 = (1 << 48) - 1;
const ROOT: u64 = 5;
const INVALID: &str = "Unsupported or inconsistent NTFS records";

type Result<T> = std::result::Result<T, String>;

fn number(bytes: &[u8], offset: usize, count: usize) -> Option<u64> {
    let input = bytes.get(offset..offset.checked_add(count)?)?;
    let mut result = [0; 8];
    result.get_mut(..count)?.copy_from_slice(input);
    Some(u64::from_le_bytes(result))
}
fn word(bytes: &[u8], offset: usize) -> Option<usize> {
    Some(number(bytes, offset, 2)? as usize)
}

fn read_at(handle: &Handle, offset: u64, buffer: &mut [u8]) -> Result<()> {
    let count = i64::try_from(offset).map_err(|_| INVALID)?;
    let mut read = 0;
    unsafe {
        SetFilePointerEx(handle.0, count, None, FILE_BEGIN).map_err(|e| e.to_string())?;
        ReadFile(handle.0, Some(buffer), Some(&mut read), None).map_err(|e| e.to_string())?;
    }
    if read as usize != buffer.len() {
        return Err(INVALID.into());
    }
    Ok(())
}

fn fixup(record: &mut [u8]) -> Option<()> {
    if record.get(..4)? != b"FILE" {
        return None;
    }
    let start = word(record, 4)?;
    let count = word(record, 6)?;
    let stride = 512;
    if count != record.len() / stride + 1 || start < 8 || start + count * 2 > stride - 2 {
        return None;
    }
    let marker = word(record, start)?;
    for index in 1..count {
        let end = index * stride - 2;
        if word(record, end)? != marker {
            return None;
        }
        let replacement = (word(record, start + index * 2)? as u16).to_le_bytes();
        record.get_mut(end..end + 2)?.copy_from_slice(&replacement);
    }
    Some(())
}

fn attributes(record: &[u8], mut visit: impl FnMut(u64, &[u8]) -> Option<()>) -> Option<()> {
    let used = number(record, 24, 4)? as usize;
    let record = record.get(..used)?;
    let mut offset = word(record, 20)?;
    loop {
        let kind = number(record, offset, 4)?;
        if kind == 0xffff_ffff {
            return Some(());
        }
        let length = number(record, offset + 4, 4)? as usize;
        if length < 16 {
            return None;
        }
        visit(kind, record.get(offset..offset.checked_add(length)?)?)?;
        offset += length;
    }
}

fn resident(attribute: &[u8]) -> Option<&[u8]> {
    let start = word(attribute, 20)?;
    let length = number(attribute, 16, 4)? as usize;
    attribute.get(start..start.checked_add(length)?)
}

fn runs(attribute: &[u8]) -> Option<Vec<(u64, u64)>> {
    let mut offset = word(attribute, 32)?;
    let mut lcn = 0i64;
    let mut runs = Vec::new();
    loop {
        let header = *attribute.get(offset)?;
        if header == 0 {
            return Some(runs);
        }
        let length_size = (header & 15) as usize;
        let delta_size = (header >> 4) as usize;
        if length_size == 0 || delta_size == 0 || delta_size > 8 {
            return None;
        }
        let length = number(attribute, offset + 1, length_size)?;
        let delta = number(attribute, offset + 1 + length_size, delta_size)?;
        let shift = 64 - delta_size * 8;
        lcn = lcn.checked_add(((delta << shift) as i64) >> shift)?;
        if lcn < 0 || length == 0 {
            return None;
        }
        runs.push((lcn as u64, length));
        offset += 1 + length_size + delta_size;
    }
}

struct Name {
    parent: u64,
    start: usize,
    len: usize,
    namespace: u8,
}

struct Entry {
    id: u64,
    extension: bool,
    hardlinked: bool,
    directory: bool,
    reparse: bool,
    size: u64,
    logical: u64,
    modified: u64,
    accessed: u64,
    names: std::ops::Range<usize>,
}

fn parse(
    record: &[u8],
    index: u64,
    names: &mut Vec<Name>,
    strings: &mut Vec<u16>,
) -> Option<Option<Entry>> {
    let flags = word(record, 22)?;
    if flags & 1 == 0 {
        return Some(None);
    }
    let base = number(record, 32, 8)?;
    let id = if base == 0 {
        index | ((word(record, 16)? as u64) << 48)
    } else {
        base
    };
    let mut entry = Entry {
        id,
        extension: base != 0,
        hardlinked: word(record, 18)? > 1,
        directory: flags & 2 != 0,
        reparse: false,
        size: 0,
        logical: 0,
        modified: 0,
        accessed: 0,
        names: names.len()..names.len(),
    };
    attributes(record, |kind, attribute| {
        match kind {
            0x10 => {
                let data = resident(attribute)?;
                entry.modified = number(data, 8, 8)?;
                entry.accessed = number(data, 24, 8)?;
            }
            0x30 => {
                let data = resident(attribute)?;
                let len = *data.get(64)? as usize;
                let namespace = *data.get(65)?;
                if namespace != 2 {
                    let start = strings.len();
                    strings.extend(
                        data.get(66..66 + len * 2)?
                            .chunks_exact(2)
                            .map(|pair| u16::from_le_bytes([pair[0], pair[1]])),
                    );
                    names.push(Name {
                        parent: number(data, 0, 8)?,
                        start,
                        len,
                        namespace,
                    });
                }
            }
            0x80 if attribute[8] == 1 && number(attribute, 16, 8)? == 0 => {
                if attribute[9] == 0 {
                    entry.logical = number(attribute, 48, 8)?;
                }
                let flags = word(attribute, 12)?;
                let allocated = if flags & 0x8001 != 0 { 64 } else { 40 };
                entry.size = entry.size.checked_add(number(attribute, allocated, 8)?)?;
            }
            0xc0 => entry.reparse = true,
            _ => {}
        }
        Some(())
    })?;
    entry.names.end = names.len();
    Some(Some(entry))
}

pub fn scan(path: &Path, reporter: &mut Reporter) -> Result<Arena> {
    let root: Vec<_> = path.as_os_str().encode_wide().collect();
    if root.len() != 3 || !(root[0] as u8).is_ascii_alphabetic() || root[1..] != [58, 92] {
        return Err(INVALID.into());
    }
    let device = format!(r"\\.\{}:", char::from(root[0] as u8));
    let wide: Vec<_> = OsStr::new(&device).encode_wide().chain([0]).collect();
    let handle = Handle(
        unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map_err(|e| e.to_string())?,
    );
    let mut data = NTFS_VOLUME_DATA_BUFFER::default();
    let mut returned = 0;
    unsafe {
        DeviceIoControl(
            handle.0,
            FSCTL_GET_NTFS_VOLUME_DATA,
            None,
            0,
            Some((&mut data as *mut NTFS_VOLUME_DATA_BUFFER).cast()),
            size_of::<NTFS_VOLUME_DATA_BUFFER>() as u32,
            Some(&mut returned),
            None,
        )
        .map_err(|e| e.to_string())?;
    }
    let cluster = data.BytesPerCluster as u64;
    let sector = data.BytesPerSector as usize;
    let record_size = data.BytesPerFileRecordSegment as usize;
    if cluster == 0
        || sector == 0
        || !record_size.is_power_of_two()
        || !(512..=65536).contains(&record_size)
        || data.MftStartLcn < 0
    {
        return Err(INVALID.into());
    }
    // Volume reads can be noncached. Keep the address and transfer length sector-aligned.
    let alignment = sector.max(4096);
    if !alignment.is_power_of_two() || !sector.is_power_of_two() || sector > 65536 {
        return Err(INVALID.into());
    }
    let capacity = 4 * 1024 * 1024;
    let mut storage = vec![0; capacity + alignment];
    let start = storage.as_ptr().align_offset(alignment);
    let buffer = &mut storage[start..start + capacity];
    let bootstrap = record_size.next_multiple_of(sector);
    read_at(
        &handle,
        data.MftStartLcn as u64 * cluster,
        &mut buffer[..bootstrap],
    )?;
    let first = &mut buffer[..record_size];
    fixup(first).ok_or(INVALID)?;

    let mut extents = None;
    let mut length = 0;
    attributes(first, |kind, attr| {
        if kind == 0x20 {
            return None;
        }
        if kind == 0x80 && attr[8] == 1 && attr[9] == 0 {
            length = number(attr, 56, 8)?;
            extents = Some(runs(attr)?);
        }
        Some(())
    })
    .ok_or(INVALID)?;
    let extents = extents.ok_or(INVALID)?;
    let mut remaining = length.min(data.MftValidDataLength.max(0) as u64);
    if remaining == 0 || remaining % record_size as u64 != 0 {
        return Err(INVALID.into());
    }

    let mut entries = Vec::new();
    let mut strings = Vec::new();
    let mut names = Vec::new();
    let mut index = 0;
    for (lcn, clusters) in extents {
        let mut offset = lcn.checked_mul(cluster).ok_or(INVALID)?;
        let mut extent = clusters.checked_mul(cluster).ok_or(INVALID)?.min(remaining);
        if extent % record_size as u64 != 0 {
            return Err(INVALID.into());
        }
        while extent > 0 {
            reporter.check()?;
            let batch = extent.min(buffer.len() as u64) as usize;
            read_at(
                &handle,
                offset,
                &mut buffer[..batch.next_multiple_of(sector)],
            )?;
            for record in buffer[..batch].chunks_exact_mut(record_size) {
                if (index == ROOT || index >= 16)
                    && record.starts_with(b"FILE")
                    && word(record, 22).is_some_and(|flags| flags & 1 != 0)
                {
                    fixup(record).ok_or(INVALID)?;
                    if let Some(entry) =
                        parse(record, index, &mut names, &mut strings).ok_or(INVALID)?
                    {
                        reporter.progress.files +=
                            u32::from(!entry.directory && !entry.names.is_empty());
                        reporter.progress.bytes =
                            reporter.progress.bytes.saturating_add(entry.size);
                        entries.push(entry);
                    }
                }
                index += 1;
            }
            extent -= batch as u64;
            remaining -= batch as u64;
            offset += batch as u64;
        }
        if remaining == 0 {
            break;
        }
    }
    if remaining != 0 {
        return Err(INVALID.into());
    }
    let root_id = entries
        .iter()
        .find(|entry| entry.id & MASK == ROOT)
        .ok_or(INVALID)?
        .id;
    let mut arena = Arena::new(path.to_owned());
    arena.nodes[0].reference = root_id;
    let extension_bases: std::collections::HashSet<_> = entries
        .iter()
        .filter(|entry| entry.extension)
        .map(|entry| entry.id)
        .collect();
    let bases: HashMap<_, _> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| !entry.extension && extension_bases.contains(&entry.id))
        .map(|(index, entry)| (entry.id, index))
        .collect();
    let mut adjacency = Vec::new();
    for (i, entry) in entries.iter().enumerate() {
        if entry.id == root_id {
            continue;
        }
        let base = if entry.extension {
            let Some(&base) = bases.get(&entry.id) else {
                continue;
            };
            base
        } else {
            i
        };
        for name in entry.names.clone() {
            adjacency.push((names[name].parent, base, name));
        }
    }
    adjacency.sort_unstable();
    let mut parents = vec![(root_id, 0)];
    let mut directories = std::collections::HashSet::from([root_id]);
    let mut pos = 0;
    let mut sizes = HashMap::new();
    for entry in &entries {
        if entry.extension && (entry.size != 0 || entry.reparse) {
            let value = sizes.entry(entry.id).or_insert((0u64, false));
            value.0 = value.0.saturating_add(entry.size);
            value.1 |= entry.reparse;
        }
    }
    let mut seen = HashMap::new();
    while pos < parents.len() {
        reporter.check()?;
        let (reference, parent) = parents[pos];
        pos += 1;
        let start = adjacency.partition_point(|&(key, _, _)| key < reference);
        for &(_, i, name) in adjacency[start..]
            .iter()
            .take_while(|&&(key, _, _)| key == reference)
        {
            let entry = &entries[i];
            let name = &names[name];
            let (extra_size, extra_reparse) = sizes.get(&entry.id).copied().unwrap_or_default();
            let size = entry.size.saturating_add(extra_size);
            let reparse = entry.reparse || extra_reparse;
            if entry.directory && !directories.insert(entry.id) {
                continue;
            }
            // Win32 and POSIX namespaces can describe the same directory entry.
            let label = &strings[name.start..name.start + name.len];
            if name.namespace == 0
                && entry.names.clone().any(|other| {
                    let other = &names[other];
                    other.namespace != 0
                        && other.parent == reference
                        && strings[other.start..other.start + other.len] == *label
                })
            {
                continue;
            }
            let Some(meta) = reporter.classify(&arena, parent, label, reparse) else {
                continue;
            };
            let id = arena.push(
                parent,
                label,
                entry.directory,
                reparse,
                if meta || reparse || entry.directory {
                    0
                } else {
                    size
                },
            );
            arena.nodes[id as usize].reference = entry.id;
            arena.nodes[id as usize].hardlinked = entry.hardlinked;
            if meta {
                arena.nodes[id as usize].unaccounted = size;
            }
            arena.set_metadata(id, entry.logical, entry.modified, entry.accessed);
            if entry.directory && !reparse && !meta {
                parents.push((entry.id, id));
            }
            if reporter.settings.ignore_links
                && !meta
                && !entry.directory
                && size > 0
                && !reparse
                && (entry.hardlinked
                    || entry.names.len() > 1
                    || extension_bases.contains(&entry.id))
            {
                if let Some(first) = seen.get(&entry.id).copied() {
                    arena.register_link(first, id);
                } else {
                    seen.insert(entry.id, id);
                }
            }
        }
    }
    Ok(arena)
}

#[cfg(test)]
mod tests {
    use super::{fixup, runs, word};

    #[test]
    fn restores_sector_trailers_and_rejects_torn_records() {
        let mut record = [0u8; 1024];
        record[..4].copy_from_slice(b"FILE");
        record[4..6].copy_from_slice(&48u16.to_le_bytes());
        record[6..8].copy_from_slice(&3u16.to_le_bytes());
        record[48..54].copy_from_slice(&[0xDD, 0xCC, 0x22, 0x11, 0x44, 0x33]);
        record[510..512].copy_from_slice(&[0xDD, 0xCC]);
        record[1022..].copy_from_slice(&[0xDD, 0xCC]);
        let mut torn = record;
        torn[1023] = 0;
        assert!(fixup(&mut torn).is_none());
        assert!(fixup(&mut record).is_some());
        assert_eq!(word(&record, 510), Some(0x1122));
        assert_eq!(word(&record, 1022), Some(0x3344));
    }

    #[test]
    fn decodes_fragmented_runs_with_negative_deltas() {
        let mut attribute = [0u8; 72];
        attribute[32..34].copy_from_slice(&64u16.to_le_bytes());
        attribute[64..71].copy_from_slice(&[0x11, 8, 100, 0x11, 4, 251, 0]);
        assert_eq!(runs(&attribute), Some(vec![(100, 8), (95, 4)]));
        attribute[70] = 0x11;
        assert!(runs(&attribute).is_none());
    }
}

use super::arena::{Arena, NONE};
use rayon::prelude::*;
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom},
    os::windows::fs::OpenOptionsExt,
};

pub fn filesize(text: &str) -> Option<u64> {
    let split = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let n: f64 = text[..split].parse().ok()?;
    let unit = text[split..].trim().to_ascii_lowercase();
    let power = match unit.as_str() {
        "" | "b" => 0,
        "kb" | "kib" => 1,
        "mb" | "mib" => 2,
        "gb" | "gib" => 3,
        "tb" | "tib" => 4,
        _ => return None,
    };
    let factor: f64 = if unit.contains("ib") { 1024.0 } else { 1000.0 };
    let bytes = n * factor.powi(power);
    (bytes.is_finite() && bytes < u64::MAX as f64).then_some(bytes as u64)
}

pub(crate) fn wildcard(pattern: &[u16], name: &[u16]) -> bool {
    fn fold(unit: u16) -> u16 {
        if unit <= 127 {
            return u16::from((unit as u8).to_ascii_lowercase());
        }
        char::from_u32(unit.into())
            .and_then(|c| c.to_lowercase().next())
            .map_or(unit, |c| c as u16)
    }
    let (mut p, mut n, mut retry) = (0, 0, None);
    while n < name.len() {
        if pattern.get(p) == Some(&42) {
            p += 1;
            retry = Some((p, n));
        } else if pattern
            .get(p)
            .is_some_and(|&c| c == 63 || fold(c) == fold(name[n]))
        {
            p += 1;
            n += 1;
        } else if let Some((after, offset)) = retry {
            p = after;
            n = offset + 1;
            retry = Some((p, n));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == 42)
}

pub fn find(
    arena: &Arena,
    query: &str,
    minimum: &str,
    days: &str,
) -> Result<Vec<u32>, &'static str> {
    let query = query.trim();
    let (query, minimum) = if let Some(size) = query.strip_prefix('>') {
        ("", size.trim())
    } else {
        (query, minimum.trim())
    };
    let minimum = if minimum.is_empty() {
        0
    } else {
        filesize(minimum).ok_or("Use a size such as 1 GB")?
    };
    let cutoff = if days.trim().is_empty() {
        0
    } else {
        let days = days
            .trim()
            .parse::<u64>()
            .map_err(|_| "Enter the number of days since modification")?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        (now + 11_644_473_600).saturating_sub(days.saturating_mul(86_400)) * 10_000_000
    };
    let query = if query.contains(['*', '?']) || query.is_empty() {
        query.to_owned()
    } else {
        format!("*{query}*")
    };
    let pattern: Vec<_> = query.encode_utf16().collect();
    let mut ids: Vec<_> = arena
        .nodes
        .par_iter()
        .enumerate()
        .filter_map(|(id, node)| {
            let id = id as u32;
            (!node.directory
                && !node.reparse
                && node.parent != NONE
                && node.logical >= minimum
                && node.modified >= cutoff
                && (pattern.is_empty() || wildcard(&pattern, arena.wide_name(id))))
            .then_some(id)
        })
        .collect();
    ids.par_sort_unstable_by_key(|&id| (std::cmp::Reverse(arena.node(id).logical), id));
    Ok(ids)
}

fn managed_location(path: &str) -> bool {
    // Inspect the full path so scanning a nested folder cannot bypass these exclusions.
    let mut components = path
        .split('\\')
        .filter(|part| !part.is_empty() && *part != "?");
    let drive = components.next();
    let first = components.next();
    if drive.is_some_and(|part| part.ends_with(':'))
        && matches!(
            first,
            Some(
                "windows"
                    | "program files"
                    | "program files (x86)"
                    | "programdata"
                    | "system volume information"
                    | "$recycle.bin"
            )
        )
    {
        return true;
    }
    first.into_iter().chain(components).any(|part| {
        matches!(
            part,
            "appdata"
                | "windowsapps"
                | ".codex"
                | ".claude"
                | ".vscode"
                | ".vscode-insiders"
                | ".cache"
                | ".ollama"
                | "codex-runtimes"
                | ".bb"
                | ".local"
                | "node_modules"
                | "site-packages"
                | "steamapps"
        )
    })
}

pub fn radar(arena: &Arena) -> Vec<(u32, &'static str)> {
    let mut matches = Vec::new();
    for (id, node) in arena.nodes.iter().enumerate() {
        if node.parent == NONE || !node.directory || node.reparse || node.size == 0 {
            continue;
        }
        let id = id as u32;
        let name = arena.name(id).to_ascii_lowercase();
        if !matches!(
            name.as_str(),
            "target"
                | "node_modules"
                | ".venv"
                | "dxcache"
                | "d3dscache"
                | "shadercache"
                | "hub"
                | "whisper"
                | "visualizations"
                | "models"
        ) {
            continue;
        }
        let path = arena.path(id).to_string_lossy().to_ascii_lowercase();
        let sibling_file = |name: &str| {
            arena.children(node.parent).any(|child| {
                !arena.node(child).directory
                    && arena
                        .wide_name(child)
                        .iter()
                        .copied()
                        .eq(name.encode_utf16())
            })
        };
        let child_file = |name: &str| {
            arena.children(id).any(|child| {
                !arena.node(child).directory
                    && arena
                        .wide_name(child)
                        .iter()
                        .copied()
                        .eq(name.encode_utf16())
            })
        };
        let rule = match name.as_str() {
            "dxcache"
                if [
                    r"\appdata\local\nvidia\dxcache",
                    r"\appdata\locallow\nvidia\dxcache",
                    r"\appdata\local\amd\dxcache",
                ]
                .iter()
                .any(|suffix| path.ends_with(suffix)) =>
            {
                "GPU shader cache"
            }
            "d3dscache" if path.ends_with(r"\appdata\local\d3dscache") => "DirectX shader cache",
            "shadercache" if path.ends_with(r"\steamapps\shadercache") => "Steam shader cache",
            "hub" if path.ends_with(r"\.cache\huggingface\hub") => "Hugging Face model cache",
            "whisper" if path.ends_with(r"\.cache\whisper") => "Whisper model cache",
            "models" if path.ends_with(r"\.ollama\models") => "Ollama models",
            "visualizations" if path.ends_with(r"\.codex\visualizations") => "Codex visualizations",
            _ => {
                // For node_modules check the project parent, since the candidate itself is managed.
                let parent_path = path
                    .rsplit_once('\\')
                    .map_or(path.as_str(), |(parent, _)| parent);
                if managed_location(parent_path) {
                    continue;
                }
                match name.as_str() {
                    "target" if sibling_file("Cargo.toml") => "Rust build output",
                    "node_modules" if sibling_file("package.json") => {
                        "JavaScript project dependencies"
                    }
                    ".venv" if child_file("pyvenv.cfg") => "Python virtual environment",
                    _ => continue,
                }
            }
        };
        matches.push((id, rule));
    }
    matches.sort_unstable_by_key(|&(id, _)| std::cmp::Reverse(arena.node(id).size));
    matches
}

fn sample(arena: &Arena, id: u32, size: u64, bytes: &mut [u8]) -> io::Result<()> {
    const CHUNK: usize = 64 * 1024;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(0x00200000) // FILE_FLAG_OPEN_REPARSE_POINT
        .open(arena.path(id))?;
    let metadata = file.metadata()?;
    use std::os::windows::fs::MetadataExt;
    if !metadata.is_file()
        || metadata.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) != 0
        || metadata.len() != size
        || metadata.last_write_time() != arena.node(id).modified
    {
        return Err(io::Error::other("File changed or requires hydration"));
    }
    let mut file: File = file;
    file.read_exact(&mut bytes[..CHUNK])?;
    file.seek(SeekFrom::End(-(CHUNK as i64)))?;
    file.read_exact(&mut bytes[CHUNK..])?;
    if file.metadata()?.last_write_time() != metadata.last_write_time() {
        return Err(io::Error::other("File changed during sampling"));
    }
    Ok(())
}

pub fn duplicates(arena: &Arena) -> (Vec<Vec<u32>>, usize) {
    let mut sizes: HashMap<u64, Vec<u32>> = HashMap::new();
    for (id, node) in arena.nodes.iter().enumerate() {
        if !node.directory
            && !node.reparse
            && node.parent != NONE
            && node.logical >= 50 * 1024 * 1024
            && node.size > 0
        {
            sizes.entry(node.logical).or_default().push(id as u32);
        }
    }
    let mut groups = Vec::new();
    let mut skipped = 0;
    let mut bytes = vec![0; 128 * 1024];
    let mut check = vec![0; 128 * 1024];
    for (size, mut ids) in sizes.into_iter().filter(|(_, ids)| ids.len() > 1) {
        ids.retain(|&id| !managed_location(&arena.path(id).to_string_lossy().to_ascii_lowercase()));
        if ids.len() < 2 {
            continue;
        }
        use std::hash::{BuildHasher, RandomState};
        let hasher = RandomState::new();
        let mut samples: HashMap<u64, Vec<Vec<u32>>> = HashMap::new();
        for id in ids {
            if sample(arena, id, size, &mut bytes).is_err() {
                skipped += 1;
                continue;
            }
            let bucket = samples.entry(hasher.hash_one(&bytes)).or_default();
            let matched = bucket
                .iter_mut()
                .find(|group| sample(arena, group[0], size, &mut check).is_ok() && check == bytes);
            if let Some(group) = matched {
                group.push(id);
            } else {
                bucket.push(vec![id]);
            }
        }
        groups.extend(samples.into_values().flatten().filter(|ids| ids.len() > 1));
    }
    groups.sort_unstable_by_key(|ids| std::cmp::Reverse(arena.node(ids[0]).logical));
    (groups, skipped)
}

pub fn days_since(filetime: u64) -> Option<u64> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs()
        + 11_644_473_600;
    (filetime > 0).then(|| now.saturating_sub(filetime / 10_000_000) / 86_400)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radar_uses_project_markers_and_skips_managed_dependencies() {
        fn dir(arena: &mut Arena, parent: u32, name: &str) -> u32 {
            let id = arena.push(
                parent,
                &name.encode_utf16().collect::<Vec<_>>(),
                true,
                false,
                0,
            );
            arena.push(id, &[70], false, false, 1024);
            id
        }
        fn marker(arena: &mut Arena, parent: u32, name: &str) {
            arena.push(
                parent,
                &name.encode_utf16().collect::<Vec<_>>(),
                false,
                false,
                1,
            );
        }

        let mut arena = Arena::new(r"C:\".into());
        let project = dir(&mut arena, 0, "Project");
        marker(&mut arena, project, "package.json");
        let deps = dir(&mut arena, project, "node_modules");
        marker(&mut arena, deps, "package.json");
        dir(&mut arena, deps, "node_modules");
        let codex = dir(&mut arena, 0, ".codex");
        let visuals = dir(&mut arena, codex, "visualizations");
        let programs = dir(&mut arena, 0, "Program Files");
        let app = dir(&mut arena, programs, "App");
        marker(&mut arena, app, "package.json");
        dir(&mut arena, app, "node_modules");
        let windows = dir(&mut arena, 0, "Windows");
        dir(&mut arena, windows, "WinSxS");
        marker(&mut arena, 0, "hiberfil.sys");
        let unrelated = dir(&mut arena, 0, "Random");
        dir(&mut arena, unrelated, "node_modules");
        arena.finalize();

        let ids: std::collections::HashSet<_> =
            radar(&arena).into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, std::collections::HashSet::from([deps, visuals]));
        assert!(managed_location(r"\\?\c:\windows\installer\installer.msi"));
        assert!(managed_location(
            r"d:\user\appdata\local\programs\app\binary.exe"
        ));
        assert!(!managed_location(r"d:\documents\windows\clip.mp4"));
    }

    #[test]
    fn search_filters_logical_size_and_masks() {
        let mut arena = Arena::new("C:\\".into());
        let video = arena.push(
            0,
            &"Clip.MP4".encode_utf16().collect::<Vec<_>>(),
            false,
            false,
            4096,
        );
        arena.set_metadata(video, 2 * 1024 * 1024 * 1024, 1, 1);
        arena.push(
            0,
            &"other.mp4".encode_utf16().collect::<Vec<_>>(),
            false,
            false,
            4096,
        );
        arena.push(
            0,
            &"Clip.iso".encode_utf16().collect::<Vec<_>>(),
            false,
            false,
            4096,
        );
        assert_eq!(find(&arena, "cl?p.*", "1 GB", "").unwrap(), vec![video]);
        assert_eq!(find(&arena, "> 1 GB", "", "").unwrap(), vec![video]);
        assert!(find(&arena, "*.mp4", "", "7").unwrap().is_empty());
    }
}

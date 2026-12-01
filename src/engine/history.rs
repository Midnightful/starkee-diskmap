use crate::engine::arena::{Arena, NONE};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
};

pub fn settings() -> Option<PathBuf> {
    Some(crate::config::data_dir()?.join("history"))
}

fn snapshot_path(root: &Path) -> Option<PathBuf> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    root.to_string_lossy().to_lowercase().hash(&mut hash);
    Some(settings()?.join(format!("{:016x}.bin.gz", hash.finish())))
}

pub type Sizes = HashMap<String, u64>;

fn folders(arena: &Arena) -> impl Iterator<Item = (u32, String, u64)> + '_ {
    arena
        .nodes
        .iter()
        .enumerate()
        .filter(|&(id, node)| id != 0 && node.parent != NONE && node.directory && !node.reparse)
        .map(|(id, node)| {
            (
                id as u32,
                arena.path(id as u32).to_string_lossy().into_owned(),
                node.size,
            )
        })
}

pub fn load(arena: &Arena) -> io::Result<Option<Sizes>> {
    let Some(path) = snapshot_path(&arena.root) else {
        return Ok(None);
    };
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut input = BufReader::new(GzDecoder::new(file));
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    if &header != b"DS01" {
        return Err(io::Error::other("Unsupported snapshot format"));
    }
    let mut sizes = Sizes::new();
    loop {
        let mut len = [0; 4];
        input.read_exact(&mut len)?;
        let len = u32::from_le_bytes(len) as usize;
        if len == 0 {
            break;
        }
        if len > 131_072 {
            return Err(io::Error::other("Invalid snapshot path length"));
        }
        let mut path = vec![0; len];
        let mut size = [0; 8];
        input.read_exact(&mut path)?;
        input.read_exact(&mut size)?;
        let path = String::from_utf8(path).map_err(io::Error::other)?;
        sizes.insert(path, u64::from_le_bytes(size));
    }
    let mut tail = [0];
    if input.read(&mut tail)? != 0 {
        return Err(io::Error::other("Invalid snapshot trailer"));
    }
    Ok(Some(sizes))
}

pub fn save(arena: &Arena, retention: u8) -> io::Result<()> {
    let Some(path) = snapshot_path(&arena.root) else {
        return Ok(());
    };
    fs::create_dir_all(path.parent().unwrap())?;
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let result = (|| {
        let file = File::create(&temporary)?;
        let mut output = BufWriter::new(GzEncoder::new(file, Compression::fast()));
        output.write_all(b"DS01")?;
        for (_, name, size) in folders(arena) {
            output.write_all(&(name.len() as u32).to_le_bytes())?;
            output.write_all(name.as_bytes())?;
            output.write_all(&size.to_le_bytes())?;
        }
        output.write_all(&0u32.to_le_bytes())?;
        output
            .into_inner()
            .map_err(|error| error.into_error())?
            .finish()?;
        for index in (1..retention).rev() {
            let old = if index == 1 {
                path.clone()
            } else {
                path.with_extension(format!("{}.gz", index - 1))
            };
            match fs::copy(old, path.with_extension(format!("{index}.gz"))) {
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        fs::rename(&temporary, &path)?;
        for index in retention..10 {
            match fs::remove_file(path.with_extension(format!("{index}.gz"))) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

pub struct Change {
    pub path: String,
    pub id: Option<u32>,
    pub delta: i128,
    pub rollup: bool,
}

pub fn compare(arena: &Arena, previous: Sizes) -> Vec<Change> {
    let mut previous: HashMap<_, _> = previous
        .into_iter()
        .map(|(path, size)| (path.to_lowercase(), (path, size)))
        .collect();
    let mut changes = Vec::new();
    for (id, path, size) in folders(arena) {
        let before = previous
            .remove(&path.to_lowercase())
            .map_or(0, |(_, size)| size);
        let delta = i128::from(size) - i128::from(before);
        if delta != 0 {
            changes.push(Change {
                path,
                id: Some(id),
                delta,
                rollup: false,
            });
        }
    }
    changes.extend(
        previous
            .into_values()
            .filter(|(_, size)| *size != 0)
            .map(|(path, size)| Change {
                path,
                id: None,
                delta: -i128::from(size),
                rollup: false,
            }),
    );
    let mut child_totals = HashMap::<String, i128>::new();
    for change in &changes {
        if let Some(parent) = Path::new(&change.path).parent() {
            *child_totals
                .entry(parent.to_string_lossy().to_lowercase())
                .or_default() += change.delta;
        }
    }
    for change in &mut changes {
        change.rollup = child_totals.get(&change.path.to_lowercase()) == Some(&change.delta);
    }
    changes.sort_unstable_by_key(|change| std::cmp::Reverse(change.delta.unsigned_abs()));
    changes
}

pub fn record_free(root: &str, free: u64) -> io::Result<()> {
    let Some(path) = free_path(root) else {
        return Ok(());
    };
    let mut values = free_history(root);
    values.push(free);
    let start = values.len().saturating_sub(24);
    let bytes: Vec<_> = values[start..]
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect();
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(path, bytes)
}

fn free_path(root: &str) -> Option<PathBuf> {
    let drive = root.as_bytes().first()?.to_ascii_uppercase();
    drive
        .is_ascii_alphabetic()
        .then_some(settings()?.join(format!("free-{}.bin", char::from(drive))))
}

pub fn free_history(root: &str) -> Vec<u64> {
    free_path(root)
        .and_then(|path| fs::read(path).ok())
        .unwrap_or_default()
        .chunks_exact(8)
        .map(|bytes| u64::from_le_bytes(bytes.try_into().unwrap()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_marks_repeated_parent_totals() {
        let mut arena = Arena::new(r"C:\".into());
        let parent = arena.push(0, &[80], true, false, 0);
        let child = arena.push(parent, &[67], true, false, 0);
        arena.push(child, &[70], false, false, 120);
        arena.finalize();
        let changes = compare(&arena, Sizes::new());
        assert!(
            changes
                .iter()
                .find(|change| change.id == Some(parent))
                .unwrap()
                .rollup
        );
        assert!(
            !changes
                .iter()
                .find(|change| change.id == Some(child))
                .unwrap()
                .rollup
        );
    }

    #[test]
    fn compare_preserves_growth_and_removed_paths() {
        let mut arena = Arena::new("C:\\".into());
        let folder = arena.push(0, &[65], true, false, 0);
        arena.push(folder, &[70], false, false, 120);
        arena.finalize();
        let previous = Sizes::from([
            (String::from(r"C:\a"), 20),
            (String::from(r"C:\Removed"), 80),
        ]);
        let changes = compare(&arena, previous);
        assert_eq!(changes.len(), 2);
        assert_eq!((changes[0].id, changes[0].delta), (Some(folder), 100));
        assert_eq!(
            (changes[1].path.as_str(), changes[1].delta),
            (r"C:\Removed", -80)
        );
    }
}

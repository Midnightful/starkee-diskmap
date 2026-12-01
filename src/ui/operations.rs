use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    os::windows::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub struct Preview {
    pub text: String,
    pub frame: Option<Vec<u8>>,
}

fn system(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
        .join("System32")
        .join(name)
}

fn output(mut command: Command, limit: u64) -> Result<Vec<u8>, String> {
    let mut child = command
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    let result = child
        .stdout
        .take()
        .unwrap()
        .take(limit + 1)
        .read_to_end(&mut bytes);
    if result.is_err() || bytes.len() as u64 > limit {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Process output exceeded the preview budget or could not be read".into());
    }
    let status = child.wait().map_err(|error| error.to_string())?;
    if status.success() {
        Ok(bytes)
    } else {
        Err(format!(
            "{} exited with {status}",
            command.get_program().to_string_lossy()
        ))
    }
}

pub fn preview(path: &Path) -> Result<Preview, String> {
    let metadata = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !metadata.is_file()
        || metadata.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) != 0
    {
        return Err("Choose a local regular file.".into());
    }
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let (text, frame) = match extension.as_str() {
        "zip" | "7z" | "tar" | "tgz" | "gz" | "xz" => {
            let mut command = Command::new(system("tar.exe"));
            command.arg("-tvf").arg(path);
            let listing = output(command, 16 * 1024 * 1024)?;
            let listing = String::from_utf8_lossy(&listing);
            let mut rows: Vec<_> = listing
                .lines()
                .filter_map(|line| {
                    let size = line.split_whitespace().nth(4)?.parse::<u64>().ok()?;
                    Some((size, line))
                })
                .collect();
            rows.sort_unstable_by_key(|row| std::cmp::Reverse(row.0));
            let text = if rows.is_empty() {
                listing.lines().take(100).collect::<Vec<_>>().join("\n")
            } else {
                rows.into_iter()
                    .take(100)
                    .map(|row| row.1)
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            (text, None)
        }
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "m4v" | "mp3" | "wav" | "flac" | "ogg" | "m4a"
        | "aac" => {
            let mut probe = Command::new("ffprobe.exe");
            probe.args(["-v","error","-protocol_whitelist","file,pipe","-show_entries","format=duration,bit_rate:stream=codec_name,codec_type,width,height,bit_rate,sample_rate,channels","-of","default=noprint_wrappers=1","-i"]).arg(path);
            let text = String::from_utf8_lossy(&output(probe, 1024 * 1024).map_err(|error| {
                format!("Media preview requires FFmpeg / ffprobe on PATH. {error}")
            })?)
            .into_owned();
            let frame = if text.contains("codec_type=video") {
                let mut decode = Command::new("ffmpeg.exe");
                decode
                    .args([
                        "-nostdin",
                        "-v",
                        "error",
                        "-protocol_whitelist",
                        "file,pipe",
                        "-i",
                    ])
                    .arg(path)
                    .args([
                        "-map",
                        "0:v:0",
                        "-frames:v",
                        "1",
                        "-vf",
                        "scale=540:360:force_original_aspect_ratio=decrease",
                        "-f",
                        "image2pipe",
                        "-c:v",
                        "png",
                        "-threads",
                        "1",
                        "pipe:1",
                    ]);
                output(decode, 4 * 1024 * 1024).ok()
            } else {
                None
            };
            (text, frame)
        }
        _ => {
            let mut file = File::open(path).map_err(|e| e.to_string())?;
            let mut start = Vec::new();
            (&mut file)
                .take(131072)
                .read_to_end(&mut start)
                .map_err(|e| e.to_string())?;
            if start.contains(&0) {
                return Err(
                    "Binary file. Preview is available for text, archives and media.".into(),
                );
            }
            let start = String::from_utf8_lossy(&start);
            let head = start.lines().take(100).collect::<Vec<_>>().join("\n");
            let text = if metadata.len() > 131072 || start.lines().count() > 100 {
                file.seek(SeekFrom::Start(metadata.len().saturating_sub(131072)))
                    .map_err(|e| e.to_string())?;
                let mut end = Vec::new();
                file.take(131072)
                    .read_to_end(&mut end)
                    .map_err(|e| e.to_string())?;
                let decoded = String::from_utf8_lossy(&end);
                let mut tail: Vec<_> = decoded.lines().rev().take(100).collect();
                tail.reverse();
                format!("{head}\n\n── Last lines ──\n{}", tail.join("\n"))
            } else {
                head
            };
            (text, None)
        }
    };
    Ok(Preview { text, frame })
}

pub fn shadows(root: &Path) -> Result<String, String> {
    let volume = root
        .ancestors()
        .last()
        .filter(|root| root.as_os_str().to_string_lossy().len() == 3)
        .ok_or("Select a local drive.")?;
    let drive = volume.to_string_lossy().trim_end_matches('\\').to_owned();
    let mut text = String::new();
    for mode in ["shadowstorage", "shadows"] {
        let mut command = Command::new(system("vssadmin.exe"));
        command.args(["list", mode]).arg(format!("/for={drive}"));
        let bytes = output(command, 2 * 1024 * 1024)?;
        text.push_str(&String::from_utf8_lossy(&bytes));
        text.push('\n');
    }
    Ok(text)
}

pub fn estimate(path_list: &[PathBuf]) -> Option<(u64, u64)> {
    use std::io::Write;
    let (mut original, mut compressed) = (0u64, 0u64);
    for path in path_list {
        let Ok(metadata) = path.symlink_metadata() else {
            continue;
        };
        if !metadata.is_file()
            || metadata.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) != 0
        {
            continue;
        }
        let Ok(mut file) = File::open(path) else {
            continue;
        };
        if file
            .seek(SeekFrom::Start(metadata.len().saturating_sub(65_536) / 2))
            .is_err()
        {
            continue;
        }
        let mut sample = Vec::new();
        if file.take(65_536).read_to_end(&mut sample).is_err() || sample.is_empty() {
            continue;
        }
        let mut encoder =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
        if encoder.write_all(&sample).is_err() {
            continue;
        }
        if let Ok(result) = encoder.finish() {
            original += sample.len() as u64;
            compressed += (result.len().min(sample.len())) as u64;
        }
    }
    (original != 0).then_some((original, compressed))
}

pub fn compress(path: &Path) -> Result<String, String> {
    if path.parent().is_none() {
        return Err("Select an individual folder.".into());
    }
    if path
        .ancestors()
        .any(|entry| fs::symlink_metadata(entry).is_ok_and(|m| m.file_attributes() & 0x400 != 0))
    {
        return Err("Folders reached through links or mount points are excluded.".into());
    }
    let mut folders = vec![path.to_owned()];
    let mut count = 0;
    let (mut logical, mut allocated) = (0u64, 0u64);
    while let Some(folder) = folders.pop() {
        let mut files = Vec::new();
        for entry in fs::read_dir(&folder).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let data = entry.metadata().map_err(|e| e.to_string())?;
            if data.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000 | 0x4) != 0 {
                continue;
            }
            if data.is_dir() {
                folders.push(entry.path());
            } else if data.is_file()
                && !entry.path().extension().is_some_and(|ext| {
                    ext.to_string_lossy().eq_ignore_ascii_case("vhdx")
                        || ext.to_string_lossy().eq_ignore_ascii_case("vhd")
                })
            {
                files.push(entry.file_name());
            }
        }
        let mut start = 0;
        while start < files.len() {
            let mut length = 0;
            let mut end = start;
            while end < files.len() && length < 14_000 {
                use std::os::windows::ffi::OsStrExt;
                length +=
                    folder.as_os_str().encode_wide().count() + files[end].encode_wide().count() + 6;
                end += 1;
            }
            let mut command = Command::new(system("compact.exe"));
            command
                .args(["/C", "/EXE:LZX", "/Q"])
                .args(files[start..end].iter().map(|name| folder.join(name)));
            output(command, 256 * 1024)
                .map_err(|e| format!("{e} · {count} files processed before the failure"))?;
            for name in &files[start..end] {
                if let Some((bytes, length, _)) = crate::engine::live_details(&folder.join(name)) {
                    allocated = allocated.saturating_add(bytes);
                    logical = logical.saturating_add(length);
                }
            }
            count += end - start;
            start = end;
        }
    }
    Ok(format!(
        "LZX processed {count} files · verified logical {} · allocated {}. Scan again to update the tree.",
        super::theme::size(logical),
        super::theme::size(allocated)
    ))
}

pub fn compact_vhd(path: &Path) -> Result<String, String> {
    let metadata = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !metadata.is_file()
        || metadata.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) != 0
        || !path
            .extension()
            .is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case("vhdx"))
    {
        return Err("Select a local VHDX file.".into());
    }
    let before = metadata.len();
    let path_text = path
        .to_str()
        .filter(|s| !s.contains(['"', '\r', '\n']))
        .ok_or("Unsupported VHDX path")?;
    use std::io::Write;
    let script_path = std::env::temp_dir().join(format!(
        "starkee-diskmap-{}-{}.txt",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let mut script = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&script_path)
        .map_err(|e| e.to_string())?;
    let result = (|| {
        let script_text = format!("select vdisk file=\"{path_text}\"\r\ncompact vdisk\r\n");
        script.write_all(&[0xff, 0xfe]).map_err(|e| e.to_string())?;
        for unit in script_text.encode_utf16() {
            script
                .write_all(&unit.to_le_bytes())
                .map_err(|e| e.to_string())?;
        }
        drop(script);
        let mut command = Command::new(system("diskpart.exe"));
        command.arg("/s").arg(&script_path);
        let messages = output(command, 256 * 1024)?;
        let after = fs::metadata(path).map_err(|e| e.to_string())?.len();
        Ok(format!(
            "VHDX file length: {before} → {after} bytes\n{}",
            String::from_utf8_lossy(&messages)
        ))
    })();
    let _ = fs::remove_file(script_path);
    result
}

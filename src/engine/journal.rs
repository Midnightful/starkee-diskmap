use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, GENERIC_READ, HANDLE},
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::{
            IO::DeviceIoControl,
            Ioctl::{
                FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_USN_JOURNAL, READ_USN_JOURNAL_DATA_V0,
                USN_JOURNAL_DATA_V0,
            },
        },
    },
    core::PCWSTR,
};

pub struct Record {
    pub reference: u64,
    pub parent: u64,
    pub reason: u32,
    pub name: Vec<u16>,
}

pub struct Batch {
    pub count: usize,
    pub names: Vec<String>,
    pub records: Vec<Record>,
}
pub struct Watch {
    pub updates: Receiver<Result<Batch, String>>,
    stop: Arc<AtomicBool>,
}
impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
struct Volume(HANDLE);
impl Drop for Volume {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub fn start(path: &Path) -> Result<Watch, String> {
    let path = path.to_string_lossy();
    let bytes = path.as_bytes();
    if bytes.len() != 3 || !bytes[0].is_ascii_alphabetic() || &bytes[1..] != b":\\" {
        return Err("USN monitoring requires an NTFS drive root.".into());
    }
    let device: Vec<_> = format!(r"\\.\{}:", char::from(bytes[0]))
        .encode_utf16()
        .chain([0])
        .collect();
    let (send, updates) = mpsc::sync_channel(4);
    let stop = Arc::new(AtomicBool::new(false));
    let cancel = Arc::clone(&stop);
    std::thread::spawn(move || {
        let result = (|| {
            let volume = Volume(
                unsafe {
                    CreateFileW(
                        PCWSTR(device.as_ptr()),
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
            let mut journal = USN_JOURNAL_DATA_V0::default();
            let mut returned = 0;
            unsafe {
                DeviceIoControl(
                    volume.0,
                    FSCTL_QUERY_USN_JOURNAL,
                    None,
                    0,
                    Some((&mut journal as *mut USN_JOURNAL_DATA_V0).cast()),
                    size_of::<USN_JOURNAL_DATA_V0>() as u32,
                    Some(&mut returned),
                    None,
                )
            }
            .map_err(|e| e.to_string())?;
            if (returned as usize) < size_of::<USN_JOURNAL_DATA_V0>() {
                return Err("Incomplete journal header".into());
            }
            let mut request = READ_USN_JOURNAL_DATA_V0 {
                StartUsn: journal.NextUsn,
                UsnJournalID: journal.UsnJournalID,
                ReasonMask: 0x0001_BF77,
                ..Default::default()
            };
            let mut buffer = vec![0u8; 64 * 1024];
            while !cancel.load(Ordering::Relaxed) {
                unsafe {
                    DeviceIoControl(
                        volume.0,
                        FSCTL_READ_USN_JOURNAL,
                        Some((&request as *const READ_USN_JOURNAL_DATA_V0).cast()),
                        size_of::<READ_USN_JOURNAL_DATA_V0>() as u32,
                        Some(buffer.as_mut_ptr().cast()),
                        buffer.len() as u32,
                        Some(&mut returned),
                        None,
                    )
                }
                .map_err(|e| e.to_string())?;
                let data = buffer
                    .get(..returned as usize)
                    .ok_or("Invalid journal size")?;
                let next = i64::from_le_bytes(
                    data.get(..8)
                        .ok_or("Missing USN cursor")?
                        .try_into()
                        .unwrap(),
                );
                let batch = parse_records(&data[8..])?;
                if batch.count != 0 {
                    match send.try_send(Ok(batch)) {
                        Ok(()) => {}
                        Err(mpsc::TrySendError::Disconnected(_)) => return Ok(()),
                        Err(mpsc::TrySendError::Full(_)) => {
                            std::thread::sleep(Duration::from_millis(100));
                            continue;
                        }
                    }
                }
                request.StartUsn = next;
                if returned <= 8 {
                    std::thread::sleep(Duration::from_millis(450));
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            let _ = send.send(Err(error));
        }
    });
    Ok(Watch { updates, stop })
}

fn parse_records(mut data: &[u8]) -> Result<Batch, String> {
    let mut batch = Batch {
        count: 0,
        names: Vec::new(),
        records: Vec::new(),
    };
    while !data.is_empty() {
        let length = u32::from_le_bytes(
            data.get(..4)
                .ok_or("Truncated USN record")?
                .try_into()
                .unwrap(),
        ) as usize;
        let record = data
            .get(..length)
            .filter(|r| r.len() >= 8)
            .ok_or("Invalid USN record length")?;
        let version = u16::from_le_bytes(record[4..6].try_into().unwrap());
        batch.count += 1;
        if version == 2 && length >= 60 {
            let id = u64::from_le_bytes(record[8..16].try_into().unwrap());
            let reason = u32::from_le_bytes(record[40..44].try_into().unwrap());
            let size = u16::from_le_bytes(record[56..58].try_into().unwrap()) as usize;
            let offset = u16::from_le_bytes(record[58..60].try_into().unwrap()) as usize;
            if let Some(name) = record.get(offset..offset + size).filter(|_| size % 2 == 0) {
                let name: Vec<_> = name
                    .chunks_exact(2)
                    .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                    .collect();
                if batch.names.len() < 12 {
                    batch.names.push(String::from_utf16_lossy(&name));
                }
                let parent = u64::from_le_bytes(record[16..24].try_into().unwrap());
                batch.records.push(Record {
                    reference: id,
                    parent,
                    reason,
                    name,
                });
            }
        }
        data = &data[length..];
    }
    Ok(batch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v2_record_keeps_file_and_parent_references() {
        let mut record = vec![0u8; 64];
        record[..4].copy_from_slice(&64u32.to_le_bytes());
        record[4..6].copy_from_slice(&2u16.to_le_bytes());
        record[8..16].copy_from_slice(&123u64.to_le_bytes());
        record[16..24].copy_from_slice(&45u64.to_le_bytes());
        record[40..44].copy_from_slice(&0x100u32.to_le_bytes());
        record[56..58].copy_from_slice(&4u16.to_le_bytes());
        record[58..60].copy_from_slice(&60u16.to_le_bytes());
        record[60..64].copy_from_slice(&[65, 0, 66, 0]);
        let batch = parse_records(&record).unwrap();
        assert_eq!(batch.names, ["AB"]);
        assert_eq!(
            (batch.records[0].reference, batch.records[0].parent),
            (123, 45)
        );
        assert!(parse_records(&record[..61]).is_err());
    }
}

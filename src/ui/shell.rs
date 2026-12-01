use std::{os::windows::ffi::OsStrExt, path::Path, ptr};
use windows::{
    Win32::{
        Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives},
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize,
        },
        UI::Shell::{
            Common::ITEMIDLIST, FOF_ALLOWUNDO, FOF_NORECURSEREPARSE, FOFX_RECYCLEONDELETE,
            FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName,
            SHOpenFolderAndSelectItems, SHParseDisplayName,
        },
    },
    core::{Error, PCWSTR, Result},
};

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

pub struct Drive {
    pub root: String,
    pub total: u64,
    pub free: u64,
}

pub fn drives() -> Vec<Drive> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26)
        .filter_map(|bit| {
            if mask & (1 << bit) == 0 {
                return None;
            }
            let root = format!("{}:\\", (b'A' + bit as u8) as char);
            let path = wide(Path::new(&root));
            let mut total = 0;
            let mut free = 0;
            // Avoid polling disconnected network drives and removable media on the UI thread.
            if unsafe { GetDriveTypeW(PCWSTR(path.as_ptr())) } == 3 {
                let _ = unsafe {
                    GetDiskFreeSpaceExW(
                        PCWSTR(path.as_ptr()),
                        None,
                        Some(&mut total),
                        Some(&mut free),
                    )
                };
            }
            Some(Drive { root, total, free })
        })
        .collect()
}

struct Apartment;
impl Apartment {
    fn new() -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct Pidl(*mut ITEMIDLIST);
impl Drop for Pidl {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0.cast())) };
    }
}

pub fn reveal(path: &Path) -> Result<()> {
    let _apartment = Apartment::new()?;
    let wide = wide(path);
    let mut pidl = Pidl(ptr::null_mut());
    unsafe {
        SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut pidl.0, 0, None)?;
        SHOpenFolderAndSelectItems(pidl.0, None, 0)
    }
}

pub fn recycle(path: &Path) -> Result<bool> {
    let _apartment = Apartment::new()?;
    let path_utf16 = wide(path);
    unsafe {
        let operation: IFileOperation =
            CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(path_utf16.as_ptr()), None)?;
        operation.SetOperationFlags(FOFX_RECYCLEONDELETE | FOF_ALLOWUNDO | FOF_NORECURSEREPARSE)?;
        operation.DeleteItem(&item, None)?;
        operation.PerformOperations()?;
        if operation.GetAnyOperationsAborted()?.as_bool() {
            return Ok(false);
        }
        match std::fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(error) => Err(Error::from_hresult(windows::core::HRESULT::from_win32(
                error.raw_os_error().unwrap_or(1) as u32,
            ))),
            Ok(_) => Ok(false),
        }
    }
}

pub struct Taskbar {
    interface: windows::Win32::UI::Shell::ITaskbarList3,
    _apartment: Apartment,
    last: Option<i32>,
}

impl Taskbar {
    pub fn new() -> Result<Self> {
        use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
        let apartment = Apartment::new()?;
        let interface: ITaskbarList3 =
            unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)? };
        unsafe {
            interface.HrInit()?;
        }
        Ok(Self {
            interface,
            _apartment: apartment,
            last: None,
        })
    }

    pub fn update(&mut self, frame: &eframe::Frame, busy: bool, errors: bool, skipped: bool) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows::Win32::{
            Foundation::HWND,
            UI::Shell::{TBPF_ERROR, TBPF_INDETERMINATE, TBPF_NOPROGRESS, TBPF_PAUSED},
        };
        let Ok(handle) = frame.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return;
        };
        let state = if busy {
            TBPF_INDETERMINATE
        } else if errors {
            TBPF_ERROR
        } else if skipped {
            TBPF_PAUSED
        } else {
            TBPF_NOPROGRESS
        };
        if self.last == Some(state.0) {
            return;
        }
        let hwnd = HWND(handle.hwnd.get() as *mut _);
        unsafe {
            if (errors || skipped) && !busy {
                let _ = self.interface.SetProgressValue(hwnd, 1, 1);
            }
            if self.interface.SetProgressState(hwnd, state).is_ok() {
                self.last = Some(state.0);
            }
        }
    }
}

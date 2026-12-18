//! User-initiated Windows input. No path or clipboard payload is accepted over IPC.
use super::{Input, MAX_BYTES, MAX_FILES, TOO_MANY};
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::HWND,
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, GetDriveTypeW,
    },
    System::{DataExchange::*, Memory::*},
    UI::{Controls::Dialogs::*, Shell::DragQueryFileW, WindowsAndMessaging::GetForegroundWindow},
};
use windows_sys::w;

const BAD_PICK: &str = "无法读取所选文件，请重新选择";
const BAD_PASTE: &str = "请复制本机 JSON 文件或一份完整的 Codex 认证 JSON 文本";
const LOCAL: &str = "仅支持本地普通文件，不支持网络路径、链接或文件夹";

pub(super) fn open(path: &Path) -> Result<std::fs::File, &'static str> {
    // Reject network paths, device namespaces and alternate data streams before any I/O.
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return Err(LOCAL);
    };
    let Prefix::Disk(drive) = prefix.kind() else {
        return Err(LOCAL);
    };
    if !path.is_absolute()
        || components.any(|c| match c {
            Component::RootDir => false,
            Component::Normal(name) => name.encode_wide().any(|ch| ch == b':' as u16),
            _ => true,
        })
    {
        return Err(LOCAL);
    }
    let root = [drive as u16, 58, 92, 0];
    // DRIVE_REMOVABLE, DRIVE_FIXED or DRIVE_RAMDISK.
    if !matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 6) {
        return Err(LOCAL);
    }
    crate::recovery::checked_path(path).map_err(|_| LOCAL)?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| "无法打开文件，请检查权限")?;
    let metadata = file.metadata().map_err(|_| BAD_PICK)?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(LOCAL);
    }
    crate::auth_file::check_links(&file).map_err(|_| LOCAL)?;
    Ok(file)
}

// A single pick yields a full path. A multi-select yields directory\0name\0name\0\0.
fn selected(buffer: &[u16]) -> Result<Vec<PathBuf>, String> {
    let mut parts = buffer
        .split(|&v| v == 0)
        .take_while(|v| !v.is_empty())
        .map(OsString::from_wide);
    let root = PathBuf::from(parts.next().ok_or(BAD_PICK)?);
    let mut paths = Vec::new();
    for name in parts {
        if paths.len() >= MAX_FILES {
            return Err(TOO_MANY.into());
        }
        if Path::new(&name).file_name() != Some(name.as_os_str()) {
            return Err(BAD_PICK.into());
        }
        paths.push(root.join(name));
    }
    if paths.is_empty() {
        paths.push(root);
    }
    Ok(paths)
}

pub(super) fn choose(owner: HWND) -> Result<Option<Input>, String> {
    let mut buf = vec![0u16; 65536];
    let mut options = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrTitle: w!("选择自己的 Codex 认证备份（支持多选）"),
        lpstrFilter: w!("JSON 文件 (*.json)\0*.json\0"),
        nFilterIndex: 1,
        lpstrFile: buf.as_mut_ptr(),
        nMaxFile: buf.len() as u32,
        Flags: OFN_EXPLORER
            | OFN_ALLOWMULTISELECT
            | OFN_FILEMUSTEXIST
            | OFN_NOCHANGEDIR
            | OFN_HIDEREADONLY
            | OFN_DONTADDTORECENT
            | OFN_NODEREFERENCELINKS,
        ..Default::default()
    };
    if unsafe { GetOpenFileNameW(&mut options) } == 0 {
        return match unsafe { CommDlgExtendedError() } {
            0 => Ok(None),
            FNERR_BUFFERTOOSMALL => Err("所选路径过长，请分批选择".into()),
            _ => Err(BAD_PICK.into()),
        };
    }
    selected(&buf).map(|paths| Some(Input::Files(paths)))
}

struct Clipboard;
impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

fn text_input(units: &[u16]) -> Result<Input, String> {
    let end = units.iter().position(|&ch| ch == 0).ok_or(BAD_PASTE)?;
    let text = String::from_utf16(&units[..end]).map_err(|_| BAD_PASTE)?;
    if text.len() > MAX_BYTES {
        return Err(super::TOO_BIG.into());
    }
    Ok(Input::Text(text.into_bytes()))
}

// The clipboard stays open for the lifetime of the supplied CF_HDROP handle.
unsafe fn read_drop(handle: windows_sys::Win32::UI::Shell::HDROP) -> Result<Input, String> {
    unsafe {
        let count = DragQueryFileW(handle, u32::MAX, null_mut(), 0);
        if count == 0 {
            return Err(BAD_PASTE.into());
        }
        if count as usize > MAX_FILES {
            return Err(TOO_MANY.into());
        }
        let mut paths = Vec::new();
        for i in 0..count {
            let len = DragQueryFileW(handle, i, null_mut(), 0);
            if !(1..=32767).contains(&len) {
                return Err(BAD_PASTE.into());
            }
            let mut buf = vec![0u16; len as usize + 1];
            if DragQueryFileW(handle, i, buf.as_mut_ptr(), len + 1) != len {
                return Err(BAD_PASTE.into());
            }
            paths.push(PathBuf::from(OsString::from_wide(&buf[..len as usize])));
        }
        Ok(Input::Files(paths))
    }
}

// Called only on an explicit paste while the import window is in front. Prefer
// CF_HDROP when Explorer supplies both paths and a text representation.
pub(super) fn paste(owner: HWND) -> Result<Input, String> {
    const CF_HDROP: u32 = 15;
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        if owner.is_null() || GetForegroundWindow() != owner {
            return Err("请在导入窗口中粘贴".into());
        }
        if OpenClipboard(owner) == 0 {
            return Err("剪贴板正被占用，请重试".into());
        }
        let _clipboard = Clipboard;
        if IsClipboardFormatAvailable(CF_HDROP) != 0 {
            let handle = GetClipboardData(CF_HDROP);
            if handle.is_null() {
                return Err(BAD_PASTE.into());
            }
            return read_drop(handle);
        }
        if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 {
            return Err(BAD_PASTE.into());
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        if handle.is_null() {
            return Err(BAD_PASTE.into());
        }
        let size = GlobalSize(handle) / 2;
        if size > MAX_BYTES + 32 {
            return Err(super::TOO_BIG.into());
        }
        let memory = GlobalLock(handle).cast::<u16>();
        if memory.is_null() {
            return Err(BAD_PASTE.into());
        }
        let result = text_input(std::slice::from_raw_parts(memory, size));
        GlobalUnlock(handle);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn wide(v: &str) -> Vec<u16> {
        v.encode_utf16().collect()
    }
    #[test]
    fn windows_picker_handles_unicode_single_and_multi() {
        let first = PathBuf::from(r"C:\本机 备份\一.json");
        assert_eq!(
            selected(&wide("C:\\本机 备份\\一.json\0\0")).unwrap(),
            std::slice::from_ref(&first)
        );
        assert_eq!(
            selected(&wide("C:\\本机 备份\0一.json\0二.json\0\0")).unwrap(),
            [first, PathBuf::from(r"C:\本机 备份\二.json")]
        );
        assert!(selected(&wide("C:\\本机\0..\\extra.json\0\0")).is_err());
    }
    #[test]
    fn pasted_text_is_bounded_and_terminated() {
        let Input::Text(data) = text_input(&wide("{\"备注\":\"甲\"}\0尾部")).unwrap() else {
            panic!()
        };
        assert_eq!(data, "{\"备注\":\"甲\"}".as_bytes());
        assert!(text_input(&[0xd800, 0]).is_err());
        assert!(text_input(&[123]).is_err());
    }
    #[test]
    fn explorer_drop_reads_both_files_without_accessing_the_clipboard() {
        use windows_sys::Win32::{Foundation::GlobalFree, UI::Shell::DROPFILES};
        let names = wide("C:\\备份\\1.json\0C:\\备份\\2.json\0\0");
        let header = std::mem::size_of::<DROPFILES>();
        let result = unsafe {
            let handle = GlobalAlloc(GHND, header + names.len() * 2);
            assert!(!handle.is_null());
            let data = GlobalLock(handle).cast::<u8>();
            assert!(!data.is_null());
            data.cast::<DROPFILES>().write(DROPFILES {
                pFiles: header as u32,
                fWide: 1,
                ..Default::default()
            });
            std::ptr::copy_nonoverlapping(
                names.as_ptr(),
                data.add(header).cast::<u16>(),
                names.len(),
            );
            GlobalUnlock(handle);
            let parsed = read_drop(handle);
            GlobalFree(handle);
            parsed
        };
        let Input::Files(list) = result.unwrap() else {
            panic!()
        };
        assert_eq!(
            list,
            [
                PathBuf::from(r"C:\备份\1.json"),
                PathBuf::from(r"C:\备份\2.json")
            ]
        );
    }

    #[test]
    fn only_local_paths() {
        for bad in [
            r"\\remote\folder\demo.json",
            r"\\.\pipe\demo.json",
            r"C:\x:y.json",
            r"..\x.json",
        ] {
            assert_eq!(open(Path::new(bad)).unwrap_err(), LOCAL);
        }
    }
}

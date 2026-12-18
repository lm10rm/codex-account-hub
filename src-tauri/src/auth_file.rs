use std::fs::{File, OpenOptions};
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use std::path::Path;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
    SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SE_DACL_PROTECTED, SECURITY_ATTRIBUTES,
    SetSecurityDescriptorControl,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle, READ_CONTROL,
};

struct Descriptor(PSECURITY_DESCRIPTOR);
impl Drop for Descriptor {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

pub fn check_links(file: &File) -> Result<(), String> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
        || info.nNumberOfLinks != 1
    {
        return Err("认证文件包含硬链接或无法核验链接，已停止处理".into());
    }
    Ok(())
}

// Delete only the file handle we verified. Denying concurrent write/delete also
// prevents a same-path replacement between the final read and disposition.
pub fn remove_verified(path: &Path, expected: &[u8]) -> Result<(), String> {
    use std::io::Read;
    use windows_sys::Win32::Foundation::GENERIC_READ;
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT, FileDispositionInfo,
        SetFileInformationByHandle,
    };
    let mut file = OpenOptions::new()
        .access_mode(GENERIC_READ | DELETE)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| "认证文件正被占用或已更改，请稍后重试")?;
    check_links(&file)?;
    let mut current = Vec::new();
    file.read_to_end(&mut current)
        .map_err(|_| "无法核验当前认证文件")?;
    if current != expected {
        return Err("当前登录已变化，未退出".into());
    }
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            std::ptr::from_ref(&disposition).cast(),
            std::mem::size_of_val(&disposition) as u32,
        )
    } == 0
    {
        return Err("无法清除本机登录，已保留加密授权".into());
    }
    Ok(())
}

// Set the DACL at creation, before writing any plaintext. Avoid inheriting a broader ACL.
pub fn create_temp(target: &Path, temp: &Path) -> Result<File, String> {
    let mut descriptor = Descriptor(null_mut());
    match OpenOptions::new().access_mode(READ_CONTROL).open(target) {
        Ok(existing) => {
            check_links(&existing)?;
            let result = unsafe {
                GetSecurityInfo(
                    existing.as_raw_handle(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &mut descriptor.0,
                )
            };
            if result != 0
                || descriptor.0.is_null()
                || unsafe {
                    SetSecurityDescriptorControl(descriptor.0, SE_DACL_PROTECTED, SE_DACL_PROTECTED)
                } == 0
            {
                return Err("无法保留原认证文件的 Windows 权限".into());
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            // Owner Rights + Local System. No access inherited from parent directories.
            let policy: Vec<u16> = "D:P(A;;FA;;;OW)(A;;FA;;;SY)\0".encode_utf16().collect();
            if unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    policy.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor.0,
                    null_mut(),
                )
            } == 0
            {
                return Err("无法创建私有认证文件权限".into());
            }
        }
        Err(_) => return Err("无法读取原认证文件权限".into()),
    }
    let security = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    use std::os::windows::{ffi::OsStrExt, io::FromRawHandle};
    use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL};
    let name: Vec<u16> = temp.as_os_str().encode_wide().chain(Some(0)).collect();
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            0,
            &security,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(format!(
            "无法创建私有认证临时文件：{}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(unsafe { File::from_raw_handle(handle) })
}

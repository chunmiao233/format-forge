use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rfd::FileDialog;

pub const DRIVE_UNKNOWN: u32 = 0;
pub const DRIVE_NO_ROOT_DIR: u32 = 1;
pub const DRIVE_REMOVABLE: u32 = 2;
pub const DRIVE_FIXED: u32 = 3;
pub const DRIVE_REMOTE: u32 = 4;
pub const DRIVE_CDROM: u32 = 5;
pub const DRIVE_RAMDISK: u32 = 6;

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
const SW_SHOWNORMAL: i32 = 1;
const MB_OK: u32 = 0x0000_0000;
const MB_ICONERROR: u32 = 0x0000_0010;
const MB_SETFOREGROUND: u32 = 0x0001_0000;

#[derive(Debug)]
pub enum NativeError {
    InvalidInput,
    InvalidPath,
    NonUnicode,
    EmbeddedNul,
    RemoteDrive,
    DriveUnavailable,
    NotRealDirectory,
    ShellExecute(usize),
    MessageBox,
    Unsupported,
    Io(io::Error),
}

impl fmt::Display for NativeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput => formatter.write_str("invalid native input"),
            Self::InvalidPath => formatter.write_str("invalid local drive path"),
            Self::NonUnicode => formatter.write_str("path is not valid Unicode"),
            Self::EmbeddedNul => formatter.write_str("value contains a NUL character"),
            Self::RemoteDrive => formatter.write_str("remote drive is not allowed"),
            Self::DriveUnavailable => formatter.write_str("drive is unavailable"),
            Self::NotRealDirectory => formatter.write_str("path is not a real directory"),
            Self::ShellExecute(code) => write!(formatter, "ShellExecuteW failed ({code})"),
            Self::MessageBox => formatter.write_str("MessageBoxW failed"),
            Self::Unsupported => formatter.write_str("native operation is unsupported"),
            Self::Io(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for NativeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for NativeError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

fn check_no_nul(value: &str) -> Result<(), NativeError> {
    if value.as_bytes().contains(&0) {
        Err(NativeError::EmbeddedNul)
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn wide(value: &str) -> Result<Vec<u16>, NativeError> {
    check_no_nul(value)?;
    let mut units: Vec<u16> = value.encode_utf16().collect();
    units.push(0);
    Ok(units)
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetDriveTypeW(root_path_name: *const u16) -> u32;
}

#[cfg(windows)]
#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteW(
        hwnd: *mut std::ffi::c_void,
        operation: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show_command: i32,
    ) -> *mut std::ffi::c_void;
}

#[cfg(windows)]
#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxW(
        hwnd: *mut std::ffi::c_void,
        text: *const u16,
        caption: *const u16,
        box_type: u32,
    ) -> i32;
}

#[cfg(windows)]
fn drive_root(path: &Path) -> Result<String, NativeError> {
    let text = path.to_str().ok_or(NativeError::NonUnicode)?;
    check_no_nul(text)?;
    let bytes = text.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || !(bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return Err(NativeError::InvalidPath);
    }
    let letter = (bytes[0] as char).to_ascii_uppercase();
    Ok(format!("{letter}:\\"))
}

#[cfg(windows)]
pub fn get_drive_type(path: &Path) -> Result<u32, NativeError> {
    let root = drive_root(path)?;
    let root_wide = wide(&root)?;
    Ok(unsafe { GetDriveTypeW(root_wide.as_ptr()) })
}

#[cfg(not(windows))]
pub fn get_drive_type(_path: &Path) -> Result<u32, NativeError> {
    Err(NativeError::Unsupported)
}

pub fn is_local_drive_type(drive_type: u32) -> bool {
    drive_type == DRIVE_FIXED
        || drive_type == DRIVE_REMOVABLE
        || drive_type == DRIVE_CDROM
        || drive_type == DRIVE_RAMDISK
}

pub fn is_local_drive(path: &Path) -> Result<bool, NativeError> {
    Ok(is_local_drive_type(get_drive_type(path)?))
}

pub fn is_remote_drive(path: &Path) -> Result<bool, NativeError> {
    Ok(get_drive_type(path)? == DRIVE_REMOTE)
}

pub fn ensure_local_drive(path: &Path) -> Result<(), NativeError> {
    let drive_type = get_drive_type(path)?;
    if drive_type == DRIVE_REMOTE {
        return Err(NativeError::RemoteDrive);
    }
    if !is_local_drive_type(drive_type) {
        return Err(NativeError::DriveUnavailable);
    }
    Ok(())
}

#[cfg(windows)]
fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;

    metadata.file_type().is_symlink()
        || (metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

pub fn validate_local_directory(path: &Path) -> Result<(), NativeError> {
    let text = path.to_str().ok_or(NativeError::NonUnicode)?;
    check_no_nul(text)?;
    ensure_local_drive(path)?;
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || is_reparse_point(&metadata) {
        return Err(NativeError::NotRealDirectory);
    }
    Ok(())
}

pub fn pick_files<E: AsRef<str>>(
    title: &str,
    filter_label: &str,
    extensions: &[E],
) -> Result<Option<Vec<PathBuf>>, NativeError> {
    check_no_nul(title)?;
    check_no_nul(filter_label)?;
    if title.is_empty() || filter_label.is_empty() {
        return Err(NativeError::InvalidInput);
    }

    let mut normalized: Vec<&str> = Vec::with_capacity(extensions.len());
    for extension in extensions {
        let raw = extension.as_ref();
        let value = raw.strip_prefix('.').unwrap_or(raw);
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err(NativeError::InvalidInput);
        }
        normalized.push(value);
    }
    if normalized.is_empty() {
        return Err(NativeError::InvalidInput);
    }

    let dialog = FileDialog::new()
        .set_title(title)
        .add_filter(filter_label, &normalized);
    Ok(dialog.pick_files())
}

pub fn pick_directory(title: &str) -> Result<Option<PathBuf>, NativeError> {
    check_no_nul(title)?;
    if title.is_empty() {
        return Err(NativeError::InvalidInput);
    }
    let selected = FileDialog::new().set_title(title).pick_folder();
    match selected {
        None => Ok(None),
        Some(path) => {
            validate_local_directory(&path)?;
            Ok(Some(path))
        }
    }
}

#[cfg(windows)]
pub fn open_directory(path: &Path) -> Result<(), NativeError> {
    validate_local_directory(path)?;
    let path_text = path.to_str().ok_or(NativeError::NonUnicode)?;
    let operation = wide("open")?;
    let target = wide(path_text)?;
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = result as usize;
    if code > 32 {
        Ok(())
    } else {
        Err(NativeError::ShellExecute(code))
    }
}

#[cfg(not(windows))]
pub fn open_directory(_path: &Path) -> Result<(), NativeError> {
    Err(NativeError::Unsupported)
}

#[cfg(windows)]
pub fn message_box_error(caption: &str, text: &str) -> Result<(), NativeError> {
    let caption_wide = wide(caption)?;
    let text_wide = wide(text)?;
    let box_type = MB_OK | MB_ICONERROR | MB_SETFOREGROUND;
    let result = unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text_wide.as_ptr(),
            caption_wide.as_ptr(),
            box_type,
        )
    };
    if result == 0 {
        Err(NativeError::MessageBox)
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
pub fn message_box_error(_caption: &str, _text: &str) -> Result<(), NativeError> {
    Err(NativeError::Unsupported)
}

pub fn show_startup_failure(caption: &str, message: &str) -> Result<(), NativeError> {
    message_box_error(caption, message)
}

pub fn show_webview_startup_failure(caption: &str, message: &str) -> Result<(), NativeError> {
    show_startup_failure(caption, message)
}

//! Platform-specific filesystem, path, identity, and permission helpers.
//!
//! All link/reparse-point checks, hard-link identity checks, local-path
//! restrictions, exclusive creation, and private permission handling live
//! here so callers do not depend on platform-specific details.

use std::ffi::OsStr;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
#[cfg(windows)]
use std::os::windows::io::AsRawHandle;

#[cfg(not(any(unix, windows)))]
compile_error!("format-forge supports only Unix and Windows targets");

/// Exact mode required for the private engine directory and executable on Unix.
pub const PRIVATE_MODE: u32 = 0o700;

/// The kind of a path entry inspected without following a final link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PathEntryKind {
    RegularFile,
    Directory,
    LinkOrReparse,
    Special,
}

impl PathEntryKind {
    #[must_use]
    pub const fn is_link_or_reparse(self) -> bool {
        matches!(self, Self::LinkOrReparse)
    }

    #[must_use]
    pub const fn is_special(self) -> bool {
        matches!(self, Self::Special)
    }
}

/// The accepted kinds for an input root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RootKind {
    File,
    Directory,
}

/// Stable identity of a filesystem object, suitable for hard-link comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    volume: u64,
    index: u64,
}

impl FileIdentity {
    #[must_use]
    pub const fn volume(self) -> u64 {
        self.volume
    }

    #[must_use]
    pub const fn index(self) -> u64 {
        self.index
    }
}

fn invalid_input(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn path_type_error(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn already_exists_error(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, message.into())
}

/// Returns whether the path is exactly the conventional stdin/stdout marker `-`.
#[must_use]
pub fn is_dash_path(path: &Path) -> bool {
    path.as_os_str() == OsStr::new("-")
}

/// Returns whether an `OsStr` contains an interior NUL code unit.
#[cfg(unix)]
fn os_str_contains_nul(value: &OsStr) -> bool {
    value.as_bytes().contains(&0)
}

/// Returns whether an `OsStr` contains an interior NUL code unit.
#[cfg(windows)]
fn os_str_contains_nul(value: &OsStr) -> bool {
    value.encode_wide().any(|unit| unit == 0)
}

/// Returns whether a path contains an interior NUL code unit.
#[must_use]
pub fn path_contains_nul(path: &Path) -> bool {
    os_str_contains_nul(path.as_os_str())
}

/// Returns whether the complete path is valid UTF-8.
#[must_use]
pub fn is_utf8_path(path: &Path) -> bool {
    path.to_str().is_some()
}

/// Detects common URL/URI spellings while leaving Windows drive paths alone.
fn looks_like_url(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return false;
    }

    let mut index = 1;
    while index < bytes.len()
        && (bytes[index].is_ascii_alphanumeric()
            || matches!(bytes[index], b'+' | b'-' | b'.'))
    {
        index += 1;
    }

    if bytes.get(index) != Some(&b':') {
        return false;
    }

    let scheme = &value[..index];

    if scheme.len() >= 2
        && bytes.get(index + 1) == Some(&b'/')
        && bytes.get(index + 2) == Some(&b'/')
    {
        return true;
    }

    matches!(
        scheme.to_ascii_lowercase().as_str(),
        "file"
            | "http"
            | "https"
            | "ftp"
            | "ftps"
            | "sftp"
            | "ssh"
            | "scp"
            | "smb"
            | "cifs"
            | "afp"
            | "data"
            | "mailto"
            | "urn"
            | "magnet"
            | "ws"
            | "wss"
            | "rtsp"
            | "rtmp"
            | "git"
            | "svn"
            | "telnet"
            | "ldap"
            | "ldaps"
            | "news"
            | "tel"
            | "gopher"
    )
}

#[cfg(unix)]
fn path_uses_unc_or_device_namespace(path: &Path) -> bool {
    let bytes = path.as_os_str().as_bytes();
    bytes.starts_with(b"//") || bytes.starts_with(b"\\\\")
}

#[cfg(windows)]
fn is_windows_separator(byte: u8) -> bool {
    byte == b'/' || byte == b'\\'
}

#[cfg(windows)]
fn path_uses_unc_or_device_namespace(path: &Path) -> bool {
    if let Some(Component::Prefix(prefix)) = path.components().next() {
        match prefix.kind() {
            std::path::Prefix::UNC(..)
            | std::path::Prefix::VerbatimUNC(..)
            | std::path::Prefix::VerbatimDisk(..)
            | std::path::Prefix::Verbatim(..)
            | std::path::Prefix::DeviceNS(..) => return true,
            _ => {}
        }
    }

    if let Some(value) = path.to_str() {
        let bytes = value.as_bytes();
        if bytes.len() >= 2
            && is_windows_separator(bytes[0])
            && is_windows_separator(bytes[1])
        {
            return true;
        }
    }

    false
}

#[cfg(windows)]
fn windows_segment_is_forbidden(segment: &OsStr) -> bool {
    let Some(text) = segment.to_str() else {
        return false;
    };

    if text.is_empty() || text.contains(':') {
        return true;
    }

    // Win32 strips trailing spaces and dots, so such names are ambiguous or
    // cannot name an ordinary local file without a verbatim device prefix.
    if text.ends_with(' ') || text.ends_with('.') {
        return true;
    }

    let stem = text.split('.').next().unwrap_or("").trim_end_matches(' ');
    if stem.is_empty() {
        return true;
    }

    let upper = stem.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }

    if let Some(rest) = upper
        .strip_prefix("COM")
        .or_else(|| upper.strip_prefix("LPT"))
    {
        if rest.len() == 1 {
            let digit = rest.as_bytes()[0];
            if (b'1'..=b'9').contains(&digit) {
                return true;
            }
        }
    }

    false
}

#[cfg(windows)]
fn path_has_windows_reserved_component(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(
            component,
            Component::Normal(segment) if windows_segment_is_forbidden(segment)
        )
    })
}

/// Validates a user-supplied local path argument.
///
/// Rejects empty values, `-`, NULs, URLs, UNC/device namespaces, non-UTF-8
/// arguments, and Windows reserved device names.
pub fn validate_local_argument(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty() {
        return Err(invalid_input("path must not be empty"));
    }

    if is_dash_path(path) {
        return Err(invalid_input("stdin/stdout marker '-' is not allowed"));
    }

    if path_contains_nul(path) {
        return Err(invalid_input("path contains a NUL code unit"));
    }

    if path_uses_unc_or_device_namespace(path) {
        return Err(invalid_input(
            "UNC, verbatim, and device namespace paths are not allowed",
        ));
    }

    let Some(text) = path.to_str() else {
        return Err(invalid_input("path must be valid UTF-8"));
    };

    if looks_like_url(text) {
        return Err(invalid_input("URL/URI inputs are not allowed"));
    }

    #[cfg(windows)]
    if path_has_windows_reserved_component(path) {
        return Err(invalid_input(
            "Windows reserved device names and alternate-data-stream paths are not allowed",
        ));
    }

    Ok(())
}

/// Reconstructs a path from its components, removing trailing separators.
#[must_use]
pub fn strip_trailing_separators(path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for component in path.components() {
        clean.push(component.as_os_str());
    }
    clean
}

/// Returns whether metadata obtained without following the final link denotes a
/// symlink, junction, or any other Windows reparse point.
#[cfg(unix)]
#[must_use]
pub fn is_link_like_metadata(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

/// Returns whether metadata obtained without following the final link denotes a
/// symlink, junction, or any other Windows reparse point.
#[cfg(windows)]
#[must_use]
pub fn is_link_like_metadata(metadata: &Metadata) -> bool {
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    metadata.file_type().is_symlink()
        || (metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

/// Classifies metadata that was obtained without following the final link.
#[must_use]
pub fn classify_metadata(metadata: &Metadata) -> PathEntryKind {
    if is_link_like_metadata(metadata) {
        PathEntryKind::LinkOrReparse
    } else if metadata.is_file() {
        PathEntryKind::RegularFile
    } else if metadata.is_dir() {
        PathEntryKind::Directory
    } else {
        PathEntryKind::Special
    }
}

/// Inspects a path without following its final component.
///
/// Returns `Ok(None)` only when the path does not exist. Dangling symlinks are
/// reported as `LinkOrReparse`, never as missing.
pub fn entry_kind_no_follow(path: &Path) -> io::Result<Option<PathEntryKind>> {
    let clean = strip_trailing_separators(path);
    if clean.as_os_str().is_empty() {
        return Err(invalid_input("path must not be empty"));
    }

    match fs::symlink_metadata(&clean) {
        Ok(metadata) => Ok(Some(classify_metadata(&metadata))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Returns whether any filesystem entry, including a dangling link, occupies the
/// path.
pub fn path_occupied(path: &Path) -> io::Result<bool> {
    Ok(entry_kind_no_follow(path)?.is_some())
}

/// Returns whether the path exists as a real directory, not as a link/junction.
pub fn is_existing_real_directory(path: &Path) -> io::Result<bool> {
    Ok(matches!(
        entry_kind_no_follow(path)?,
        Some(PathEntryKind::Directory)
    ))
}

/// Returns whether the path itself is a link or reparse point. A missing path
/// returns `false`.
pub fn path_is_link_or_reparse(path: &Path) -> io::Result<bool> {
    Ok(matches!(
        entry_kind_no_follow(path)?,
        Some(PathEntryKind::LinkOrReparse)
    ))
}

fn absolute_for_checks(path: &Path) -> io::Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

/// On macOS, `/var`, `/tmp`, and `/etc` are system-owned symlinks to
/// `/private/var`, `/private/tmp`, and `/private/etc`. They are part
/// of the OS layout — the default TMPDIR lives under `/var` — and are
/// not writable by unprivileged users, so they are not treated as
/// link components. Every component below them is still checked
/// normally, and no other platform gets this exemption.
#[cfg(target_os = "macos")]
pub(crate) fn is_macos_system_link(path: &Path) -> bool {
    let Ok(real) = fs::canonicalize(path) else {
        return false;
    };
    matches!(
        (path.to_str(), real.to_str()),
        (Some("/var"), Some("/private/var"))
            | (Some("/tmp"), Some("/private/tmp"))
            | (Some("/etc"), Some("/private/etc"))
    )
}

/// See the macOS variant; other platforms have no system-link exemption.
#[cfg(not(target_os = "macos"))]
pub(crate) fn is_macos_system_link(_path: &Path) -> bool {
    false
}

/// Finds the first existing component that is a symlink, Windows junction, or
/// other reparse point. Missing components are skipped, while later `..`
/// components are resolved lexically so a link before `..` is still reported.
pub fn find_link_component(path: &Path) -> io::Result<Option<PathBuf>> {
    let absolute = absolute_for_checks(path)?;
    let mut current = PathBuf::new();

    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => current.push(prefix.as_os_str()),
            Component::RootDir => current.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = current.pop();
            }
            Component::Normal(segment) => {
                current.push(segment);
                match fs::symlink_metadata(&current) {
                    Ok(metadata) => {
                        if is_link_like_metadata(&metadata)
                            && !is_macos_system_link(&current)
                        {
                            return Ok(Some(current));
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
        }
    }

    Ok(None)
}

/// Rejects a path if any existing component is a link, junction, or reparse
/// point.
pub fn ensure_no_link_components(path: &Path) -> io::Result<()> {
    if let Some(found) = find_link_component(path)? {
        return Err(path_type_error(format!(
            "path traverses a link or reparse point: {}",
            found.display()
        )));
    }
    Ok(())
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();

    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = normalized.pop();
            }
            Component::Normal(segment) => normalized.push(segment),
        }
    }

    normalized
}

/// Makes a path absolute and normalizes `.` and `..` lexically without
/// resolving links.
pub fn absolute_normalized(path: &Path) -> io::Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    Ok(lexical_normalize(&absolute))
}

/// Resolves a path for overlap comparison.
///
/// The longest existing ancestor is canonicalized to its real location and the
/// remaining path is appended and normalized lexically. This allows comparison
/// even when the final output directory does not exist yet.
pub fn resolve_for_comparison(path: &Path) -> io::Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };

    for ancestor in absolute.ancestors() {
        match fs::canonicalize(ancestor) {
            Ok(real_ancestor) => {
                let remainder = absolute.strip_prefix(ancestor).map_err(|_| {
                    invalid_input("failed to split a path against its existing ancestor")
                })?;
                let combined = if remainder.as_os_str().is_empty() {
                    real_ancestor
                } else {
                    real_ancestor.join(remainder)
                };
                return Ok(lexical_normalize(&combined));
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                continue;
            }
            Err(error) => return Err(error),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "path has no existing ancestor",
    ))
}

#[cfg(windows)]
fn component_eq(left: &OsStr, right: &OsStr) -> bool {
    match (left.to_str(), right.to_str()) {
        (Some(left), Some(right)) => left.to_lowercase() == right.to_lowercase(),
        _ => left == right,
    }
}

#[cfg(not(windows))]
fn component_eq(left: &OsStr, right: &OsStr) -> bool {
    left == right
}

/// Compares already-resolved paths component by component.
///
/// Returns true when the ancestor path is the same as, or contains, the
/// descendant path.
#[must_use]
pub fn path_is_same_or_ancestor(ancestor: &Path, descendant: &Path) -> bool {
    let mut ancestor_components = ancestor.components();
    let mut descendant_components = descendant.components();

    loop {
        match ancestor_components.next() {
            None => return true,
            Some(ancestor_component) => match descendant_components.next() {
                None => return false,
                Some(descendant_component) => {
                    if !component_eq(
                        ancestor_component.as_os_str(),
                        descendant_component.as_os_str(),
                    ) {
                        return false;
                    }
                }
            },
        }
    }
}

/// Returns whether two roots are equal or one contains the other, after
/// resolving the longest existing ancestor of each.
pub fn paths_overlap(first: &Path, second: &Path) -> io::Result<bool> {
    let first = resolve_for_comparison(first)?;
    let second = resolve_for_comparison(second)?;
    Ok(path_is_same_or_ancestor(&first, &second)
        || path_is_same_or_ancestor(&second, &first))
}

/// Validates and classifies an input root argument.
///
/// The final path component must not be a link or reparse point, and the root
/// must be readable.
pub fn validate_input_root(path: &Path) -> io::Result<RootKind> {
    validate_local_argument(path)?;
    let clean = strip_trailing_separators(path);
    let metadata = fs::symlink_metadata(&clean)?;

    match classify_metadata(&metadata) {
        PathEntryKind::RegularFile => {
            File::open(&clean)?;
            Ok(RootKind::File)
        }
        PathEntryKind::Directory => {
            drop(fs::read_dir(&clean)?);
            // Check search/traversal access as well as listing access.
            drop(fs::metadata(clean.join("."))?);
            Ok(RootKind::Directory)
        }
        PathEntryKind::LinkOrReparse => Err(invalid_input(
            "input root itself must not be a link or reparse point",
        )),
        PathEntryKind::Special => Err(invalid_input(
            "input root must be a regular file or directory",
        )),
    }
}

/// Returns the parent directory used for a target path, or `.` when the target
/// has no explicit parent component.
#[must_use]
pub fn target_parent(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// Ensures an existing directory target is a real directory, or is absent.
pub fn ensure_directory_target_safe(path: &Path) -> io::Result<()> {
    ensure_no_link_components(path)?;

    match entry_kind_no_follow(path)? {
        None | Some(PathEntryKind::Directory) => Ok(()),
        Some(PathEntryKind::LinkOrReparse) => Err(path_type_error(format!(
            "target directory must not be a link or reparse point: {}",
            path.display()
        ))),
        Some(_) => Err(already_exists_error(format!(
            "target directory path exists as a non-directory: {}",
            path.display()
        ))),
    }
}

/// Ensures the parent of a target entry is safe to traverse and either is an
/// existing real directory or can be created.
///
/// The final target itself is deliberately not inspected here, so callers can
/// apply occupancy/`EXISTS` semantics to it.
pub fn ensure_target_parent_safe(path: &Path) -> io::Result<()> {
    ensure_directory_target_safe(target_parent(path))
}

/// Alias with file-target-oriented naming.
pub fn ensure_file_parent_safe(path: &Path) -> io::Result<()> {
    ensure_target_parent_safe(path)
}

/// Ensures a file target's parent chain is safe and the target itself is not an
/// existing real directory. Existing files or links are left for the
/// no-clobber/`EXISTS` check.
pub fn ensure_file_target_safe(path: &Path) -> io::Result<()> {
    ensure_target_parent_safe(path)?;

    if is_existing_real_directory(path)? {
        return Err(path_type_error(format!(
            "existing real directory cannot be used as a file target: {}",
            path.display()
        )));
    }

    Ok(())
}

/// Validates an output directory root argument.
///
/// The root must be absent or an existing real directory, and no existing
/// component may be a link or Windows reparse point.
pub fn validate_output_directory_root(path: &Path) -> io::Result<()> {
    validate_local_argument(path)?;
    ensure_directory_target_safe(path)
}

/// Validates a single output file target argument.
///
/// The parent chain must be safe, and an existing real directory at the target
/// itself is rejected. Existing regular files/links are later handled as
/// occupied targets.
pub fn validate_output_file_target(path: &Path) -> io::Result<()> {
    validate_local_argument(path)?;
    ensure_file_target_safe(path)
}

/// Creates missing directories without traversing a link or junction at any
/// component. Existing components must be real directories.
pub fn create_dir_all_safe(path: &Path) -> io::Result<()> {
    ensure_no_link_components(path)?;
    let normalized = absolute_normalized(path)?;
    let mut current = PathBuf::new();

    for component in normalized.components() {
        match component {
            Component::Prefix(prefix) => current.push(prefix.as_os_str()),
            Component::RootDir => current.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = current.pop();
            }
            Component::Normal(segment) => {
                current.push(segment);

                match fs::symlink_metadata(&current) {
                    Ok(metadata) => {
                        let link_like = is_link_like_metadata(&metadata);
                        if link_like && !is_macos_system_link(&current) {
                            return Err(path_type_error(format!(
                                "path traverses a link or reparse point: {}",
                                current.display()
                            )));
                        }
                        // An exempted macOS system link points at a
                        // directory by OS construction, but its own
                        // metadata reports the link itself; judge
                        // directory-ness through the followed metadata.
                        let is_dir = if link_like {
                            fs::metadata(&current).is_ok_and(|m| m.is_dir())
                        } else {
                            metadata.is_dir()
                        };
                        if !is_dir {
                            return Err(already_exists_error(format!(
                                "path component exists and is not a directory: {}",
                                current.display()
                            )));
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        match fs::create_dir(&current) {
                            Ok(()) => {}
                            Err(create_error)
                                if create_error.kind() == io::ErrorKind::AlreadyExists =>
                            {
                                let metadata = fs::symlink_metadata(&current)?;
                                let link_like = is_link_like_metadata(&metadata);
                                if link_like && !is_macos_system_link(&current) {
                                    return Err(path_type_error(format!(
                                        "path traverses a link or reparse point: {}",
                                        current.display()
                                    )));
                                }
                                let is_dir = if link_like {
                                    fs::metadata(&current).is_ok_and(|m| m.is_dir())
                                } else {
                                    metadata.is_dir()
                                };
                                if !is_dir {
                                    return Err(already_exists_error(format!(
                                        "path component exists and is not a directory: {}",
                                        current.display()
                                    )));
                                }
                            }
                            Err(create_error) => return Err(create_error),
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }

    Ok(())
}

/// Creates all missing parents of a target file safely.
pub fn create_parent_dirs_safe(target: &Path) -> io::Result<()> {
    create_dir_all_safe(target_parent(target))
}

/// Atomically creates one directory, failing with `AlreadyExists` if anything
/// already occupies that path.
pub fn create_dir_exclusive(path: &Path) -> io::Result<()> {
    let clean = strip_trailing_separators(path);
    if clean.as_os_str().is_empty() {
        return Err(invalid_input("directory path must not be empty"));
    }
    fs::create_dir(clean)
}

/// Opens a new regular file exclusively; an existing entry, including a
/// dangling symlink, fails with `AlreadyExists`.
pub fn open_new_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// Exclusively creates a new private executable file.
///
/// On Unix, both the creation mode and the final mode are forced to `0700` so
/// the process umask cannot weaken the required permissions.
pub fn open_new_private_executable_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);

    #[cfg(unix)]
    options.mode(PRIVATE_MODE);

    let file = options.open(path)?;

    #[cfg(unix)]
    if let Err(error) = file.set_permissions(fs::Permissions::from_mode(PRIVATE_MODE)) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error);
    }

    Ok(file)
}

/// Sets private-directory permissions (`0700` on Unix; no-op elsewhere).
#[cfg(unix)]
pub fn set_private_directory_permissions(path: &Path) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(PRIVATE_MODE))
}

/// Sets private-directory permissions (`0700` on Unix; no-op elsewhere).
#[cfg(not(unix))]
pub fn set_private_directory_permissions(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Sets private-executable permissions (`0700` on Unix; no-op elsewhere).
#[cfg(unix)]
pub fn set_private_executable_permissions(path: &Path) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(PRIVATE_MODE))
}

/// Sets private-executable permissions (`0700` on Unix; no-op elsewhere).
#[cfg(not(unix))]
pub fn set_private_executable_permissions(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Exclusively writes a new private executable file, flushes and closes it,
/// then applies the final private permissions.
pub fn write_new_private_executable(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = open_new_private_executable_file(path)?;

    let write_result = (|| -> io::Result<()> {
        file.write_all(bytes)?;
        file.flush()
    })();

    drop(file);

    if let Err(error) = write_result {
        let _ = fs::remove_file(path);
        return Err(error);
    }

    if let Err(error) = set_private_executable_permissions(path) {
        let _ = fs::remove_file(path);
        return Err(error);
    }

    Ok(())
}

/// Creates a random private directory under the system temporary area.
///
/// The returned path is absolute. On Unix its permissions are forced to `0700`.
pub fn create_private_temp_dir(prefix: &str) -> io::Result<tempfile::TempDir> {
    let raw_base = std::env::temp_dir();
    if raw_base.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "system temporary directory path is empty",
        ));
    }

    let base = absolute_normalized(&raw_base)?;
    let directory = tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(&base)?;

    set_private_directory_permissions(directory.path())?;
    Ok(directory)
}

/// Reads the stable filesystem identity of metadata.
#[cfg(unix)]
fn identity_from_metadata(metadata: &Metadata) -> FileIdentity {
    FileIdentity {
        volume: metadata.dev(),
        index: metadata.ino(),
    }
}

/// Opens a handle suitable for an identity query on Windows.
///
/// `FILE_FLAG_BACKUP_SEMANTICS` is required to open directories, and
/// `FILE_FLAG_OPEN_REPARSE_POINT` keeps a final link/reparse point
/// itself as the opened object instead of its target. The handle is
/// opened with zero desired access: `GetFileInformationByHandle`
/// works on such handles and, unlike a read open, it is not refused
/// for files the caller may stat but not read.
#[cfg(windows)]
fn identity_handle(path: &Path, follow_final_link: bool) -> io::Result<File> {
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

    let mut flags = FILE_FLAG_BACKUP_SEMANTICS;
    if !follow_final_link {
        flags |= FILE_FLAG_OPEN_REPARSE_POINT;
    }

    let mut options = OpenOptions::new();
    options.access_mode(0).custom_flags(flags);
    options.open(path)
}

/// Reads the stable filesystem identity of an open Windows handle.
///
/// `MetadataExt::volume_serial_number` and `file_index` would be the
/// obvious tools, but they are still unstable in std (feature
/// `windows_by_handle`), so query `GetFileInformationByHandle`
/// directly.
#[cfg(windows)]
fn identity_from_handle(file: &File) -> io::Result<FileIdentity> {
    #[repr(C)]
    struct ByHandleFileInformation {
        file_attributes: u32,
        creation_time: u64,
        last_access_time: u64,
        last_write_time: u64,
        volume_serial_number: u32,
        file_size_high: u32,
        file_size_low: u32,
        number_of_links: u32,
        file_index_high: u32,
        file_index_low: u32,
    }

    unsafe extern "system" {
        fn GetFileInformationByHandle(
            handle: *mut std::ffi::c_void,
            file_information: *mut ByHandleFileInformation,
        ) -> i32;
    }

    let mut information: ByHandleFileInformation = unsafe { std::mem::zeroed() };
    let result = unsafe {
        GetFileInformationByHandle(file.as_raw_handle(), &mut information)
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }

    Ok(FileIdentity {
        volume: u64::from(information.volume_serial_number),
        index: (u64::from(information.file_index_high) << 32)
            | u64::from(information.file_index_low),
    })
}

/// Reads the stable identity of an existing path, following a final link.
pub fn file_identity(path: &Path) -> io::Result<FileIdentity> {
    #[cfg(unix)]
    {
        let metadata = fs::metadata(path)?;
        Ok(identity_from_metadata(&metadata))
    }
    #[cfg(windows)]
    {
        let file = identity_handle(path, true)?;
        identity_from_handle(&file)
    }
}

/// Reads the stable identity of an existing path without following a
/// final link: the identity of the link/reparse point itself.
pub fn file_identity_no_follow(path: &Path) -> io::Result<FileIdentity> {
    #[cfg(unix)]
    {
        let metadata = fs::symlink_metadata(path)?;
        Ok(identity_from_metadata(&metadata))
    }
    #[cfg(windows)]
    {
        let file = identity_handle(path, false)?;
        identity_from_handle(&file)
    }
}

/// Compares two paths for file identity, including hard links.
///
/// The first path must exist. If the second path does not exist, returns
/// `Ok(false)`. Links on the second path are followed for the identity check;
/// broken links therefore report as non-existent for this comparison.
pub fn same_file(first: &Path, second: &Path) -> io::Result<bool> {
    let first_identity = file_identity(first)?;

    let second_identity = match file_identity(second) {
        Ok(identity) => identity,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };

    Ok(first_identity == second_identity)
}

fn copy_then_remove_no_clobber(source: &Path, destination: &Path) -> io::Result<()> {
    let mut source_file = File::open(source)?;

    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    let mut destination_file = options.open(destination)?;

    let copy_result = (|| -> io::Result<()> {
        io::copy(&mut source_file, &mut destination_file)?;
        destination_file.flush()
    })();

    drop(destination_file);
    drop(source_file);

    if let Err(error) = copy_result {
        let _ = fs::remove_file(destination);
        return Err(error);
    }

    if let Err(error) = fs::remove_file(source) {
        let _ = fs::remove_file(destination);
        return Err(error);
    }

    Ok(())
}

/// Moves a regular file to a destination that must not already exist.
///
/// Uses a hard link plus unlink when possible, falling back to an exclusive
/// copy plus unlink on filesystems that do not support hard links. No existing
/// destination entry is ever overwritten.
pub fn move_file_no_clobber(source: &Path, destination: &Path) -> io::Result<()> {
    match fs::hard_link(source, destination) {
        Ok(()) => {
            if let Err(error) = fs::remove_file(source) {
                let _ = fs::remove_file(destination);
                return Err(error);
            }
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        Err(_) => copy_then_remove_no_clobber(source, destination),
    }
}

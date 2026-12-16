//! Recursive directory enumeration for batch inputs.
//!
//! The walker includes hidden entries, never follows links or reparse points,
//! ignores real directories as items, classifies links and special entries as
//! `SPECIAL`, filters regular files by entry extension, reports non-UTF-8
//! source-relative paths as `PATH`, and records an unreadable subtree once as
//! `IO` while continuing siblings.

use std::cell::RefCell;
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use crate::diagnostics::DiagnosticPath;
use crate::error::ReasonCode;
use crate::platform::{self, PathEntryKind};

/// A regular file accepted by the walker for later conversion or PDF work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkFile {
    source_path: PathBuf,
    relative_path: PathBuf,
}

impl WalkFile {
    /// Returns the filesystem path under the input root.
    #[must_use]
    pub fn source_path(&self) -> &Path {
        &self.source_path
    }

    /// Returns the source-relative path used for batch output mapping.
    ///
    /// For files produced by the walker this path is valid UTF-8.
    #[must_use]
    pub fn relative_path(&self) -> &Path {
        &self.relative_path
    }

    /// Consumes the entry and returns `(source_path, relative_path)`.
    #[must_use]
    pub fn into_parts(self) -> (PathBuf, PathBuf) {
        (self.source_path, self.relative_path)
    }
}

/// A skipped or failed conclusion produced during enumeration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkIssue {
    reason: ReasonCode,
    path: DiagnosticPath,
}

impl WalkIssue {
    /// Returns the fixed reason code for this conclusion.
    #[must_use]
    pub const fn reason(&self) -> ReasonCode {
        self.reason
    }

    /// Returns the normalized, unescaped diagnostic path.
    #[must_use]
    pub fn path(&self) -> &DiagnosticPath {
        &self.path
    }

    /// Consumes the issue and returns `(reason, diagnostic_path)`.
    #[must_use]
    pub fn into_parts(self) -> (ReasonCode, DiagnosticPath) {
        (self.reason, self.path)
    }
}

/// One enumeration result. Directories never produce an outcome themselves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalkOutcome {
    /// A regular file with a supported extension and a UTF-8 relative path.
    File(WalkFile),
    /// A skipped or failed item, or an unreadable subtree.
    Issue(WalkIssue),
}

impl WalkOutcome {
    /// Returns the file when this outcome is a candidate file.
    #[must_use]
    pub const fn as_file(&self) -> Option<&WalkFile> {
        match self {
            Self::File(file) => Some(file),
            Self::Issue(_) => None,
        }
    }

    /// Returns the issue when this outcome is a skip or failure.
    #[must_use]
    pub const fn as_issue(&self) -> Option<&WalkIssue> {
        match self {
            Self::File(_) => None,
            Self::Issue(issue) => Some(issue),
        }
    }
}

/// Complete result of enumerating one directory input.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WalkReport {
    outcomes: Vec<WalkOutcome>,
}

impl WalkReport {
    /// Returns the collected outcomes in enumeration order.
    #[must_use]
    pub fn outcomes(&self) -> &[WalkOutcome] {
        &self.outcomes
    }

    /// Consumes the report and returns the collected outcomes.
    #[must_use]
    pub fn into_outcomes(self) -> Vec<WalkOutcome> {
        self.outcomes
    }

    /// Returns the number of outcomes, including skipped and failed items.
    #[must_use]
    pub fn len(&self) -> usize {
        self.outcomes.len()
    }

    /// Returns true when no files, skips, or failures were produced.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.outcomes.is_empty()
    }
}

impl IntoIterator for WalkReport {
    type Item = WalkOutcome;
    type IntoIter = std::vec::IntoIter<WalkOutcome>;

    fn into_iter(self) -> Self::IntoIter {
        self.outcomes.into_iter()
    }
}

impl<'a> IntoIterator for &'a WalkReport {
    type Item = &'a WalkOutcome;
    type IntoIter = std::slice::Iter<'a, WalkOutcome>;

    fn into_iter(self) -> Self::IntoIter {
        self.outcomes.iter()
    }
}

enum FilteredEvent {
    Special(PathBuf),
    Io(PathBuf),
}

/// Returns whether the final extension of `path` matches any accepted name
/// using ASCII case-insensitive comparison.
///
/// Accepted names must be supplied without a leading dot.
#[must_use]
pub fn extension_matches_ascii_ignore_case(
    path: &Path,
    accepted_extensions: &[&str],
) -> bool {
    let Some(extension) = path.extension() else {
        return false;
    };
    let Some(extension) = extension.to_str() else {
        return false;
    };

    accepted_extensions
        .iter()
        .any(|accepted| extension.eq_ignore_ascii_case(accepted))
}

/// Enumerates `root` recursively, including hidden entries, without following
/// links or Windows reparse points.
///
/// `is_supported_file` is called only for regular files and decides whether
/// the file's final extension belongs to the current entry point.
pub fn walk_directory<F>(root: &Path, is_supported_file: F) -> WalkReport
where
    F: Fn(&Path) -> bool,
{
    let root_clean = platform::strip_trailing_separators(root);
    let filtered_events = RefCell::new(Vec::<FilteredEvent>::new());

    let mut outcomes = Vec::new();
    let mut seen_io_paths = HashSet::<PathBuf>::new();

    {
        let walker = WalkDir::new(&root_clean)
            .follow_links(false)
            .min_depth(1)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|entry| {
                if entry.depth() == 0 {
                    return true;
                }

                let path = entry.path();
                let metadata = match fs::symlink_metadata(path) {
                    Ok(metadata) => metadata,
                    Err(_) => {
                        filtered_events
                            .borrow_mut()
                            .push(FilteredEvent::Io(path.to_path_buf()));
                        return false;
                    }
                };

                match platform::classify_metadata(&metadata) {
                    PathEntryKind::LinkOrReparse => {
                        filtered_events
                            .borrow_mut()
                            .push(FilteredEvent::Special(path.to_path_buf()));
                        false
                    }
                    PathEntryKind::Directory => {
                        if check_directory_readable(path).is_err() {
                            filtered_events
                                .borrow_mut()
                                .push(FilteredEvent::Io(path.to_path_buf()));
                            false
                        } else {
                            true
                        }
                    }
                    PathEntryKind::RegularFile | PathEntryKind::Special => true,
                }
            });

        for result in walker {
            match result {
                Ok(entry) => {
                    let path = entry.path().to_path_buf();

                    let metadata = match fs::symlink_metadata(&path) {
                        Ok(metadata) => metadata,
                        Err(_) => {
                            push_io_once(
                                &root_clean,
                                &path,
                                &mut outcomes,
                                &mut seen_io_paths,
                            );
                            continue;
                        }
                    };

                    match platform::classify_metadata(&metadata) {
                        PathEntryKind::Directory => {}
                        PathEntryKind::LinkOrReparse | PathEntryKind::Special => {
                            outcomes.push(make_issue(
                                &root_clean,
                                ReasonCode::Special,
                                &path,
                            ));
                        }
                        PathEntryKind::RegularFile => {
                            let relative_path =
                                relative_to_root(&root_clean, &path);

                            if !is_supported_file(&path) {
                                outcomes.push(make_issue(
                                    &root_clean,
                                    ReasonCode::Unsupported,
                                    &path,
                                ));
                            } else if relative_path.to_str().is_none() {
                                outcomes.push(make_issue(
                                    &root_clean,
                                    ReasonCode::Path,
                                    &path,
                                ));
                            } else {
                                outcomes.push(WalkOutcome::File(WalkFile {
                                    source_path: path,
                                    relative_path,
                                }));
                            }
                        }
                    }
                }
                Err(error) => {
                    let path = error
                        .path()
                        .map_or_else(|| root_clean.clone(), |path| path.to_path_buf());
                    push_io_once(
                        &root_clean,
                        &path,
                        &mut outcomes,
                        &mut seen_io_paths,
                    );
                }
            }
        }
    }

    for event in filtered_events.into_inner() {
        match event {
            FilteredEvent::Special(path) => {
                outcomes.push(make_issue(
                    &root_clean,
                    ReasonCode::Special,
                    &path,
                ));
            }
            FilteredEvent::Io(path) => {
                push_io_once(
                    &root_clean,
                    &path,
                    &mut outcomes,
                    &mut seen_io_paths,
                );
            }
        }
    }

    WalkReport { outcomes }
}

/// Convenience wrapper around [`walk_directory`] that accepts lowercase or
/// mixed-case extension names without leading dots and compares them ASCII
/// case-insensitively.
pub fn walk_directory_with_extensions(
    root: &Path,
    accepted_extensions: &[&str],
) -> WalkReport {
    walk_directory(root, |path| {
        extension_matches_ascii_ignore_case(path, accepted_extensions)
    })
}

fn check_directory_readable(path: &Path) -> io::Result<()> {
    let listing = fs::read_dir(path)?;
    drop(listing);

    // Listing names may succeed without search/traversal permission. Resolving
    // `.` inside the directory checks that children can actually be reached.
    let metadata = fs::metadata(path.join("."))?;
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "directory entry changed while walking",
        ));
    }

    Ok(())
}

fn push_io_once(
    root: &Path,
    path: &Path,
    outcomes: &mut Vec<WalkOutcome>,
    seen_io_paths: &mut HashSet<PathBuf>,
) {
    let key = path.to_path_buf();
    if seen_io_paths.insert(key) {
        outcomes.push(make_issue(root, ReasonCode::Io, path));
    }
}

fn make_issue(root: &Path, reason: ReasonCode, path: &Path) -> WalkOutcome {
    WalkOutcome::Issue(WalkIssue {
        reason,
        path: diagnostic_path(root, path),
    })
}

fn diagnostic_path(root: &Path, path: &Path) -> DiagnosticPath {
    let relative = relative_to_root(root, path);
    let rendered = DiagnosticPath::from_relative_path(&relative);

    if rendered.unescaped().is_empty() {
        // Only reachable for a race that makes the root itself fail during
        // enumeration. Keep a non-empty diagnostic token.
        DiagnosticPath::from_relative_path(Path::new("root"))
    } else {
        rendered
    }
}

fn relative_to_root(root: &Path, path: &Path) -> PathBuf {
    match path.strip_prefix(root) {
        Ok(relative) if !relative.as_os_str().is_empty() => relative.to_path_buf(),
        _ => root_diagnostic_label(root),
    }
}

fn root_diagnostic_label(root: &Path) -> PathBuf {
    if let Some(name) = root.file_name() {
        return PathBuf::from(name);
    }

    if !root.as_os_str().is_empty() && root != Path::new(".") {
        return root.to_path_buf();
    }

    PathBuf::from("root")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn file_paths(report: &WalkReport) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = report
            .outcomes()
            .iter()
            .filter_map(|outcome| outcome.as_file())
            .map(|file| file.relative_path().to_path_buf())
            .collect();
        paths.sort();
        paths
    }

    fn issues(report: &WalkReport) -> Vec<(String, String)> {
        let mut issues: Vec<(String, String)> = report
            .outcomes()
            .iter()
            .filter_map(|outcome| outcome.as_issue())
            .map(|issue| {
                (
                    issue.reason().as_str().to_owned(),
                    issue.path().unescaped().to_owned(),
                )
            })
            .collect();
        issues.sort();
        issues
    }

    #[test]
    fn empty_directory_produces_no_outcomes() {
        let temp = tempdir().unwrap();
        let report =
            walk_directory_with_extensions(temp.path(), &["mp3", "wav"]);

        assert!(report.is_empty());
    }

    #[test]
    fn walks_hidden_entries_and_filters_extensions() {
        let temp = tempdir().unwrap();
        let root = temp.path();

        fs::create_dir_all(root.join("sub").join(".hidden_dir")).unwrap();
        fs::write(root.join("song.WAV"), b"x").unwrap();
        fs::write(root.join("sub").join(".hidden.Mp3"), b"x").unwrap();
        fs::write(root.join("sub").join("readme.txt"), b"x").unwrap();
        fs::write(
            root.join("sub")
                .join(".hidden_dir")
                .join("clip.flac"),
            b"x",
        )
        .unwrap();

        let report =
            walk_directory_with_extensions(root, &["mp3", "wav", "flac"]);

        let mut expected = vec![
            PathBuf::from("song.WAV"),
            Path::new("sub").join(".hidden.Mp3"),
            Path::new("sub").join(".hidden_dir").join("clip.flac"),
        ];
        expected.sort();

        assert_eq!(file_paths(&report), expected);
        assert_eq!(
            issues(&report),
            vec![("UNSUPPORTED".to_owned(), "sub/readme.txt".to_owned())]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn non_utf8_supported_path_is_a_path_failure() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let temp = tempdir().unwrap();
        let root = temp.path();

        let bad_component =
            OsString::from_vec(vec![b'b', b'a', b'd', 0xFF]);
        let bad_dir = root.join(bad_component);
        fs::create_dir(&bad_dir).unwrap();
        fs::write(bad_dir.join("song.mp3"), b"x").unwrap();

        let report = walk_directory_with_extensions(root, &["mp3"]);

        assert!(file_paths(&report).is_empty());
        let found = issues(&report);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "PATH");
        assert!(found[0].1.contains('\u{FFFD}'));
        assert!(found[0].1.ends_with("/song.mp3"));
    }

    #[cfg(unix)]
    #[test]
    fn directory_symlink_is_special_and_not_followed() {
        use std::os::unix::fs::symlink;

        let temp = tempdir().unwrap();
        let root = temp.path();

        fs::create_dir(root.join("real")).unwrap();
        fs::write(root.join("real").join("inside.mp3"), b"x").unwrap();
        symlink(root.join("real"), root.join("linkdir")).unwrap();

        let report = walk_directory_with_extensions(root, &["mp3"]);

        assert_eq!(
            file_paths(&report),
            vec![Path::new("real").join("inside.mp3")]
        );
        assert_eq!(
            issues(&report),
            vec![("SPECIAL".to_owned(), "linkdir".to_owned())]
        );
    }

    #[cfg(unix)]
    #[test]
    fn socket_entry_is_classified_as_special() {
        use std::os::unix::net::UnixListener;

        let temp = tempdir().unwrap();
        let root = temp.path();
        let socket_path = root.join("service.mp3");
        let _listener = UnixListener::bind(&socket_path).unwrap();

        let report = walk_directory_with_extensions(root, &["mp3"]);

        assert!(file_paths(&report).is_empty());
        assert_eq!(
            issues(&report),
            vec![("SPECIAL".to_owned(), "service.mp3".to_owned())]
        );
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_subtree_is_reported_once_and_siblings_continue() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempdir().unwrap();
        let root = temp.path();

        let locked = root.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::write(locked.join("inside.mp3"), b"x").unwrap();
        fs::write(root.join("sibling.mp3"), b"x").unwrap();

        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

        let accessible =
            fs::read_dir(&locked).is_ok() && fs::metadata(locked.join(".")).is_ok();

        let report = walk_directory_with_extensions(root, &["mp3"]);

        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();

        if accessible {
            let mut expected = vec![
                Path::new("locked").join("inside.mp3"),
                PathBuf::from("sibling.mp3"),
            ];
            expected.sort();
            assert_eq!(file_paths(&report), expected);
            assert!(issues(&report).is_empty());
        } else {
            assert_eq!(
                file_paths(&report),
                vec![PathBuf::from("sibling.mp3")]
            );
            assert_eq!(
                issues(&report),
                vec![("IO".to_owned(), "locked".to_owned())]
            );
        }
    }
}

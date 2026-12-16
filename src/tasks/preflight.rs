//! Post-enumeration preflight for batch and single-file work.
//!
//! Preflight consumes raw enumeration records, reports unsupported extensions,
//! special entries, invalid paths, traversal failures, target collisions, and
//! occupied targets, and emits only work items that are safe to process.
//! No input decoding is performed here.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use crate::diagnostics::{BatchDiagnostics, DiagnosticPath};
use crate::error::ReasonCode;
use crate::image_formats::ImageFormat;
use crate::media_formats::MediaInputFormat;
use crate::platform::{self, PathEntryKind};

/// Input entry family used to filter candidate file extensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntryFilter {
    /// Audio entry: the seven audio containers plus the five video containers.
    Audio,
    /// Video entry: the five video containers only.
    Video,
    /// Static image entry.
    Image,
    /// PDF entry.
    Pdf,
}

impl EntryFilter {
    /// Returns whether an extension (without a leading dot) is accepted by
    /// this entry.
    #[must_use]
    pub fn accepts_extension(self, extension: &OsStr) -> bool {
        match self {
            Self::Audio => {
                MediaInputFormat::from_audio_entry_extension(extension).is_some()
            }
            Self::Video => {
                MediaInputFormat::from_video_entry_extension(extension).is_some()
            }
            Self::Image => extension.to_str().is_some_and(|value| {
                ImageFormat::from_input_extension(value).is_some()
            }),
            Self::Pdf => extension
                .to_str()
                .is_some_and(|value| value.eq_ignore_ascii_case("pdf")),
        }
    }

    /// Returns whether the final path extension is accepted by this entry.
    #[must_use]
    pub fn accepts_path(self, path: &Path) -> bool {
        path.extension()
            .is_some_and(|extension| self.accepts_extension(extension))
    }
}

/// One enumerated input entry with metadata obtained without following links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumeratedEntry {
    source_path: PathBuf,
    relative_path: PathBuf,
    kind: PathEntryKind,
}

impl EnumeratedEntry {
    /// Creates one enumerated entry.
    #[must_use]
    pub fn new(
        source_path: impl Into<PathBuf>,
        relative_path: impl Into<PathBuf>,
        kind: PathEntryKind,
    ) -> Self {
        Self {
            source_path: source_path.into(),
            relative_path: relative_path.into(),
            kind,
        }
    }

    /// Actual path used to open the source only when a work item is executed.
    #[must_use]
    pub fn source_path(&self) -> &Path {
        &self.source_path
    }

    /// Source-relative path for directory input, or the file name/path for a
    /// single-file input.
    #[must_use]
    pub fn relative_path(&self) -> &Path {
        &self.relative_path
    }

    /// Entry kind obtained without following links.
    #[must_use]
    pub const fn kind(&self) -> PathEntryKind {
        self.kind
    }
}

/// Raw record produced by recursive enumeration.
///
/// Directory entries themselves are ignored by preflight. An unreadable
/// subtree must be represented by exactly one [`Self::TraversalError`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnumerationRecord {
    /// One filesystem entry.
    Entry(EnumeratedEntry),
    /// One unreadable subtree or equivalent traversal failure.
    TraversalError {
        /// Source-relative path of the failed subtree.
        relative_path: PathBuf,
    },
}

impl EnumerationRecord {
    /// Creates an entry record.
    #[must_use]
    pub fn entry(
        source_path: impl Into<PathBuf>,
        relative_path: impl Into<PathBuf>,
        kind: PathEntryKind,
    ) -> Self {
        Self::Entry(EnumeratedEntry::new(source_path, relative_path, kind))
    }

    /// Creates a traversal-error record.
    #[must_use]
    pub fn traversal_error(relative_path: impl Into<PathBuf>) -> Self {
        Self::TraversalError {
            relative_path: relative_path.into(),
        }
    }
}

/// Output mapping mode for preflight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputLayout {
    /// A single regular-file target, used by single-file conversions and
    /// non-split PDF operations.
    SingleFile {
        /// Exact target file path.
        target: PathBuf,
    },
    /// A directory input mapped below `output_root`.
    ///
    /// Each target is `output_root/<relative parent>/<full source name>.<suffix>`.
    BatchFiles {
        /// Output directory root.
        output_root: PathBuf,
        /// Canonical suffix without a leading dot.
        suffix: String,
    },
    /// A single split target directory.
    SingleDirectory {
        /// Exact target directory path.
        target: PathBuf,
    },
    /// A directory input for split mapped below `output_root`.
    ///
    /// Each target directory is
    /// `output_root/<relative parent>/<full source name>.<suffix>`.
    BatchDirectories {
        /// Output directory root.
        output_root: PathBuf,
        /// Normally `pages`.
        suffix: String,
    },
}

impl OutputLayout {
    /// Constructs a single-file target layout.
    #[must_use]
    pub fn single_file(target: impl Into<PathBuf>) -> Self {
        Self::SingleFile {
            target: target.into(),
        }
    }

    /// Constructs a batch-file target layout.
    #[must_use]
    pub fn batch_files(
        output_root: impl Into<PathBuf>,
        suffix: impl Into<String>,
    ) -> Self {
        Self::BatchFiles {
            output_root: output_root.into(),
            suffix: suffix.into(),
        }
    }

    /// Constructs a single-directory target layout.
    #[must_use]
    pub fn single_directory(target: impl Into<PathBuf>) -> Self {
        Self::SingleDirectory {
            target: target.into(),
        }
    }

    /// Constructs a batch-directory target layout.
    #[must_use]
    pub fn batch_directories(
        output_root: impl Into<PathBuf>,
        suffix: impl Into<String>,
    ) -> Self {
        Self::BatchDirectories {
            output_root: output_root.into(),
            suffix: suffix.into(),
        }
    }

    /// Returns whether this layout maps a directory input below an output root.
    #[must_use]
    pub const fn is_batch(&self) -> bool {
        matches!(self, Self::BatchFiles { .. } | Self::BatchDirectories { .. })
    }

    /// Returns whether each final target is a directory.
    #[must_use]
    pub const fn target_is_directory(&self) -> bool {
        matches!(
            self,
            Self::SingleDirectory { .. } | Self::BatchDirectories { .. }
        )
    }
}

/// One work item that passed all preflight checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightWorkItem {
    source_path: PathBuf,
    relative_path: PathBuf,
    target_path: PathBuf,
    diagnostic_path: DiagnosticPath,
    target_is_directory: bool,
}

impl PreflightWorkItem {
    /// Actual source path.
    #[must_use]
    pub fn source_path(&self) -> &Path {
        &self.source_path
    }

    /// Source-relative path for batch diagnostics, or the supplied single-file
    /// relative path.
    #[must_use]
    pub fn relative_path(&self) -> &Path {
        &self.relative_path
    }

    /// Final target file or directory path.
    #[must_use]
    pub fn target_path(&self) -> &Path {
        &self.target_path
    }

    /// Precomputed diagnostic path: source-relative for batch and source file
    /// name for single-file operations.
    #[must_use]
    pub fn diagnostic_path(&self) -> &DiagnosticPath {
        &self.diagnostic_path
    }

    /// Whether [`Self::target_path`] is a directory target.
    #[must_use]
    pub const fn target_is_directory(&self) -> bool {
        self.target_is_directory
    }

    /// Consumes the item and returns its stored parts.
    pub fn into_parts(
        self,
    ) -> (PathBuf, PathBuf, PathBuf, DiagnosticPath, bool) {
        (
            self.source_path,
            self.relative_path,
            self.target_path,
            self.diagnostic_path,
            self.target_is_directory,
        )
    }
}

/// Preflight work items plus all issues found before processing starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightOutcome {
    items: Vec<PreflightWorkItem>,
    diagnostics: BatchDiagnostics,
}

impl PreflightOutcome {
    /// Eligible items that have not yet been processed and have not been
    /// recorded as successful.
    #[must_use]
    pub fn items(&self) -> &[PreflightWorkItem] {
        &self.items
    }

    /// Issues discovered during preflight.
    ///
    /// Successful execution of returned items is recorded later by the task
    /// runner.
    #[must_use]
    pub fn diagnostics(&self) -> &BatchDiagnostics {
        &self.diagnostics
    }

    /// Consumes the outcome and returns its items and diagnostics.
    pub fn into_parts(self) -> (Vec<PreflightWorkItem>, BatchDiagnostics) {
        (self.items, self.diagnostics)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct TargetKey(Vec<String>);

impl TargetKey {
    fn from_relative_path(path: &Path) -> Option<Self> {
        let mut components = Vec::new();

        for component in path.components() {
            match component {
                Component::Normal(segment) => {
                    let text = segment.to_str()?;
                    components.push(text.to_ascii_lowercase());
                }
                Component::CurDir => {}
                Component::ParentDir
                | Component::RootDir
                | Component::Prefix(_) => return None,
            }
        }

        if components.is_empty() {
            None
        } else {
            Some(Self(components))
        }
    }
}

#[derive(Debug)]
struct Candidate {
    source_path: PathBuf,
    relative_path: PathBuf,
    target_path: PathBuf,
    target_key: Option<TargetKey>,
    diagnostic_path: DiagnosticPath,
}

/// Runs classification, collision precheck, and occupied-target precheck.
///
/// The returned diagnostics contain only skipped or failed entries discovered
/// by preflight. Returned work items have not yet been counted as successful.
#[must_use]
pub fn preflight<I>(
    records: I,
    filter: EntryFilter,
    layout: &OutputLayout,
) -> PreflightOutcome
where
    I: IntoIterator<Item = EnumerationRecord>,
{
    let batch = layout.is_batch();
    let target_is_directory = layout.target_is_directory();

    let mut diagnostics = BatchDiagnostics::new();
    let mut candidates = Vec::new();

    for record in records {
        match record {
            EnumerationRecord::TraversalError { relative_path } => {
                let diagnostic = if batch {
                    DiagnosticPath::from_relative_path(&relative_path)
                } else {
                    DiagnosticPath::from_relative_path(&relative_path)
                };

                if batch && relative_path.to_str().is_none() {
                    diagnostics.record_issue(ReasonCode::Path, diagnostic);
                } else {
                    diagnostics.record_issue(ReasonCode::Io, diagnostic);
                }
            }
            EnumerationRecord::Entry(entry) => {
                // Directories never count as items, including directories with
                // unsupported names; descendants carry their own relative paths.
                if matches!(entry.kind, PathEntryKind::Directory) {
                    continue;
                }

                let diagnostic = entry_diagnostic_path(
                    &entry.source_path,
                    &entry.relative_path,
                    batch,
                );

                if batch && entry.relative_path.to_str().is_none() {
                    diagnostics.record_issue(ReasonCode::Path, diagnostic);
                    continue;
                }

                match entry.kind {
                    PathEntryKind::Directory => continue,
                    PathEntryKind::LinkOrReparse | PathEntryKind::Special => {
                        diagnostics.record_issue(ReasonCode::Special, diagnostic);
                        continue;
                    }
                    PathEntryKind::RegularFile => {}
                }

                if !filter.accepts_path(&entry.source_path) {
                    diagnostics.record_issue(
                        ReasonCode::Unsupported,
                        diagnostic,
                    );
                    continue;
                }

                let (target_path, target_key) = match layout {
                    OutputLayout::SingleFile { target }
                    | OutputLayout::SingleDirectory { target } => {
                        (target.clone(), None)
                    }
                    OutputLayout::BatchFiles {
                        output_root,
                        suffix,
                    }
                    | OutputLayout::BatchDirectories {
                        output_root,
                        suffix,
                    } => {
                        let Some(relative_target) =
                            batch_relative_target(&entry.relative_path, suffix)
                        else {
                            diagnostics
                                .record_issue(ReasonCode::Io, diagnostic);
                            continue;
                        };

                        let Some(target_key) =
                            TargetKey::from_relative_path(&relative_target)
                        else {
                            diagnostics
                                .record_issue(ReasonCode::Io, diagnostic);
                            continue;
                        };

                        let target_path = output_root.join(relative_target);
                        (target_path, Some(target_key))
                    }
                };

                candidates.push(Candidate {
                    source_path: entry.source_path,
                    relative_path: entry.relative_path,
                    target_path,
                    target_key,
                    diagnostic_path: diagnostic,
                });
            }
        }
    }

    let collided = collision_indices(&candidates);

    for (index, candidate) in candidates.iter().enumerate() {
        if collided.contains(&index) {
            diagnostics.record_issue(
                ReasonCode::Collision,
                candidate.diagnostic_path.clone(),
            );
        }
    }

    let mut items = Vec::new();

    for (index, candidate) in candidates.into_iter().enumerate() {
        if collided.contains(&index) {
            continue;
        }

        match platform::entry_kind_no_follow(&candidate.target_path) {
            Ok(Some(_)) => {
                diagnostics.record_issue(
                    ReasonCode::Exists,
                    candidate.diagnostic_path,
                );
            }
            Ok(None) => {
                items.push(PreflightWorkItem {
                    source_path: candidate.source_path,
                    relative_path: candidate.relative_path,
                    target_path: candidate.target_path,
                    diagnostic_path: candidate.diagnostic_path,
                    target_is_directory,
                });
            }
            Err(_) => {
                diagnostics.record_issue(
                    ReasonCode::Io,
                    candidate.diagnostic_path,
                );
            }
        }
    }

    PreflightOutcome {
        items,
        diagnostics,
    }
}

fn entry_diagnostic_path(
    source_path: &Path,
    relative_path: &Path,
    batch: bool,
) -> DiagnosticPath {
    if batch {
        DiagnosticPath::from_relative_path(relative_path)
    } else {
        DiagnosticPath::from_file_name(source_path)
            .or_else(|| DiagnosticPath::from_file_name(relative_path))
            .unwrap_or_else(|| {
                DiagnosticPath::from_relative_path(relative_path)
            })
    }
}

fn batch_relative_target(relative_path: &Path, suffix: &str) -> Option<PathBuf> {
    let file_name = relative_path.file_name()?;
    let mut target_name = file_name.to_os_string();
    target_name.push(".");
    target_name.push(suffix);

    let parent = relative_path.parent().unwrap_or_else(|| Path::new(""));

    if parent.as_os_str().is_empty() {
        Some(PathBuf::from(target_name))
    } else {
        Some(parent.join(target_name))
    }
}

fn collision_indices(candidates: &[Candidate]) -> HashSet<usize> {
    let mut groups: BTreeMap<TargetKey, Vec<usize>> = BTreeMap::new();

    for (index, candidate) in candidates.iter().enumerate() {
        if let Some(key) = &candidate.target_key {
            groups.entry(key.clone()).or_default().push(index);
        }
    }

    let keys: Vec<TargetKey> = groups.keys().cloned().collect();
    let mut collided = HashSet::new();

    for key in &keys {
        let Some(indices) = groups.get(key) else {
            continue;
        };

        if indices.len() > 1 {
            collided.extend(indices.iter().copied());
        }

        for prefix_length in 1..key.0.len() {
            let prefix = TargetKey(key.0[..prefix_length].to_vec());

            if let Some(prefix_indices) = groups.get(&prefix) {
                collided.extend(prefix_indices.iter().copied());
                collided.extend(indices.iter().copied());
            }
        }
    }

    collided
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn entry(
        source: &str,
        relative: &str,
        kind: PathEntryKind,
    ) -> EnumerationRecord {
        EnumerationRecord::entry(
            PathBuf::from(source),
            PathBuf::from(relative),
            kind,
        )
    }

    #[test]
    fn classifies_special_unsupported_and_traversal_before_emit() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let output_root = directory.path().join("out");

        let outcome = preflight(
            vec![
                entry(
                    "source/link.txt",
                    "link.txt",
                    PathEntryKind::LinkOrReparse,
                ),
                EnumerationRecord::traversal_error("locked"),
                entry(
                    "source/readme.txt",
                    "readme.txt",
                    PathEntryKind::RegularFile,
                ),
                entry(
                    "source/ok.WAV",
                    "ok.WAV",
                    PathEntryKind::RegularFile,
                ),
            ],
            EntryFilter::Audio,
            &OutputLayout::batch_files(output_root, "mp3"),
        );

        assert_eq!(outcome.items().len(), 1);
        assert_eq!(outcome.items()[0].target_path().file_name().unwrap(), "ok.WAV.mp3");
        assert_eq!(
            (
                outcome.diagnostics().ok(),
                outcome.diagnostics().skipped(),
                outcome.diagnostics().failed(),
            ),
            (0, 2, 1)
        );
        assert_eq!(
            outcome.diagnostics().render(),
            "SKIP SPECIAL link.txt\n\
             FAIL IO locked\n\
             SKIP UNSUPPORTED readme.txt\n\
             summary total=3 ok=0 skipped=2 failed=1\n"
        );
    }

    #[test]
    fn batch_target_preserves_full_original_name_and_case() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let output_root = directory.path().join("out");

        let outcome = preflight(
            vec![entry(
                "source/a/song.WAV",
                "a/song.WAV",
                PathEntryKind::RegularFile,
            )],
            EntryFilter::Audio,
            &OutputLayout::batch_files(output_root.clone(), "mp3"),
        );

        assert_eq!(outcome.items().len(), 1);
        let item = &outcome.items()[0];
        assert_eq!(
            item.target_path(),
            output_root.join("a").join("song.WAV.mp3")
        );
        assert_eq!(item.diagnostic_path().unescaped(), "a/song.WAV");
        assert!(!item.target_is_directory());
    }

    #[test]
    fn batch_split_uses_pages_directory_suffix() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let output_root = directory.path().join("out");

        let outcome = preflight(
            vec![entry(
                "source/doc.pdf",
                "doc.pdf",
                PathEntryKind::RegularFile,
            )],
            EntryFilter::Pdf,
            &OutputLayout::batch_directories(output_root.clone(), "pages"),
        );

        assert_eq!(outcome.items().len(), 1);
        let item = &outcome.items()[0];
        assert_eq!(
            item.target_path(),
            output_root.join("doc.pdf.pages")
        );
        assert!(item.target_is_directory());
    }

    #[test]
    fn collision_group_is_reported_before_existing_target_check() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let output_root = directory.path().join("out");
        fs::create_dir_all(&output_root).expect("output root");
        fs::write(output_root.join("a.mp3.mp3"), b"old")
            .expect("existing target");

        let outcome = preflight(
            vec![
                entry(
                    "source/A.MP3",
                    "A.MP3",
                    PathEntryKind::RegularFile,
                ),
                entry(
                    "source/a.mp3",
                    "a.mp3",
                    PathEntryKind::RegularFile,
                ),
                entry(
                    "source/a.mp3.mp3/X.WAV",
                    "a.mp3.mp3/X.WAV",
                    PathEntryKind::RegularFile,
                ),
            ],
            EntryFilter::Audio,
            &OutputLayout::batch_files(output_root, "mp3"),
        );

        assert!(outcome.items().is_empty());
        assert_eq!(
            (
                outcome.diagnostics().ok(),
                outcome.diagnostics().skipped(),
                outcome.diagnostics().failed(),
            ),
            (0, 0, 3)
        );
        assert_eq!(
            outcome.diagnostics().render(),
            "FAIL COLLISION A.MP3\n\
             FAIL COLLISION a.mp3\n\
             FAIL COLLISION a.mp3.mp3/X.WAV\n\
             summary total=3 ok=0 skipped=0 failed=3\n"
        );
    }

    #[test]
    fn occupied_file_and_empty_split_directory_are_exists_skips() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let output_root = directory.path().join("out");
        fs::create_dir_all(&output_root).expect("output root");
        fs::write(output_root.join("photo.png.jpg"), b"old")
            .expect("existing image target");

        let image_outcome = preflight(
            vec![entry(
                "source/photo.png",
                "photo.png",
                PathEntryKind::RegularFile,
            )],
            EntryFilter::Image,
            &OutputLayout::batch_files(output_root.clone(), "jpg"),
        );

        assert!(image_outcome.items().is_empty());
        assert_eq!(image_outcome.diagnostics().skipped(), 1);
        assert_eq!(
            image_outcome.diagnostics().render(),
            "SKIP EXISTS photo.png\n\
             summary total=1 ok=0 skipped=1 failed=0\n"
        );

        fs::create_dir(output_root.join("doc.pdf.pages"))
            .expect("empty split target directory");

        let split_outcome = preflight(
            vec![entry(
                "source/doc.pdf",
                "doc.pdf",
                PathEntryKind::RegularFile,
            )],
            EntryFilter::Pdf,
            &OutputLayout::batch_directories(output_root, "pages"),
        );

        assert!(split_outcome.items().is_empty());
        assert_eq!(split_outcome.diagnostics().skipped(), 1);
        assert_eq!(
            split_outcome.diagnostics().render(),
            "SKIP EXISTS doc.pdf\n\
             summary total=1 ok=0 skipped=1 failed=0\n"
        );
    }

    #[test]
    fn single_file_uses_exact_target_and_file_name_diagnostic() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let target = directory.path().join("converted.mp3");

        let outcome = preflight(
            vec![entry(
                "some/dir/input.WAV",
                "ignored/relative/path.WAV",
                PathEntryKind::RegularFile,
            )],
            EntryFilter::Audio,
            &OutputLayout::single_file(target.clone()),
        );

        assert_eq!(outcome.items().len(), 1);
        let item = &outcome.items()[0];
        assert_eq!(item.target_path(), target.as_path());
        assert_eq!(item.diagnostic_path().unescaped(), "input.WAV");
        assert!(!item.target_is_directory());
    }

    #[test]
    fn no_suffix_is_unsupported_for_single_file() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let target = directory.path().join("out.png");

        let outcome = preflight(
            vec![entry(
                "some/dir/README",
                "README",
                PathEntryKind::RegularFile,
            )],
            EntryFilter::Image,
            &OutputLayout::single_file(target),
        );

        assert!(outcome.items().is_empty());
        assert_eq!(
            outcome.diagnostics().render(),
            "SKIP UNSUPPORTED README\n\
             summary total=1 ok=0 skipped=1 failed=0\n"
        );
    }

    #[test]
    fn directory_entries_are_ignored() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let output_root = directory.path().join("out");

        let outcome = preflight(
            vec![entry(
                "source/sub",
                "sub",
                PathEntryKind::Directory,
            )],
            EntryFilter::Image,
            &OutputLayout::batch_files(output_root, "png"),
        );

        assert!(outcome.items().is_empty());
        assert_eq!(
            outcome.diagnostics().render(),
            "summary total=0 ok=0 skipped=0 failed=0\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn dangling_target_symlink_is_occupied_without_following() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().expect("temporary directory");
        let target = directory.path().join("existing.mp3");
        symlink(directory.path().join("missing-target"), &target)
            .expect("dangling symlink");

        let outcome = preflight(
            vec![entry(
                "source/input.wav",
                "input.wav",
                PathEntryKind::RegularFile,
            )],
            EntryFilter::Audio,
            &OutputLayout::single_file(target),
        );

        assert!(outcome.items().is_empty());
        assert_eq!(outcome.diagnostics().skipped(), 1);
        assert_eq!(
            outcome.diagnostics().render(),
            "SKIP EXISTS input.wav\n\
             summary total=1 ok=0 skipped=1 failed=0\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_batch_subpath_is_path_failure() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let directory = tempfile::tempdir().expect("temporary directory");
        let output_root = directory.path().join("out");

        let raw_name =
            OsString::from_vec(b"bad\xFF.txt".to_vec());
        let relative_path = PathBuf::from(raw_name);
        let source_path = PathBuf::from("source").join(&relative_path);

        let outcome = preflight(
            vec![EnumerationRecord::entry(
                source_path,
                relative_path,
                PathEntryKind::RegularFile,
            )],
            EntryFilter::Image,
            &OutputLayout::batch_files(output_root, "png"),
        );

        assert!(outcome.items().is_empty());
        assert_eq!(outcome.diagnostics().failed(), 1);
        assert_eq!(
            outcome.diagnostics().render(),
            "FAIL PATH bad\u{FFFD}.txt\n\
             summary total=1 ok=0 skipped=0 failed=1\n"
        );
    }
}

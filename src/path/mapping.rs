//! Canonical output-path mapping and batch collision prechecks.
//!
//! Batch conversion preserves each source file's relative parent directories
//! and complete original file name, appending a dot and the canonical target
//! suffix. Single-file operations use a separate [`SingleTarget`] wrapper so
//! they are never rewritten by batch name generation and never participate in
//! batch collision checks.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};

/// Whether a mapped output is a regular file or a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetKind {
    /// A regular file target.
    File,
    /// A directory target, used by PDF split.
    Directory,
}

impl TargetKind {
    /// Returns whether this target is a regular file.
    #[must_use]
    pub const fn is_file(self) -> bool {
        matches!(self, Self::File)
    }

    /// Returns whether this target is a directory.
    #[must_use]
    pub const fn is_directory(self) -> bool {
        matches!(self, Self::Directory)
    }
}

/// Errors raised while constructing a normalized relative path or batch map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MappingError {
    /// The relative path has no normal components.
    EmptyRelativePath,
    /// The path is absolute or carries a platform path prefix.
    AbsoluteRelativePath,
    /// The path contains a `..` component.
    ParentTraversal,
    /// A path component is not valid UTF-8.
    NonUtf8Component,
    /// A component is empty, `.`, or otherwise invalid for a normalized path.
    InvalidRelativePathComponent,
    /// A canonical suffix was empty, dotted, or not ASCII lowercase
    /// alphanumeric.
    InvalidCanonicalSuffix,
}

impl fmt::Display for MappingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyRelativePath => {
                f.write_str("relative path must not be empty")
            }
            Self::AbsoluteRelativePath => {
                f.write_str("relative path must be relative and have no prefix")
            }
            Self::ParentTraversal => {
                f.write_str("relative path must not contain '..'")
            }
            Self::NonUtf8Component => {
                f.write_str("relative path contains a non-UTF-8 component")
            }
            Self::InvalidRelativePathComponent => {
                f.write_str("relative path contains an invalid component")
            }
            Self::InvalidCanonicalSuffix => {
                f.write_str(
                    "canonical suffix must be non-empty ASCII lowercase letters or digits",
                )
            }
        }
    }
}

impl std::error::Error for MappingError {}

/// A UTF-8, slash-normalized relative path with an ASCII-lowercase key.
///
/// The original component spelling and case are preserved in
/// [`Self::as_str`]. Components are always normal path segments: the path is
/// non-empty and contains no root, prefix, `.` or `..` component.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NormalizedRelativePath {
    components: Vec<String>,
    normalized: String,
    ascii_folded: String,
}

impl NormalizedRelativePath {
    /// Creates a normalized relative path from a filesystem-relative path.
    ///
    /// Platform path separators are converted to `/`. A leading `.` is
    /// ignored, repeated separators are collapsed by `Path::components`, and
    /// non-UTF-8 components are rejected.
    pub fn from_path(path: &Path) -> Result<Self, MappingError> {
        let mut components = Vec::new();

        for component in path.components() {
            match component {
                Component::Prefix(_) | Component::RootDir => {
                    return Err(MappingError::AbsoluteRelativePath);
                }
                Component::ParentDir => {
                    return Err(MappingError::ParentTraversal);
                }
                Component::CurDir => {}
                Component::Normal(part) => {
                    let Some(text) = part.to_str() else {
                        return Err(MappingError::NonUtf8Component);
                    };
                    if text.is_empty() {
                        return Err(MappingError::InvalidRelativePathComponent);
                    }
                    components.push(text.to_owned());
                }
            }
        }

        Self::from_components(components)
    }

    /// Creates a normalized relative path from an already slash-separated
    /// string.
    ///
    /// Empty segments and `.` or `..` segments are rejected rather than
    /// normalized away.
    pub fn from_slash_separated(value: &str) -> Result<Self, MappingError> {
        if value.is_empty() {
            return Err(MappingError::EmptyRelativePath);
        }

        let mut components = Vec::new();
        for part in value.split('/') {
            if part.is_empty() || part == "." {
                return Err(MappingError::InvalidRelativePathComponent);
            }
            if part == ".." {
                return Err(MappingError::ParentTraversal);
            }
            components.push(part.to_owned());
        }

        Self::from_components(components)
    }

    fn from_components(components: Vec<String>) -> Result<Self, MappingError> {
        if components.is_empty() {
            return Err(MappingError::EmptyRelativePath);
        }

        for component in &components {
            if component.is_empty() || component == "." {
                return Err(MappingError::InvalidRelativePathComponent);
            }
            if component == ".." {
                return Err(MappingError::ParentTraversal);
            }
            if component.contains('/') {
                return Err(MappingError::InvalidRelativePathComponent);
            }

            // On Windows, backslash is also a separator and a colon can
            // introduce a drive or stream prefix. Neither can occur in a
            // normal component of an already parsed Windows path, but a
            // slash-separated input must not be allowed to smuggle one in.
            if cfg!(windows)
                && (component.contains('\\') || component.contains(':'))
            {
                return Err(MappingError::InvalidRelativePathComponent);
            }
        }

        let normalized = components.join("/");
        let ascii_folded = components
            .iter()
            .map(|component| ascii_lowercase(component))
            .collect::<Vec<_>>()
            .join("/");

        Ok(Self {
            components,
            normalized,
            ascii_folded,
        })
    }

    /// Returns the path with `/` separators and its original case preserved.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.normalized
    }

    /// Returns the path after ASCII-only lowercase folding.
    ///
    /// Non-ASCII characters are left unchanged.
    #[must_use]
    pub fn ascii_folded(&self) -> &str {
        &self.ascii_folded
    }

    /// Returns the individual normal path components.
    #[must_use]
    pub fn components(&self) -> &[String] {
        &self.components
    }

    /// Returns the final file or directory name.
    #[must_use]
    pub fn file_name(&self) -> &str {
        self.components
            .last()
            .expect("normalized relative paths are never empty")
    }

    /// Converts this slash-normalized path into a native relative path.
    #[must_use]
    pub fn to_path_buf(&self) -> PathBuf {
        let mut path = PathBuf::new();
        for component in &self.components {
            path.push(component);
        }
        path
    }

    /// Appends `.suffix` to this path's final component.
    ///
    /// Parent components and the complete original final name are preserved.
    pub fn appended_to_file_name(
        &self,
        canonical_suffix: &str,
    ) -> Result<Self, MappingError> {
        validate_canonical_suffix(canonical_suffix)?;

        let mut components = self.components.clone();
        let file_name = components
            .last_mut()
            .expect("normalized relative paths are never empty");
        file_name.push('.');
        file_name.push_str(canonical_suffix);

        Self::from_components(components)
    }
}

/// A batch item's source-relative and mapped output-relative paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchTarget {
    source_relative: NormalizedRelativePath,
    target_relative: NormalizedRelativePath,
    kind: TargetKind,
}

impl BatchTarget {
    fn new(
        source_relative: NormalizedRelativePath,
        target_relative: NormalizedRelativePath,
        kind: TargetKind,
    ) -> Self {
        Self {
            source_relative,
            target_relative,
            kind,
        }
    }

    /// Returns the source path relative to the batch input root.
    #[must_use]
    pub fn source_relative(&self) -> &NormalizedRelativePath {
        &self.source_relative
    }

    /// Returns the target path relative to the batch output root.
    #[must_use]
    pub fn target_relative(&self) -> &NormalizedRelativePath {
        &self.target_relative
    }

    /// Returns whether this batch item produces a file or a directory.
    #[must_use]
    pub const fn kind(&self) -> TargetKind {
        self.kind
    }
}

/// A direct single-file or single-directory output path.
///
/// This wrapper intentionally stores the user-supplied output path verbatim
/// and never applies batch suffix mapping. Single targets are excluded from
/// batch collision checks by type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SingleTarget {
    output_path: PathBuf,
    kind: TargetKind,
}

impl SingleTarget {
    /// Wraps a direct output path without modifying it.
    #[must_use]
    pub fn new(
        output_path: impl Into<PathBuf>,
        kind: TargetKind,
    ) -> Self {
        Self {
            output_path: output_path.into(),
            kind,
        }
    }

    /// Returns the direct output path exactly as supplied.
    #[must_use]
    pub fn output(&self) -> &Path {
        &self.output_path
    }

    /// Returns whether the direct target is a file or a directory.
    #[must_use]
    pub const fn kind(&self) -> TargetKind {
        self.kind
    }
}

/// A mapped output target, with single and batch targets kept distinct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetMapping {
    /// A direct single-operation target, isolated from batch mapping.
    Single(SingleTarget),
    /// A target relative to the batch output root.
    Batch(BatchTarget),
}

impl TargetMapping {
    /// Returns whether this target is a file or a directory.
    #[must_use]
    pub const fn kind(&self) -> TargetKind {
        match self {
            Self::Single(target) => target.kind(),
            Self::Batch(target) => target.kind(),
        }
    }

    /// Returns the single target, if this is a single-operation mapping.
    #[must_use]
    pub const fn as_single(&self) -> Option<&SingleTarget> {
        match self {
            Self::Single(target) => Some(target),
            Self::Batch(_) => None,
        }
    }

    /// Returns the batch target, if this is a batch mapping.
    #[must_use]
    pub const fn as_batch(&self) -> Option<&BatchTarget> {
        match self {
            Self::Batch(target) => Some(target),
            Self::Single(_) => None,
        }
    }
}

impl From<SingleTarget> for TargetMapping {
    fn from(value: SingleTarget) -> Self {
        Self::Single(value)
    }
}

impl From<BatchTarget> for TargetMapping {
    fn from(value: BatchTarget) -> Self {
        Self::Batch(value)
    }
}

/// Maps one batch source to its canonical batch target.
///
/// The target is
/// `source relative parent/full original file name.<canonical_suffix>`.
/// The original file name, extension and case are preserved.
pub fn map_batch_target(
    source_relative: &Path,
    canonical_suffix: &str,
    kind: TargetKind,
) -> Result<BatchTarget, MappingError> {
    let source = NormalizedRelativePath::from_path(source_relative)?;
    let target = source.appended_to_file_name(canonical_suffix)?;
    Ok(BatchTarget::new(source, target, kind))
}

/// Maps one batch source to a regular-file target.
pub fn map_batch_file_target(
    source_relative: &Path,
    canonical_suffix: &str,
) -> Result<BatchTarget, MappingError> {
    map_batch_target(source_relative, canonical_suffix, TargetKind::File)
}

/// Maps one batch source to a directory target.
///
/// PDF split uses this with the canonical suffix `pages`.
pub fn map_batch_directory_target(
    source_relative: &Path,
    canonical_suffix: &str,
) -> Result<BatchTarget, MappingError> {
    map_batch_target(source_relative, canonical_suffix, TargetKind::Directory)
}

/// Indices of batch targets participating in path collisions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollisionReport {
    colliding: Vec<bool>,
    groups: Vec<Vec<usize>>,
}

impl CollisionReport {
    /// Returns the number of batch targets examined.
    #[must_use]
    pub fn target_count(&self) -> usize {
        self.colliding.len()
    }

    /// Returns whether any collision group exists.
    #[must_use]
    pub fn has_collisions(&self) -> bool {
        !self.groups.is_empty()
    }

    /// Returns whether the target at `index` belongs to a collision group.
    ///
    /// An out-of-range index is reported as non-colliding.
    #[must_use]
    pub fn is_colliding(&self, index: usize) -> bool {
        self.colliding.get(index).copied().unwrap_or(false)
    }

    /// Iterates over all colliding target indices in ascending order.
    pub fn colliding_indices(
        &self,
    ) -> impl Iterator<Item = usize> + '_ {
        self.colliding
            .iter()
            .enumerate()
            .filter_map(|(index, colliding)| {
                colliding.then_some(index)
            })
    }

    /// Returns all collision groups.
    ///
    /// Every group contains at least two ascending target indices, and groups
    /// are sorted lexicographically for deterministic diagnostics.
    #[must_use]
    pub fn groups(&self) -> &[Vec<usize>] {
        &self.groups
    }
}

/// Detects batch output-path collisions.
///
/// Two eligible batch targets collide when:
///
/// 1. their `/`-separated relative paths are equal after ASCII-only lowercase
///    folding, regardless of target kind; or
/// 2. one target is a regular-file target and its path is a proper ancestor
///    directory of another target's path.
///
/// Directory targets may be ancestors of other targets. Every item in a
/// connected conflict group is reported as colliding.
#[must_use]
pub fn detect_batch_collisions(
    targets: &[BatchTarget],
) -> CollisionReport {
    let count = targets.len();
    if count == 0 {
        return CollisionReport {
            colliding: Vec::new(),
            groups: Vec::new(),
        };
    }

    let mut by_folded_path: BTreeMap<&str, Vec<usize>> =
        BTreeMap::new();

    for (index, target) in targets.iter().enumerate() {
        let key = target.target_relative().ascii_folded();
        by_folded_path.entry(key).or_default().push(index);
    }

    let mut sets = DisjointSet::new(count);

    // Equal folded paths always collide, including file/file,
    // directory/directory, and file/directory pairs.
    for indices in by_folded_path.values() {
        if indices.len() > 1 {
            let first = indices[0];
            for &other in &indices[1..] {
                sets.union(first, other);
            }
        }
    }

    // A regular-file target may not occupy any proper ancestor directory of
    // another target. All ancestors are checked by component, never by raw
    // string prefix, so "a.bin" does not conflict with "a.bin2/x".
    for (child_index, target) in targets.iter().enumerate() {
        let mut remainder = target.target_relative().ascii_folded();

        while let Some((ancestor_key, _)) = remainder.rsplit_once('/') {
            if let Some(indices) = by_folded_path.get(ancestor_key) {
                for &ancestor_index in indices {
                    if targets[ancestor_index].kind() == TargetKind::File {
                        sets.union(child_index, ancestor_index);
                    }
                }
            }
            remainder = ancestor_key;
        }
    }

    let mut by_root: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for index in 0..count {
        let root = sets.find(index);
        by_root.entry(root).or_default().push(index);
    }

    let mut groups: Vec<Vec<usize>> = by_root
        .into_values()
        .filter(|group| group.len() > 1)
        .collect();
    groups.sort();

    let mut colliding = vec![false; count];
    for group in &groups {
        for &index in group {
            colliding[index] = true;
        }
    }

    CollisionReport {
        colliding,
        groups,
    }
}

fn validate_canonical_suffix(suffix: &str) -> Result<(), MappingError> {
    if !suffix.is_empty()
        && suffix
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    {
        Ok(())
    } else {
        Err(MappingError::InvalidCanonicalSuffix)
    }
}

fn ascii_lowercase(value: &str) -> String {
    let mut folded = String::with_capacity(value.len());
    for character in value.chars() {
        if character.is_ascii_uppercase() {
            folded.push(character.to_ascii_lowercase());
        } else {
            folded.push(character);
        }
    }
    folded
}

struct DisjointSet {
    parent: Vec<usize>,
    size: Vec<usize>,
}

impl DisjointSet {
    fn new(count: usize) -> Self {
        Self {
            parent: (0..count).collect(),
            size: vec![1; count],
        }
    }

    fn find(&mut self, mut index: usize) -> usize {
        while self.parent[index] != index {
            self.parent[index] =
                self.parent[self.parent[index]];
            index = self.parent[index];
        }
        index
    }

    fn union(&mut self, left: usize, right: usize) {
        let mut left_root = self.find(left);
        let mut right_root = self.find(right);

        if left_root == right_root {
            return;
        }

        if self.size[left_root] < self.size[right_root] {
            std::mem::swap(&mut left_root, &mut right_root);
        }

        self.parent[right_root] = left_root;
        self.size[left_root] += self.size[right_root];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn batch_file_mapping_preserves_parent_and_complete_name() {
        let target =
            map_batch_file_target(Path::new("a/song.WAV"), "mp3")
                .expect("valid batch mapping");

        assert_eq!(target.source_relative().as_str(), "a/song.WAV");
        assert_eq!(
            target.target_relative().as_str(),
            "a/song.WAV.mp3"
        );
        assert_eq!(target.kind(), TargetKind::File);
        assert_eq!(
            target.target_relative().to_path_buf(),
            PathBuf::from("a").join("song.WAV.mp3")
        );
    }

    #[test]
    fn root_level_and_compound_names_are_preserved() {
        let root_audio =
            map_batch_file_target(Path::new("song.WAV"), "mp3")
                .expect("root-level mapping");
        assert_eq!(
            root_audio.target_relative().as_str(),
            "song.WAV.mp3"
        );

        let compressed =
            map_batch_file_target(Path::new("a/doc.pdf"), "pdf")
                .expect("PDF compress mapping");
        assert_eq!(
            compressed.target_relative().as_str(),
            "a/doc.pdf.pdf"
        );
    }

    #[test]
    fn split_mapping_uses_a_pages_directory() {
        let target =
            map_batch_directory_target(Path::new("a/doc.pdf"), "pages")
                .expect("split mapping");

        assert_eq!(
            target.target_relative().as_str(),
            "a/doc.pdf.pages"
        );
        assert_eq!(target.kind(), TargetKind::Directory);
        assert!(target.kind().is_directory());
    }

    #[test]
    fn normalized_paths_use_slashes_and_skip_curdir() {
        let normalized =
            NormalizedRelativePath::from_path(Path::new("a/./b"))
                .expect("normalizable path");

        assert_eq!(normalized.as_str(), "a/b");
        assert_eq!(normalized.components(), &["a", "b"]);
        assert_eq!(normalized.file_name(), "b");
    }

    #[test]
    fn slash_separated_parser_rejects_non_normal_forms() {
        assert_eq!(
            NormalizedRelativePath::from_slash_separated("a//b"),
            Err(MappingError::InvalidRelativePathComponent)
        );
        assert_eq!(
            NormalizedRelativePath::from_slash_separated("../a"),
            Err(MappingError::ParentTraversal)
        );
        assert_eq!(
            NormalizedRelativePath::from_slash_separated("a/."),
            Err(MappingError::InvalidRelativePathComponent)
        );
        assert_eq!(
            NormalizedRelativePath::from_slash_separated(""),
            Err(MappingError::EmptyRelativePath)
        );
    }

    #[test]
    fn invalid_source_paths_are_rejected() {
        assert_eq!(
            map_batch_file_target(Path::new(""), "mp3"),
            Err(MappingError::EmptyRelativePath)
        );
        assert_eq!(
            map_batch_file_target(Path::new("."), "mp3"),
            Err(MappingError::EmptyRelativePath)
        );
        assert_eq!(
            map_batch_file_target(Path::new("a/../b"), "mp3"),
            Err(MappingError::ParentTraversal)
        );
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_source_component_is_rejected() {
        use std::os::unix::ffi::OsStringExt;

        let path = PathBuf::from(OsString::from_vec(vec![
            b'a', b'/', 0xff,
        ]));

        assert_eq!(
            map_batch_file_target(&path, "mp3"),
            Err(MappingError::NonUtf8Component)
        );
    }

    #[test]
    fn canonical_suffix_must_be_lowercase_alphanumeric() {
        for suffix in ["", ".mp3", "mp3 ", "MP3", "mp-3"] {
            assert_eq!(
                map_batch_file_target(
                    Path::new("a.wav"),
                    suffix
                ),
                Err(MappingError::InvalidCanonicalSuffix)
            );
        }
    }

    #[test]
    fn ascii_folding_changes_only_ascii_uppercase() {
        let path =
            NormalizedRelativePath::from_slash_separated(
                "Dir/ÄBC/Straße",
            )
            .expect("valid path");

        assert_eq!(path.ascii_folded(), "dir/Äbc/straße");
    }

    #[test]
    fn equal_ascii_folded_paths_form_one_collision_group() {
        let targets = vec![
            map_batch_file_target(
                Path::new("Dir/Photo.PNG"),
                "jpg",
            )
            .expect("first mapping"),
            map_batch_file_target(
                Path::new("dir/photo.png"),
                "jpg",
            )
            .expect("second mapping"),
        ];

        let report = detect_batch_collisions(&targets);
        assert!(report.has_collisions());
        assert_eq!(report.groups(), &[vec![0, 1]]);
        assert!(report.is_colliding(0));
        assert!(report.is_colliding(1));
        assert_eq!(
            report.colliding_indices().collect::<Vec<_>>(),
            vec![0, 1]
        );
    }

    #[test]
    fn non_ascii_case_differences_do_not_collide() {
        let targets = vec![
            map_batch_file_target(Path::new("Ä.png"), "jpg")
                .expect("first mapping"),
            map_batch_file_target(Path::new("ä.png"), "jpg")
                .expect("second mapping"),
        ];

        let report = detect_batch_collisions(&targets);
        assert!(!report.has_collisions());
        assert!(report.groups().is_empty());
    }

    #[test]
    fn file_target_blocks_every_proper_ancestor_directory() {
        let targets = vec![
            map_batch_file_target(Path::new("A"), "bin")
                .expect("ancestor file mapping"),
            map_batch_file_target(
                Path::new("a.BIN/c.txt"),
                "jpg",
            )
            .expect("descendant mapping"),
        ];

        assert_eq!(
            targets[0].target_relative().as_str(),
            "A.bin"
        );
        assert_eq!(
            targets[1].target_relative().as_str(),
            "a.BIN/c.txt.jpg"
        );

        let report = detect_batch_collisions(&targets);
        assert_eq!(report.groups(), &[vec![0, 1]]);
    }

    #[test]
    fn directory_target_may_be_an_ancestor() {
        let targets = vec![
            map_batch_directory_target(Path::new("A"), "pages")
                .expect("directory mapping"),
            map_batch_file_target(
                Path::new("a.PAGES/photo.txt"),
                "jpg",
            )
            .expect("descendant mapping"),
        ];

        let report = detect_batch_collisions(&targets);
        assert!(!report.has_collisions());
    }

    #[test]
    fn ancestor_matching_respects_component_boundaries() {
        let targets = vec![
            map_batch_file_target(Path::new("a"), "bin")
                .expect("file mapping"),
            map_batch_file_target(
                Path::new("a.bin2/photo.txt"),
                "jpg",
            )
            .expect("sibling-prefix mapping"),
        ];

        let report = detect_batch_collisions(&targets);
        assert!(!report.has_collisions());
    }

    #[test]
    fn independent_conflicts_produce_separate_sorted_groups() {
        let targets = vec![
            map_batch_file_target(Path::new("x"), "bin")
                .expect("index 0"),
            map_batch_file_target(
                Path::new("X.BIN/y.txt"),
                "jpg",
            )
            .expect("index 1"),
            map_batch_file_target(
                Path::new("Dir/One.png"),
                "jpg",
            )
            .expect("index 2"),
            map_batch_file_target(
                Path::new("dir/one.PNG"),
                "jpg",
            )
            .expect("index 3"),
        ];

        let report = detect_batch_collisions(&targets);
        assert_eq!(
            report.groups(),
            &[vec![0, 1], vec![2, 3]]
        );
        assert_eq!(
            report.colliding_indices().collect::<Vec<_>>(),
            vec![0, 1, 2, 3]
        );
    }

    #[test]
    fn empty_batch_has_no_collisions() {
        let report = detect_batch_collisions(&[]);
        assert_eq!(report.target_count(), 0);
        assert!(!report.has_collisions());
        assert!(report.groups().is_empty());
    }

    #[test]
    fn single_target_is_isolated_from_batch_mapping() {
        let path = PathBuf::from("exports").join("final.MP3");
        let single =
            SingleTarget::new(path.clone(), TargetKind::File);

        assert_eq!(single.output(), path.as_path());
        assert_eq!(single.kind(), TargetKind::File);

        let mapping = TargetMapping::from(single.clone());
        assert_eq!(mapping.kind(), TargetKind::File);
        assert_eq!(mapping.as_single(), Some(&single));
        assert!(mapping.as_batch().is_none());
    }
}

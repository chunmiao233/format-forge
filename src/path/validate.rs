//! Startup path validation and safe directory creation for format-forge.
//!
//! This module implements the pre-conversion checks from SPEC section 2.1:
//! input-root classification, merge PDF argument validation, output shape and
//! suffix validation, hard-link/in-place overwrite rejection, directory
//! overlap rejection, link-safe parent validation, and creation of missing
//! output roots or single-file parents only after validation succeeds.

use std::path::{Path, PathBuf};

use crate::error::{StartupCode, StartupError};
use crate::platform::{self, RootKind};

/// Minimum number of positional PDF inputs accepted by `pdf merge`.
pub const MERGE_MIN_INPUTS: usize = 2;

/// Maximum number of positional PDF inputs accepted by `pdf merge`.
pub const MERGE_MAX_INPUTS: usize = 64;

const AUDIO_TARGETS: [&str; 7] = ["mp3", "wav", "flac", "ogg", "m4a", "aac", "opus"];

const VIDEO_TARGETS: [&str; 5] = ["mp4", "mkv", "webm", "mov", "avi"];

const IMAGE_CANONICAL_TARGETS: [&str; 7] =
    ["png", "jpg", "webp", "gif", "bmp", "tiff", "avif"];

#[inline]
const fn args_error() -> StartupError {
    StartupError::new(StartupCode::Args)
}

#[inline]
const fn input_error() -> StartupError {
    StartupError::new(StartupCode::Input)
}

#[inline]
const fn output_error() -> StartupError {
    StartupError::new(StartupCode::Output)
}

/// The command family whose output-file suffix must be validated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutputFamily {
    Audio,
    Video,
    Image,
    Pdf,
}

/// Validates an input root path.
///
/// The root must be a local, UTF-8, readable regular file or real directory.
/// The root itself must not be a link or Windows reparse point. Any failure is
/// reported as the startup error code `INPUT`.
pub fn validate_input_root(path: &Path) -> Result<RootKind, StartupError> {
    if !platform::is_utf8_path(path) {
        return Err(input_error());
    }

    platform::validate_input_root(path).map_err(|_| input_error())
}

/// Alias for validating the single positional input used by non-merge commands.
pub fn validate_single_input(path: &Path) -> Result<RootKind, StartupError> {
    validate_input_root(path)
}

/// Validates that an input root is a real, readable directory.
pub fn validate_input_directory(path: &Path) -> Result<(), StartupError> {
    match validate_input_root(path)? {
        RootKind::Directory => Ok(()),
        RootKind::File => Err(input_error()),
    }
}

/// Returns whether the final extension of `path` is ASCII-case-insensitively
/// equal to `expected`.
#[must_use]
pub fn extension_matches_ascii(path: &Path, expected: &str) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case(expected))
}

/// Returns whether `path` has a final `.pdf` extension.
#[must_use]
pub fn has_pdf_extension(path: &Path) -> bool {
    extension_matches_ascii(path, "pdf")
}

/// Validates one positional input of `pdf merge`.
///
/// A merge input must be an existing readable regular PDF file and must not be
/// a link or directory. Any failure is reported as `INPUT`.
pub fn validate_merge_pdf_input(path: &Path) -> Result<(), StartupError> {
    match validate_input_root(path)? {
        RootKind::File => {}
        RootKind::Directory => return Err(input_error()),
    }

    if !has_pdf_extension(path) {
        return Err(input_error());
    }

    Ok(())
}

/// Validates the complete positional input list for `pdf merge`.
///
/// The count must be within 2–64 and every argument must be a regular PDF file.
/// Repeated paths are intentionally accepted.
pub fn validate_merge_inputs<P: AsRef<Path>>(inputs: &[P]) -> Result<(), StartupError> {
    if !(MERGE_MIN_INPUTS..=MERGE_MAX_INPUTS).contains(&inputs.len()) {
        return Err(args_error());
    }

    for input in inputs {
        let path: &Path = input.as_ref();
        validate_merge_pdf_input(path)?;
    }

    Ok(())
}

/// Validates that a file path's last extension is one of `accepted`.
///
/// Comparison is ASCII-case-insensitive. Missing, empty, or non-UTF-8
/// extensions fail with the startup code `ARGS`.
pub fn validate_output_extension(path: &Path, accepted: &[&str]) -> Result<(), StartupError> {
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return Err(args_error());
    };

    if extension.is_empty()
        || !accepted
            .iter()
            .any(|candidate| !candidate.is_empty() && extension.eq_ignore_ascii_case(candidate))
    {
        return Err(args_error());
    }

    Ok(())
}

fn is_known_target(target: &str, targets: &[&str]) -> bool {
    targets
        .iter()
        .any(|candidate| target.eq_ignore_ascii_case(candidate))
}

fn canonical_image_target(target: &str) -> Option<&'static str> {
    if target.eq_ignore_ascii_case("jpeg") {
        return Some("jpg");
    }

    if target.eq_ignore_ascii_case("tif") {
        return Some("tiff");
    }

    for candidate in IMAGE_CANONICAL_TARGETS {
        if target.eq_ignore_ascii_case(candidate) {
            return Some(candidate);
        }
    }

    None
}

/// Validates a single-file output suffix against the selected target format.
///
/// Audio and video targets use their exact table name. Image targets accept
/// `jpeg` as an alias for `jpg` and `tif` as an alias for `tiff`, both for the
/// target name and for the final output extension. PDF output must end in
/// `.pdf`.
pub fn validate_output_file_suffix(
    path: &Path,
    family: OutputFamily,
    target: &str,
) -> Result<(), StartupError> {
    match family {
        OutputFamily::Audio => {
            if !is_known_target(target, &AUDIO_TARGETS) {
                return Err(args_error());
            }
            validate_output_extension(path, &[target])
        }
        OutputFamily::Video => {
            if !is_known_target(target, &VIDEO_TARGETS) {
                return Err(args_error());
            }
            validate_output_extension(path, &[target])
        }
        OutputFamily::Image => {
            let Some(canonical) = canonical_image_target(target) else {
                return Err(args_error());
            };

            match canonical {
                "jpg" => validate_output_extension(path, &["jpg", "jpeg"]),
                "tiff" => validate_output_extension(path, &["tiff", "tif"]),
                other => validate_output_extension(path, &[other]),
            }
        }
        OutputFamily::Pdf => {
            if !target.eq_ignore_ascii_case("pdf") {
                return Err(args_error());
            }
            validate_output_extension(path, &["pdf"])
        }
    }
}

/// A validated single-file output target.
///
/// The parent chain has been checked for links and invalid components, the
/// target itself is not an existing real directory, the suffix is valid, and
/// the target is not the same file as any source (including hard links).
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct ValidatedFileOutput {
    path: PathBuf,
    occupied: bool,
}

impl ValidatedFileOutput {
    /// Returns the validated output path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns whether something already occupies the final target path.
    ///
    /// This includes broken links and special entries. Such a target must be
    /// reported as `SKIP EXISTS` by the caller rather than overwritten.
    #[must_use]
    pub const fn is_occupied(&self) -> bool {
        self.occupied
    }

    /// Creates missing parent directories for this validated file target.
    ///
    /// Must be called only after all startup arguments for the whole operation
    /// have passed validation.
    pub fn create_missing_parent_dirs(&self) -> Result<(), StartupError> {
        platform::create_parent_dirs_safe(&self.path).map_err(|_| output_error())
    }
}

/// A validated batch output-root directory.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct ValidatedOutputDirectory {
    path: PathBuf,
    existed: bool,
}

impl ValidatedOutputDirectory {
    /// Returns the validated output-root path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns whether the output root already existed as a real directory.
    #[must_use]
    pub const fn existed(&self) -> bool {
        self.existed
    }

    /// Safely creates the output root and any missing ancestors.
    ///
    /// Must be called only after all startup arguments for the whole operation
    /// have passed validation.
    pub fn create_output_root(&self) -> Result<(), StartupError> {
        platform::create_dir_all_safe(&self.path).map_err(|_| output_error())
    }
}

/// A validated output directory target for single-file `pdf split`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct ValidatedSplitOutputTarget {
    path: PathBuf,
    occupied: bool,
}

impl ValidatedSplitOutputTarget {
    /// Returns the validated target-directory path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns whether something already occupies the final target path.
    ///
    /// Existing split directories, even empty ones, and broken links must be
    /// reported as `SKIP EXISTS` by the caller.
    #[must_use]
    pub const fn is_occupied(&self) -> bool {
        self.occupied
    }

    /// Creates missing parent directories of the final split directory.
    ///
    /// The final split directory itself is not created here; it must be
    /// exclusively created only after all pages have been written and
    /// revalidated.
    pub fn create_missing_parent_dirs(&self) -> Result<(), StartupError> {
        platform::create_parent_dirs_safe(&self.path).map_err(|_| output_error())
    }
}

/// Validates a single-file output target.
///
/// `sources` must contain every source file that could be the same file as the
/// output target. The check follows final links and compares filesystem
/// identity, so hard links and symlink aliases are rejected as in-place writes.
pub fn validate_file_output<I, P>(
    output: &Path,
    sources: I,
    family: OutputFamily,
    target: &str,
) -> Result<ValidatedFileOutput, StartupError>
where
    I: IntoIterator<Item = P>,
    P: AsRef<Path>,
{
    if !platform::is_utf8_path(output) {
        return Err(output_error());
    }

    platform::validate_output_file_target(output).map_err(|_| output_error())?;
    validate_output_file_suffix(output, family, target)?;

    for source in sources {
        let source: &Path = source.as_ref();
        let same = platform::same_file(source, output).map_err(|_| output_error())?;
        if same {
            return Err(output_error());
        }
    }

    let occupied = platform::path_occupied(output).map_err(|_| output_error())?;

    Ok(ValidatedFileOutput {
        path: output.to_path_buf(),
        occupied,
    })
}

/// Validates a complete single-file-input/single-file-output operation.
///
/// The input must be a regular file; directory inputs require directory
/// outputs and must use a batch validation entry point instead.
pub fn validate_single_file_operation(
    input: &Path,
    output: &Path,
    family: OutputFamily,
    target: &str,
) -> Result<ValidatedFileOutput, StartupError> {
    match validate_input_root(input)? {
        RootKind::File => {}
        RootKind::Directory => return Err(output_error()),
    }

    validate_file_output(output, std::iter::once(input), family, target)
}

/// Validates, then safely creates missing parent directories for a single-file
/// output operation.
pub fn prepare_single_file_operation(
    input: &Path,
    output: &Path,
    family: OutputFamily,
    target: &str,
) -> Result<ValidatedFileOutput, StartupError> {
    let validated = validate_single_file_operation(input, output, family, target)?;
    validated.create_missing_parent_dirs()?;
    Ok(validated)
}

/// Validates, then safely creates missing parent directories for a generic
/// single-file output target.
pub fn prepare_file_output<I, P>(
    output: &Path,
    sources: I,
    family: OutputFamily,
    target: &str,
) -> Result<ValidatedFileOutput, StartupError>
where
    I: IntoIterator<Item = P>,
    P: AsRef<Path>,
{
    let validated = validate_file_output(output, sources, family, target)?;
    validated.create_missing_parent_dirs()?;
    Ok(validated)
}

/// Validates a batch output root against its directory input root.
///
/// The input must be a real directory. The output root must be absent or a
/// real directory whose path does not traverse links, and it must not be the
/// same as, inside, or an ancestor of the input root. Paths are compared using
/// the real location of the longest existing ancestor plus normalized remainder.
pub fn validate_batch_output_root(
    input_root: &Path,
    output_root: &Path,
) -> Result<ValidatedOutputDirectory, StartupError> {
    if validate_input_root(input_root)? != RootKind::Directory {
        return Err(input_error());
    }

    if !platform::is_utf8_path(output_root) {
        return Err(output_error());
    }

    let clean_output = platform::strip_trailing_separators(output_root);
    if clean_output.as_os_str().is_empty() {
        return Err(output_error());
    }

    platform::validate_output_directory_root(&clean_output).map_err(|_| output_error())?;

    let overlaps =
        platform::paths_overlap(input_root, &clean_output).map_err(|_| output_error())?;
    if overlaps {
        return Err(output_error());
    }

    let existed = platform::path_occupied(&clean_output).map_err(|_| output_error())?;

    Ok(ValidatedOutputDirectory {
        path: clean_output,
        existed,
    })
}

/// Validates, then safely creates a batch output root.
pub fn prepare_batch_output_root(
    input_root: &Path,
    output_root: &Path,
) -> Result<ValidatedOutputDirectory, StartupError> {
    let validated = validate_batch_output_root(input_root, output_root)?;
    validated.create_output_root()?;
    Ok(validated)
}

/// Validates the direct output-directory target of single-file `pdf split`.
///
/// Only the parent chain is required not to traverse links. The final path may
/// already be occupied by any entry, including an empty directory or a broken
/// link; that occupancy is returned for `SKIP EXISTS` handling.
pub fn validate_split_output_target(
    output: &Path,
) -> Result<ValidatedSplitOutputTarget, StartupError> {
    if !platform::is_utf8_path(output) {
        return Err(output_error());
    }

    let clean_output = platform::strip_trailing_separators(output);
    if clean_output.as_os_str().is_empty() {
        return Err(output_error());
    }

    platform::validate_local_argument(&clean_output).map_err(|_| output_error())?;
    platform::ensure_target_parent_safe(&clean_output).map_err(|_| output_error())?;

    let occupied = platform::path_occupied(&clean_output).map_err(|_| output_error())?;

    Ok(ValidatedSplitOutputTarget {
        path: clean_output,
        occupied,
    })
}

/// Validates, then safely creates missing parents for single-file `pdf split`.
pub fn prepare_split_output_target(
    output: &Path,
) -> Result<ValidatedSplitOutputTarget, StartupError> {
    let validated = validate_split_output_target(output)?;
    validated.create_missing_parent_dirs()?;
    Ok(validated)
}

/// Validates a complete `pdf merge` operation before any output directory is
/// created.
pub fn validate_merge_operation<P: AsRef<Path>>(
    inputs: &[P],
    output: &Path,
) -> Result<ValidatedFileOutput, StartupError> {
    validate_merge_inputs(inputs)?;

    validate_file_output(
        output,
        inputs.iter().map(|input| -> &Path { input.as_ref() }),
        OutputFamily::Pdf,
        "pdf",
    )
}

/// Validates, then safely creates missing parent directories for `pdf merge`.
pub fn prepare_merge_operation<P: AsRef<Path>>(
    inputs: &[P],
    output: &Path,
) -> Result<ValidatedFileOutput, StartupError> {
    let validated = validate_merge_operation(inputs, output)?;
    validated.create_missing_parent_dirs()?;
    Ok(validated)
}

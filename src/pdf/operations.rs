//! File-level PDF operations: merge, split, rotate, extract, and lossless
//! compression.
//!
//! Every operation completes all input parsing, page rewriting, serialization,
//! and read-back verification before publishing output. Normal files are
//! published with `persist_noclobber`; split writes all pages into a private
//! sibling staging directory before exclusively creating the final directory
//! and moving pages without overwrite.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use lopdf::Document;
use tempfile::{Builder, NamedTempFile, TempPath};

use super::compress::{compress_validated_pdf, PdfCompressError};
use super::input::{
    load_merge_pdfs, load_pdf, PageLimit, PdfInputError, ValidatedPdf,
    MAX_MERGE_INPUT_BYTES, MAX_PDF_INPUT_BYTES, MAX_SPLIT_PAGES,
};
use super::rewrite::{
    rewrite_single_document, rewrite_static_document, PageRewrite,
    PdfRewriteError, RewriteSource,
};
use super::verify::{
    snapshot_pages, verify_written_pdf, PageSnapshot, PdfVerifyError,
};
use crate::error::ReasonCode;
use crate::page_list::{PageList, PageRangeError};

/// Per-item PDF operation failure mapped directly to the protocol reason code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PdfOperationError {
    /// Reading or writing an application-owned path failed.
    Io,
    /// A size, page, or object limit was exceeded.
    Limit,
    /// Input was encrypted, including empty-password encryption.
    Encrypted,
    /// Input parsing, page-tree validation, rewriting, or verification failed.
    InvalidPdf,
    /// A requested page exceeds the source document's page count.
    PageRange,
    /// PDF serialization or Flate compression failed.
    PdfWrite,
    /// The destination already exists, including a broken link or split dir.
    Exists,
}

impl PdfOperationError {
    /// Returns the required per-item protocol reason code.
    #[must_use]
    pub const fn reason_code(self) -> ReasonCode {
        match self {
            Self::Io => ReasonCode::Io,
            Self::Limit => ReasonCode::Limit,
            Self::Encrypted => ReasonCode::Encrypted,
            Self::InvalidPdf => ReasonCode::InvalidPdf,
            Self::PageRange => ReasonCode::PageRange,
            Self::PdfWrite => ReasonCode::PdfWrite,
            Self::Exists => ReasonCode::Exists,
        }
    }
}

impl fmt::Display for PdfOperationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Io => "failed to read or write a PDF path",
            Self::Limit => "a PDF size, page, or object limit was exceeded",
            Self::Encrypted => "encrypted PDF input is not supported",
            Self::InvalidPdf => {
                "PDF parsing, page rewriting, or read-back verification failed"
            }
            Self::PageRange => {
                "a requested page exceeds the document page count"
            }
            Self::PdfWrite => "failed to serialize or compress the PDF output",
            Self::Exists => "the output path already exists",
        })
    }
}

impl std::error::Error for PdfOperationError {}

impl From<PdfInputError> for PdfOperationError {
    fn from(error: PdfInputError) -> Self {
        match error {
            PdfInputError::Io => Self::Io,
            PdfInputError::Limit => Self::Limit,
            PdfInputError::Encrypted => Self::Encrypted,
            PdfInputError::InvalidPdf => Self::InvalidPdf,
        }
    }
}

impl From<PdfRewriteError> for PdfOperationError {
    fn from(error: PdfRewriteError) -> Self {
        match error {
            PdfRewriteError::InvalidPdf => Self::InvalidPdf,
            PdfRewriteError::Limit => Self::Limit,
        }
    }
}

impl From<PdfCompressError> for PdfOperationError {
    fn from(error: PdfCompressError) -> Self {
        match error {
            PdfCompressError::InvalidPdf => Self::InvalidPdf,
            PdfCompressError::Limit => Self::Limit,
            PdfCompressError::PdfWrite => Self::PdfWrite,
        }
    }
}

impl From<PdfVerifyError> for PdfOperationError {
    fn from(_: PdfVerifyError) -> Self {
        Self::InvalidPdf
    }
}

impl From<PageRangeError> for PdfOperationError {
    fn from(_: PageRangeError) -> Self {
        Self::PageRange
    }
}

/// A validated clockwise PDF rotation angle accepted by `pdf rotate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RotationAngle {
    /// Rotate clockwise by 90 degrees.
    Deg90,
    /// Rotate clockwise by 180 degrees.
    Deg180,
    /// Rotate clockwise by 270 degrees.
    Deg270,
}

impl RotationAngle {
    /// Returns the clockwise angle in degrees.
    #[must_use]
    pub const fn degrees(self) -> i32 {
        match self {
            Self::Deg90 => 90,
            Self::Deg180 => 180,
            Self::Deg270 => 270,
        }
    }

    /// Converts an exact degree value into a supported rotation angle.
    #[must_use]
    pub const fn from_degrees(degrees: i32) -> Option<Self> {
        match degrees {
            90 => Some(Self::Deg90),
            180 => Some(Self::Deg180),
            270 => Some(Self::Deg270),
            _ => None,
        }
    }

    /// Converts an exact degree value into a supported rotation angle.
    #[must_use]
    pub const fn new(degrees: i32) -> Option<Self> {
        Self::from_degrees(degrees)
    }
}

/// Error returned when an integer is not one of 90, 180, or 270.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InvalidRotationAngle {
    degrees: i32,
}

impl InvalidRotationAngle {
    /// Returns the rejected value.
    #[must_use]
    pub const fn degrees(self) -> i32 {
        self.degrees
    }
}

impl fmt::Display for InvalidRotationAngle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "rotation angle {} is invalid; expected 90, 180, or 270",
            self.degrees
        )
    }
}

impl std::error::Error for InvalidRotationAngle {}

impl TryFrom<i32> for RotationAngle {
    type Error = InvalidRotationAngle;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        Self::from_degrees(value)
            .ok_or(InvalidRotationAngle { degrees: value })
    }
}

/// Merges the supplied PDFs in parameter order into one static PDF.
///
/// The caller is responsible for the startup-level 2–64 input-count and
/// extension checks. This operation checks destination occupancy before
/// decoding any input and publishes only after all inputs, rewriting,
/// serialization, and read-back verification succeed.
pub fn merge<P: AsRef<Path>>(
    inputs: &[P],
    output: &Path,
) -> Result<(), PdfOperationError> {
    reject_existing(output)?;

    let pdfs = load_merge_pdfs(inputs)?;
    let mut document = merge_documents(&pdfs)?;
    publish_document(&mut document, output)
}

/// Serializes every page of a validated PDF into an in-memory PDF document.
///
/// The caller is responsible for staging, verifying, and publishing the
/// resulting page bytes.
pub fn split(
    pdf: &ValidatedPdf,
) -> Result<Vec<Vec<u8>>, PdfOperationError> {
    let mut pages = Vec::with_capacity(pdf.page_count());

    for page_id in pdf.page_ids() {
        let mut page_document = rewrite_single_document(
            pdf.document(),
            &[PageRewrite::keep(*page_id)],
        )?;

        let bytes = serialize_document_to_vec(&mut page_document)?;
        pages.push(bytes);
    }

    Ok(pages)
}

/// Splits every page of one PDF into `page-0001.pdf`, `page-0002.pdf`, and so
/// on inside a newly created output directory.
///
/// All pages are written and verified in a private sibling staging directory
/// before the final directory is exclusively created.
pub fn split_to_directory(
    input: &Path,
    output_dir: &Path,
) -> Result<(), PdfOperationError> {
    reject_existing(output_dir)?;

    let pdf = load_pdf(input, PageLimit::Split)?;
    let page_count = pdf.page_count();

    if page_count == 0 {
        return Err(PdfOperationError::InvalidPdf);
    }
    if page_count > MAX_SPLIT_PAGES {
        return Err(PdfOperationError::Limit);
    }

    let parent = parent_directory(output_dir);
    fs::create_dir_all(parent).map_err(|_| PdfOperationError::Io)?;

    let staging = Builder::new()
        .prefix(".format-forge-split-")
        .tempdir_in(parent)
        .map_err(|_| PdfOperationError::Io)?;

    let mut staged_pages: Vec<TempPath> =
        Vec::with_capacity(page_count);

    for page_id in pdf.page_ids() {
        let mut page_document = rewrite_single_document(
            pdf.document(),
            &[PageRewrite::keep(*page_id)],
        )?;
        let expected = snapshot_pages(&page_document)?;

        let mut named = Builder::new()
            .prefix(".format-forge-page-")
            .suffix(".tmp")
            .tempfile_in(staging.path())
            .map_err(|_| PdfOperationError::Io)?;

        write_pdf(&mut page_document, &mut named)?;
        let temp_path = named.into_temp_path();
        let verify_path: &Path = temp_path.as_ref();
        verify_written_pdf(verify_path, expected.as_slice())?;

        staged_pages.push(temp_path);
    }

    match fs::create_dir(output_dir) {
        Ok(()) => {}
        Err(error)
            if error.kind() == io::ErrorKind::AlreadyExists =>
        {
            return Err(PdfOperationError::Exists);
        }
        Err(_) => return Err(PdfOperationError::Io),
    }

    let mut published: Vec<PathBuf> =
        Vec::with_capacity(staged_pages.len());

    for (index, temp_path) in staged_pages.into_iter().enumerate() {
        let destination =
            output_dir.join(split_page_filename(index + 1));

        if let Err(error) = temp_path.persist_noclobber(&destination) {
            let reason = persist_error_reason(&error.error);
            drop(error);

            cleanup_split_publication(&published, output_dir);
            return Err(reason);
        }

        published.push(destination);
    }

    Ok(())
}

/// Rotates selected pages clockwise while preserving page order.
///
/// When `pages` is `None`, every page is rotated. Otherwise only selected
/// pages receive the delta, and inherited `/Rotate` values are resolved onto
/// each rewritten page without modifying shared parent nodes.
pub fn rotate(
    input: &Path,
    angle: RotationAngle,
    pages: Option<&PageList>,
    output: &Path,
) -> Result<(), PdfOperationError> {
    reject_existing(output)?;

    let pdf = load_pdf(input, PageLimit::Standard)?;
    let mut document = rotate_document(&pdf, angle, pages)?;
    publish_document(&mut document, output)
}

/// Extracts selected pages in the exact order of the page list.
pub fn extract(
    input: &Path,
    pages: &PageList,
    output: &Path,
) -> Result<(), PdfOperationError> {
    reject_existing(output)?;

    let pdf = load_pdf(input, PageLimit::Standard)?;
    let mut document = extract_document(&pdf, pages)?;
    publish_document(&mut document, output)
}

/// Rewrites one PDF as static pages and losslessly Flate-compresses eligible
/// unfiltered streams.
pub fn compress(
    input: &Path,
    output: &Path,
) -> Result<(), PdfOperationError> {
    reject_existing(output)?;

    let pdf = load_pdf(input, PageLimit::Standard)?;
    let mut document = compress_document(&pdf)?;
    publish_document(&mut document, output)
}

/// Merges already validated PDFs in slice order into a new static document.
pub fn merge_documents(
    pdfs: &[ValidatedPdf],
) -> Result<Document, PdfOperationError> {
    if pdfs.is_empty() {
        return Err(PdfOperationError::InvalidPdf);
    }

    let mut total_bytes = 0_u64;

    for pdf in pdfs {
        if pdf.input_bytes() > MAX_PDF_INPUT_BYTES {
            return Err(PdfOperationError::Limit);
        }

        total_bytes = total_bytes
            .checked_add(pdf.input_bytes())
            .ok_or(PdfOperationError::Limit)?;

        if total_bytes > MAX_MERGE_INPUT_BYTES {
            return Err(PdfOperationError::Limit);
        }
    }

    let rewrites = pdfs
        .iter()
        .map(|pdf| {
            pdf.page_ids()
                .iter()
                .copied()
                .map(PageRewrite::keep)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();

    let sources = pdfs
        .iter()
        .zip(rewrites.iter())
        .map(|(pdf, pages)| {
            RewriteSource::new(pdf.document(), pages.as_slice())
        })
        .collect::<Vec<_>>();

    rewrite_static_document(&sources).map_err(Into::into)
}

/// Produces the rotated static document without writing it.
pub fn rotate_document(
    pdf: &ValidatedPdf,
    angle: RotationAngle,
    pages: Option<&PageList>,
) -> Result<Document, PdfOperationError> {
    let page_count = pdf.page_count();

    if let Some(selection) = pages {
        selection.validate_page_count(page_count)?;
    }

    let angle_degrees = angle.degrees();
    let mut rewrite_pages = Vec::with_capacity(page_count);

    for (index, page_id) in pdf.page_ids().iter().copied().enumerate() {
        let page_number = u64::try_from(index + 1)
            .map_err(|_| PdfOperationError::Limit)?;

        let rotate_page = match pages {
            None => true,
            Some(selection) => selection.contains(page_number),
        };

        rewrite_pages.push(if rotate_page {
            PageRewrite::rotated(page_id, angle_degrees)
        } else {
            PageRewrite::keep(page_id)
        });
    }

    rewrite_single_document(pdf.document(), &rewrite_pages)
        .map_err(Into::into)
}

/// Produces a static document containing only the selected pages in list
/// order, without writing it.
pub fn extract_document(
    pdf: &ValidatedPdf,
    pages: &PageList,
) -> Result<Document, PdfOperationError> {
    let selected_pages = pages.selected_pages(pdf.page_count())?;
    let mut rewrite_pages = Vec::with_capacity(selected_pages.len());

    for page_number in selected_pages {
        let zero_based = page_number
            .checked_sub(1)
            .ok_or(PdfOperationError::InvalidPdf)?;
        let page_id = pdf
            .page_ids()
            .get(zero_based)
            .copied()
            .ok_or(PdfOperationError::InvalidPdf)?;

        rewrite_pages.push(PageRewrite::keep(page_id));
    }

    rewrite_single_document(pdf.document(), &rewrite_pages)
        .map_err(Into::into)
}

/// Produces the compressed static document without writing it.
pub fn compress_document(
    pdf: &ValidatedPdf,
) -> Result<Document, PdfOperationError> {
    compress_validated_pdf(pdf).map_err(Into::into)
}

/// Serializes one in-memory document into a byte vector.
fn serialize_document_to_vec(
    document: &mut Document,
) -> Result<Vec<u8>, PdfOperationError> {
    let mut bytes = Vec::new();
    document
        .save_to(&mut bytes)
        .map_err(|_| PdfOperationError::PdfWrite)?;
    Ok(bytes)
}

/// Represents one completed PDF write whose bytes must pass through this
/// writer so I/O failures can be distinguished from serialization failures.
struct TrackingWriter<'a> {
    inner: &'a mut File,
    io_failed: bool,
}

impl Write for TrackingWriter<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        match self.inner.write(buffer) {
            Ok(written) => Ok(written),
            Err(error) => {
                self.io_failed = true;
                Err(error)
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.inner.flush() {
            Ok(()) => Ok(()),
            Err(error) => {
                self.io_failed = true;
                Err(error)
            }
        }
    }
}

/// Serializes, flushes, and syncs one PDF into a temporary file.
fn write_pdf(
    document: &mut Document,
    temporary: &mut NamedTempFile,
) -> Result<(), PdfOperationError> {
    let (save_result, io_failed) = {
        let mut writer = TrackingWriter {
            inner: temporary.as_file_mut(),
            io_failed: false,
        };
        let result = document.save_to(&mut writer);
        (result, writer.io_failed)
    };

    if save_result.is_err() {
        return Err(if io_failed {
            PdfOperationError::Io
        } else {
            PdfOperationError::PdfWrite
        });
    }

    temporary
        .as_file_mut()
        .flush()
        .map_err(|_| PdfOperationError::Io)?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|_| PdfOperationError::Io)?;

    Ok(())
}

/// Captures expected output snapshots, writes a verified temporary PDF, and
/// publishes it without overwriting an existing target.
fn publish_document(
    document: &mut Document,
    output: &Path,
) -> Result<(), PdfOperationError> {
    let expected = snapshot_pages(document)?;
    publish_document_with_snapshots(document, output, expected.as_slice())
}

fn publish_document_with_snapshots(
    document: &mut Document,
    output: &Path,
    expected: &[PageSnapshot],
) -> Result<(), PdfOperationError> {
    reject_existing(output)?;

    let parent = parent_directory(output);
    fs::create_dir_all(parent).map_err(|_| PdfOperationError::Io)?;

    let mut named = Builder::new()
        .prefix(".format-forge-pdf-")
        .suffix(".tmp")
        .tempfile_in(parent)
        .map_err(|_| PdfOperationError::Io)?;

    write_pdf(document, &mut named)?;

    // Close the file before reopening it for read-back verification.
    let temp_path = named.into_temp_path();
    let verify_path: &Path = temp_path.as_ref();
    verify_written_pdf(verify_path, expected)?;

    temp_path
        .persist_noclobber(output)
        .map_err(|error| persist_error_reason(&error.error))?;

    Ok(())
}

fn reject_existing(path: &Path) -> Result<(), PdfOperationError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(PdfOperationError::Exists),
        Err(error)
            if error.kind() == io::ErrorKind::NotFound =>
        {
            Ok(())
        }
        Err(_) => Err(PdfOperationError::Io),
    }
}

fn persist_error_reason(error: &io::Error) -> PdfOperationError {
    if error.kind() == io::ErrorKind::AlreadyExists {
        PdfOperationError::Exists
    } else {
        PdfOperationError::Io
    }
}

fn parent_directory(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

fn split_page_filename(page_number: usize) -> String {
    format!("page-{page_number:04}.pdf")
}

fn cleanup_split_publication(
    published: &[PathBuf],
    output_dir: &Path,
) {
    for path in published.iter().rev() {
        let _ = fs::remove_file(path);
    }

    // Only removes the directory if it is now empty; foreign files are kept.
    let _ = fs::remove_dir(output_dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_angle_accepts_only_supported_values() {
        assert_eq!(
            RotationAngle::try_from(90).expect("valid angle"),
            RotationAngle::Deg90
        );
        assert_eq!(
            RotationAngle::try_from(180).expect("valid angle"),
            RotationAngle::Deg180
        );
        assert_eq!(
            RotationAngle::try_from(270).expect("valid angle"),
            RotationAngle::Deg270
        );

        for invalid in [0, 45, 89, 91, 360, -90] {
            assert!(RotationAngle::try_from(invalid).is_err());
        }
    }

    #[test]
    fn split_page_names_are_four_digit_continuous() {
        assert_eq!(split_page_filename(1), "page-0001.pdf");
        assert_eq!(split_page_filename(12), "page-0012.pdf");
        assert_eq!(split_page_filename(200), "page-0200.pdf");
    }
}

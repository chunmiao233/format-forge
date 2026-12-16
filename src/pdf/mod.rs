//! Static, offline PDF processing.
//!
//! This module exposes PDF input validation, static page rewriting, lossless
//! stream compression, post-write verification, and the five file-level PDF
//! operations: merge, split, rotate, extract, and compress.

pub mod compress;
pub mod input;
pub mod operations;
pub mod rewrite;
pub mod verify;

pub use self::compress::{
    compress_validated_pdf, PdfCompressError,
};
pub use self::input::{
    load_merge_pdfs, load_pdf, PageLimit, PdfInputError, ValidatedPdf,
    MAX_MERGE_FILES, MAX_MERGE_INPUT_BYTES, MAX_PAGES_PER_ITEM,
    MAX_PDF_INPUT_BYTES, MAX_SPLIT_PAGES,
};
pub use self::operations::{
    compress, compress_document, extract, extract_document, merge,
    merge_documents, rotate, rotate_document, split, InvalidRotationAngle,
    PdfOperationError, RotationAngle,
};
pub use self::rewrite::{
    keep_pages, rewrite_single_document, rewrite_static_document,
    PageRewrite, PdfRewriteError, RewriteSource,
};
pub use self::verify::{
    snapshot_pages, verify_pdf_file, verify_written_pdf,
    verify_written_pdf_against_snapshots, ExpectedPdfPages, PageSnapshot,
    PdfVerifyError,
};

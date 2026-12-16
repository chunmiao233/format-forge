//! Command-line interface for `format-forge`.
//!
//! This module gathers the validated command model, strict parser, and English
//! help text, and re-exports the unified [`Command`] enum for the execution
//! layer.

pub mod help;
pub mod parse;
pub mod types;

pub use self::types::{
    AudioBitrate, AudioCommand, AudioCommandError, Command, ImageCommand,
    ImageCommandError, ImageQuality, InvalidImageQuality, InvalidJobCount,
    InvalidResize, JobCount, PageSelection, PdfCommand, PdfCompressCommand,
    PdfExtractCommand, PdfMergeCommand, PdfMergeCommandError, PdfRotateCommand,
    PdfSplitCommand, Resize, RotationAngle, VideoCommand, DEFAULT_JOBS,
    MAX_IMAGE_QUALITY, MAX_JOBS, MAX_PDF_MERGE_INPUTS, MAX_RESIZE_DIMENSION,
    MIN_IMAGE_QUALITY, MIN_JOBS, MIN_PDF_MERGE_INPUTS, MIN_RESIZE_DIMENSION,
};

pub use self::parse::{
    parse_args, parse_env, parse_env_args, parse_from, CliInvocation, HelpLevel,
    HelpTopic, ParseError, ParseErrorKind, ParseOutcome, ParseResult,
};

pub use self::help::{
    audio, for_page, image, pdf, pdf_compress, pdf_extract, pdf_merge,
    pdf_rotate, pdf_split, root, video, HelpPage, AUDIO_HELP, IMAGE_HELP,
    PDF_COMPRESS_HELP, PDF_EXTRACT_HELP, PDF_HELP, PDF_MERGE_HELP,
    PDF_ROTATE_HELP, PDF_SPLIT_HELP, ROOT_HELP, VIDEO_HELP,
};

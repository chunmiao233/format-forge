//! Strongly typed command and option models produced by CLI parsing.
//!
//! This module contains only validated, parsed values. Raw argument syntax,
//! path checks, output suffix checks, and filesystem validation happen before
//! commands are constructed.

use std::ffi::{OsStr, OsString};
use std::fmt;

use crate::image_formats::ImageFormat;
use crate::media_formats::{AudioFormat, VideoFormat};
use crate::page_list::PageList;

/// Minimum accepted value for `--jobs`.
pub const MIN_JOBS: u8 = 1;

/// Maximum accepted value for `--jobs`.
pub const MAX_JOBS: u8 = 8;

/// Default value for `--jobs`.
pub const DEFAULT_JOBS: u8 = 2;

/// Minimum number of input paths accepted by `pdf merge`.
pub const MIN_PDF_MERGE_INPUTS: usize = 2;

/// Maximum number of input paths accepted by `pdf merge`.
pub const MAX_PDF_MERGE_INPUTS: usize = 64;

/// Minimum accepted `--quality` value.
pub const MIN_IMAGE_QUALITY: u8 = 1;

/// Maximum accepted `--quality` value.
pub const MAX_IMAGE_QUALITY: u8 = 100;

/// Minimum accepted width or height for `--resize`.
pub const MIN_RESIZE_DIMENSION: u32 = 1;

/// Maximum accepted width or height for `--resize`.
pub const MAX_RESIZE_DIMENSION: u32 = 16_384;

/// A validated worker count from `-j` / `--jobs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JobCount(u8);

impl JobCount {
    /// Minimum worker count.
    pub const MIN: Self = Self(MIN_JOBS);

    /// Maximum worker count.
    pub const MAX: Self = Self(MAX_JOBS);

    /// Default worker count (2).
    pub const DEFAULT: Self = Self(DEFAULT_JOBS);

    /// Creates a worker count in the inclusive range 1 through 8.
    pub const fn new(value: u8) -> Result<Self, InvalidJobCount> {
        if value >= MIN_JOBS && value <= MAX_JOBS {
            Ok(Self(value))
        } else {
            Err(InvalidJobCount { value })
        }
    }

    /// Returns the validated worker count.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }

    /// Returns the worker count as a `usize` suitable for Rayon.
    #[must_use]
    pub const fn as_usize(self) -> usize {
        self.0 as usize
    }
}

impl Default for JobCount {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl TryFrom<u8> for JobCount {
    type Error = InvalidJobCount;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<JobCount> for u8 {
    fn from(value: JobCount) -> Self {
        value.0
    }
}

impl From<JobCount> for usize {
    fn from(value: JobCount) -> Self {
        value.0 as usize
    }
}

/// Error returned when a worker count is outside 1 through 8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidJobCount {
    value: u8,
}

impl InvalidJobCount {
    /// The rejected value.
    #[must_use]
    pub const fn value(self) -> u8 {
        self.value
    }
}

impl fmt::Display for InvalidJobCount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "jobs must be between {} and {}; got {}",
            MIN_JOBS, MAX_JOBS, self.value
        )
    }
}

impl std::error::Error for InvalidJobCount {}

/// Bitrate values accepted by `--bitrate`, in kbit/s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AudioBitrate {
    Kbps64,
    Kbps96,
    Kbps128,
    Kbps160,
    Kbps192,
    Kbps256,
    Kbps320,
}

impl AudioBitrate {
    /// All accepted bitrate values in ascending order.
    pub const ALL: [Self; 7] = [
        Self::Kbps64,
        Self::Kbps96,
        Self::Kbps128,
        Self::Kbps160,
        Self::Kbps192,
        Self::Kbps256,
        Self::Kbps320,
    ];

    /// Default bitrate for lossy audio targets.
    pub const DEFAULT: Self = Self::Kbps128;

    /// Returns the numeric value in kbit/s.
    #[must_use]
    pub const fn kbps(self) -> u16 {
        match self {
            Self::Kbps64 => 64,
            Self::Kbps96 => 96,
            Self::Kbps128 => 128,
            Self::Kbps160 => 160,
            Self::Kbps192 => 192,
            Self::Kbps256 => 256,
            Self::Kbps320 => 320,
        }
    }

    /// Converts an accepted numeric bitrate to its typed representation.
    #[must_use]
    pub const fn from_kbps(kbps: u16) -> Option<Self> {
        match kbps {
            64 => Some(Self::Kbps64),
            96 => Some(Self::Kbps96),
            128 => Some(Self::Kbps128),
            160 => Some(Self::Kbps160),
            192 => Some(Self::Kbps192),
            256 => Some(Self::Kbps256),
            320 => Some(Self::Kbps320),
            _ => None,
        }
    }
}

impl Default for AudioBitrate {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Validated image quality in the inclusive range 1 through 100.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ImageQuality(u8);

impl ImageQuality {
    /// Minimum accepted quality.
    pub const MIN: Self = Self(MIN_IMAGE_QUALITY);

    /// Maximum accepted quality.
    pub const MAX: Self = Self(MAX_IMAGE_QUALITY);

    /// Default quality for JPEG output.
    pub const JPEG_DEFAULT: Self =
        Self(crate::image_formats::DEFAULT_JPEG_QUALITY);

    /// Default quality for AVIF output.
    pub const AVIF_DEFAULT: Self =
        Self(crate::image_formats::DEFAULT_AVIF_QUALITY);

    /// Creates a validated image quality.
    pub const fn new(value: u8) -> Result<Self, InvalidImageQuality> {
        if value >= MIN_IMAGE_QUALITY && value <= MAX_IMAGE_QUALITY {
            Ok(Self(value))
        } else {
            Err(InvalidImageQuality { value })
        }
    }

    /// Returns the numeric quality value.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}

/// Error returned when image quality is outside 1 through 100.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidImageQuality {
    value: u8,
}

impl InvalidImageQuality {
    /// The rejected quality value.
    #[must_use]
    pub const fn value(self) -> u8 {
        self.value
    }
}

impl fmt::Display for InvalidImageQuality {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "quality must be between {} and {}; got {}",
            MIN_IMAGE_QUALITY, MAX_IMAGE_QUALITY, self.value
        )
    }
}

impl std::error::Error for InvalidImageQuality {}

/// Validated `--resize` bounds for image processing.
///
/// The values are an upper bounding box; they do not by themselves request
/// upscaling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Resize {
    width: u32,
    height: u32,
}

impl Resize {
    /// Creates resize bounds with each dimension in the inclusive range
    /// 1 through 16384.
    pub const fn new(width: u32, height: u32) -> Result<Self, InvalidResize> {
        if width >= MIN_RESIZE_DIMENSION
            && width <= MAX_RESIZE_DIMENSION
            && height >= MIN_RESIZE_DIMENSION
            && height <= MAX_RESIZE_DIMENSION
        {
            Ok(Self { width, height })
        } else {
            Err(InvalidResize { width, height })
        }
    }

    /// Returns the maximum output width.
    #[must_use]
    pub const fn width(self) -> u32 {
        self.width
    }

    /// Returns the maximum output height.
    #[must_use]
    pub const fn height(self) -> u32 {
        self.height
    }
}

/// Error returned for an invalid resize bounding box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidResize {
    width: u32,
    height: u32,
}

impl InvalidResize {
    /// The rejected width.
    #[must_use]
    pub const fn width(self) -> u32 {
        self.width
    }

    /// The rejected height.
    #[must_use]
    pub const fn height(self) -> u32 {
        self.height
    }
}

impl fmt::Display for InvalidResize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "resize dimensions must each be between {} and {}; got {}x{}",
            MIN_RESIZE_DIMENSION,
            MAX_RESIZE_DIMENSION,
            self.width,
            self.height
        )
    }
}

impl std::error::Error for InvalidResize {}

/// Clockwise PDF page rotation accepted by `pdf rotate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RotationAngle {
    /// Rotate 90 degrees clockwise.
    Degrees90,
    /// Rotate 180 degrees clockwise.
    Degrees180,
    /// Rotate 270 degrees clockwise.
    Degrees270,
}

impl RotationAngle {
    /// Converts one of the accepted degree values to a rotation.
    #[must_use]
    pub const fn from_degrees(degrees: u16) -> Option<Self> {
        match degrees {
            90 => Some(Self::Degrees90),
            180 => Some(Self::Degrees180),
            270 => Some(Self::Degrees270),
            _ => None,
        }
    }

    /// Returns the clockwise rotation in degrees.
    #[must_use]
    pub const fn degrees(self) -> u16 {
        match self {
            Self::Degrees90 => 90,
            Self::Degrees180 => 180,
            Self::Degrees270 => 270,
        }
    }
}

/// Page selection for `pdf rotate`.
///
/// `All` is the default when `--pages` is omitted. `Selected` retains the
/// validated, non-overlapping page-list structure and list order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageSelection {
    /// Select every page in the document.
    All,
    /// Select only the pages described by the parsed page list.
    Selected(PageList),
}

impl PageSelection {
    /// Returns the selection used when `--pages` is omitted.
    #[must_use]
    pub const fn all() -> Self {
        Self::All
    }

    /// Converts an optional `--pages` value to a selection.
    #[must_use]
    pub fn from_optional(page_list: Option<PageList>) -> Self {
        match page_list {
            Some(list) => Self::Selected(list),
            None => Self::All,
        }
    }

    /// Returns whether all pages are selected.
    #[must_use]
    pub const fn is_all(&self) -> bool {
        matches!(self, Self::All)
    }

    /// Returns the explicit page list, if one was supplied.
    #[must_use]
    pub fn as_page_list(&self) -> Option<&PageList> {
        match self {
            Self::All => None,
            Self::Selected(list) => Some(list),
        }
    }

    /// Consumes the selection and returns the explicit page list, if any.
    #[must_use]
    pub fn into_page_list(self) -> Option<PageList> {
        match self {
            Self::All => None,
            Self::Selected(list) => Some(list),
        }
    }
}

/// Parsed `format-forge audio` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioCommand {
    input: OsString,
    target: AudioFormat,
    output: OsString,
    bitrate: Option<AudioBitrate>,
    jobs: JobCount,
}

impl AudioCommand {
    /// Constructs a parsed audio command.
    ///
    /// For lossy targets, `bitrate = None` resolves to the default 128 kbit/s.
    /// For WAV and FLAC, `bitrate` must be `None`.
    pub fn new(
        input: OsString,
        target: AudioFormat,
        output: OsString,
        bitrate: Option<AudioBitrate>,
        jobs: JobCount,
    ) -> Result<Self, AudioCommandError> {
        let resolved_bitrate = if target.accepts_bitrate() {
            Some(bitrate.unwrap_or(AudioBitrate::DEFAULT))
        } else {
            if bitrate.is_some() {
                return Err(AudioCommandError::BitrateNotAllowed { target });
            }
            None
        };

        Ok(Self {
            input,
            target,
            output,
            bitrate: resolved_bitrate,
            jobs,
        })
    }

    /// Source file or directory path, preserved as an `OsString`.
    #[must_use]
    pub fn input(&self) -> &OsStr {
        self.input.as_os_str()
    }

    /// Requested output format.
    #[must_use]
    pub const fn target(&self) -> AudioFormat {
        self.target
    }

    /// Output file or directory root path, preserved as an `OsString`.
    #[must_use]
    pub fn output(&self) -> &OsStr {
        self.output.as_os_str()
    }

    /// Resolved bitrate, or `None` for a lossless target.
    #[must_use]
    pub const fn bitrate(&self) -> Option<AudioBitrate> {
        self.bitrate
    }

    /// Resolved bitrate in kbit/s, or `None` for a lossless target.
    #[must_use]
    pub const fn bitrate_kbps(&self) -> Option<u16> {
        match self.bitrate {
            Some(bitrate) => Some(bitrate.kbps()),
            None => None,
        }
    }

    /// Worker count for source-file parallel processing.
    #[must_use]
    pub const fn jobs(&self) -> JobCount {
        self.jobs
    }
}

/// Error returned while constructing an audio command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCommandError {
    /// `--bitrate` was supplied for a lossless target.
    BitrateNotAllowed {
        /// The lossless target format.
        target: AudioFormat,
    },
}

impl fmt::Display for AudioCommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BitrateNotAllowed { target } => write!(
                f,
                "bitrate is not accepted for lossless audio target '{}'",
                target.as_str()
            ),
        }
    }
}

impl std::error::Error for AudioCommandError {}

/// Parsed `format-forge video` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoCommand {
    input: OsString,
    target: VideoFormat,
    output: OsString,
    mute: bool,
    jobs: JobCount,
}

impl VideoCommand {
    /// Constructs a parsed video command.
    #[must_use]
    pub fn new(
        input: OsString,
        target: VideoFormat,
        output: OsString,
        mute: bool,
        jobs: JobCount,
    ) -> Self {
        Self {
            input,
            target,
            output,
            mute,
            jobs,
        }
    }

    /// Source file or directory path, preserved as an `OsString`.
    #[must_use]
    pub fn input(&self) -> &OsStr {
        self.input.as_os_str()
    }

    /// Requested output format.
    #[must_use]
    pub const fn target(&self) -> VideoFormat {
        self.target
    }

    /// Output file or directory root path, preserved as an `OsString`.
    #[must_use]
    pub fn output(&self) -> &OsStr {
        self.output.as_os_str()
    }

    /// Whether all audio tracks must be removed.
    #[must_use]
    pub const fn is_muted(&self) -> bool {
        self.mute
    }

    /// Worker count for source-file parallel processing.
    #[must_use]
    pub const fn jobs(&self) -> JobCount {
        self.jobs
    }
}

/// Parsed `format-forge image` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageCommand {
    input: OsString,
    target: ImageFormat,
    output: OsString,
    resize: Option<Resize>,
    quality: Option<ImageQuality>,
    jobs: JobCount,
}

impl ImageCommand {
    /// Constructs a parsed image command.
    ///
    /// For JPEG and AVIF targets, `quality = None` resolves to that target's
    /// documented default. For all other targets, `quality` must be `None`.
    pub fn new(
        input: OsString,
        target: ImageFormat,
        output: OsString,
        resize: Option<Resize>,
        quality: Option<ImageQuality>,
        jobs: JobCount,
    ) -> Result<Self, ImageCommandError> {
        let resolved_quality = match target {
            ImageFormat::Jpeg => {
                Some(quality.unwrap_or(ImageQuality::JPEG_DEFAULT))
            }
            ImageFormat::Avif => {
                Some(quality.unwrap_or(ImageQuality::AVIF_DEFAULT))
            }
            _ => {
                if quality.is_some() {
                    return Err(ImageCommandError::QualityNotAllowed { target });
                }
                None
            }
        };

        Ok(Self {
            input,
            target,
            output,
            resize,
            quality: resolved_quality,
            jobs,
        })
    }

    /// Source file or directory path, preserved as an `OsString`.
    #[must_use]
    pub fn input(&self) -> &OsStr {
        self.input.as_os_str()
    }

    /// Requested output format.
    #[must_use]
    pub const fn target(&self) -> ImageFormat {
        self.target
    }

    /// Output file or directory root path, preserved as an `OsString`.
    #[must_use]
    pub fn output(&self) -> &OsStr {
        self.output.as_os_str()
    }

    /// Optional bounding box; `None` means the original dimensions.
    #[must_use]
    pub const fn resize(&self) -> Option<Resize> {
        self.resize
    }

    /// Resolved lossy quality for JPEG or AVIF, and `None` otherwise.
    #[must_use]
    pub const fn quality(&self) -> Option<ImageQuality> {
        self.quality
    }

    /// Worker count for source-file parallel processing.
    #[must_use]
    pub const fn jobs(&self) -> JobCount {
        self.jobs
    }
}

/// Error returned while constructing an image command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageCommandError {
    /// `--quality` was supplied for a target that does not accept it.
    QualityNotAllowed {
        /// The target format that rejects quality.
        target: ImageFormat,
    },
}

impl fmt::Display for ImageCommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::QualityNotAllowed { target } => write!(
                f,
                "quality is not accepted for image target '{}'",
                target.canonical_suffix()
            ),
        }
    }
}

impl std::error::Error for ImageCommandError {}

/// Parsed `format-forge pdf merge` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfMergeCommand {
    inputs: Vec<OsString>,
    output: OsString,
}

impl PdfMergeCommand {
    /// Constructs a merge command with between 2 and 64 input paths.
    ///
    /// Input order is retained and repeated paths are allowed.
    pub fn new(
        inputs: Vec<OsString>,
        output: OsString,
    ) -> Result<Self, PdfMergeCommandError> {
        let count = inputs.len();
        if count < MIN_PDF_MERGE_INPUTS || count > MAX_PDF_MERGE_INPUTS {
            return Err(PdfMergeCommandError { count });
        }

        Ok(Self { inputs, output })
    }

    /// Input paths in their original argument order.
    #[must_use]
    pub fn inputs(&self) -> &[OsString] {
        &self.inputs
    }

    /// Output PDF file path.
    #[must_use]
    pub fn output(&self) -> &OsStr {
        self.output.as_os_str()
    }
}

/// Error returned when merge input count is outside 2 through 64.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfMergeCommandError {
    count: usize,
}

impl PdfMergeCommandError {
    /// The rejected number of input paths.
    #[must_use]
    pub const fn count(self) -> usize {
        self.count
    }
}

impl fmt::Display for PdfMergeCommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "pdf merge requires between {} and {} input files; got {}",
            MIN_PDF_MERGE_INPUTS, MAX_PDF_MERGE_INPUTS, self.count
        )
    }
}

impl std::error::Error for PdfMergeCommandError {}

/// Parsed `format-forge pdf split` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfSplitCommand {
    input: OsString,
    output_dir: OsString,
    jobs: JobCount,
}

impl PdfSplitCommand {
    /// Constructs a parsed split command.
    #[must_use]
    pub fn new(
        input: OsString,
        output_dir: OsString,
        jobs: JobCount,
    ) -> Self {
        Self {
            input,
            output_dir,
            jobs,
        }
    }

    /// Source PDF file or directory path.
    #[must_use]
    pub fn input(&self) -> &OsStr {
        self.input.as_os_str()
    }

    /// Output directory root path.
    #[must_use]
    pub fn output_dir(&self) -> &OsStr {
        self.output_dir.as_os_str()
    }

    /// Worker count for source-PDF parallel processing.
    #[must_use]
    pub const fn jobs(&self) -> JobCount {
        self.jobs
    }
}

/// Parsed `format-forge pdf rotate` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfRotateCommand {
    input: OsString,
    angle: RotationAngle,
    pages: PageSelection,
    output: OsString,
    jobs: JobCount,
}

impl PdfRotateCommand {
    /// Constructs a parsed rotate command.
    ///
    /// An omitted `--pages` value resolves to [`PageSelection::All`].
    #[must_use]
    pub fn new(
        input: OsString,
        angle: RotationAngle,
        pages: Option<PageList>,
        output: OsString,
        jobs: JobCount,
    ) -> Self {
        Self {
            input,
            angle,
            pages: PageSelection::from_optional(pages),
            output,
            jobs,
        }
    }

    /// Source PDF file or directory path.
    #[must_use]
    pub fn input(&self) -> &OsStr {
        self.input.as_os_str()
    }

    /// Clockwise rotation to apply.
    #[must_use]
    pub const fn angle(&self) -> RotationAngle {
        self.angle
    }

    /// Resolved page selection.
    #[must_use]
    pub const fn pages(&self) -> &PageSelection {
        &self.pages
    }

    /// Output PDF file or directory root path.
    #[must_use]
    pub fn output(&self) -> &OsStr {
        self.output.as_os_str()
    }

    /// Worker count for source-PDF parallel processing.
    #[must_use]
    pub const fn jobs(&self) -> JobCount {
        self.jobs
    }
}

/// Parsed `format-forge pdf extract` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfExtractCommand {
    input: OsString,
    pages: PageList,
    output: OsString,
    jobs: JobCount,
}

impl PdfExtractCommand {
    /// Constructs a parsed extract command.
    #[must_use]
    pub fn new(
        input: OsString,
        pages: PageList,
        output: OsString,
        jobs: JobCount,
    ) -> Self {
        Self {
            input,
            pages,
            output,
            jobs,
        }
    }

    /// Source PDF file or directory path.
    #[must_use]
    pub fn input(&self) -> &OsStr {
        self.input.as_os_str()
    }

    /// Required page list, retaining its original order.
    #[must_use]
    pub const fn pages(&self) -> &PageList {
        &self.pages
    }

    /// Output PDF file or directory root path.
    #[must_use]
    pub fn output(&self) -> &OsStr {
        self.output.as_os_str()
    }

    /// Worker count for source-PDF parallel processing.
    #[must_use]
    pub const fn jobs(&self) -> JobCount {
        self.jobs
    }
}

/// Parsed `format-forge pdf compress` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfCompressCommand {
    input: OsString,
    output: OsString,
    jobs: JobCount,
}

impl PdfCompressCommand {
    /// Constructs a parsed compress command.
    #[must_use]
    pub fn new(
        input: OsString,
        output: OsString,
        jobs: JobCount,
    ) -> Self {
        Self {
            input,
            output,
            jobs,
        }
    }

    /// Source PDF file or directory path.
    #[must_use]
    pub fn input(&self) -> &OsStr {
        self.input.as_os_str()
    }

    /// Output PDF file or directory root path.
    #[must_use]
    pub fn output(&self) -> &OsStr {
        self.output.as_os_str()
    }

    /// Worker count for source-PDF parallel processing.
    #[must_use]
    pub const fn jobs(&self) -> JobCount {
        self.jobs
    }
}

/// Parsed PDF subcommand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PdfCommand {
    Merge(PdfMergeCommand),
    Split(PdfSplitCommand),
    Rotate(PdfRotateCommand),
    Extract(PdfExtractCommand),
    Compress(PdfCompressCommand),
}

/// Parsed top-level conversion command.
///
/// Help and version handling are control-flow actions resolved by the CLI
/// parser and are not conversion commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Audio(AudioCommand),
    Video(VideoCommand),
    Image(ImageCommand),
    Pdf(PdfCommand),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_count_defaults_and_bounds_are_enforced() {
        assert_eq!(JobCount::default(), JobCount::DEFAULT);
        assert_eq!(JobCount::default().get(), 2);
        assert_eq!(JobCount::new(1).expect("minimum").as_usize(), 1);
        assert_eq!(JobCount::new(8).expect("maximum").as_usize(), 8);
        assert_eq!(JobCount::new(0).unwrap_err().value(), 0);
        assert_eq!(JobCount::new(9).unwrap_err().value(), 9);
    }

    #[test]
    fn audio_command_resolves_default_and_rejects_lossless_bitrate() {
        let lossy = AudioCommand::new(
            OsString::from("song.wav"),
            AudioFormat::Mp3,
            OsString::from("song.wav.mp3"),
            None,
            JobCount::DEFAULT,
        )
        .expect("valid lossy command");

        assert_eq!(lossy.bitrate(), Some(AudioBitrate::Kbps128));
        assert_eq!(lossy.bitrate_kbps(), Some(128));

        let lossless = AudioCommand::new(
            OsString::from("song.mp3"),
            AudioFormat::Flac,
            OsString::from("song.flac"),
            None,
            JobCount::DEFAULT,
        )
        .expect("valid lossless command");
        assert_eq!(lossless.bitrate(), None);

        let error = AudioCommand::new(
            OsString::from("song.mp3"),
            AudioFormat::Wav,
            OsString::from("song.wav"),
            Some(AudioBitrate::Kbps192),
            JobCount::DEFAULT,
        )
        .expect_err("lossless target rejects bitrate");
        assert_eq!(
            error,
            AudioCommandError::BitrateNotAllowed {
                target: AudioFormat::Wav
            }
        );
    }

    #[test]
    fn image_command_resolves_target_specific_quality_defaults() {
        let jpeg = ImageCommand::new(
            OsString::from("photo.png"),
            ImageFormat::Jpeg,
            OsString::from("photo.jpg"),
            None,
            None,
            JobCount::DEFAULT,
        )
        .expect("valid JPEG command");
        assert_eq!(jpeg.quality(), Some(ImageQuality::JPEG_DEFAULT));
        assert_eq!(jpeg.quality().map(ImageQuality::get), Some(85));

        let avif = ImageCommand::new(
            OsString::from("photo.png"),
            ImageFormat::Avif,
            OsString::from("photo.avif"),
            None,
            None,
            JobCount::DEFAULT,
        )
        .expect("valid AVIF command");
        assert_eq!(avif.quality(), Some(ImageQuality::AVIF_DEFAULT));
        assert_eq!(avif.quality().map(ImageQuality::get), Some(70));

        let png = ImageCommand::new(
            OsString::from("photo.jpg"),
            ImageFormat::Png,
            OsString::from("photo.png"),
            None,
            None,
            JobCount::DEFAULT,
        )
        .expect("valid PNG command");
        assert_eq!(png.quality(), None);

        let error = ImageCommand::new(
            OsString::from("photo.jpg"),
            ImageFormat::Png,
            OsString::from("photo.png"),
            None,
            Some(ImageQuality::new(80).expect("valid quality")),
            JobCount::DEFAULT,
        )
        .expect_err("PNG rejects quality");
        assert_eq!(
            error,
            ImageCommandError::QualityNotAllowed {
                target: ImageFormat::Png
            }
        );
    }

    #[test]
    fn resize_dimensions_are_bounded() {
        let resize = Resize::new(16_384, 1).expect("boundary dimensions");
        assert_eq!(resize.width(), 16_384);
        assert_eq!(resize.height(), 1);

        assert!(Resize::new(0, 1).is_err());
        assert!(Resize::new(1, 16_385).is_err());
    }

    #[test]
    fn rotation_angle_accepts_only_documented_values() {
        assert_eq!(
            RotationAngle::from_degrees(90),
            Some(RotationAngle::Degrees90)
        );
        assert_eq!(
            RotationAngle::from_degrees(180),
            Some(RotationAngle::Degrees180)
        );
        assert_eq!(
            RotationAngle::from_degrees(270),
            Some(RotationAngle::Degrees270)
        );
        assert_eq!(RotationAngle::from_degrees(0), None);
        assert_eq!(RotationAngle::from_degrees(360), None);
        assert_eq!(RotationAngle::Degrees90.degrees(), 90);
    }

    #[test]
    fn rotate_omitted_pages_means_all_pages() {
        let command = PdfRotateCommand::new(
            OsString::from("input.pdf"),
            RotationAngle::Degrees90,
            None,
            OsString::from("output.pdf"),
            JobCount::DEFAULT,
        );

        assert_eq!(command.pages(), &PageSelection::All);
        assert!(command.pages().is_all());
        assert!(command.pages().as_page_list().is_none());
    }

    #[test]
    fn rotate_selected_pages_retains_parsed_page_list() {
        let list = PageList::parse("3,1-2").expect("valid page list");
        let command = PdfRotateCommand::new(
            OsString::from("input.pdf"),
            RotationAngle::Degrees180,
            Some(list.clone()),
            OsString::from("output.pdf"),
            JobCount::DEFAULT,
        );

        assert_eq!(
            command.pages(),
            &PageSelection::Selected(list)
        );
        assert!(!command.pages().is_all());
    }

    #[test]
    fn merge_enforces_input_count_and_preserves_order() {
        let inputs = vec![
            OsString::from("second.pdf"),
            OsString::from("first.pdf"),
        ];
        let command = PdfMergeCommand::new(
            inputs.clone(),
            OsString::from("merged.pdf"),
        )
        .expect("valid merge command");

        assert_eq!(command.inputs(), inputs.as_slice());

        let too_few =
            PdfMergeCommand::new(vec![OsString::from("one.pdf")], "out.pdf".into())
                .expect_err("one input is insufficient");
        assert_eq!(too_few.count(), 1);

        let too_many = PdfMergeCommand::new(
            (0..=MAX_PDF_MERGE_INPUTS)
                .map(|index| OsString::from(format!("{index}.pdf")))
                .collect(),
            OsString::from("merged.pdf"),
        )
        .expect_err("65 inputs exceed the limit");
        assert_eq!(too_many.count(), MAX_PDF_MERGE_INPUTS + 1);
    }
}

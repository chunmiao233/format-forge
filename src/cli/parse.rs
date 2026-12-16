//! Strict command-line parsing from raw `OsString` arguments.
//!
//! The parser preserves path arguments as `OsString`, rejects option
//! abbreviations and duplicate switches, supports `--` as an option
//! terminator, and produces the strongly typed command models in
//! [`crate::cli::types`].

use std::ffi::{OsStr, OsString};
use std::fmt;

use crate::cli::types::{
    AudioBitrate, AudioCommand, Command, ImageCommand, ImageQuality, JobCount,
    PdfCommand, PdfCompressCommand, PdfExtractCommand, PdfMergeCommand,
    PdfRotateCommand, PdfSplitCommand, Resize, RotationAngle, VideoCommand,
};
use crate::error::{StartupCode, StartupError};
use crate::image_formats::ImageFormat;
use crate::media_formats::{AudioFormat, VideoFormat};
use crate::page_list::PageList;

/// The level for which help was requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HelpTopic {
    Root,
    Audio,
    Video,
    Image,
    Pdf,
    PdfMerge,
    PdfSplit,
    PdfRotate,
    PdfExtract,
    PdfCompress,
}

/// Alias for [`HelpTopic`].
pub type HelpLevel = HelpTopic;

/// Result of parsing a complete invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseOutcome {
    /// A validated conversion command.
    Command(Command),
    /// Help was requested at the indicated command level.
    Help(HelpTopic),
    /// Root version was requested.
    Version,
}

/// Alias for [`ParseOutcome`].
pub type CliInvocation = ParseOutcome;

/// Convenience result alias used by this module.
pub type ParseResult = Result<ParseOutcome, ParseError>;

/// Classified command-line invocation error.
///
/// Every parse error maps to startup code `ARGS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParseErrorKind {
    EmptyInvocation,
    MissingSubcommand,
    UnknownSubcommand,
    UnknownOption,
    MissingOptionValue,
    UnexpectedOptionValue,
    DuplicateOption,
    MissingRequiredOption,
    InvalidOptionValue,
    OptionNotAllowed,
    InvalidPositionalCount,
}

/// Strict command-line parsing error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ParseError {
    kind: ParseErrorKind,
}

impl ParseError {
    const fn new(kind: ParseErrorKind) -> Self {
        Self { kind }
    }

    /// Returns the classified parsing failure.
    #[must_use]
    pub const fn kind(self) -> ParseErrorKind {
        self.kind
    }

    /// Parse errors are always startup `ARGS` errors.
    #[must_use]
    pub const fn startup_code(self) -> StartupCode {
        StartupCode::Args
    }

    /// Converts this error to the protocol startup error.
    #[must_use]
    pub const fn startup_error(self) -> StartupError {
        StartupError::new(StartupCode::Args)
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self.kind {
            ParseErrorKind::EmptyInvocation => "no command was supplied",
            ParseErrorKind::MissingSubcommand => "a subcommand is required",
            ParseErrorKind::UnknownSubcommand => "unknown subcommand",
            ParseErrorKind::UnknownOption => "unknown option",
            ParseErrorKind::MissingOptionValue => "option requires a value",
            ParseErrorKind::UnexpectedOptionValue => {
                "option does not accept a value"
            }
            ParseErrorKind::DuplicateOption => "option was supplied more than once",
            ParseErrorKind::MissingRequiredOption => "required option is missing",
            ParseErrorKind::InvalidOptionValue => "invalid option value",
            ParseErrorKind::OptionNotAllowed => {
                "option is not allowed for this command"
            }
            ParseErrorKind::InvalidPositionalCount => {
                "wrong number of positional arguments"
            }
        };
        f.write_str(message)
    }
}

impl std::error::Error for ParseError {}

impl From<ParseError> for StartupError {
    fn from(error: ParseError) -> Self {
        error.startup_error()
    }
}

/// Parses arguments that do not include the program name.
pub fn parse_args<I>(args: I) -> ParseResult
where
    I: IntoIterator,
    I::Item: Into<OsString>,
{
    let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    if args.is_empty() {
        return Err(ParseError::new(ParseErrorKind::EmptyInvocation));
    }

    parse_root(&args)
}

/// Parses the current process arguments, skipping `argv[0]`.
pub fn parse_env() -> ParseResult {
    parse_args(std::env::args_os().skip(1))
}

/// Alias for [`parse_args`].
pub fn parse_from<I>(args: I) -> ParseResult
where
    I: IntoIterator,
    I::Item: Into<OsString>,
{
    parse_args(args)
}

/// Alias for [`parse_env`].
pub fn parse_env_args() -> ParseResult {
    parse_env()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OptionName {
    Help,
    Version,
    To,
    Output,
    Bitrate,
    Jobs,
    Mute,
    Resize,
    Quality,
    Angle,
    Pages,
}

#[derive(Debug)]
enum ParsedOption {
    Flag(OptionName),
    Value(OptionName, OsString),
}

#[derive(Debug, Default)]
struct RawOptions {
    to: Option<OsString>,
    output: Option<OsString>,
    bitrate: Option<OsString>,
    jobs: Option<OsString>,
    mute: bool,
    resize: Option<OsString>,
    quality: Option<OsString>,
    angle: Option<OsString>,
    pages: Option<OsString>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LeafCommand {
    Audio,
    Video,
    Image,
    PdfMerge,
    PdfSplit,
    PdfRotate,
    PdfExtract,
    PdfCompress,
}

fn parse_root(args: &[OsString]) -> ParseResult {
    let mut index = 0usize;
    let mut options_enabled = true;

    while index < args.len() {
        let token = &args[index];

        if options_enabled {
            if is_option_terminator(token) {
                options_enabled = false;
                index += 1;
                continue;
            }

            if is_option_token(token) {
                if is_help_token(token) {
                    return Ok(ParseOutcome::Help(HelpTopic::Root));
                }
                if is_version_token(token) {
                    return Ok(ParseOutcome::Version);
                }
                return Err(ParseError::new(ParseErrorKind::UnknownOption));
            }
        }

        let Some(name) = token.to_str() else {
            return Err(ParseError::new(ParseErrorKind::UnknownSubcommand));
        };

        index += 1;

        return match name {
            "audio" => parse_leaf(
                &args[index..],
                LeafCommand::Audio,
                HelpTopic::Audio,
            ),
            "video" => parse_leaf(
                &args[index..],
                LeafCommand::Video,
                HelpTopic::Video,
            ),
            "image" => parse_leaf(
                &args[index..],
                LeafCommand::Image,
                HelpTopic::Image,
            ),
            "pdf" => parse_pdf(&args[index..]),
            _ => Err(ParseError::new(ParseErrorKind::UnknownSubcommand)),
        };
    }

    Err(ParseError::new(ParseErrorKind::MissingSubcommand))
}

fn parse_pdf(args: &[OsString]) -> ParseResult {
    let mut index = 0usize;
    let mut options_enabled = true;

    while index < args.len() {
        let token = &args[index];

        if options_enabled {
            if is_option_terminator(token) {
                options_enabled = false;
                index += 1;
                continue;
            }

            if is_option_token(token) {
                if is_help_token(token) {
                    return Ok(ParseOutcome::Help(HelpTopic::Pdf));
                }
                return Err(ParseError::new(ParseErrorKind::UnknownOption));
            }
        }

        let Some(name) = token.to_str() else {
            return Err(ParseError::new(ParseErrorKind::UnknownSubcommand));
        };

        index += 1;

        return match name {
            "merge" => parse_leaf(
                &args[index..],
                LeafCommand::PdfMerge,
                HelpTopic::PdfMerge,
            ),
            "split" => parse_leaf(
                &args[index..],
                LeafCommand::PdfSplit,
                HelpTopic::PdfSplit,
            ),
            "rotate" => parse_leaf(
                &args[index..],
                LeafCommand::PdfRotate,
                HelpTopic::PdfRotate,
            ),
            "extract" => parse_leaf(
                &args[index..],
                LeafCommand::PdfExtract,
                HelpTopic::PdfExtract,
            ),
            "compress" => parse_leaf(
                &args[index..],
                LeafCommand::PdfCompress,
                HelpTopic::PdfCompress,
            ),
            _ => Err(ParseError::new(ParseErrorKind::UnknownSubcommand)),
        };
    }

    Err(ParseError::new(ParseErrorKind::MissingSubcommand))
}

fn parse_leaf(
    args: &[OsString],
    command: LeafCommand,
    help_topic: HelpTopic,
) -> ParseResult {
    let mut positionals = Vec::new();
    let mut raw = RawOptions::default();
    let mut options_enabled = true;
    let mut index = 0usize;

    while index < args.len() {
        let token = &args[index];

        if options_enabled {
            if is_option_terminator(token) {
                options_enabled = false;
                index += 1;
                continue;
            }

            if is_option_token(token) {
                let parsed = parse_option_at(args, &mut index)?;

                match parsed {
                    ParsedOption::Flag(OptionName::Help) => {
                        return Ok(ParseOutcome::Help(help_topic));
                    }
                    ParsedOption::Flag(OptionName::Version) => {
                        return Err(option_not_allowed());
                    }
                    ParsedOption::Flag(OptionName::Mute) => {
                        if raw.mute {
                            return Err(ParseError::new(
                                ParseErrorKind::DuplicateOption,
                            ));
                        }
                        raw.mute = true;
                    }
                    ParsedOption::Flag(_) => {
                        return Err(ParseError::new(
                            ParseErrorKind::UnknownOption,
                        ));
                    }
                    ParsedOption::Value(name, value) => {
                        assign_option_value(&mut raw, name, value)?;
                    }
                }

                continue;
            }
        }

        positionals.push(token.clone());
        index += 1;
    }

    build_command(command, raw, positionals)
}

fn assign_option_value(
    raw: &mut RawOptions,
    name: OptionName,
    value: OsString,
) -> Result<(), ParseError> {
    let slot = match name {
        OptionName::To => &mut raw.to,
        OptionName::Output => &mut raw.output,
        OptionName::Bitrate => &mut raw.bitrate,
        OptionName::Jobs => &mut raw.jobs,
        OptionName::Resize => &mut raw.resize,
        OptionName::Quality => &mut raw.quality,
        OptionName::Angle => &mut raw.angle,
        OptionName::Pages => &mut raw.pages,
        OptionName::Help | OptionName::Version | OptionName::Mute => {
            return Err(ParseError::new(ParseErrorKind::UnknownOption));
        }
    };

    if slot.is_some() {
        return Err(ParseError::new(ParseErrorKind::DuplicateOption));
    }

    *slot = Some(value);
    Ok(())
}

fn parse_option_at(
    args: &[OsString],
    cursor: &mut usize,
) -> Result<ParsedOption, ParseError> {
    let token = args
        .get(*cursor)
        .cloned()
        .ok_or_else(|| ParseError::new(ParseErrorKind::UnknownOption))?;
    *cursor += 1;

    let bytes = token.as_encoded_bytes();

    if bytes.starts_with(b"--") {
        let equals_index = bytes.iter().position(|&byte| byte == b'=');
        let name_end = equals_index.unwrap_or(bytes.len());
        let name_bytes = &bytes[..name_end];

        let name_string = std::str::from_utf8(name_bytes)
            .map_err(|_| ParseError::new(ParseErrorKind::UnknownOption))?;

        let name = match name_string {
            "--help" => OptionName::Help,
            "--version" => OptionName::Version,
            "--to" => OptionName::To,
            "--output" => OptionName::Output,
            "--bitrate" => OptionName::Bitrate,
            "--jobs" => OptionName::Jobs,
            "--mute" => OptionName::Mute,
            "--resize" => OptionName::Resize,
            "--quality" => OptionName::Quality,
            "--angle" => OptionName::Angle,
            "--pages" => OptionName::Pages,
            _ => return Err(ParseError::new(ParseErrorKind::UnknownOption)),
        };

        if is_flag_option(name) {
            if equals_index.is_some() {
                return Err(ParseError::new(
                    ParseErrorKind::UnexpectedOptionValue,
                ));
            }
            return Ok(ParsedOption::Flag(name));
        }

        let value = match equals_index {
            Some(index) => os_suffix(&token, index + 1),
            None => take_next_value(args, cursor)?,
        };

        if value.is_empty() {
            return Err(ParseError::new(ParseErrorKind::MissingOptionValue));
        }

        return Ok(ParsedOption::Value(name, value));
    }

    // Single-dash options. A lone "-" is a positional argument and is never
    // passed to this function.
    if bytes == b"-h" {
        return Ok(ParsedOption::Flag(OptionName::Help));
    }
    if bytes == b"-V" {
        return Ok(ParsedOption::Flag(OptionName::Version));
    }
    if bytes == b"-o" {
        let value = take_next_value(args, cursor)?;
        if value.is_empty() {
            return Err(ParseError::new(ParseErrorKind::MissingOptionValue));
        }
        return Ok(ParsedOption::Value(OptionName::Output, value));
    }
    if bytes == b"-j" {
        let value = take_next_value(args, cursor)?;
        if value.is_empty() {
            return Err(ParseError::new(ParseErrorKind::MissingOptionValue));
        }
        return Ok(ParsedOption::Value(OptionName::Jobs, value));
    }

    // Attached short-option values, for example `-j4` or `-oout.mp3`.
    if bytes.len() > 2 && bytes.starts_with(b"-o") {
        let value = os_suffix(&token, 2);
        if value.is_empty() {
            return Err(ParseError::new(ParseErrorKind::MissingOptionValue));
        }
        return Ok(ParsedOption::Value(OptionName::Output, value));
    }
    if bytes.len() > 2 && bytes.starts_with(b"-j") {
        let value = os_suffix(&token, 2);
        if value.is_empty() {
            return Err(ParseError::new(ParseErrorKind::MissingOptionValue));
        }
        return Ok(ParsedOption::Value(OptionName::Jobs, value));
    }

    Err(ParseError::new(ParseErrorKind::UnknownOption))
}

fn take_next_value(
    args: &[OsString],
    cursor: &mut usize,
) -> Result<OsString, ParseError> {
    let Some(next) = args.get(*cursor) else {
        return Err(ParseError::new(ParseErrorKind::MissingOptionValue));
    };

    if is_option_token(next) {
        return Err(ParseError::new(ParseErrorKind::MissingOptionValue));
    }

    *cursor += 1;
    Ok(next.clone())
}

fn build_command(
    command: LeafCommand,
    raw: RawOptions,
    positionals: Vec<OsString>,
) -> ParseResult {
    match command {
        LeafCommand::Audio => build_audio(raw, positionals),
        LeafCommand::Video => build_video(raw, positionals),
        LeafCommand::Image => build_image(raw, positionals),
        LeafCommand::PdfMerge => build_pdf_merge(raw, positionals),
        LeafCommand::PdfSplit => build_pdf_split(raw, positionals),
        LeafCommand::PdfRotate => build_pdf_rotate(raw, positionals),
        LeafCommand::PdfExtract => build_pdf_extract(raw, positionals),
        LeafCommand::PdfCompress => build_pdf_compress(raw, positionals),
    }
}

fn build_audio(
    raw: RawOptions,
    positionals: Vec<OsString>,
) -> ParseResult {
    if raw.mute
        || raw.resize.is_some()
        || raw.quality.is_some()
        || raw.angle.is_some()
        || raw.pages.is_some()
    {
        return Err(option_not_allowed());
    }

    let RawOptions {
        to,
        output,
        bitrate,
        jobs,
        mute: _,
        resize: _,
        quality: _,
        angle: _,
        pages: _,
    } = raw;

    let input = single_positional(positionals)?;
    let target = parse_audio_target(&to.ok_or_else(missing_required)?)?;
    let output = output.ok_or_else(missing_required)?;
    let bitrate = match bitrate {
        Some(value) => Some(parse_bitrate(&value)?),
        None => None,
    };
    let jobs = resolve_jobs(jobs)?;

    let command = AudioCommand::new(input, target, output, bitrate, jobs)
        .map_err(|_| invalid_option_value())?;

    Ok(ParseOutcome::Command(Command::Audio(command)))
}

fn build_video(
    raw: RawOptions,
    positionals: Vec<OsString>,
) -> ParseResult {
    if raw.bitrate.is_some()
        || raw.resize.is_some()
        || raw.quality.is_some()
        || raw.angle.is_some()
        || raw.pages.is_some()
    {
        return Err(option_not_allowed());
    }

    let RawOptions {
        to,
        output,
        bitrate: _,
        jobs,
        mute,
        resize: _,
        quality: _,
        angle: _,
        pages: _,
    } = raw;

    let input = single_positional(positionals)?;
    let target = parse_video_target(&to.ok_or_else(missing_required)?)?;
    let output = output.ok_or_else(missing_required)?;
    let jobs = resolve_jobs(jobs)?;

    let command = VideoCommand::new(input, target, output, mute, jobs);
    Ok(ParseOutcome::Command(Command::Video(command)))
}

fn build_image(
    raw: RawOptions,
    positionals: Vec<OsString>,
) -> ParseResult {
    if raw.bitrate.is_some()
        || raw.mute
        || raw.angle.is_some()
        || raw.pages.is_some()
    {
        return Err(option_not_allowed());
    }

    let RawOptions {
        to,
        output,
        bitrate: _,
        jobs,
        mute: _,
        resize,
        quality,
        angle: _,
        pages: _,
    } = raw;

    let input = single_positional(positionals)?;
    let target = parse_image_target(&to.ok_or_else(missing_required)?)?;
    let output = output.ok_or_else(missing_required)?;

    let resize = match resize {
        Some(value) => Some(parse_resize(&value)?),
        None => None,
    };
    let quality = match quality {
        Some(value) => Some(parse_quality(&value)?),
        None => None,
    };
    let jobs = resolve_jobs(jobs)?;

    let command = ImageCommand::new(
        input, target, output, resize, quality, jobs,
    )
    .map_err(|_| invalid_option_value())?;

    Ok(ParseOutcome::Command(Command::Image(command)))
}

fn build_pdf_merge(
    raw: RawOptions,
    positionals: Vec<OsString>,
) -> ParseResult {
    if raw.to.is_some()
        || raw.bitrate.is_some()
        || raw.jobs.is_some()
        || raw.mute
        || raw.resize.is_some()
        || raw.quality.is_some()
        || raw.angle.is_some()
        || raw.pages.is_some()
    {
        return Err(option_not_allowed());
    }

    let output = raw.output.ok_or_else(missing_required)?;
    let command = PdfMergeCommand::new(positionals, output)
        .map_err(|_| {
            ParseError::new(ParseErrorKind::InvalidPositionalCount)
        })?;

    Ok(ParseOutcome::Command(Command::Pdf(PdfCommand::Merge(
        command,
    ))))
}

fn build_pdf_split(
    raw: RawOptions,
    positionals: Vec<OsString>,
) -> ParseResult {
    if raw.to.is_some()
        || raw.bitrate.is_some()
        || raw.mute
        || raw.resize.is_some()
        || raw.quality.is_some()
        || raw.angle.is_some()
        || raw.pages.is_some()
    {
        return Err(option_not_allowed());
    }

    let RawOptions {
        to: _,
        output,
        bitrate: _,
        jobs,
        mute: _,
        resize: _,
        quality: _,
        angle: _,
        pages: _,
    } = raw;

    let input = single_positional(positionals)?;
    let output_dir = output.ok_or_else(missing_required)?;
    let jobs = resolve_jobs(jobs)?;

    let command = PdfSplitCommand::new(input, output_dir, jobs);
    Ok(ParseOutcome::Command(Command::Pdf(PdfCommand::Split(
        command,
    ))))
}

fn build_pdf_rotate(
    raw: RawOptions,
    positionals: Vec<OsString>,
) -> ParseResult {
    if raw.to.is_some()
        || raw.bitrate.is_some()
        || raw.mute
        || raw.resize.is_some()
        || raw.quality.is_some()
    {
        return Err(option_not_allowed());
    }

    let RawOptions {
        to: _,
        output,
        bitrate: _,
        jobs,
        mute: _,
        resize: _,
        quality: _,
        angle,
        pages,
    } = raw;

    let input = single_positional(positionals)?;
    let angle = parse_angle(&angle.ok_or_else(missing_required)?)?;
    let pages = match pages {
        Some(value) => Some(parse_pages(&value)?),
        None => None,
    };
    let output = output.ok_or_else(missing_required)?;
    let jobs = resolve_jobs(jobs)?;

    let command =
        PdfRotateCommand::new(input, angle, pages, output, jobs);
    Ok(ParseOutcome::Command(Command::Pdf(PdfCommand::Rotate(
        command,
    ))))
}

fn build_pdf_extract(
    raw: RawOptions,
    positionals: Vec<OsString>,
) -> ParseResult {
    if raw.to.is_some()
        || raw.bitrate.is_some()
        || raw.mute
        || raw.resize.is_some()
        || raw.quality.is_some()
        || raw.angle.is_some()
    {
        return Err(option_not_allowed());
    }

    let RawOptions {
        to: _,
        output,
        bitrate: _,
        jobs,
        mute: _,
        resize: _,
        quality: _,
        angle: _,
        pages,
    } = raw;

    let input = single_positional(positionals)?;
    let pages = parse_pages(&pages.ok_or_else(missing_required)?)?;
    let output = output.ok_or_else(missing_required)?;
    let jobs = resolve_jobs(jobs)?;

    let command = PdfExtractCommand::new(input, pages, output, jobs);
    Ok(ParseOutcome::Command(Command::Pdf(PdfCommand::Extract(
        command,
    ))))
}

fn build_pdf_compress(
    raw: RawOptions,
    positionals: Vec<OsString>,
) -> ParseResult {
    if raw.to.is_some()
        || raw.bitrate.is_some()
        || raw.mute
        || raw.resize.is_some()
        || raw.quality.is_some()
        || raw.angle.is_some()
        || raw.pages.is_some()
    {
        return Err(option_not_allowed());
    }

    let RawOptions {
        to: _,
        output,
        bitrate: _,
        jobs,
        mute: _,
        resize: _,
        quality: _,
        angle: _,
        pages: _,
    } = raw;

    let input = single_positional(positionals)?;
    let output = output.ok_or_else(missing_required)?;
    let jobs = resolve_jobs(jobs)?;

    let command = PdfCompressCommand::new(input, output, jobs);
    Ok(ParseOutcome::Command(Command::Pdf(PdfCommand::Compress(
        command,
    ))))
}

fn single_positional(
    mut positionals: Vec<OsString>,
) -> Result<OsString, ParseError> {
    if positionals.len() != 1 {
        return Err(ParseError::new(
            ParseErrorKind::InvalidPositionalCount,
        ));
    }

    positionals.pop().ok_or_else(|| {
        ParseError::new(ParseErrorKind::InvalidPositionalCount)
    })
}

fn resolve_jobs(jobs: Option<OsString>) -> Result<JobCount, ParseError> {
    match jobs {
        Some(value) => parse_jobs(&value),
        None => Ok(JobCount::DEFAULT),
    }
}

fn parse_jobs(value: &OsStr) -> Result<JobCount, ParseError> {
    let number = parse_ascii_u32(value)?;
    let number = u8::try_from(number).map_err(|_| invalid_option_value())?;
    JobCount::new(number).map_err(|_| invalid_option_value())
}

fn parse_bitrate(value: &OsStr) -> Result<AudioBitrate, ParseError> {
    let number = parse_ascii_u32(value)?;
    let number = u16::try_from(number).map_err(|_| invalid_option_value())?;
    AudioBitrate::from_kbps(number).ok_or_else(invalid_option_value)
}

fn parse_quality(value: &OsStr) -> Result<ImageQuality, ParseError> {
    let number = parse_ascii_u32(value)?;
    let number = u8::try_from(number).map_err(|_| invalid_option_value())?;
    ImageQuality::new(number).map_err(|_| invalid_option_value())
}

fn parse_angle(value: &OsStr) -> Result<RotationAngle, ParseError> {
    let number = parse_ascii_u32(value)?;
    let number = u16::try_from(number).map_err(|_| invalid_option_value())?;
    RotationAngle::from_degrees(number).ok_or_else(invalid_option_value)
}

fn parse_resize(value: &OsStr) -> Result<Resize, ParseError> {
    let text = value.to_str().ok_or_else(invalid_option_value)?;
    let mut parts = text.split('x');

    let width_text = parts.next().ok_or_else(invalid_option_value)?;
    let height_text = parts.next().ok_or_else(invalid_option_value)?;

    if parts.next().is_some()
        || width_text.is_empty()
        || height_text.is_empty()
    {
        return Err(invalid_option_value());
    }

    let width = parse_ascii_u32(OsStr::new(width_text))?;
    let height = parse_ascii_u32(OsStr::new(height_text))?;

    Resize::new(width, height).map_err(|_| invalid_option_value())
}

fn parse_pages(value: &OsStr) -> Result<PageList, ParseError> {
    let text = value.to_str().ok_or_else(invalid_option_value)?;
    PageList::parse(text).map_err(|_| invalid_option_value())
}

fn parse_audio_target(value: &OsStr) -> Result<AudioFormat, ParseError> {
    let text = value.to_str().ok_or_else(invalid_option_value)?;
    AudioFormat::from_name(text).ok_or_else(invalid_option_value)
}

fn parse_video_target(value: &OsStr) -> Result<VideoFormat, ParseError> {
    let text = value.to_str().ok_or_else(invalid_option_value)?;
    VideoFormat::from_name(text).ok_or_else(invalid_option_value)
}

fn parse_image_target(value: &OsStr) -> Result<ImageFormat, ParseError> {
    let text = value.to_str().ok_or_else(invalid_option_value)?;
    ImageFormat::from_target_name(text).ok_or_else(invalid_option_value)
}

fn parse_ascii_u32(value: &OsStr) -> Result<u32, ParseError> {
    let text = value.to_str().ok_or_else(invalid_option_value)?;

    if text.is_empty() {
        return Err(invalid_option_value());
    }

    let mut result = 0u32;

    for byte in text.bytes() {
        if !byte.is_ascii_digit() {
            return Err(invalid_option_value());
        }

        result = result
            .checked_mul(10)
            .and_then(|current| {
                current.checked_add(u32::from(byte - b'0'))
            })
            .ok_or_else(invalid_option_value)?;
    }

    Ok(result)
}

fn is_option_token(token: &OsStr) -> bool {
    let bytes = token.as_encoded_bytes();
    bytes.len() > 1 && bytes[0] == b'-'
}

fn is_option_terminator(token: &OsStr) -> bool {
    token.as_encoded_bytes() == b"--"
}

fn is_help_token(token: &OsStr) -> bool {
    let bytes = token.as_encoded_bytes();
    bytes == b"-h" || bytes == b"--help"
}

fn is_version_token(token: &OsStr) -> bool {
    let bytes = token.as_encoded_bytes();
    bytes == b"-V" || bytes == b"--version"
}

const fn is_flag_option(name: OptionName) -> bool {
    matches!(
        name,
        OptionName::Help | OptionName::Version | OptionName::Mute
    )
}

fn missing_required() -> ParseError {
    ParseError::new(ParseErrorKind::MissingRequiredOption)
}

fn invalid_option_value() -> ParseError {
    ParseError::new(ParseErrorKind::InvalidOptionValue)
}

fn option_not_allowed() -> ParseError {
    ParseError::new(ParseErrorKind::OptionNotAllowed)
}

#[cfg(unix)]
fn os_suffix(value: &OsStr, ascii_prefix_len: usize) -> OsString {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    let bytes = value.as_bytes();
    OsString::from_vec(bytes[ascii_prefix_len..].to_vec())
}

#[cfg(windows)]
fn os_suffix(value: &OsStr, ascii_prefix_len: usize) -> OsString {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    let wide: Vec<u16> = value.encode_wide().collect();
    OsString::from_wide(&wide[ascii_prefix_len..])
}

#[cfg(not(any(unix, windows)))]
fn os_suffix(value: &OsStr, ascii_prefix_len: usize) -> OsString {
    let Some(text) = value.to_str() else {
        return OsString::new();
    };

    match text.get(ascii_prefix_len..) {
        Some(suffix) => OsString::from(suffix),
        None => OsString::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(items: &[&str]) -> ParseResult {
        parse_args(items.iter().map(|item| OsString::from(*item)))
    }

    #[test]
    fn rejects_empty_invocation() {
        let error = parse(&[]).expect_err("empty invocation must fail");
        assert_eq!(error.kind(), ParseErrorKind::EmptyInvocation);
        assert_eq!(error.startup_code(), StartupCode::Args);
    }

    #[test]
    fn root_help_and_version_are_control_actions() {
        assert_eq!(
            parse(&["--help"]).expect("root help"),
            ParseOutcome::Help(HelpTopic::Root)
        );
        assert_eq!(
            parse(&["-V"]).expect("root version"),
            ParseOutcome::Version
        );
        assert_eq!(
            parse(&["audio", "--help"]).expect("audio help"),
            ParseOutcome::Help(HelpTopic::Audio)
        );
        assert_eq!(
            parse(&["pdf", "merge", "-h"]).expect("merge help"),
            ParseOutcome::Help(HelpTopic::PdfMerge)
        );
    }

    #[test]
    fn version_is_rejected_below_root() {
        let error = parse(&["audio", "--version"])
            .expect_err("version is root-only");
        assert_eq!(error.kind(), ParseErrorKind::OptionNotAllowed);
    }

    #[test]
    fn parses_audio_defaults() {
        let outcome = parse(&[
            "audio",
            "song.wav",
            "--to",
            "mp3",
            "-o",
            "song.mp3",
        ])
        .expect("valid audio command");

        let ParseOutcome::Command(Command::Audio(command)) = outcome else {
            panic!("expected audio command");
        };

        assert_eq!(command.input(), OsStr::new("song.wav"));
        assert_eq!(command.target(), AudioFormat::Mp3);
        assert_eq!(command.output(), OsStr::new("song.mp3"));
        assert_eq!(command.bitrate_kbps(), Some(128));
        assert_eq!(command.jobs(), JobCount::DEFAULT);
    }

    #[test]
    fn parses_video_mute_and_image_resize() {
        let video = parse(&[
            "video",
            "clip.mp4",
            "--to",
            "webm",
            "--mute",
            "-o",
            "clip.webm",
            "-j4",
        ])
        .expect("valid video command");

        let ParseOutcome::Command(Command::Video(command)) = video else {
            panic!("expected video command");
        };
        assert!(command.is_muted());
        assert_eq!(command.jobs().get(), 4);

        let image = parse(&[
            "image",
            "photo.png",
            "--to",
            "jpeg",
            "--resize",
            "640x480",
            "--quality",
            "80",
            "-o",
            "photo.jpg",
        ])
        .expect("valid image command");

        let ParseOutcome::Command(Command::Image(command)) = image else {
            panic!("expected image command");
        };
        assert_eq!(command.target(), ImageFormat::Jpeg);
        assert_eq!(command.resize().map(Resize::width), Some(640));
        assert_eq!(command.resize().map(Resize::height), Some(480));
        assert_eq!(command.quality().map(ImageQuality::get), Some(80));
    }

    #[test]
    fn rejects_abbreviations_duplicates_and_wrong_options() {
        assert_eq!(
            parse(&["audio", "song.wav", "--out", "x.mp3"])
                .expect_err("abbreviation")
                .kind(),
            ParseErrorKind::UnknownOption
        );

        assert_eq!(
            parse(&[
                "video",
                "clip.mp4",
                "--to",
                "mp4",
                "--mute",
                "--mute",
                "-o",
                "out.mp4",
            ])
            .expect_err("duplicate")
            .kind(),
            ParseErrorKind::DuplicateOption
        );

        assert_eq!(
            parse(&[
                "audio",
                "song.wav",
                "--to",
                "mp3",
                "--mute",
                "-o",
                "out.mp3",
            ])
            .expect_err("wrong entry")
            .kind(),
            ParseErrorKind::OptionNotAllowed
        );
    }

    #[test]
    fn rejects_non_ascii_or_out_of_range_numbers() {
        for jobs in ["0", "9", "+1", "1.0", " 1", "18446744073709551616"] {
            let error = parse(&[
                "audio",
                "song.wav",
                "--to",
                "mp3",
                "-j",
                jobs,
                "-o",
                "out.mp3",
            ])
            .expect_err("invalid jobs must fail");
            assert_eq!(error.kind(), ParseErrorKind::InvalidOptionValue);
        }

        let error = parse(&[
            "image",
            "photo.png",
            "--to",
            "png",
            "--resize",
            "1X2",
            "-o",
            "out.png",
        ])
        .expect_err("uppercase X is invalid");
        assert_eq!(error.kind(), ParseErrorKind::InvalidOptionValue);
    }

    #[test]
    fn double_dash_ends_option_parsing() {
        let outcome = parse(&[
            "audio",
            "--to",
            "mp3",
            "-o",
            "out.mp3",
            "--",
            "-leading-dash.wav",
        ])
        .expect("terminated options");

        let ParseOutcome::Command(Command::Audio(command)) = outcome else {
            panic!("expected audio command");
        };
        assert_eq!(command.input(), OsStr::new("-leading-dash.wav"));
    }

    #[test]
    fn missing_option_value_is_rejected() {
        assert_eq!(
            parse(&["audio", "song.wav", "--to", "-o", "out.mp3"])
                .expect_err("missing --to value")
                .kind(),
            ParseErrorKind::MissingOptionValue
        );
    }

    #[test]
    fn parses_pdf_commands() {
        let merge = parse(&[
            "pdf",
            "merge",
            "a.pdf",
            "b.pdf",
            "-o",
            "merged.pdf",
        ])
        .expect("valid merge");
        assert!(matches!(
            merge,
            ParseOutcome::Command(Command::Pdf(PdfCommand::Merge(_)))
        ));

        let rotate = parse(&[
            "pdf",
            "rotate",
            "input.pdf",
            "--angle",
            "90",
            "--pages",
            "3,1-2",
            "-o",
            "rotated.pdf",
        ])
        .expect("valid rotate");
        assert!(matches!(
            rotate,
            ParseOutcome::Command(Command::Pdf(PdfCommand::Rotate(_)))
        ));

        let extract_error = parse(&[
            "pdf",
            "extract",
            "input.pdf",
            "-o",
            "pages.pdf",
        ])
        .expect_err("extract requires --pages");
        assert_eq!(
            extract_error.kind(),
            ParseErrorKind::MissingRequiredOption
        );
    }
}

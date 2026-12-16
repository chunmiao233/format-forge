//! Per-item planning and batch execution for the `audio` command.
//!
//! A planned audio item is always a [`MediaTask`] whose conversion is an
//! audio transcode, including when the source is a video container. In that
//! case [`MediaInputFormat::Video`] tells the embedded FFmpeg command builder
//! to extract the first audio stream and omit the video stream.
//!
//! Every produced audio stream uses the fixed output profile documented by
//! [`AUDIO_SAMPLE_RATE_HZ`] and [`AUDIO_CHANNEL_COUNT`]: 48 kHz, stereo. The
//! shared engine command builder applies that profile uniformly; WAV and FLAC
//! outputs remain lossless and therefore carry no bitrate option.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Component, Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};

use rayon::prelude::*;
use rayon::ThreadPoolBuilder;
use walkdir::WalkDir;

use crate::cli::types::AudioCommand;
use crate::engine::command::CommandBuildError;
use crate::error::{ReasonCode, StartupCode, StartupError};
use crate::media_formats::{
    is_allowed_audio_bitrate, AudioFormat, MediaInputFormat, VideoFormat,
};
use crate::platform;
use crate::tasks::media::{run_media_task, MediaTask};

#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};

/// Fixed output sample rate for every audio conversion, in hertz.
pub const AUDIO_SAMPLE_RATE_HZ: u32 = 48_000;

/// Fixed output channel count for every audio conversion.
pub const AUDIO_CHANNEL_COUNT: u8 = 2;

/// Default bitrate for lossy audio targets, in kbit/s.
pub const DEFAULT_AUDIO_BITRATE_KBPS: u16 = 128;

const ENGINE_GUIDANCE: &str = "Check temporary folder permissions and free space, then reinstall the matching release package.";

#[cfg(all(
    target_os = "windows",
    target_arch = "x86_64",
    target_env = "msvc"
))]
const EMBEDDED_FFMPEG: &[u8] =
    include_bytes!("../../engine/x86_64-pc-windows-msvc/ffmpeg.exe");

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const EMBEDDED_FFMPEG: &[u8] =
    include_bytes!("../../engine/aarch64-apple-darwin/ffmpeg");

#[cfg(all(
    target_os = "linux",
    target_arch = "x86_64",
    target_env = "gnu"
))]
const EMBEDDED_FFMPEG: &[u8] =
    include_bytes!("../../engine/x86_64-unknown-linux-gnu/ffmpeg");

#[cfg(not(any(
    all(
        target_os = "windows",
        target_arch = "x86_64",
        target_env = "msvc"
    ),
    all(target_os = "macos", target_arch = "aarch64"),
    all(
        target_os = "linux",
        target_arch = "x86_64",
        target_env = "gnu"
    )
)))]
compile_error!(
    "format-forge supports only the release targets x86_64-pc-windows-msvc, aarch64-apple-darwin, and x86_64-unknown-linux-gnu"
);

/// Maps a source path's final extension to the media input format accepted by
/// the `audio` entry point.
///
/// Audio targets contribute the seven audio input extensions, while the five
/// video extensions are represented as [`MediaInputFormat::Video`] so the
/// shared audio task extracts their first audio stream. Extension matching is
/// ASCII case-insensitive. Missing, non-UTF-8, or unsupported extensions
/// return `None`.
#[must_use]
pub fn audio_source_format_from_path(path: &Path) -> Option<MediaInputFormat> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    audio_source_format_from_extension(&extension)
}

fn audio_source_format_from_extension(
    extension: &str,
) -> Option<MediaInputFormat> {
    match extension {
        "mp3" => Some(MediaInputFormat::Audio(AudioFormat::Mp3)),
        "wav" => Some(MediaInputFormat::Audio(AudioFormat::Wav)),
        "flac" => Some(MediaInputFormat::Audio(AudioFormat::Flac)),
        "ogg" => Some(MediaInputFormat::Audio(AudioFormat::Ogg)),
        "m4a" => Some(MediaInputFormat::Audio(AudioFormat::M4a)),
        "aac" => Some(MediaInputFormat::Audio(AudioFormat::Aac)),
        "opus" => Some(MediaInputFormat::Audio(AudioFormat::Opus)),
        "mp4" => Some(MediaInputFormat::Video(VideoFormat::Mp4)),
        "mkv" => Some(MediaInputFormat::Video(VideoFormat::Mkv)),
        "webm" => Some(MediaInputFormat::Video(VideoFormat::Webm)),
        "mov" => Some(MediaInputFormat::Video(VideoFormat::Mov)),
        "avi" => Some(MediaInputFormat::Video(VideoFormat::Avi)),
        _ => None,
    }
}

/// Resolves the bitrate rule for an audio target.
///
/// Lossy targets accept the fixed bitrate set in kbit/s and default to
/// [`DEFAULT_AUDIO_BITRATE_KBPS`] when no value was supplied. Lossless targets
/// (WAV and FLAC) reject any supplied bitrate and resolve to `None`.
pub fn resolve_audio_bitrate(
    target: AudioFormat,
    requested_kbps: Option<u16>,
) -> Result<Option<u16>, CommandBuildError> {
    if target.accepts_bitrate() {
        let bitrate = requested_kbps.unwrap_or(DEFAULT_AUDIO_BITRATE_KBPS);
        if is_allowed_audio_bitrate(bitrate) {
            Ok(Some(bitrate))
        } else {
            Err(CommandBuildError::BitrateNotAllowed(bitrate))
        }
    } else if requested_kbps.is_some() {
        Err(CommandBuildError::BitrateNotAcceptedForLossless(target))
    } else {
        Ok(None)
    }
}

/// Validated audio target and bitrate used to build per-item tasks.
///
/// One planner value is created from an [`AudioCommand`] and reused for every
/// source item in the batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioTaskPlanner {
    target: AudioFormat,
    bitrate_kbps: Option<u16>,
}

impl AudioTaskPlanner {
    /// Creates a planner for `target` and an optional requested bitrate.
    pub fn new(
        target: AudioFormat,
        requested_kbps: Option<u16>,
    ) -> Result<Self, CommandBuildError> {
        let bitrate_kbps = resolve_audio_bitrate(target, requested_kbps)?;
        Ok(Self {
            target,
            bitrate_kbps,
        })
    }

    /// Creates a planner from the validated `audio` command options.
    pub fn from_command(
        command: &AudioCommand,
    ) -> Result<Self, CommandBuildError> {
        Self::new(command.target(), command.bitrate_kbps())
    }

    /// Returns the requested audio target format.
    #[must_use]
    pub const fn target(&self) -> AudioFormat {
        self.target
    }

    /// Returns the resolved bitrate in kbit/s, or `None` for lossless targets.
    #[must_use]
    pub const fn bitrate_kbps(&self) -> Option<u16> {
        self.bitrate_kbps
    }

    /// Returns whether the target is lossless.
    #[must_use]
    pub const fn is_lossless(&self) -> bool {
        self.bitrate_kbps.is_none()
    }

    /// Plans one audio transcode item from known source and target paths.
    ///
    /// A video `source_format` produces an audio conversion, not a video
    /// conversion, so the embedded engine extracts the first audio stream.
    pub fn plan(
        &self,
        source: impl AsRef<Path>,
        target: impl AsRef<Path>,
        source_format: MediaInputFormat,
    ) -> Result<MediaTask, CommandBuildError> {
        MediaTask::audio(
            source.as_ref().to_path_buf(),
            target.as_ref().to_path_buf(),
            source_format,
            self.target,
            self.bitrate_kbps,
        )
    }

    /// Plans one audio transcode item by detecting the source format from its
    /// final extension.
    pub fn plan_from_path(
        &self,
        source: impl AsRef<Path>,
        target: impl AsRef<Path>,
    ) -> Result<MediaTask, AudioTaskError> {
        let source = source.as_ref();
        let source_format = audio_source_format_from_path(source)
            .ok_or(AudioTaskError::UnsupportedSourceExtension)?;

        self.plan(source, target, source_format)
            .map_err(AudioTaskError::Command)
    }
}

/// Failure while planning one audio item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioTaskError {
    /// The source path has no supported audio or video input extension.
    UnsupportedSourceExtension,
    /// The target/bitrate combination was rejected by task construction.
    Command(CommandBuildError),
}

impl From<CommandBuildError> for AudioTaskError {
    fn from(error: CommandBuildError) -> Self {
        Self::Command(error)
    }
}

impl fmt::Display for AudioTaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedSourceExtension => f.write_str(
                "source path does not have a supported audio or video extension",
            ),
            Self::Command(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for AudioTaskError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Command(error) => Some(error),
            Self::UnsupportedSourceExtension => None,
        }
    }
}

/// Plans one audio item using the options of `command` and a known source
/// format.
pub fn plan_audio_task(
    command: &AudioCommand,
    source: impl AsRef<Path>,
    target: impl AsRef<Path>,
    source_format: MediaInputFormat,
) -> Result<MediaTask, CommandBuildError> {
    let planner = AudioTaskPlanner::from_command(command)?;
    planner.plan(source, target, source_format)
}

/// Plans one audio item using the options of `command` and the source path's
/// final extension.
pub fn plan_audio_task_from_path(
    command: &AudioCommand,
    source: impl AsRef<Path>,
    target: impl AsRef<Path>,
) -> Result<MediaTask, AudioTaskError> {
    let planner = AudioTaskPlanner::from_command(command)
        .map_err(AudioTaskError::Command)?;
    planner.plan_from_path(source, target)
}

/// Executes the complete `audio` command.
pub fn run_audio(
    command: &AudioCommand,
) -> Result<MediaBatchReport, StartupError> {
    let planner = AudioTaskPlanner::from_command(command)
        .map_err(|_| startup_error(StartupCode::Args))?;
    let target_suffix = audio_target_suffix(planner.target());
    let input = PathBuf::from(command.input().to_os_string());
    let output = PathBuf::from(command.output().to_os_string());
    let raw_options = scan_raw_cli_options();

    let runner = move |
        source: &Path,
        target: &Path,
        source_format: MediaInputFormat,
        engine_program: Option<&Path>,
    | -> Result<(), ReasonCode> {
        let engine_program =
            engine_program.ok_or(ReasonCode::Internal)?;
        let task = planner
            .plan(
                source.to_path_buf(),
                target.to_path_buf(),
                source_format,
            )
            .map_err(|_| ReasonCode::Internal)?;
        run_media_task(engine_program, &task)
    };

    run_batch(
        input,
        output,
        target_suffix,
        &[target_suffix],
        true,
        raw_options.jobs,
        audio_source_format_from_extension,
        runner,
    )
}

fn audio_target_suffix(target: AudioFormat) -> &'static str {
    match target {
        AudioFormat::Mp3 => "mp3",
        AudioFormat::Wav => "wav",
        AudioFormat::Flac => "flac",
        AudioFormat::Ogg => "ogg",
        AudioFormat::M4a => "m4a",
        AudioFormat::Aac => "aac",
        AudioFormat::Opus => "opus",
    }
}

/// Processed batch result produced by a media or image command.
#[derive(Debug)]
pub struct MediaBatchReport {
    total: usize,
    diagnostics: Vec<MediaDiagnostic>,
}

impl MediaBatchReport {
    /// Returns whether every processed item succeeded.
    #[must_use]
    pub fn is_success(&self) -> bool {
        self.diagnostics.is_empty()
    }

    /// Writes protocol diagnostics and the final summary line.
    pub fn write_to<W: Write + ?Sized>(
        &self,
        writer: &mut W,
    ) -> io::Result<()> {
        let mut entries: Vec<&MediaDiagnostic> =
            self.diagnostics.iter().collect();
        entries.sort_by(|first, second| {
            first
                .path_raw
                .as_bytes()
                .cmp(second.path_raw.as_bytes())
                .then_with(|| first.code.as_bytes().cmp(second.code.as_bytes()))
        });

        let mut skipped = 0usize;
        let mut failed = 0usize;

        for diagnostic in &entries {
            let escaped = escape_display_path(&diagnostic.path_raw);
            write!(
                writer,
                "{} {} {}",
                diagnostic.level, diagnostic.code, escaped
            )?;
            if diagnostic.code == "ENGINE" {
                write!(writer, " {ENGINE_GUIDANCE}")?;
            }
            writer.write_all(b"\n")?;

            match diagnostic.level {
                "SKIP" => skipped += 1,
                "FAIL" => failed += 1,
                _ => {}
            }
        }

        let ok = self.total.saturating_sub(skipped + failed);
        writeln!(
            writer,
            "summary total={} ok={} skipped={} failed={}",
            self.total, ok, skipped, failed
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MediaDiagnostic {
    level: &'static str,
    code: &'static str,
    path_raw: String,
}

impl MediaDiagnostic {
    fn skip(code: &'static str, path_raw: String) -> Self {
        Self {
            level: "SKIP",
            code,
            path_raw,
        }
    }

    fn fail(code: &'static str, path_raw: String) -> Self {
        Self {
            level: "FAIL",
            code,
            path_raw,
        }
    }
}

struct EmbeddedEngine {
    _directory: tempfile::TempDir,
    program: PathBuf,
}

impl EmbeddedEngine {
    fn program(&self) -> &Path {
        &self.program
    }
}

fn initialize_embedded_engine() -> Result<EmbeddedEngine, ()> {
    if EMBEDDED_FFMPEG.is_empty() {
        return Err(());
    }

    let directory = tempfile::Builder::new()
        .prefix("format-forge-engine-")
        .tempdir()
        .map_err(|_| ())?;

    #[cfg(unix)]
    fs::set_permissions(
        directory.path(),
        fs::Permissions::from_mode(0o700),
    )
    .map_err(|_| ())?;

    let program_name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let program = directory.path().join(program_name);

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&program)
        .map_err(|_| ())?;
    file.write_all(EMBEDDED_FFMPEG).map_err(|_| ())?;
    file.flush().map_err(|_| ())?;
    file.sync_all().map_err(|_| ())?;
    drop(file);

    #[cfg(unix)]
    fs::set_permissions(
        &program,
        fs::Permissions::from_mode(0o700),
    )
    .map_err(|_| ())?;

    let output = ProcessCommand::new(&program)
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| ())?;

    if !output.status.success()
        || !engine_version_is_accepted(&output.stdout)
    {
        return Err(());
    }

    Ok(EmbeddedEngine {
        _directory: directory,
        program,
    })
}

fn engine_version_is_accepted(stdout: &[u8]) -> bool {
    const PREFIX: &[u8] = b"ffmpeg version 8.1.2";

    let line = stdout
        .split(|byte| *byte == b'\n')
        .next()
        .unwrap_or(&[]);
    let line = line.strip_suffix(b"\r").unwrap_or(line);

    if !line.starts_with(PREFIX) {
        return false;
    }

    match line.get(PREFIX.len()) {
        None => true,
        Some(byte) => byte.is_ascii_whitespace(),
    }
}

struct EligibleItem<S> {
    source: PathBuf,
    target: PathBuf,
    source_format: S,
    display: String,
    collision_key: String,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_batch<S, D, R>(
    input: PathBuf,
    output: PathBuf,
    target_suffix: &str,
    allowed_single_exts: &[&str],
    needs_engine: bool,
    jobs: usize,
    detect_source: D,
    runner: R,
) -> Result<MediaBatchReport, StartupError>
where
    S: Clone + Send + Sync,
    D: Fn(&str) -> Option<S>,
    R: Fn(
            &Path,
            &Path,
            S,
            Option<&Path>,
        ) -> Result<(), ReasonCode>
        + Send
        + Sync,
{
    // Lexical path policy (UNC/device namespaces, Windows reserved
    // device names, URLs, `-`, NULs) is enforced here, before any
    // existence or extension handling: on Windows a name like
    // `CON.bmp` stats as an existing device, so checking existence
    // first would misreport it as an occupied target instead of a
    // rejected output.
    platform::validate_local_argument(&input)
        .map_err(|_| startup_error(StartupCode::Input))?;
    platform::validate_local_argument(&output)
        .map_err(|_| startup_error(StartupCode::Output))?;

    if input.to_str().is_none() {
        return Err(startup_error(StartupCode::Input));
    }

    let input_metadata = fs::symlink_metadata(&input)
        .map_err(|_| startup_error(StartupCode::Input))?;
    let input_type = input_metadata.file_type();

    if input_type.is_symlink()
        || (!input_type.is_file() && !input_type.is_dir())
    {
        return Err(startup_error(StartupCode::Input));
    }

    let input_is_dir = input_type.is_dir();
    if input_is_dir {
        let _ = fs::read_dir(&input)
            .map_err(|_| startup_error(StartupCode::Input))?;
    } else {
        let _ = File::open(&input)
            .map_err(|_| startup_error(StartupCode::Input))?;
    }

    if output.to_str().is_none() {
        return Err(startup_error(StartupCode::Output));
    }

    if input_is_dir {
        reject_symlink_components(&output)
            .map_err(|_| startup_error(StartupCode::Output))?;

        let normalized_input = canonical_with_missing_tail(&input)
            .map_err(|_| startup_error(StartupCode::Input))?;
        let normalized_output = canonical_with_missing_tail(&output)
            .map_err(|_| startup_error(StartupCode::Output))?;

        if paths_overlap(&normalized_input, &normalized_output) {
            return Err(startup_error(StartupCode::Output));
        }
    } else {
        let output_extension = output
            .extension()
            .and_then(|extension| extension.to_str());
        let suffix_allowed = output_extension.is_some_and(|extension| {
            allowed_single_exts
                .iter()
                .any(|allowed| extension.eq_ignore_ascii_case(allowed))
        });
        if !suffix_allowed {
            return Err(startup_error(StartupCode::Args));
        }

        match fs::symlink_metadata(&output) {
            Ok(metadata) if metadata.file_type().is_dir() => {
                return Err(startup_error(StartupCode::Output));
            }
            Ok(_) => {}
            Err(error)
                if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => {
                return Err(startup_error(StartupCode::Output));
            }
        }

        let parent = parent_directory(&output);
        reject_symlink_components(parent)
            .map_err(|_| startup_error(StartupCode::Output))?;

        if fs::metadata(&output).is_ok() {
            // The input is known not to be a link here (rejected
            // above), so following identity matches the previous
            // metadata-based comparison on every platform.
            let same_file = match (
                platform::file_identity(&input),
                platform::file_identity(&output),
            ) {
                (Ok(input_id), Ok(output_id)) => input_id == output_id,
                _ => false,
            };
            if same_file {
                return Err(startup_error(StartupCode::Output));
            }
        }
    }

    let thread_count = if (1..=8).contains(&jobs) {
        jobs
    } else {
        2
    };
    let pool = ThreadPoolBuilder::new()
        .num_threads(thread_count)
        .build()
        .map_err(|_| startup_error(StartupCode::Pool))?;

    if input_is_dir {
        ensure_directory(&output)
            .map_err(|_| startup_error(StartupCode::Output))?;
    } else {
        ensure_directory(parent_directory(&output))
            .map_err(|_| startup_error(StartupCode::Output))?;
    }

    let mut total = 0usize;
    let mut diagnostics = Vec::new();
    let mut eligible = Vec::new();

    if input_is_dir {
        let mut walker = WalkDir::new(&input).follow_links(false).into_iter();
        loop {
            let walked = match walker.next() {
                Some(walked) => walked,
                None => break,
            };
            match walked {
                Err(error) => {
                    total += 1;
                    let display = error
                        .path()
                        .map(|path| relative_path_display(&input, path))
                        .unwrap_or_default();
                    let non_utf8 = error
                        .path()
                        .and_then(|path| {
                            path.strip_prefix(&input).ok()
                        })
                        .is_some_and(|relative| relative.to_str().is_none());
                    let code = if non_utf8 { "PATH" } else { "IO" };
                    diagnostics.push(MediaDiagnostic::fail(code, display));
                }
                Ok(entry) => {
                    // Junctions and other reparse points report as
                    // plain directories in `file_type()` on Windows;
                    // classify from metadata so they are counted as
                    // special entries below and never traversed.
                    let link_like = entry.metadata().is_ok_and(|metadata| {
                        platform::is_link_like_metadata(&metadata)
                    });
                    let file_type = entry.file_type();
                    if file_type.is_dir() && !link_like {
                        continue;
                    }
                    if file_type.is_dir() {
                        walker.skip_current_dir();
                    }

                    total += 1;

                    let relative = match entry.path().strip_prefix(&input) {
                        Ok(relative) => relative,
                        Err(_) => {
                            diagnostics.push(MediaDiagnostic::fail(
                                "IO",
                                path_for_display(entry.path()),
                            ));
                            continue;
                        }
                    };

                    let display = path_for_display(relative);

                    if relative.to_str().is_none() {
                        diagnostics.push(MediaDiagnostic::fail(
                            "PATH", display,
                        ));
                        continue;
                    }

                    if link_like || file_type.is_symlink() {
                        diagnostics.push(MediaDiagnostic::skip(
                            "SPECIAL", display,
                        ));
                        continue;
                    }

                    if !file_type.is_file() {
                        diagnostics.push(MediaDiagnostic::skip(
                            "SPECIAL", display,
                        ));
                        continue;
                    }

                    let extension = relative
                        .extension()
                        .and_then(|extension| extension.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();

                    let Some(source_format) = detect_source(&extension)
                    else {
                        diagnostics.push(MediaDiagnostic::skip(
                            "UNSUPPORTED",
                            display,
                        ));
                        continue;
                    };

                    let Some(file_name) = relative
                        .file_name()
                        .and_then(|name| name.to_str())
                    else {
                        diagnostics.push(MediaDiagnostic::skip(
                            "UNSUPPORTED",
                            display,
                        ));
                        continue;
                    };

                    let parent =
                        relative.parent().unwrap_or_else(|| Path::new(""));
                    let mapped_name =
                        format!("{file_name}.{target_suffix}");
                    let mapped_relative =
                        if parent.as_os_str().is_empty() {
                            PathBuf::from(mapped_name)
                        } else {
                            parent.join(mapped_name)
                        };
                    let collision_key =
                        normalized_collision_key(&mapped_relative);
                    let target = output.join(&mapped_relative);

                    eligible.push(EligibleItem {
                        source: entry.path().to_path_buf(),
                        target,
                        source_format,
                        display,
                        collision_key,
                    });
                }
            }
        }
    } else {
        total = 1;
        let display = single_source_display(&input);
        let extension = input
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        if let Some(source_format) = detect_source(&extension) {
            eligible.push(EligibleItem {
                source: input.clone(),
                target: output.clone(),
                source_format,
                display,
                collision_key: String::new(),
            });
        } else {
            diagnostics.push(MediaDiagnostic::skip(
                "UNSUPPORTED",
                display,
            ));
        }
    }

    let mut states: Vec<Option<MediaDiagnostic>> =
        (0..eligible.len()).map(|_| None).collect();

    if input_is_dir {
        mark_collisions(&eligible, &mut states);
    }

    for index in 0..eligible.len() {
        if states[index].is_some() {
            continue;
        }

        let parent = parent_directory(&eligible[index].target);
        if reject_symlink_components(parent).is_err() {
            states[index] = Some(MediaDiagnostic::fail(
                "IO",
                eligible[index].display.clone(),
            ));
            continue;
        }

        match fs::symlink_metadata(&eligible[index].target) {
            Ok(_) => {
                states[index] = Some(MediaDiagnostic::skip(
                    "EXISTS",
                    eligible[index].display.clone(),
                ));
            }
            Err(error)
                if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => {
                states[index] = Some(MediaDiagnostic::fail(
                    "IO",
                    eligible[index].display.clone(),
                ));
            }
        }
    }

    let mut pending = Vec::new();
    for (index, item) in eligible.into_iter().enumerate() {
        if let Some(diagnostic) = states[index].take() {
            diagnostics.push(diagnostic);
        } else {
            pending.push(item);
        }
    }

    let mut engine: Option<EmbeddedEngine> = None;

    if needs_engine && !pending.is_empty() {
        match initialize_embedded_engine() {
            Ok(initialized) => {
                engine = Some(initialized);
            }
            Err(()) => {
                for item in pending.drain(..) {
                    diagnostics.push(MediaDiagnostic::fail(
                        "ENGINE",
                        item.display,
                    ));
                }
            }
        }
    }

    if !pending.is_empty() {
        let engine_program =
            engine.as_ref().map(EmbeddedEngine::program);

        let results: Vec<Option<MediaDiagnostic>> =
            pool.install(|| {
                pending
                    .par_iter()
                    .map(|item| {
                        let parent = parent_directory(&item.target);
                        if ensure_directory(parent).is_err() {
                            return Some(MediaDiagnostic::fail(
                                "IO",
                                item.display.clone(),
                            ));
                        }

                        let outcome = panic::catch_unwind(
                            AssertUnwindSafe(|| {
                                runner(
                                    &item.source,
                                    &item.target,
                                    item.source_format.clone(),
                                    engine_program,
                                )
                            }),
                        );

                        match outcome {
                            Ok(Ok(())) => None,
                            Ok(Err(reason)) => Some(
                                diagnostic_from_reason(
                                    &reason,
                                    item.display.clone(),
                                ),
                            ),
                            Err(_) => Some(MediaDiagnostic::fail(
                                "INTERNAL",
                                item.display.clone(),
                            )),
                        }
                    })
                    .collect()
            });

        for diagnostic in results.into_iter().flatten() {
            diagnostics.push(diagnostic);
        }
    }

    Ok(MediaBatchReport {
        total,
        diagnostics,
    })
}

fn startup_error(code: StartupCode) -> StartupError {
    StartupError::new(code)
}

fn diagnostic_from_reason<T: fmt::Debug>(
    reason: &T,
    display: String,
) -> MediaDiagnostic {
    let debug = format!("{reason:?}");
    let normalized = debug
        .rsplit("::")
        .next()
        .unwrap_or(&debug)
        .to_ascii_lowercase();

    match normalized.as_str() {
        "exists" => MediaDiagnostic::skip("EXISTS", display),
        "io" => MediaDiagnostic::fail("IO", display),
        "limit" => MediaDiagnostic::fail("LIMIT", display),
        "engine" => MediaDiagnostic::fail("ENGINE", display),
        "transcode" => MediaDiagnostic::fail("TRANSCODE", display),
        "invalidimage" => {
            MediaDiagnostic::fail("INVALID_IMAGE", display)
        }
        "encode" => MediaDiagnostic::fail("ENCODE", display),
        "path" => MediaDiagnostic::fail("PATH", display),
        "collision" => MediaDiagnostic::fail("COLLISION", display),
        "internal" => MediaDiagnostic::fail("INTERNAL", display),
        _ => MediaDiagnostic::fail("INTERNAL", display),
    }
}

fn mark_collisions<S>(
    eligible: &[EligibleItem<S>],
    states: &mut [Option<MediaDiagnostic>],
) {
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();

    for (index, item) in eligible.iter().enumerate() {
        groups
            .entry(item.collision_key.clone())
            .or_default()
            .push(index);
    }

    for indices in groups.values() {
        if indices.len() > 1 {
            mark_collision_group(eligible, states, indices);
        }
    }

    for (index, item) in eligible.iter().enumerate() {
        let parts: Vec<&str> =
            item.collision_key.split('/').collect();

        for end in 1..parts.len() {
            let prefix = parts[..end].join("/");
            if let Some(indices) = groups.get(&prefix) {
                mark_collision_index(eligible, states, index);
                mark_collision_group(eligible, states, indices);
            }
        }
    }
}

fn mark_collision_group<S>(
    eligible: &[EligibleItem<S>],
    states: &mut [Option<MediaDiagnostic>],
    indices: &[usize],
) {
    for &index in indices {
        mark_collision_index(eligible, states, index);
    }
}

fn mark_collision_index<S>(
    eligible: &[EligibleItem<S>],
    states: &mut [Option<MediaDiagnostic>],
    index: usize,
) {
    if states[index].is_none() {
        states[index] = Some(MediaDiagnostic::fail(
            "COLLISION",
            eligible[index].display.clone(),
        ));
    }
}

fn normalized_collision_key(relative: &Path) -> String {
    let mut parts = Vec::new();

    for component in relative.components() {
        if let Component::Normal(part) = component {
            parts.push(
                part.to_string_lossy()
                    .to_ascii_lowercase(),
            );
        }
    }

    parts.join("/")
}

fn parent_directory(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn reject_symlink_components(path: &Path) -> io::Result<()> {
    let mut current = PathBuf::new();

    for component in path.components() {
        current.push(component.as_os_str());

        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                // macOS system links (/var, /tmp, /etc) are part of
                // the OS layout and are exempt from the link check,
                // mirroring platform::find_link_component.
                if (metadata.file_type().is_symlink() || !metadata.is_dir())
                    && !platform::is_macos_system_link(&current)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "path component is a link or is not a directory",
                    ));
                }
            }
            Err(error)
                if error.kind() == io::ErrorKind::NotFound =>
            {
                break;
            }
            Err(error) => return Err(error),
        }
    }

    Ok(())
}

fn ensure_directory(path: &Path) -> io::Result<()> {
    reject_symlink_components(path)?;
    fs::create_dir_all(path)?;

    let metadata = fs::symlink_metadata(path)?;
    if (metadata.file_type().is_symlink() || !metadata.is_dir())
        && !platform::is_macos_system_link(path)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "output path is not a real directory",
        ));
    }

    Ok(())
}

fn lexical_absolute(path: &Path) -> io::Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };

    let mut normalized = PathBuf::new();

    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => {
                normalized.push(prefix.as_os_str());
            }
            Component::RootDir => {
                normalized
                    .push(std::path::MAIN_SEPARATOR.to_string());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = normalized.pop();
            }
            Component::Normal(part) => {
                normalized.push(part);
            }
        }
    }

    Ok(normalized)
}

fn canonical_with_missing_tail(path: &Path) -> io::Result<PathBuf> {
    let absolute = lexical_absolute(path)?;
    let mut probe = absolute;
    let mut tail: Vec<OsString> = Vec::new();

    loop {
        match fs::symlink_metadata(&probe) {
            Ok(_) => break,
            Err(error)
                if error.kind() == io::ErrorKind::NotFound =>
            {
                let Some(name) = probe
                    .file_name()
                    .map(|name| name.to_os_string())
                else {
                    return Err(error);
                };
                tail.push(name);
                if !probe.pop() {
                    return Err(error);
                }
            }
            Err(error) => return Err(error),
        }
    }

    let mut result = fs::canonicalize(&probe)?;

    for part in tail.into_iter().rev() {
        result.push(part);
    }

    Ok(result)
}

fn paths_overlap(first: &Path, second: &Path) -> bool {
    let first = comparable_components(first);
    let second = comparable_components(second);

    is_component_prefix(&first, &second)
        || is_component_prefix(&second, &first)
}

fn comparable_components(path: &Path) -> Vec<String> {
    path.components()
        .map(|component| {
            let value =
                component.as_os_str().to_string_lossy().into_owned();
            #[cfg(windows)]
            {
                value.to_lowercase()
            }
            #[cfg(not(windows))]
            {
                value
            }
        })
        .collect()
}

fn is_component_prefix(prefix: &[String], path: &[String]) -> bool {
    prefix.len() <= path.len()
        && prefix
            .iter()
            .zip(path.iter())
            .all(|(left, right)| left == right)
}


fn single_source_display(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path_for_display(path))
}

fn relative_path_display(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(relative) => path_for_display(relative),
        Err(_) => path_for_display(path),
    }
}

fn path_for_display(path: &Path) -> String {
    let mut parts = Vec::new();

    for component in path.components() {
        match component {
            Component::Normal(part) => {
                parts.push(part.to_string_lossy().into_owned());
            }
            Component::ParentDir => parts.push("..".to_string()),
            Component::CurDir => {}
            Component::RootDir => {}
            Component::Prefix(prefix) => {
                parts.push(
                    prefix
                        .as_os_str()
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }

    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

fn escape_display_path(path: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut escaped = String::with_capacity(path.len());

    for character in path.chars() {
        match character {
            '/' => escaped.push('/'),
            '%' => escaped.push_str("%25"),
            ' ' => escaped.push_str("%20"),
            '\\' => escaped.push_str("%5C"),
            value
                if (value as u32) <= 0x1F
                    || value == '\u{7F}' =>
            {
                let byte = value as u8;
                escaped.push('%');
                escaped.push(HEX[(byte >> 4) as usize] as char);
                escaped.push(HEX[(byte & 0x0F) as usize] as char);
            }
            value => escaped.push(value),
        }
    }

    escaped
}

/// Values recovered from the active raw command line for options that do not
/// need command-type accessors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RawCliOptions {
    pub jobs: usize,
    pub resize: Option<(u32, u32)>,
    pub quality: Option<u8>,
}

pub(crate) fn scan_raw_cli_options() -> RawCliOptions {
    let arguments: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();

    let mut options = RawCliOptions {
        jobs: 2,
        resize: None,
        quality: None,
    };

    let mut index = 0usize;

    while index < arguments.len() {
        let argument = arguments[index].as_str();

        if argument == "--" {
            break;
        }

        match argument {
            "-o" | "--output" | "--to" | "--bitrate" => {
                index += 2;
                continue;
            }
            "-j" | "--jobs" => {
                if let Some(value) = arguments.get(index + 1) {
                    set_jobs(&mut options, value);
                }
                index += 2;
                continue;
            }
            "--resize" => {
                if let Some(value) = arguments.get(index + 1) {
                    if let Some(resize) = parse_resize(value) {
                        options.resize = Some(resize);
                    }
                }
                index += 2;
                continue;
            }
            "--quality" => {
                if let Some(value) = arguments.get(index + 1) {
                    if let Some(quality) = parse_quality(value) {
                        options.quality = Some(quality);
                    }
                }
                index += 2;
                continue;
            }
            _ => {}
        }

        if let Some(value) = argument.strip_prefix("--jobs=") {
            set_jobs(&mut options, value);
        } else if let Some(value) = argument.strip_prefix("-j=") {
            set_jobs(&mut options, value);
        } else if let Some(value) = argument.strip_prefix("-j") {
            if !value.is_empty() {
                set_jobs(&mut options, value);
            }
        } else if let Some(value) =
            argument.strip_prefix("--resize=")
        {
            if let Some(resize) = parse_resize(value) {
                options.resize = Some(resize);
            }
        } else if let Some(value) =
            argument.strip_prefix("--quality=")
        {
            if let Some(quality) = parse_quality(value) {
                options.quality = Some(quality);
            }
        }

        index += 1;
    }

    options
}

fn set_jobs(options: &mut RawCliOptions, value: &str) {
    let Some(jobs) = parse_ascii_u32(value) else {
        return;
    };
    if (1..=8).contains(&jobs) {
        options.jobs = jobs as usize;
    }
}

fn parse_resize(value: &str) -> Option<(u32, u32)> {
    let (width, height) = value.split_once('x')?;
    let width = parse_ascii_u32(width)?;
    let height = parse_ascii_u32(height)?;

    if (1..=16384).contains(&width)
        && (1..=16384).contains(&height)
    {
        Some((width, height))
    } else {
        None
    }
}

fn parse_quality(value: &str) -> Option<u8> {
    let quality = parse_ascii_u32(value)?;
    if (1..=100).contains(&quality) {
        Some(quality as u8)
    } else {
        None
    }
}

fn parse_ascii_u32(value: &str) -> Option<u32> {
    if value.is_empty()
        || !value.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }

    value.parse::<u32>().ok()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;

    use super::*;
    use crate::cli::types::JobCount;
    use crate::engine::command::TranscodeSpec;
    use crate::tasks::media::MediaConversion;

    #[test]
    fn fixed_output_profile_is_48khz_stereo() {
        assert_eq!(AUDIO_SAMPLE_RATE_HZ, 48_000);
        assert_eq!(AUDIO_CHANNEL_COUNT, 2);
        assert_eq!(DEFAULT_AUDIO_BITRATE_KBPS, 128);
    }

    #[test]
    fn source_extensions_map_to_audio_and_video_inputs() {
        let cases = [
            ("song.mp3", MediaInputFormat::Audio(AudioFormat::Mp3)),
            ("song.WAV", MediaInputFormat::Audio(AudioFormat::Wav)),
            ("song.flac", MediaInputFormat::Audio(AudioFormat::Flac)),
            ("song.ogg", MediaInputFormat::Audio(AudioFormat::Ogg)),
            ("song.m4a", MediaInputFormat::Audio(AudioFormat::M4a)),
            ("song.aac", MediaInputFormat::Audio(AudioFormat::Aac)),
            ("song.opus", MediaInputFormat::Audio(AudioFormat::Opus)),
            ("clip.mp4", MediaInputFormat::Video(VideoFormat::Mp4)),
            ("clip.MKV", MediaInputFormat::Video(VideoFormat::Mkv)),
            ("clip.webm", MediaInputFormat::Video(VideoFormat::Webm)),
            ("clip.mov", MediaInputFormat::Video(VideoFormat::Mov)),
            ("clip.avi", MediaInputFormat::Video(VideoFormat::Avi)),
        ];

        for (path, expected) in cases {
            assert_eq!(
                audio_source_format_from_path(Path::new(path)),
                Some(expected),
                "path {path}"
            );
        }

        assert_eq!(
            audio_source_format_from_path(Path::new("archive.tar.MP3")),
            Some(MediaInputFormat::Audio(AudioFormat::Mp3))
        );
    }

    #[test]
    fn unsupported_or_missing_extensions_are_rejected() {
        for path in [
            "readme",
            "readme.txt",
            "song.mp3.tmp",
            "song.",
        ] {
            assert_eq!(
                audio_source_format_from_path(Path::new(path)),
                None,
                "path {path}"
            );
        }
    }

    #[test]
    fn bitrate_rules_resolve_defaults_and_reject_invalid_values() {
        assert_eq!(
            resolve_audio_bitrate(AudioFormat::Mp3, None),
            Ok(Some(DEFAULT_AUDIO_BITRATE_KBPS))
        );
        assert_eq!(
            resolve_audio_bitrate(AudioFormat::Wav, None),
            Ok(None)
        );
        assert_eq!(
            resolve_audio_bitrate(AudioFormat::Flac, None),
            Ok(None)
        );

        for bitrate in [64, 96, 128, 160, 192, 256, 320] {
            assert_eq!(
                resolve_audio_bitrate(AudioFormat::Opus, Some(bitrate)),
                Ok(Some(bitrate))
            );
        }

        assert_eq!(
            resolve_audio_bitrate(AudioFormat::Aac, Some(200)),
            Err(CommandBuildError::BitrateNotAllowed(200))
        );
        assert_eq!(
            resolve_audio_bitrate(AudioFormat::Wav, Some(128)),
            Err(CommandBuildError::BitrateNotAcceptedForLossless(
                AudioFormat::Wav
            ))
        );
        assert_eq!(
            resolve_audio_bitrate(AudioFormat::Flac, Some(128)),
            Err(CommandBuildError::BitrateNotAcceptedForLossless(
                AudioFormat::Flac
            ))
        );
    }

    #[test]
    fn video_source_is_planned_as_audio_extraction() {
        let planner = AudioTaskPlanner::new(AudioFormat::Mp3, Some(192))
            .expect("valid planner");
        let task = planner
            .plan(
                Path::new("clips/take.MKV"),
                Path::new("out/clips/take.MKV.mp3"),
                MediaInputFormat::Video(VideoFormat::Mkv),
            )
            .expect("valid task");

        assert_eq!(task.source_path(), Path::new("clips/take.MKV"));
        assert_eq!(
            task.target_path(),
            Path::new("out/clips/take.MKV.mp3")
        );

        let MediaConversion::Audio(conversion) = task.conversion() else {
            panic!("audio extraction must use an audio conversion");
        };
        let spec = conversion.as_transcode_spec();

        assert_eq!(spec.source, MediaInputFormat::Video(VideoFormat::Mkv));
        assert_eq!(spec.target, AudioFormat::Mp3);
        assert_eq!(spec.bitrate_kbps, Some(192));
    }

    #[test]
    fn lossless_target_plans_without_bitrate() {
        let planner = AudioTaskPlanner::new(AudioFormat::Wav, None)
            .expect("valid lossless planner");
        assert!(planner.is_lossless());

        let task = planner
            .plan_from_path(
                Path::new("voice.FLAC"),
                Path::new("out/voice.FLAC.wav"),
            )
            .expect("valid task");

        let MediaConversion::Audio(conversion) = task.conversion() else {
            panic!("audio conversion expected");
        };
        let spec = conversion.as_transcode_spec();

        assert_eq!(
            spec.source,
            MediaInputFormat::Audio(AudioFormat::Flac)
        );
        assert_eq!(spec.target, AudioFormat::Wav);
        assert_eq!(spec.bitrate_kbps, None);
    }

    #[test]
    fn same_format_audio_input_is_reencoded() {
        let planner = AudioTaskPlanner::new(AudioFormat::Mp3, None)
            .expect("valid planner");
        let task = planner
            .plan(
                Path::new("song.mp3"),
                Path::new("out/song.mp3.mp3"),
                MediaInputFormat::Audio(AudioFormat::Mp3),
            )
            .expect("same-format reencoding is allowed");

        let MediaConversion::Audio(conversion) = task.conversion() else {
            panic!("audio conversion expected");
        };
        let spec = conversion.as_transcode_spec();
        assert_eq!(spec.source, MediaInputFormat::Audio(AudioFormat::Mp3));
        assert_eq!(spec.target, AudioFormat::Mp3);
        assert_eq!(spec.bitrate_kbps, Some(128));
    }

    #[test]
    fn unknown_source_extension_is_reported() {
        let planner = AudioTaskPlanner::new(AudioFormat::Mp3, None)
            .expect("valid planner");

        let result = planner.plan_from_path(
            Path::new("notes.txt"),
            Path::new("out/notes.txt.mp3"),
        );

        assert!(matches!(
            result,
            Err(AudioTaskError::UnsupportedSourceExtension)
        ));
    }

    #[test]
    fn command_options_flow_into_planned_items() {
        let command = AudioCommand::new(
            OsString::from("bucket.MP4"),
            AudioFormat::Opus,
            OsString::from("out"),
            None,
            JobCount::DEFAULT,
        )
        .expect("valid command");

        let planner =
            AudioTaskPlanner::from_command(&command).expect("valid planner");
        assert_eq!(planner.target(), AudioFormat::Opus);
        assert_eq!(planner.bitrate_kbps(), Some(128));

        let task = plan_audio_task_from_path(
            &command,
            Path::new("bucket.MP4"),
            Path::new("out/bucket.MP4.opus"),
        )
        .expect("valid task");

        let spec = task.conversion().as_transcode_spec();
        let TranscodeSpec::Audio(spec) = spec else {
            panic!("audio spec expected");
        };

        assert_eq!(
            spec.source,
            MediaInputFormat::Video(VideoFormat::Mp4)
        );
        assert_eq!(spec.target, AudioFormat::Opus);
        assert_eq!(spec.bitrate_kbps, Some(128));
    }

    #[test]
    fn explicit_command_bitrate_is_preserved() {
        let command = AudioCommand::new(
            OsString::from("song.wav"),
            AudioFormat::Mp3,
            OsString::from("out"),
            Some(crate::cli::types::AudioBitrate::Kbps320),
            JobCount::DEFAULT,
        )
        .expect("valid command");

        let task = plan_audio_task(
            &command,
            Path::new("song.wav"),
            Path::new("out/song.wav.mp3"),
            MediaInputFormat::Audio(AudioFormat::Wav),
        )
        .expect("valid task");

        let TranscodeSpec::Audio(spec) = task.conversion().as_transcode_spec()
        else {
            panic!("audio spec expected");
        };

        assert_eq!(spec.source, MediaInputFormat::Audio(AudioFormat::Wav));
        assert_eq!(spec.target, AudioFormat::Mp3);
        assert_eq!(spec.bitrate_kbps, Some(320));
    }
}

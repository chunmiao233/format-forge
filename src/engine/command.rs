//! FFmpeg command construction and execution for media conversions.
//!
//! Commands are built directly through `std::process::Command`: no shell is
//! involved, the embedded FFmpeg program must be addressed by an absolute
//! local path, and all media paths are absolute local paths. Output muxing is
//! always explicit, and `-y` is only intended for a unique temporary output
//! file created by the caller.

use std::fmt;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use crate::error::ReasonCode;
use crate::media_formats::{
    is_allowed_audio_bitrate, AudioFormat, MediaInputFormat, VideoFormat,
    AUDIO_CHANNEL_COUNT, AUDIO_SAMPLE_RATE_HZ,
};

/// Global FFmpeg options placed before the explicit input demuxer and `-i`.
const FIXED_INPUT_PREFIX: [&str; 9] = [
    "-nostdin",
    "-hide_banner",
    "-loglevel",
    "error",
    "-xerror",
    "-abort_on",
    "empty_output+empty_output_stream",
    "-protocol_whitelist",
    "file",
];

/// Even-dimension padding filter required for all video outputs.
const VIDEO_PAD_FILTER: &str = "pad=ceil(iw/2)*2:ceil(ih/2)*2";

/// Specification for one audio conversion or audio extraction job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioTranscodeSpec {
    /// Detected input format. Video containers are accepted for audio
    /// extraction.
    pub source: MediaInputFormat,
    /// Requested audio target format.
    pub target: AudioFormat,
    /// Optional lossy target bitrate in kbit/s. `None` uses the target
    /// default; lossless targets require `None`.
    pub bitrate_kbps: Option<u16>,
}

/// Specification for one video conversion job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoTranscodeSpec {
    /// Detected input video container.
    pub source: VideoFormat,
    /// Requested video target container.
    pub target: VideoFormat,
    /// When true, remove the audio track with `-an`.
    pub mute: bool,
}

/// The two kinds of FFmpeg transcode invocations supported by the CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscodeSpec {
    /// Audio conversion, including extraction from a video container.
    Audio(AudioTranscodeSpec),
    /// Video container conversion with optional audio removal.
    Video(VideoTranscodeSpec),
}

impl From<AudioTranscodeSpec> for TranscodeSpec {
    fn from(spec: AudioTranscodeSpec) -> Self {
        Self::Audio(spec)
    }
}

impl From<VideoTranscodeSpec> for TranscodeSpec {
    fn from(spec: VideoTranscodeSpec) -> Self {
        Self::Video(spec)
    }
}

/// Pre-invocation validation errors for command construction.
///
/// Normal CLI validation catches these conditions before batch processing.
/// They remain explicit so that command construction never silently accepts
/// relative, UNC, or device paths or invalid bitrate combinations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandBuildError {
    /// The FFmpeg program path is not absolute.
    ProgramNotAbsolute,
    /// The FFmpeg program path is not a local absolute path.
    ProgramNotLocal,
    /// The input media path is not absolute.
    SourceNotAbsolute,
    /// The input media path is not a local absolute path.
    SourceNotLocal,
    /// The temporary output path is not absolute.
    OutputNotAbsolute,
    /// The temporary output path is not a local absolute path.
    OutputNotLocal,
    /// The supplied bitrate is not one of the permitted values.
    BitrateNotAllowed(u16),
    /// A bitrate was supplied for a lossless target that does not accept one.
    BitrateNotAcceptedForLossless(AudioFormat),
}

impl fmt::Display for CommandBuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProgramNotAbsolute => f.write_str("FFmpeg program path must be absolute"),
            Self::ProgramNotLocal => {
                f.write_str("FFmpeg program path must be a local absolute path")
            }
            Self::SourceNotAbsolute => f.write_str("source path must be absolute"),
            Self::SourceNotLocal => f.write_str("source path must be a local absolute path"),
            Self::OutputNotAbsolute => f.write_str("output path must be absolute"),
            Self::OutputNotLocal => f.write_str("output path must be a local absolute path"),
            Self::BitrateNotAllowed(value) => {
                write!(f, "bitrate {value} kbit/s is not supported")
            }
            Self::BitrateNotAcceptedForLossless(target) => {
                write!(
                    f,
                    "bitrate is not accepted for lossless target {}",
                    target.as_str()
                )
            }
        }
    }
}

impl std::error::Error for CommandBuildError {}

/// Runtime failure after an FFmpeg invocation has been constructed.
#[derive(Debug)]
pub enum FfmpegRunError {
    /// The embedded executable could not be spawned.
    EngineSpawn(io::Error),
    /// Waiting for the child process failed.
    EngineWait(io::Error),
    /// FFmpeg exited non-zero, or was terminated by a signal.
    TranscodeExit(ExitStatus),
    /// FFmpeg reported success but produced no output file.
    TranscodeOutputMissing,
    /// FFmpeg reported success but the output file has zero length.
    TranscodeOutputEmpty,
    /// FFmpeg reported success but the output is not a regular file.
    TranscodeOutputNotRegular,
    /// Metadata for the produced output could not be read for a reason other
    /// than the output being missing.
    IoOutputMetadata(io::Error),
}

impl FfmpegRunError {
    /// Returns the single protocol reason code for this failure.
    #[must_use]
    pub fn reason_code(&self) -> ReasonCode {
        match self {
            Self::EngineSpawn(_) | Self::EngineWait(_) => ReasonCode::Engine,
            Self::TranscodeExit(_)
            | Self::TranscodeOutputMissing
            | Self::TranscodeOutputEmpty
            | Self::TranscodeOutputNotRegular => ReasonCode::Transcode,
            Self::IoOutputMetadata(_) => ReasonCode::Io,
        }
    }
}

impl fmt::Display for FfmpegRunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EngineSpawn(error) => write!(f, "failed to execute FFmpeg: {error}"),
            Self::EngineWait(error) => write!(f, "failed while waiting for FFmpeg: {error}"),
            Self::TranscodeExit(status) => match status.code() {
                Some(code) => write!(f, "FFmpeg exited with status {code}"),
                None => f.write_str("FFmpeg was terminated by a signal"),
            },
            Self::TranscodeOutputMissing => {
                f.write_str("FFmpeg succeeded but produced no output file")
            }
            Self::TranscodeOutputEmpty => f.write_str("FFmpeg produced an empty output file"),
            Self::TranscodeOutputNotRegular => {
                f.write_str("FFmpeg output is not a regular file")
            }
            Self::IoOutputMetadata(error) => {
                write!(f, "failed to inspect FFmpeg output: {error}")
            }
        }
    }
}

impl std::error::Error for FfmpegRunError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::EngineSpawn(error)
            | Self::EngineWait(error)
            | Self::IoOutputMetadata(error) => Some(error),
            Self::TranscodeExit(_)
            | Self::TranscodeOutputMissing
            | Self::TranscodeOutputEmpty
            | Self::TranscodeOutputNotRegular => None,
        }
    }
}

/// A fully constructed FFmpeg invocation together with its temporary output
/// path.
///
/// The command has stdin, stdout, and stderr connected to the null device.
/// Use [`FfmpegInvocation::run`] so that exit status and non-empty output are
/// always checked before publication.
#[derive(Debug)]
pub struct FfmpegInvocation {
    command: Command,
    output_path: PathBuf,
}

impl FfmpegInvocation {
    /// Returns the constructed command for inspection.
    #[must_use]
    pub fn command(&self) -> &Command {
        &self.command
    }

    /// Returns the absolute temporary output path passed to FFmpeg.
    #[must_use]
    pub fn output_path(&self) -> &Path {
        &self.output_path
    }

    /// Executes FFmpeg, waits for completion, and verifies a non-empty regular
    /// output file was produced.
    pub fn run(mut self) -> Result<(), FfmpegRunError> {
        let mut child = self
            .command
            .spawn()
            .map_err(FfmpegRunError::EngineSpawn)?;

        let status = loop {
            match child.wait() {
                Ok(status) => break status,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(FfmpegRunError::EngineWait(error)),
            }
        };

        if !status.success() {
            return Err(FfmpegRunError::TranscodeExit(status));
        }

        let metadata = match fs::symlink_metadata(&self.output_path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(FfmpegRunError::TranscodeOutputMissing);
            }
            Err(error) => return Err(FfmpegRunError::IoOutputMetadata(error)),
        };

        if !metadata.file_type().is_file() {
            return Err(FfmpegRunError::TranscodeOutputNotRegular);
        }

        if metadata.len() == 0 {
            return Err(FfmpegRunError::TranscodeOutputEmpty);
        }

        Ok(())
    }
}

/// Builds an audio conversion invocation.
pub fn build_audio_invocation(
    ffmpeg_program: &Path,
    source_path: &Path,
    output_temp_path: &Path,
    spec: AudioTranscodeSpec,
) -> Result<FfmpegInvocation, CommandBuildError> {
    build_invocation(
        ffmpeg_program,
        source_path,
        output_temp_path,
        TranscodeSpec::Audio(spec),
    )
}

/// Builds a video conversion invocation.
pub fn build_video_invocation(
    ffmpeg_program: &Path,
    source_path: &Path,
    output_temp_path: &Path,
    spec: VideoTranscodeSpec,
) -> Result<FfmpegInvocation, CommandBuildError> {
    build_invocation(
        ffmpeg_program,
        source_path,
        output_temp_path,
        TranscodeSpec::Video(spec),
    )
}

/// Builds an FFmpeg invocation for the requested conversion.
///
/// `ffmpeg_program`, `source_path`, and `output_temp_path` must all be local
/// absolute paths. `output_temp_path` must refer to a unique temporary file
/// owned by the caller; it is the only path for which `-y` is emitted.
pub fn build_invocation(
    ffmpeg_program: &Path,
    source_path: &Path,
    output_temp_path: &Path,
    spec: TranscodeSpec,
) -> Result<FfmpegInvocation, CommandBuildError> {
    validate_program_path(ffmpeg_program)?;
    validate_source_path(source_path)?;
    validate_output_path(output_temp_path)?;

    let (demuxer, muxer) = match spec {
        TranscodeSpec::Audio(audio) => {
            (audio.source.demuxer(), audio.target.muxer())
        }
        TranscodeSpec::Video(video) => {
            (video.source.demuxer(), video.target.muxer())
        }
    };

    let mut command = Command::new(ffmpeg_program);
    command.args(FIXED_INPUT_PREFIX);
    command
        .arg("-f")
        .arg(demuxer)
        .arg("-i")
        .arg(source_path);

    match spec {
        TranscodeSpec::Audio(audio) => append_audio_options(&mut command, audio)?,
        TranscodeSpec::Video(video) => append_video_options(&mut command, video),
    }

    command
        .arg("-y")
        .arg("-f")
        .arg(muxer)
        .arg(output_temp_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    Ok(FfmpegInvocation {
        command,
        output_path: output_temp_path.to_path_buf(),
    })
}

fn append_audio_options(
    command: &mut Command,
    spec: AudioTranscodeSpec,
) -> Result<(), CommandBuildError> {
    let bitrate = resolve_audio_bitrate(spec)?;

    command
        .arg("-map")
        .arg("0:a:0")
        .arg("-vn")
        .arg("-sn")
        .arg("-dn")
        .arg("-map_metadata")
        .arg("-1")
        .arg("-map_chapters")
        .arg("-1")
        .arg("-c:a")
        .arg(spec.target.audio_encoder());

    for option in spec.target.audio_fixed_options() {
        command.arg(*option);
    }

    command
        .arg("-ar")
        .arg(AUDIO_SAMPLE_RATE_HZ.to_string())
        .arg("-ac")
        .arg(AUDIO_CHANNEL_COUNT.to_string());

    if let Some(kbps) = bitrate {
        command.arg("-b:a").arg(format!("{kbps}k"));
    }

    Ok(())
}

fn append_video_options(command: &mut Command, spec: VideoTranscodeSpec) {
    command.arg("-map").arg("0:V:0");

    if spec.mute {
        command.arg("-an");
    } else {
        command.arg("-map").arg("0:a:0?");
    }

    command
        .arg("-sn")
        .arg("-dn")
        .arg("-map_metadata")
        .arg("-1")
        .arg("-map_chapters")
        .arg("-1")
        .arg("-c:v")
        .arg(spec.target.video_encoder());

    for option in spec.target.video_fixed_options() {
        command.arg(*option);
    }

    command
        .arg("-vf")
        .arg(VIDEO_PAD_FILTER)
        .arg("-pix_fmt")
        .arg("yuv420p");

    if !spec.mute {
        command
            .arg("-c:a")
            .arg(spec.target.audio_encoder());

        for option in spec.target.audio_fixed_options() {
            command.arg(*option);
        }

        command
            .arg("-ar")
            .arg(AUDIO_SAMPLE_RATE_HZ.to_string())
            .arg("-ac")
            .arg(AUDIO_CHANNEL_COUNT.to_string())
            .arg("-b:a")
            .arg(format!("{}k", spec.target.audio_bitrate_kbps()));
    }
}

fn resolve_audio_bitrate(
    spec: AudioTranscodeSpec,
) -> Result<Option<u16>, CommandBuildError> {
    if !spec.target.accepts_bitrate() {
        if spec.bitrate_kbps.is_some() {
            return Err(CommandBuildError::BitrateNotAcceptedForLossless(spec.target));
        }
        return Ok(None);
    }

    match spec.bitrate_kbps {
        Some(value) if is_allowed_audio_bitrate(value) => Ok(Some(value)),
        Some(value) => Err(CommandBuildError::BitrateNotAllowed(value)),
        None => Ok(spec.target.default_bitrate_kbps()),
    }
}

fn validate_program_path(path: &Path) -> Result<(), CommandBuildError> {
    if !path.is_absolute() {
        return Err(CommandBuildError::ProgramNotAbsolute);
    }
    if !is_local_absolute_path(path) {
        return Err(CommandBuildError::ProgramNotLocal);
    }
    Ok(())
}

fn validate_source_path(path: &Path) -> Result<(), CommandBuildError> {
    if !path.is_absolute() {
        return Err(CommandBuildError::SourceNotAbsolute);
    }
    if !is_local_absolute_path(path) {
        return Err(CommandBuildError::SourceNotLocal);
    }
    Ok(())
}

fn validate_output_path(path: &Path) -> Result<(), CommandBuildError> {
    if !path.is_absolute() {
        return Err(CommandBuildError::OutputNotAbsolute);
    }
    if !is_local_absolute_path(path) {
        return Err(CommandBuildError::OutputNotLocal);
    }
    Ok(())
}

fn is_local_absolute_path(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }

    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;

        let bytes = path.as_os_str().as_bytes();
        // Reject UNC-style double-slash paths on POSIX systems.
        !bytes.starts_with(b"//")
    }

    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};

        let mut components = path.components();
        match components.next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::Disk(_) | Prefix::VerbatimDisk(_) => {}
                _ => return false,
            },
            _ => return false,
        }

        matches!(components.next(), Some(Component::RootDir))
    }

    #[cfg(not(any(unix, windows)))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{
        build_audio_invocation, build_invocation, build_video_invocation,
        is_local_absolute_path, AudioTranscodeSpec, CommandBuildError,
        FfmpegInvocation, FfmpegRunError, TranscodeSpec, VideoTranscodeSpec,
    };
    use crate::error::ReasonCode;
    use crate::media_formats::{AudioFormat, MediaInputFormat, VideoFormat};
    use std::ffi::{OsStr, OsString};
    use std::path::{Path, PathBuf};

    fn test_root() -> PathBuf {
        let name = format!("format-forge-command-tests-{}", std::process::id());

        #[cfg(unix)]
        {
            PathBuf::from("/tmp").join(name)
        }

        #[cfg(windows)]
        {
            PathBuf::from(r"C:\format-forge-command-tests").join(name)
        }

        #[cfg(not(any(unix, windows)))]
        {
            std::env::temp_dir().join(name)
        }
    }

    fn test_paths() -> (PathBuf, PathBuf, PathBuf) {
        let root = test_root();
        let program_name = if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        };
        (
            root.join(program_name),
            root.join("source.bin"),
            root.join("output.tmp"),
        )
    }

    fn collect_args(invocation: &FfmpegInvocation) -> Vec<OsString> {
        invocation
            .command()
            .get_args()
            .map(|argument| argument.to_os_string())
            .collect()
    }

    fn static_args(values: &[&str]) -> Vec<OsString> {
        values
            .iter()
            .map(|value| OsString::from(*value))
            .collect()
    }

    fn has_flag(arguments: &[OsString], value: &str) -> bool {
        arguments
            .iter()
            .any(|argument| argument.as_os_str() == OsStr::new(value))
    }

    fn has_pair(arguments: &[OsString], first: &str, second: &str) -> bool {
        arguments.windows(2).any(|pair| {
            pair[0].as_os_str() == OsStr::new(first)
                && pair[1].as_os_str() == OsStr::new(second)
        })
    }

    #[test]
    fn audio_command_has_fixed_prefix_mapping_codec_and_output() {
        let (program, source, output) = test_paths();
        let spec = AudioTranscodeSpec {
            source: MediaInputFormat::Video(VideoFormat::Mp4),
            target: AudioFormat::Mp3,
            bitrate_kbps: Some(192),
        };

        let invocation =
            build_audio_invocation(&program, &source, &output, spec)
                .expect("valid audio command");

        assert_eq!(invocation.command().get_program(), program.as_os_str());
        assert_eq!(invocation.output_path(), output.as_path());

        let actual = collect_args(&invocation);
        let mut expected = static_args(&[
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-xerror",
            "-abort_on",
            "empty_output+empty_output_stream",
            "-protocol_whitelist",
            "file",
            "-f",
            "mov",
            "-i",
        ]);
        expected.push(source.as_os_str().to_os_string());
        expected.extend(static_args(&[
            "-map",
            "0:a:0",
            "-vn",
            "-sn",
            "-dn",
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
            "-c:a",
            "libmp3lame",
            "-ar",
            "48000",
            "-ac",
            "2",
            "-b:a",
            "192k",
            "-y",
            "-f",
            "mp3",
        ]));
        expected.push(output.as_os_str().to_os_string());

        assert_eq!(actual, expected);
    }

    #[test]
    fn lossy_default_bitrate_and_lossless_omission_are_respected() {
        let (program, source, output) = test_paths();

        let lossy = AudioTranscodeSpec {
            source: MediaInputFormat::Audio(AudioFormat::Mp3),
            target: AudioFormat::Opus,
            bitrate_kbps: None,
        };
        let lossy_invocation =
            build_audio_invocation(&program, &source, &output, lossy)
                .expect("valid default-bitrate audio command");
        let lossy_args = collect_args(&lossy_invocation);
        assert!(has_pair(&lossy_args, "-c:a", "libopus"));
        assert!(has_pair(&lossy_args, "-ar", "48000"));
        assert!(has_pair(&lossy_args, "-ac", "2"));
        assert!(has_pair(&lossy_args, "-b:a", "128k"));

        let lossless = AudioTranscodeSpec {
            source: MediaInputFormat::Audio(AudioFormat::Mp3),
            target: AudioFormat::Flac,
            bitrate_kbps: None,
        };
        let lossless_invocation =
            build_audio_invocation(&program, &source, &output, lossless)
                .expect("valid lossless audio command");
        let lossless_args = collect_args(&lossless_invocation);
        assert!(has_pair(&lossless_args, "-c:a", "flac"));
        assert!(has_pair(&lossless_args, "-ar", "48000"));
        assert!(has_pair(&lossless_args, "-ac", "2"));
        assert!(!has_flag(&lossless_args, "-b:a"));
    }

    #[test]
    fn video_command_maps_streams_and_keeps_or_removes_audio() {
        let (program, source, output) = test_paths();

        let unmuted = VideoTranscodeSpec {
            source: VideoFormat::Mov,
            target: VideoFormat::Mp4,
            mute: false,
        };
        let unmuted_invocation =
            build_video_invocation(&program, &source, &output, unmuted)
                .expect("valid unmuted video command");
        let unmuted_args = collect_args(&unmuted_invocation);

        assert!(has_pair(&unmuted_args, "-map", "0:V:0"));
        assert!(has_pair(&unmuted_args, "-map", "0:a:0?"));
        assert!(!has_flag(&unmuted_args, "-an"));
        assert!(has_pair(&unmuted_args, "-c:v", "libx264"));
        assert!(has_pair(&unmuted_args, "-preset", "medium"));
        assert!(has_pair(&unmuted_args, "-crf", "23"));
        assert!(has_pair(
            &unmuted_args,
            "-vf",
            "pad=ceil(iw/2)*2:ceil(ih/2)*2"
        ));
        assert!(has_pair(&unmuted_args, "-pix_fmt", "yuv420p"));
        assert!(has_pair(&unmuted_args, "-c:a", "aac"));
        assert!(has_pair(&unmuted_args, "-ar", "48000"));
        assert!(has_pair(&unmuted_args, "-ac", "2"));
        assert!(has_pair(&unmuted_args, "-b:a", "128k"));
        assert!(has_flag(&unmuted_args, "-y"));
        assert!(has_pair(&unmuted_args, "-f", "mp4"));

        let muted = VideoTranscodeSpec {
            source: VideoFormat::Mkv,
            target: VideoFormat::Webm,
            mute: true,
        };
        let muted_invocation =
            build_video_invocation(&program, &source, &output, muted)
                .expect("valid muted video command");
        let muted_args = collect_args(&muted_invocation);

        assert!(has_pair(&muted_args, "-map", "0:V:0"));
        assert!(has_flag(&muted_args, "-an"));
        assert!(!has_pair(&muted_args, "-map", "0:a:0?"));
        assert!(!has_flag(&muted_args, "-c:a"));
        assert!(has_pair(&muted_args, "-c:v", "libvpx-vp9"));
        assert!(has_pair(&muted_args, "-crf", "32"));
        assert!(has_pair(&muted_args, "-b:v", "0"));
        assert!(has_pair(
            &muted_args,
            "-vf",
            "pad=ceil(iw/2)*2:ceil(ih/2)*2"
        ));
        assert!(has_pair(&muted_args, "-pix_fmt", "yuv420p"));
        assert!(has_pair(&muted_args, "-f", "webm"));
    }

    #[test]
    fn invalid_bitrate_combinations_are_rejected() {
        let (program, source, output) = test_paths();

        let invalid_value = AudioTranscodeSpec {
            source: MediaInputFormat::Audio(AudioFormat::Mp3),
            target: AudioFormat::Ogg,
            bitrate_kbps: Some(200),
        };
        assert_eq!(
            build_audio_invocation(&program, &source, &output, invalid_value)
                .unwrap_err(),
            CommandBuildError::BitrateNotAllowed(200)
        );

        let lossless = AudioTranscodeSpec {
            source: MediaInputFormat::Audio(AudioFormat::Mp3),
            target: AudioFormat::Flac,
            bitrate_kbps: Some(128),
        };
        assert_eq!(
            build_audio_invocation(&program, &source, &output, lossless)
                .unwrap_err(),
            CommandBuildError::BitrateNotAcceptedForLossless(AudioFormat::Flac)
        );
    }

    #[test]
    fn command_requires_absolute_paths() {
        let (program, source, output) = test_paths();
        let spec = TranscodeSpec::Audio(AudioTranscodeSpec {
            source: MediaInputFormat::Audio(AudioFormat::Mp3),
            target: AudioFormat::Ogg,
            bitrate_kbps: None,
        });

        assert_eq!(
            build_invocation(Path::new("ffmpeg"), &source, &output, spec)
                .unwrap_err(),
            CommandBuildError::ProgramNotAbsolute
        );
        assert_eq!(
            build_invocation(&program, Path::new("source.mp3"), &output, spec)
                .unwrap_err(),
            CommandBuildError::SourceNotAbsolute
        );
        assert_eq!(
            build_invocation(&program, &source, Path::new("output.tmp"), spec)
                .unwrap_err(),
            CommandBuildError::OutputNotAbsolute
        );
    }

    #[cfg(unix)]
    #[test]
    fn unix_rejects_double_slash_local_paths() {
        assert!(is_local_absolute_path(Path::new("/tmp/ffmpeg")));
        assert!(!is_local_absolute_path(Path::new(
            "//server/share/ffmpeg"
        )));
    }

    #[cfg(windows)]
    #[test]
    fn windows_rejects_unc_and_device_paths() {
        assert!(is_local_absolute_path(Path::new(
            r"C:\tmp\ffmpeg.exe"
        )));
        assert!(is_local_absolute_path(Path::new(
            r"\\?\C:\tmp\ffmpeg.exe"
        )));
        assert!(!is_local_absolute_path(Path::new(
            r"\\server\share\ffmpeg.exe"
        )));
        assert!(!is_local_absolute_path(Path::new(r"\\.\NUL")));
    }

    #[test]
    fn spawn_failure_is_an_engine_failure() {
        let (program, source, output) = test_paths();
        let spec = AudioTranscodeSpec {
            source: MediaInputFormat::Audio(AudioFormat::Mp3),
            target: AudioFormat::Ogg,
            bitrate_kbps: None,
        };

        let invocation =
            build_audio_invocation(&program, &source, &output, spec)
                .expect("command construction succeeds without touching disk");
        let error = invocation.run().unwrap_err();

        assert!(matches!(&error, FfmpegRunError::EngineSpawn(_)));
        assert_eq!(error.reason_code(), ReasonCode::Engine);
    }

    #[test]
    fn output_validation_failures_map_to_transcode() {
        assert_eq!(
            FfmpegRunError::TranscodeOutputMissing.reason_code(),
            ReasonCode::Transcode
        );
        assert_eq!(
            FfmpegRunError::TranscodeOutputEmpty.reason_code(),
            ReasonCode::Transcode
        );
        assert_eq!(
            FfmpegRunError::TranscodeOutputNotRegular.reason_code(),
            ReasonCode::Transcode
        );
    }
}

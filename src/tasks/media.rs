//! Shared media-task model and embedded-engine execution.
//!
//! Audio and video planners construct [`MediaTask`] values and execute them
//! through [`run_media_task`]. The task keeps the distinction between an audio
//! conversion and a video conversion so audio extraction from a video source
//! remains an audio conversion with its original video demuxer.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::engine::command::{
    AudioTranscodeSpec, CommandBuildError, TranscodeSpec, VideoTranscodeSpec,
};
use crate::error::ReasonCode;
use crate::media_formats::{
    is_allowed_audio_bitrate, AudioFormat, MediaInputFormat, VideoFormat,
};

/// Fixed output sample rate for every converted audio stream.
pub const MEDIA_OUTPUT_SAMPLE_RATE_HZ: u32 = 48_000;

/// Fixed output channel count for every converted audio stream.
pub const MEDIA_OUTPUT_CHANNEL_COUNT: u8 = 2;

/// Fixed bitrate for audio tracks retained or created by video conversion.
pub const VIDEO_AUDIO_BITRATE_KBPS: u16 = 128;

/// Fixed even-dimension padding filter used by video conversion.
pub const VIDEO_PAD_FILTER: &str = "pad=ceil(iw/2)*2:ceil(ih/2)*2";

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// One audio conversion, possibly extracting audio from a video source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioConversion {
    source: MediaInputFormat,
    target: AudioFormat,
    bitrate_kbps: Option<u16>,
}

impl AudioConversion {
    /// Returns the source demuxer format.
    #[must_use]
    pub fn source_format(&self) -> MediaInputFormat {
        self.source.clone()
    }

    /// Returns the target audio format.
    #[must_use]
    pub const fn target_format(&self) -> AudioFormat {
        self.target
    }

    /// Returns the resolved bitrate in kbit/s, or `None` for lossless output.
    #[must_use]
    pub const fn bitrate_kbps(&self) -> Option<u16> {
        self.bitrate_kbps
    }

    /// Returns the engine command-layer audio specification.
    #[must_use]
    pub fn as_transcode_spec(&self) -> AudioTranscodeSpec {
        AudioTranscodeSpec {
            source: self.source.clone(),
            target: self.target,
            bitrate_kbps: self.bitrate_kbps,
        }
    }
}

/// One video conversion with its mute policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoConversion {
    source: VideoFormat,
    target: VideoFormat,
    mute: bool,
}

impl VideoConversion {
    /// Returns the source video format.
    #[must_use]
    pub const fn source_format(&self) -> VideoFormat {
        self.source
    }

    /// Returns the target video format.
    #[must_use]
    pub const fn target_format(&self) -> VideoFormat {
        self.target
    }

    /// Returns whether all audio streams are removed.
    #[must_use]
    pub const fn is_muted(&self) -> bool {
        self.mute
    }

    /// Returns the engine command-layer video specification.
    #[must_use]
    pub fn as_transcode_spec(&self) -> VideoTranscodeSpec {
        VideoTranscodeSpec {
            source: self.source,
            target: self.target,
            mute: self.mute,
        }
    }
}

/// The concrete conversion carried by a [`MediaTask`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaConversion {
    /// Audio transcoding or audio extraction from a video source.
    Audio(AudioConversion),
    /// Video transcoding.
    Video(VideoConversion),
}

impl MediaConversion {
    /// Returns the source media format.
    #[must_use]
    pub fn source_format(&self) -> MediaInputFormat {
        match self {
            Self::Audio(conversion) => conversion.source_format(),
            Self::Video(conversion) => {
                MediaInputFormat::Video(conversion.source_format())
            }
        }
    }

    /// Returns the command-layer transcode specification.
    #[must_use]
    pub fn as_transcode_spec(&self) -> TranscodeSpec {
        match self {
            Self::Audio(conversion) => {
                TranscodeSpec::Audio(conversion.as_transcode_spec())
            }
            Self::Video(conversion) => {
                TranscodeSpec::Video(conversion.as_transcode_spec())
            }
        }
    }
}

/// One source file and one final target file for media conversion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaTask {
    source: PathBuf,
    target: PathBuf,
    conversion: MediaConversion,
}

impl MediaTask {
    /// Creates and validates an audio conversion task.
    pub fn audio(
        source: PathBuf,
        target: PathBuf,
        source_format: MediaInputFormat,
        target_format: AudioFormat,
        bitrate_kbps: Option<u16>,
    ) -> Result<Self, CommandBuildError> {
        if target_format.accepts_bitrate() {
            if let Some(bitrate) = bitrate_kbps {
                if !is_allowed_audio_bitrate(bitrate) {
                    return Err(CommandBuildError::BitrateNotAllowed(bitrate));
                }
            }
        } else if bitrate_kbps.is_some() {
            return Err(
                CommandBuildError::BitrateNotAcceptedForLossless(
                    target_format,
                ),
            );
        }

        Ok(Self {
            source,
            target,
            conversion: MediaConversion::Audio(AudioConversion {
                source: source_format,
                target: target_format,
                bitrate_kbps,
            }),
        })
    }

    /// Creates a video conversion task.
    #[must_use]
    pub fn video(
        source: PathBuf,
        target: PathBuf,
        source_format: VideoFormat,
        target_format: VideoFormat,
        mute: bool,
    ) -> Self {
        Self {
            source,
            target,
            conversion: MediaConversion::Video(VideoConversion {
                source: source_format,
                target: target_format,
                mute,
            }),
        }
    }

    /// Returns the source path.
    #[must_use]
    pub fn source_path(&self) -> &Path {
        &self.source
    }

    /// Returns the final target path.
    #[must_use]
    pub fn target_path(&self) -> &Path {
        &self.target
    }

    /// Returns the concrete conversion.
    #[must_use]
    pub fn conversion(&self) -> &MediaConversion {
        &self.conversion
    }
}

/// Executes one media task using the supplied embedded FFmpeg executable.
///
/// Existing targets are detected before the engine is invoked. FFmpeg writes
/// only to a newly created same-directory temporary file; the completed file
/// is published without replacing an existing target.
pub fn run_media_task(
    engine_program: &Path,
    task: &MediaTask,
) -> Result<(), ReasonCode> {
    match fs::symlink_metadata(task.target_path()) {
        Ok(_) => return Err(ReasonCode::Exists),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(ReasonCode::Engine),
    }

    let raw_parent = task
        .target_path()
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent = fs::canonicalize(raw_parent)
        .map_err(|_| ReasonCode::Engine)?;
    if !parent.is_dir() {
        return Err(ReasonCode::Engine);
    }

    let temporary = create_temporary_path(&parent)?;

    let args = match build_transcode_args(task, &temporary) {
        Ok(args) => args,
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
    };

    let status = ProcessCommand::new(engine_program)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    let status = match status {
        Ok(status) => status,
        Err(_) => {
            let _ = fs::remove_file(&temporary);
            return Err(ReasonCode::Engine);
        }
    };

    if !status.success() {
        let _ = fs::remove_file(&temporary);
        return Err(ReasonCode::Transcode);
    }

    match fs::metadata(&temporary) {
        Ok(metadata) if metadata.len() > 0 => {}
        _ => {
            let _ = fs::remove_file(&temporary);
            return Err(ReasonCode::Transcode);
        }
    }

    let publish_result = match fs::hard_link(&temporary, task.target_path())
    {
        Ok(()) => Ok(()),
        Err(error)
            if error.kind() == std::io::ErrorKind::AlreadyExists =>
        {
            Err(ReasonCode::Exists)
        }
        Err(_) => Err(ReasonCode::Engine),
    };

    let _ = fs::remove_file(&temporary);
    publish_result
}

fn create_temporary_path(parent: &Path) -> Result<PathBuf, ReasonCode> {
    loop {
        let counter = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let file_name = format!(
            ".format-forge-{}-{counter}.tmp",
            std::process::id()
        );
        let candidate = parent.join(file_name);

        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => {
                drop(file);
                return Ok(candidate);
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::AlreadyExists =>
            {
                continue;
            }
            Err(_) => return Err(ReasonCode::Engine),
        }
    }
}

fn build_transcode_args(
    task: &MediaTask,
    temporary: &Path,
) -> Result<Vec<OsString>, ReasonCode> {
    let source = fs::canonicalize(task.source_path())
        .map_err(|_| ReasonCode::Engine)?;
    let demuxer = source_demuxer(task.conversion().source_format());

    let mut args = Vec::new();
    append_args(
        &mut args,
        &[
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
            demuxer,
            "-i",
        ],
    );
    args.push(source.into_os_string());

    let muxer = match task.conversion() {
        MediaConversion::Audio(conversion) => {
            append_audio_conversion_args(&mut args, conversion)
        }
        MediaConversion::Video(conversion) => {
            append_video_conversion_args(&mut args, conversion)
        }
    };

    append_args(&mut args, &["-y", "-f", muxer]);
    args.push(temporary.as_os_str().to_os_string());
    Ok(args)
}

fn append_audio_conversion_args(
    args: &mut Vec<OsString>,
    conversion: &AudioConversion,
) -> &'static str {
    append_args(
        args,
        &[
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
            audio_codec(conversion.target),
        ],
    );

    if matches!(conversion.target, AudioFormat::M4a | AudioFormat::Aac) {
        append_args(args, &["-profile:a", "aac_low"]);
    }

    append_args(
        args,
        &[
            "-ar",
            "48000",
            "-ac",
            "2",
        ],
    );

    if let Some(bitrate) = conversion.bitrate_kbps {
        args.push(OsString::from("-b:a"));
        args.push(OsString::from(format!("{bitrate}k")));
    }

    audio_muxer(conversion.target)
}

fn append_video_conversion_args(
    args: &mut Vec<OsString>,
    conversion: &VideoConversion,
) -> &'static str {
    append_args(args, &["-map", "0:V:0"]);
    if conversion.mute {
        append_args(args, &["-an"]);
    } else {
        append_args(args, &["-map", "0:a:0?"]);
    }

    append_args(
        args,
        &[
            "-sn",
            "-dn",
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
        ],
    );

    match conversion.target {
        VideoFormat::Mp4 | VideoFormat::Mkv | VideoFormat::Mov => {
            append_args(
                args,
                &[
                    "-c:v",
                    "libx264",
                    "-preset",
                    "medium",
                    "-crf",
                    "23",
                ],
            );
        }
        VideoFormat::Webm => {
            append_args(
                args,
                &[
                    "-c:v",
                    "libvpx-vp9",
                    "-crf",
                    "32",
                    "-b:v",
                    "0",
                ],
            );
        }
        VideoFormat::Avi => {
            append_args(
                args,
                &["-c:v", "mpeg4", "-q:v", "4"],
            );
        }
    }

    append_args(
        args,
        &[
            "-vf",
            VIDEO_PAD_FILTER,
            "-pix_fmt",
            "yuv420p",
        ],
    );

    if !conversion.mute {
        append_args(
            args,
            &[
                "-c:a",
                video_audio_codec(conversion.target),
            ],
        );

        if matches!(
            conversion.target,
            VideoFormat::Mp4 | VideoFormat::Mkv | VideoFormat::Mov
        ) {
            append_args(args, &["-profile:a", "aac_low"]);
        }

        append_args(
            args,
            &[
                "-b:a",
                "128k",
                "-ar",
                "48000",
                "-ac",
                "2",
            ],
        );
    }

    video_muxer(conversion.target)
}

fn append_args(args: &mut Vec<OsString>, items: &[&str]) {
    for item in items {
        args.push(OsString::from(*item));
    }
}

fn source_demuxer(source: MediaInputFormat) -> &'static str {
    match source {
        MediaInputFormat::Audio(format) => match format {
            AudioFormat::Mp3 => "mp3",
            AudioFormat::Wav => "wav",
            AudioFormat::Flac => "flac",
            AudioFormat::Ogg => "ogg",
            AudioFormat::M4a => "mov",
            AudioFormat::Aac => "aac",
            AudioFormat::Opus => "ogg",
        },
        MediaInputFormat::Video(format) => match format {
            VideoFormat::Mp4 => "mov",
            VideoFormat::Mkv => "matroska",
            VideoFormat::Webm => "matroska",
            VideoFormat::Mov => "mov",
            VideoFormat::Avi => "avi",
        },
    }
}

fn audio_codec(target: AudioFormat) -> &'static str {
    match target {
        AudioFormat::Mp3 => "libmp3lame",
        AudioFormat::Wav => "pcm_s16le",
        AudioFormat::Flac => "flac",
        AudioFormat::Ogg => "libvorbis",
        AudioFormat::M4a | AudioFormat::Aac => "aac",
        AudioFormat::Opus => "libopus",
    }
}

fn audio_muxer(target: AudioFormat) -> &'static str {
    match target {
        AudioFormat::Mp3 => "mp3",
        AudioFormat::Wav => "wav",
        AudioFormat::Flac => "flac",
        AudioFormat::Ogg => "ogg",
        AudioFormat::M4a => "ipod",
        AudioFormat::Aac => "adts",
        AudioFormat::Opus => "opus",
    }
}

fn video_muxer(target: VideoFormat) -> &'static str {
    match target {
        VideoFormat::Mp4 => "mp4",
        VideoFormat::Mkv => "matroska",
        VideoFormat::Webm => "webm",
        VideoFormat::Mov => "mov",
        VideoFormat::Avi => "avi",
    }
}

fn video_audio_codec(target: VideoFormat) -> &'static str {
    match target {
        VideoFormat::Mp4 | VideoFormat::Mkv | VideoFormat::Mov => "aac",
        VideoFormat::Webm => "libopus",
        VideoFormat::Avi => "libmp3lame",
    }
}

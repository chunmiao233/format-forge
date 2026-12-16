//! Single-item video transcoding tasks and the `video` command entry point.
//!
//! This module adapts the video-specific command contract into one
//! [`MediaTask`] executed by the shared embedded-engine pipeline. It carries
//! the selected video target and mute policy while the shared engine command
//! builder applies the fixed video rules:
//!
//! - map the first non-cover video stream with `0:V:0`;
//! - map the first audio stream optionally with `0:a:0?` unless muted;
//! - remove audio completely with `-an` when muted;
//! - apply FFmpeg's default orientation correction;
//! - pad odd dimensions to even dimensions without cropping;
//! - encode to `yuv420p`.
//!
//! Same-format re-encoding is intentionally accepted: the target format is
//! never inferred from the output path, and stream copy is never requested.

use std::path::{Path, PathBuf};

use crate::cli::types::VideoCommand;
use crate::engine::command::VideoTranscodeSpec;
use crate::error::{ReasonCode, StartupError};
use crate::media_formats::VideoFormat;
use crate::tasks::audio::{
    run_batch, scan_raw_cli_options, MediaBatchReport,
};
use crate::tasks::media::{run_media_task, MediaTask};

/// FFmpeg stream selector for the first non-cover video stream.
pub const VIDEO_STREAM_MAP: &str = "0:V:0";

/// FFmpeg selector for the first audio stream, optional when absent.
pub const VIDEO_OPTIONAL_AUDIO_MAP: &str = "0:a:0?";

/// FFmpeg option that removes every audio stream.
pub const VIDEO_MUTE_OPTION: &str = "-an";

/// Fixed right/bottom padding filter used to make both dimensions even.
pub const VIDEO_EVEN_DIMENSION_PAD_FILTER: &str =
    "pad=ceil(iw/2)*2:ceil(ih/2)*2";

/// Fixed output pixel format for all video targets.
pub const VIDEO_PIXEL_FORMAT: &str = "yuv420p";

/// Fixed orientation policy: use FFmpeg's default autorotation behavior.
pub const VIDEO_USES_DEFAULT_ORIENTATION: bool = true;

/// Audio-track policy selected by `--mute`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoAudioMapping {
    /// Keep the first audio stream when one exists (`-map 0:a:0?`).
    OptionalFirstTrack,
    /// Remove all audio streams (`-an`).
    Removed,
}

impl VideoAudioMapping {
    /// Resolves the audio mapping from the boolean mute switch.
    #[must_use]
    pub const fn from_mute(mute: bool) -> Self {
        if mute {
            Self::Removed
        } else {
            Self::OptionalFirstTrack
        }
    }

    /// Returns the optional audio map value, or `None` when muted.
    #[must_use]
    pub const fn audio_map_value(self) -> Option<&'static str> {
        match self {
            Self::OptionalFirstTrack => Some(VIDEO_OPTIONAL_AUDIO_MAP),
            Self::Removed => None,
        }
    }

    /// Returns the explicit mute flag, or `None` when audio is optional.
    #[must_use]
    pub const fn mute_flag(self) -> Option<&'static str> {
        match self {
            Self::OptionalFirstTrack => None,
            Self::Removed => Some(VIDEO_MUTE_OPTION),
        }
    }

    /// Whether the first available audio stream is retained.
    #[must_use]
    pub const fn retains_optional_audio(self) -> bool {
        matches!(self, Self::OptionalFirstTrack)
    }

    /// Whether all audio is removed.
    #[must_use]
    pub const fn removes_audio(self) -> bool {
        matches!(self, Self::Removed)
    }
}

/// Fixed and mute-dependent rules attached to one video task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VideoTaskRules {
    audio_mapping: VideoAudioMapping,
}

impl VideoTaskRules {
    /// Creates the rule set for a task with the given mute setting.
    #[must_use]
    pub const fn for_mute(mute: bool) -> Self {
        Self {
            audio_mapping: VideoAudioMapping::from_mute(mute),
        }
    }

    /// Returns the selected audio-track policy.
    #[must_use]
    pub const fn audio_mapping(self) -> VideoAudioMapping {
        self.audio_mapping
    }

    /// Returns the fixed non-cover video stream selector.
    #[must_use]
    pub const fn video_stream_map(self) -> &'static str {
        VIDEO_STREAM_MAP
    }

    /// Returns the fixed even-dimension padding filter.
    #[must_use]
    pub const fn pad_filter(self) -> &'static str {
        VIDEO_EVEN_DIMENSION_PAD_FILTER
    }

    /// Whether FFmpeg's default orientation correction is applied.
    #[must_use]
    pub const fn corrects_orientation(self) -> bool {
        VIDEO_USES_DEFAULT_ORIENTATION
    }

    /// Returns the fixed output pixel format.
    #[must_use]
    pub const fn pixel_format(self) -> &'static str {
        VIDEO_PIXEL_FORMAT
    }
}

/// One video source to be transcoded to one final output path.
///
/// The value contains only validated, typed task data. Filesystem preflight,
/// output suffix validation, collision handling, and skip-before-decode checks
/// happen outside this single-item task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoTask {
    source: PathBuf,
    target: PathBuf,
    source_format: VideoFormat,
    target_format: VideoFormat,
    mute: bool,
}

impl VideoTask {
    /// Creates a single video task.
    ///
    /// Source and target may use the same format; requesting that re-encodes
    /// the streams instead of copying them.
    #[must_use]
    pub fn new(
        source: impl Into<PathBuf>,
        target: impl Into<PathBuf>,
        source_format: VideoFormat,
        target_format: VideoFormat,
        mute: bool,
    ) -> Self {
        Self {
            source: source.into(),
            target: target.into(),
            source_format,
            target_format,
            mute,
        }
    }

    /// Creates a task for one mapped source using a parsed video command.
    ///
    /// `source` and `target` are supplied by the batch mapper, while the target
    /// format and mute policy come from the command. This constructor is used
    /// for directory batches and other explicit output mappings.
    #[must_use]
    pub fn from_command_paths(
        command: &VideoCommand,
        source: impl Into<PathBuf>,
        target: impl Into<PathBuf>,
        source_format: VideoFormat,
    ) -> Self {
        Self::new(
            source,
            target,
            source_format,
            command.target(),
            command.is_muted(),
        )
    }

    /// Creates a task for the single-file form of a parsed video command.
    ///
    /// The command's input and output paths are used directly. Directory
    /// batches must use [`VideoTask::from_command_paths`] instead.
    #[must_use]
    pub fn from_single_command(
        command: &VideoCommand,
        source_format: VideoFormat,
    ) -> Self {
        let source = PathBuf::from(command.input().to_os_string());
        let target = PathBuf::from(command.output().to_os_string());

        Self::from_command_paths(command, source, target, source_format)
    }

    /// Returns the source video path.
    #[must_use]
    pub fn source_path(&self) -> &Path {
        &self.source
    }

    /// Returns the final output path.
    #[must_use]
    pub fn target_path(&self) -> &Path {
        &self.target
    }

    /// Returns the detected source video format.
    #[must_use]
    pub const fn source_format(&self) -> VideoFormat {
        self.source_format
    }

    /// Returns the explicitly requested target video format.
    #[must_use]
    pub const fn target_format(&self) -> VideoFormat {
        self.target_format
    }

    /// Whether all audio tracks are removed.
    #[must_use]
    pub const fn is_muted(&self) -> bool {
        self.mute
    }

    /// Returns the audio-track policy for this task.
    #[must_use]
    pub const fn audio_mapping(&self) -> VideoAudioMapping {
        VideoAudioMapping::from_mute(self.mute)
    }

    /// Returns all fixed and mute-dependent video rules for this task.
    #[must_use]
    pub const fn rules(&self) -> VideoTaskRules {
        VideoTaskRules::for_mute(self.mute)
    }

    /// Returns the command-layer video transcode specification.
    #[must_use]
    pub fn transcode_spec(&self) -> VideoTranscodeSpec {
        VideoTranscodeSpec {
            source: self.source_format,
            target: self.target_format,
            mute: self.mute,
        }
    }

    /// Converts this video task to the shared media-task representation.
    #[must_use]
    pub fn to_media_task(&self) -> MediaTask {
        MediaTask::video(
            self.source.clone(),
            self.target.clone(),
            self.source_format,
            self.target_format,
            self.mute,
        )
    }

    /// Consumes this video task and converts it to the shared media-task
    /// representation without cloning its paths.
    #[must_use]
    pub fn into_media_task(self) -> MediaTask {
        let Self {
            source,
            target,
            source_format,
            target_format,
            mute,
        } = self;

        MediaTask::video(
            source,
            target,
            source_format,
            target_format,
            mute,
        )
    }

    /// Executes this task with the already-initialized embedded engine.
    ///
    /// The returned reason code is the single first classified failure for
    /// this item. Existing targets, engine failures, transcoding failures,
    /// and I/O failures retain their shared media-pipeline classifications.
    pub fn run(&self, engine_program: &Path) -> Result<(), ReasonCode> {
        run_media_task(engine_program, &self.to_media_task())
    }
}

/// Builds one video task from explicit values.
#[must_use]
pub fn build_video_task(
    source: impl Into<PathBuf>,
    target: impl Into<PathBuf>,
    source_format: VideoFormat,
    target_format: VideoFormat,
    mute: bool,
) -> VideoTask {
    VideoTask::new(source, target, source_format, target_format, mute)
}

/// Executes one video task with the already-initialized embedded engine.
pub fn run_video_task(
    engine_program: &Path,
    task: &VideoTask,
) -> Result<(), ReasonCode> {
    task.run(engine_program)
}

/// Builds and executes one video conversion item.
pub fn execute_video_item(
    engine_program: &Path,
    source: impl Into<PathBuf>,
    target: impl Into<PathBuf>,
    source_format: VideoFormat,
    target_format: VideoFormat,
    mute: bool,
) -> Result<(), ReasonCode> {
    let task = VideoTask::new(
        source,
        target,
        source_format,
        target_format,
        mute,
    );

    run_video_task(engine_program, &task)
}

/// Executes the complete `video` command.
pub fn run_video(
    command: &VideoCommand,
) -> Result<MediaBatchReport, StartupError> {
    let target = command.target();
    let target_suffix = video_target_suffix(target);
    let input = PathBuf::from(command.input().to_os_string());
    let output = PathBuf::from(command.output().to_os_string());
    let mute = command.is_muted();
    let raw_options = scan_raw_cli_options();

    let runner = move |
        source: &Path,
        target_path: &Path,
        source_format: VideoFormat,
        engine_program: Option<&Path>,
    | -> Result<(), ReasonCode> {
        let engine_program =
            engine_program.ok_or(ReasonCode::Internal)?;
        let task = VideoTask::new(
            source.to_path_buf(),
            target_path.to_path_buf(),
            source_format,
            target,
            mute,
        );
        run_video_task(engine_program, &task)
    };

    run_batch(
        input,
        output,
        target_suffix,
        &[target_suffix],
        true,
        raw_options.jobs,
        detect_video_source_extension,
        runner,
    )
}

fn video_target_suffix(target: VideoFormat) -> &'static str {
    match target {
        VideoFormat::Mp4 => "mp4",
        VideoFormat::Mkv => "mkv",
        VideoFormat::Webm => "webm",
        VideoFormat::Mov => "mov",
        VideoFormat::Avi => "avi",
    }
}

fn detect_video_source_extension(
    extension: &str,
) -> Option<VideoFormat> {
    match extension {
        "mp4" => Some(VideoFormat::Mp4),
        "mkv" => Some(VideoFormat::Mkv),
        "webm" => Some(VideoFormat::Webm),
        "mov" => Some(VideoFormat::Mov),
        "avi" => Some(VideoFormat::Avi),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::fs;
    use std::path::Path;

    use crate::cli::types::{JobCount, VideoCommand};
    use crate::tasks::media::MediaConversion;

    #[test]
    fn unmuted_task_keeps_optional_first_audio_track() {
        let task = VideoTask::new(
            "input.mkv",
            "output.mp4",
            VideoFormat::Mkv,
            VideoFormat::Mp4,
            false,
        );

        assert!(!task.is_muted());
        assert_eq!(
            task.audio_mapping(),
            VideoAudioMapping::OptionalFirstTrack
        );

        let rules = task.rules();
        assert_eq!(
            rules.audio_mapping(),
            VideoAudioMapping::OptionalFirstTrack
        );
        assert_eq!(
            rules.audio_mapping().audio_map_value(),
            Some(VIDEO_OPTIONAL_AUDIO_MAP)
        );
        assert_eq!(rules.audio_mapping().mute_flag(), None);
        assert!(rules.audio_mapping().retains_optional_audio());
        assert!(!rules.audio_mapping().removes_audio());
    }

    #[test]
    fn muted_task_removes_all_audio() {
        let task = VideoTask::new(
            "input.webm",
            "output.mov",
            VideoFormat::Webm,
            VideoFormat::Mov,
            true,
        );

        assert!(task.is_muted());
        assert_eq!(task.audio_mapping(), VideoAudioMapping::Removed);

        let rules = task.rules();
        assert_eq!(rules.audio_mapping(), VideoAudioMapping::Removed);
        assert_eq!(rules.audio_mapping().audio_map_value(), None);
        assert_eq!(
            rules.audio_mapping().mute_flag(),
            Some(VIDEO_MUTE_OPTION)
        );
        assert!(!rules.audio_mapping().retains_optional_audio());
        assert!(rules.audio_mapping().removes_audio());
    }

    #[test]
    fn fixed_video_rules_match_the_contract() {
        let rules = VideoTaskRules::for_mute(false);

        assert_eq!(rules.video_stream_map(), "0:V:0");
        assert_eq!(
            rules.pad_filter(),
            "pad=ceil(iw/2)*2:ceil(ih/2)*2"
        );
        assert!(rules.corrects_orientation());
        assert_eq!(rules.pixel_format(), "yuv420p");
    }

    #[test]
    fn task_converts_to_media_task_without_losing_target_or_mute() {
        let task = VideoTask::new(
            "clip.mov",
            "nested/clip.mov.avi",
            VideoFormat::Mov,
            VideoFormat::Avi,
            true,
        );

        let media = task.to_media_task();
        assert_eq!(media.source_path(), Path::new("clip.mov"));
        assert_eq!(
            media.target_path(),
            Path::new("nested/clip.mov.avi")
        );

        match media.conversion() {
            MediaConversion::Video(conversion) => {
                let spec = conversion.as_transcode_spec();
                assert_eq!(spec.source, VideoFormat::Mov);
                assert_eq!(spec.target, VideoFormat::Avi);
                assert!(spec.mute);
            }
            MediaConversion::Audio(_) => {
                panic!("video task produced an audio media task")
            }
        }
    }

    #[test]
    fn consuming_conversion_preserves_task_data() {
        let task = VideoTask::new(
            "clip.mp4",
            "clip.mp4.mp4",
            VideoFormat::Mp4,
            VideoFormat::Mp4,
            false,
        );

        let expected = task.clone().to_media_task();
        let actual = task.into_media_task();

        assert_eq!(actual, expected);
    }

    #[test]
    fn command_paths_override_only_the_mapped_paths() {
        let command = VideoCommand::new(
            OsString::from("unused-input.mkv"),
            VideoFormat::Webm,
            OsString::from("unused-output-root"),
            true,
            JobCount::DEFAULT,
        );

        let task = VideoTask::from_command_paths(
            &command,
            "sub/source.mkv",
            "out/sub/source.mkv.webm",
            VideoFormat::Mkv,
        );

        assert_eq!(task.source_path(), Path::new("sub/source.mkv"));
        assert_eq!(
            task.target_path(),
            Path::new("out/sub/source.mkv.webm")
        );
        assert_eq!(task.source_format(), VideoFormat::Mkv);
        assert_eq!(task.target_format(), VideoFormat::Webm);
        assert!(task.is_muted());
    }

    #[test]
    fn single_command_uses_its_input_and_output_paths() {
        let command = VideoCommand::new(
            OsString::from("source.avi"),
            VideoFormat::Mp4,
            OsString::from("result.mp4"),
            false,
            JobCount::DEFAULT,
        );

        let task =
            VideoTask::from_single_command(&command, VideoFormat::Avi);

        assert_eq!(task.source_path(), Path::new("source.avi"));
        assert_eq!(task.target_path(), Path::new("result.mp4"));
        assert_eq!(task.source_format(), VideoFormat::Avi);
        assert_eq!(task.target_format(), VideoFormat::Mp4);
        assert!(!task.is_muted());
    }

    #[test]
    fn occupied_target_is_skipped_before_engine_invocation() {
        let directory = tempfile::tempdir().expect("create test directory");
        let source = directory.path().join("source.mkv");
        let target = directory.path().join("target.mp4");
        let engine = directory.path().join(if cfg!(windows) {
            "missing-ffmpeg.exe"
        } else {
            "missing-ffmpeg"
        });

        fs::write(&source, b"source bytes").expect("write source");
        fs::write(&target, b"old target").expect("write existing target");

        let task = VideoTask::new(
            &source,
            &target,
            VideoFormat::Mkv,
            VideoFormat::Mp4,
            false,
        );

        assert_eq!(
            run_video_task(&engine, &task),
            Err(ReasonCode::Exists)
        );
        assert_eq!(
            fs::read(&target).expect("read target"),
            b"old target"
        );
    }
}

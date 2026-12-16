//! Embedded FFmpeg engine, one-time process lifecycle, and controlled
//! transcode invocation interfaces.

pub mod command;
pub mod embedded;
pub mod runtime;

pub use command::{
    build_audio_invocation, build_invocation, build_video_invocation,
    AudioTranscodeSpec, CommandBuildError, FfmpegInvocation, FfmpegRunError,
    TranscodeSpec, VideoTranscodeSpec,
};
pub use embedded::{FFMPEG_BYTES, FFMPEG_FILENAME, FFMPEG_VERSION};
pub use runtime::{EngineInitError, EngineProgram, EngineRuntime};

//! Compile-time embedded FFmpeg engine.

/// The fixed FFmpeg version verified at build time and checked again at runtime.
pub const FFMPEG_VERSION: &str = env!("FORMAT_FORGE_FFMPEG_VERSION");

/// The executable filename for the target platform (`ffmpeg` or `ffmpeg.exe`).
#[cfg(windows)]
pub const FFMPEG_FILENAME: &str = "ffmpeg.exe";

/// The executable filename for the target platform (`ffmpeg` or `ffmpeg.exe`).
#[cfg(not(windows))]
pub const FFMPEG_FILENAME: &str = "ffmpeg";

/// Original bytes of the target-specific embedded FFmpeg executable.
pub static FFMPEG_BYTES: &[u8] = include_bytes!(env!("FORMAT_FORGE_FFMPEG_PATH"));

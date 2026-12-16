//! Helpers that generate real audio and video inputs with the same
//! source-built FFmpeg binary embedded in `format-forge`.
//!
//! Fixture generation never consults `PATH`. Acceptance assertions may
//! optionally use an external `ffprobe` through the `optional_*` helpers to
//! inspect the generated or converted streams and codecs.

#![allow(dead_code)]

use std::env;
use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use tempfile::Builder as TempBuilder;

/// Version reported by the bundled engine.
pub const EXPECTED_FFMPEG_VERSION: &str = "8.1.2";

/// Short fixture duration used to keep media tests fast.
pub const FIXTURE_DURATION: &str = "0.4";

/// Width of the synthetic video source.
pub const FIXTURE_WIDTH: u32 = 64;

/// Height of the synthetic video source.
pub const FIXTURE_HEIGHT: u32 = 48;

/// Frame rate of the synthetic video source.
pub const FIXTURE_FRAME_RATE: u32 = 25;

/// Sample rate of the standard synthetic audio source.
pub const FIXTURE_AUDIO_RATE: u32 = 48_000;

/// Channel count of the standard synthetic audio source.
pub const FIXTURE_AUDIO_CHANNELS: u16 = 2;

#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
const TARGET_TRIPLE: Option<&str> = Some("x86_64-pc-windows-msvc");

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const TARGET_TRIPLE: Option<&str> = Some("aarch64-apple-darwin");

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
const TARGET_TRIPLE: Option<&str> = Some("x86_64-unknown-linux-gnu");

#[cfg(not(any(
    all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"),
)))]
const TARGET_TRIPLE: Option<&str> = None;

const ENGINE_FILE_NAME: &str = if cfg!(windows) {
    "ffmpeg.exe"
} else {
    "ffmpeg"
};

/// Audio fixture containers and codecs required by the specification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AudioFixtureFormat {
    Mp3,
    Wav,
    Flac,
    Ogg,
    M4a,
    Aac,
    Opus,
}

impl AudioFixtureFormat {
    pub const ALL: [Self; 7] = [
        Self::Mp3,
        Self::Wav,
        Self::Flac,
        Self::Ogg,
        Self::M4a,
        Self::Aac,
        Self::Opus,
    ];

    pub const fn extension(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Wav => "wav",
            Self::Flac => "flac",
            Self::Ogg => "ogg",
            Self::M4a => "m4a",
            Self::Aac => "aac",
            Self::Opus => "opus",
        }
    }

    pub const fn muxer(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Wav => "wav",
            Self::Flac => "flac",
            Self::Ogg => "ogg",
            Self::M4a => "ipod",
            Self::Aac => "adts",
            Self::Opus => "opus",
        }
    }

    pub const fn encoder(self) -> &'static str {
        match self {
            Self::Mp3 => "libmp3lame",
            Self::Wav => "pcm_s16le",
            Self::Flac => "flac",
            Self::Ogg => "libvorbis",
            Self::M4a | Self::Aac => "aac",
            Self::Opus => "libopus",
        }
    }

    /// Codec name reported by `ffprobe` for this fixture format.
    pub const fn ffprobe_codec(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Wav => "pcm_s16le",
            Self::Flac => "flac",
            Self::Ogg => "vorbis",
            Self::M4a | Self::Aac => "aac",
            Self::Opus => "opus",
        }
    }

    pub fn default_file_name(self) -> String {
        format!("sample.{}", self.extension())
    }
}

/// Video fixture containers and codecs required by the specification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VideoFixtureFormat {
    Mp4,
    Mkv,
    Webm,
    Mov,
    Avi,
}

impl VideoFixtureFormat {
    pub const ALL: [Self; 5] = [
        Self::Mp4,
        Self::Mkv,
        Self::Webm,
        Self::Mov,
        Self::Avi,
    ];

    pub const fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
            Self::Webm => "webm",
            Self::Mov => "mov",
            Self::Avi => "avi",
        }
    }

    pub const fn muxer(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "matroska",
            Self::Webm => "webm",
            Self::Mov => "mov",
            Self::Avi => "avi",
        }
    }

    pub const fn encoder(self) -> &'static str {
        match self {
            Self::Mp4 | Self::Mkv | Self::Mov => "libx264",
            Self::Webm => "libvpx-vp9",
            Self::Avi => "mpeg4",
        }
    }

    /// Codec name reported by `ffprobe` for this fixture format.
    pub const fn ffprobe_video_codec(self) -> &'static str {
        match self {
            Self::Mp4 | Self::Mkv | Self::Mov => "h264",
            Self::Webm => "vp9",
            Self::Avi => "mpeg4",
        }
    }

    /// Codec name reported by `ffprobe` for the audio track of this format.
    pub const fn ffprobe_audio_codec(self) -> &'static str {
        match self {
            Self::Mp4 | Self::Mkv | Self::Mov => "aac",
            Self::Webm => "opus",
            Self::Avi => "mp3",
        }
    }

    pub fn default_file_name(self) -> String {
        format!("sample.{}", self.extension())
    }
}

/// Paths to the seven required audio inputs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioFixtures {
    pub mp3: PathBuf,
    pub wav: PathBuf,
    pub flac: PathBuf,
    pub ogg: PathBuf,
    pub m4a: PathBuf,
    pub aac: PathBuf,
    pub opus: PathBuf,
}

/// Paths to the required video inputs, including silent and VP8/Vorbis variants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoFixtures {
    pub mp4: PathBuf,
    pub mkv: PathBuf,
    pub webm: PathBuf,
    pub mov: PathBuf,
    pub avi: PathBuf,
    pub mp4_no_audio: PathBuf,
    pub mkv_no_audio: PathBuf,
    pub webm_no_audio: PathBuf,
    pub mov_no_audio: PathBuf,
    pub avi_no_audio: PathBuf,
    pub webm_vp8_vorbis: PathBuf,
}

/// Complete set of generated media fixtures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratedMedia {
    pub root: PathBuf,
    pub audio: AudioFixtures,
    pub video: VideoFixtures,
    /// A 44.1 kHz mono WAV used to exercise resampling and channel conversion.
    pub mono_44k_wav: PathBuf,
}

/// Generator backed by the repository's source-built FFmpeg engine.
#[derive(Clone, Debug)]
pub struct MediaGenerator {
    ffmpeg: PathBuf,
}

impl MediaGenerator {
    /// Locate the bundled engine for the current target and verify its version.
    pub fn new() -> Result<Self, MediaError> {
        let ffmpeg = bundled_ffmpeg_path()?;
        let generator = Self { ffmpeg };
        generator.verify_version()?;
        Ok(generator)
    }

    pub fn ffmpeg_path(&self) -> &Path {
        &self.ffmpeg
    }

    /// Verify that the engine reports the exact FFmpeg version required by SPEC.md.
    pub fn verify_version(&self) -> Result<(), MediaError> {
        let output = Command::new(&self.ffmpeg)
            .arg("-version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|source| MediaError::Io {
                action: "execute bundled FFmpeg",
                path: self.ffmpeg.clone(),
                source,
            })?;

        if !output.status.success() {
            return Err(MediaError::FfmpegFailed {
                operation: "read FFmpeg version",
                exit_code: output.status.code(),
                stderr: trimmed_lossy(&output.stderr),
            });
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let first_line = stdout.lines().next().unwrap_or("").to_owned();

        if !version_line_matches(&first_line) {
            return Err(MediaError::VersionMismatch {
                path: self.ffmpeg.clone(),
                first_line,
            });
        }

        Ok(())
    }

    /// Generate one standard audio fixture with the default 48 kHz stereo shape.
    pub fn encode_audio(
        &self,
        format: AudioFixtureFormat,
        destination: &Path,
    ) -> Result<PathBuf, MediaError> {
        self.encode_audio_with_shape(
            format,
            destination,
            FIXTURE_AUDIO_RATE,
            FIXTURE_AUDIO_CHANNELS,
        )
    }

    /// Generate one audio fixture with an explicit sample rate and channel count.
    pub fn encode_audio_with_shape(
        &self,
        format: AudioFixtureFormat,
        destination: &Path,
        sample_rate: u32,
        channels: u16,
    ) -> Result<PathBuf, MediaError> {
        if !(8_000..=192_000).contains(&sample_rate) {
            return Err(MediaError::InvalidArgument(format!(
                "audio sample rate {sample_rate} is outside 8000..=192000"
            )));
        }

        if !(1..=8).contains(&channels) {
            return Err(MediaError::InvalidArgument(format!(
                "audio channel count {channels} is outside 1..=8"
            )));
        }

        self.encode_with(
            destination,
            "generate audio fixture",
            move |output_path| {
                let mut args = base_generation_args();

                let source =
                    format!("sine=frequency=440:sample_rate={sample_rate}");
                push_str_args(&mut args, &["-f", "lavfi", "-i"]);
                args.push(OsString::from(source));

                push_str_args(
                    &mut args,
                    &[
                        "-t",
                        FIXTURE_DURATION,
                        "-map",
                        "0:a:0",
                        "-vn",
                        "-sn",
                        "-dn",
                        "-map_metadata",
                        "-1",
                        "-map_chapters",
                        "-1",
                    ],
                );

                push_audio_shape_args(&mut args, sample_rate, channels);

                match format {
                    AudioFixtureFormat::Mp3 => {
                        push_str_args(
                            &mut args,
                            &["-c:a", "libmp3lame", "-b:a", "128k"],
                        );
                    }
                    AudioFixtureFormat::Wav => {
                        push_str_args(&mut args, &["-c:a", "pcm_s16le"]);
                    }
                    AudioFixtureFormat::Flac => {
                        push_str_args(&mut args, &["-c:a", "flac"]);
                    }
                    AudioFixtureFormat::Ogg => {
                        push_str_args(
                            &mut args,
                            &["-c:a", "libvorbis", "-b:a", "128k"],
                        );
                    }
                    AudioFixtureFormat::M4a | AudioFixtureFormat::Aac => {
                        push_str_args(
                            &mut args,
                            &[
                                "-c:a",
                                "aac",
                                "-profile:a",
                                "aac_low",
                                "-b:a",
                                "128k",
                            ],
                        );
                    }
                    AudioFixtureFormat::Opus => {
                        push_str_args(
                            &mut args,
                            &["-c:a", "libopus", "-b:a", "128k"],
                        );
                    }
                }

                push_str_args(&mut args, &["-f", format.muxer()]);
                args.push(output_path.as_os_str().to_os_string());
                args
            },
        )
    }

    /// Generate a video fixture with the required codec combination.
    pub fn encode_video(
        &self,
        format: VideoFixtureFormat,
        with_audio: bool,
        destination: &Path,
    ) -> Result<PathBuf, MediaError> {
        let video_source = video_source();
        let audio_source = audio_source();

        self.encode_with(
            destination,
            "generate video fixture",
            move |output_path| {
                let mut args = base_generation_args();

                push_str_args(&mut args, &["-f", "lavfi", "-i"]);
                args.push(OsString::from(video_source));

                if with_audio {
                    push_str_args(&mut args, &["-f", "lavfi", "-i"]);
                    args.push(OsString::from(audio_source));
                }

                push_str_args(&mut args, &["-map", "0:v:0"]);
                if with_audio {
                    push_str_args(&mut args, &["-map", "1:a:0"]);
                } else {
                    push_str_args(&mut args, &["-an"]);
                }

                push_str_args(
                    &mut args,
                    &[
                        "-t",
                        FIXTURE_DURATION,
                        "-sn",
                        "-dn",
                        "-map_metadata",
                        "-1",
                        "-map_chapters",
                        "-1",
                    ],
                );

                append_video_encoder_args(&mut args, format);
                if with_audio {
                    append_video_audio_args(&mut args, format);
                }

                push_str_args(&mut args, &["-f", format.muxer()]);
                args.push(output_path.as_os_str().to_os_string());
                args
            },
        )
    }

    /// Generate the explicitly guaranteed WebM VP8 + Vorbis input combination.
    pub fn encode_vp8_vorbis_webm(
        &self,
        destination: &Path,
    ) -> Result<PathBuf, MediaError> {
        let video_source = video_source();
        let audio_source = audio_source();

        self.encode_with(
            destination,
            "generate VP8/Vorbis WebM fixture",
            move |output_path| {
                let mut args = base_generation_args();

                push_str_args(&mut args, &["-f", "lavfi", "-i"]);
                args.push(OsString::from(video_source));
                push_str_args(&mut args, &["-f", "lavfi", "-i"]);
                args.push(OsString::from(audio_source));

                push_str_args(
                    &mut args,
                    &[
                        "-map",
                        "0:v:0",
                        "-map",
                        "1:a:0",
                        "-t",
                        FIXTURE_DURATION,
                        "-sn",
                        "-dn",
                        "-map_metadata",
                        "-1",
                        "-map_chapters",
                        "-1",
                    ],
                );

                push_str_args(
                    &mut args,
                    &[
                        "-c:v",
                        "libvpx",
                        "-b:v",
                        "500k",
                        "-pix_fmt",
                        "yuv420p",
                    ],
                );

                push_str_args(
                    &mut args,
                    &["-c:a", "libvorbis", "-b:a", "128k"],
                );
                push_audio_shape_args(
                    &mut args,
                    FIXTURE_AUDIO_RATE,
                    FIXTURE_AUDIO_CHANNELS,
                );

                push_str_args(&mut args, &["-f", "webm"]);
                args.push(output_path.as_os_str().to_os_string());
                args
            },
        )
    }

    /// Discover an HEVC encoder provided by the bundled engine, if one exists.
    ///
    /// The mandated FFmpeg configuration does not require an HEVC encoder.
    /// Real HEVC+AAC samples may therefore be supplied separately to acceptance
    /// tests when this returns `Ok(None)`.
    pub fn hevc_encoder(&self) -> Result<Option<&'static str>, MediaError> {
        let output = Command::new(&self.ffmpeg)
            .arg("-hide_banner")
            .arg("-encoders")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|source| MediaError::Io {
                action: "list bundled FFmpeg encoders",
                path: self.ffmpeg.clone(),
                source,
            })?;

        if !output.status.success() {
            return Err(MediaError::FfmpegFailed {
                operation: "list encoders",
                exit_code: output.status.code(),
                stderr: trimmed_lossy(&output.stderr),
            });
        }

        let list = String::from_utf8_lossy(&output.stdout);
        let mut has_libx265 = false;
        let mut has_native_hevc = false;

        for line in list.lines() {
            let mut fields = line.split_whitespace();
            let flags = fields.next();
            let name = fields.next();

            if flags.is_some() {
                match name {
                    Some("libx265") => has_libx265 = true,
                    Some("hevc") => has_native_hevc = true,
                    _ => {}
                }
            }
        }

        if has_libx265 {
            Ok(Some("libx265"))
        } else if has_native_hevc {
            Ok(Some("hevc"))
        } else {
            Ok(None)
        }
    }

    /// Generate an MP4 or MOV HEVC + AAC input when the engine has an HEVC encoder.
    pub fn encode_hevc_aac(
        &self,
        format: VideoFixtureFormat,
        destination: &Path,
    ) -> Result<PathBuf, MediaError> {
        if !matches!(format, VideoFixtureFormat::Mp4 | VideoFixtureFormat::Mov) {
            return Err(MediaError::InvalidArgument(
                "HEVC + AAC fixtures require MP4 or MOV output".to_owned(),
            ));
        }

        let Some(encoder) = self.hevc_encoder()? else {
            return Err(MediaError::UnsupportedHevcEncoder);
        };

        let video_source = video_source();
        let audio_source = audio_source();

        self.encode_with(
            destination,
            "generate HEVC/AAC fixture",
            move |output_path| {
                let mut args = base_generation_args();

                push_str_args(&mut args, &["-f", "lavfi", "-i"]);
                args.push(OsString::from(video_source));
                push_str_args(&mut args, &["-f", "lavfi", "-i"]);
                args.push(OsString::from(audio_source));

                push_str_args(
                    &mut args,
                    &[
                        "-map",
                        "0:v:0",
                        "-map",
                        "1:a:0",
                        "-t",
                        FIXTURE_DURATION,
                        "-sn",
                        "-dn",
                        "-map_metadata",
                        "-1",
                        "-map_chapters",
                        "-1",
                    ],
                );

                push_str_args(
                    &mut args,
                    &["-c:v", encoder, "-pix_fmt", "yuv420p"],
                );
                if encoder == "libx265" {
                    push_str_args(
                        &mut args,
                        &["-x265-params", "log-level=error"],
                    );
                }

                append_video_audio_args(&mut args, format);

                push_str_args(&mut args, &["-f", format.muxer()]);
                args.push(output_path.as_os_str().to_os_string());
                args
            },
        )
    }

    /// Generate the complete required fixture set below `root`.
    pub fn generate_all(&self, root: &Path) -> Result<GeneratedMedia, MediaError> {
        fs::create_dir_all(root).map_err(|source| MediaError::Io {
            action: "create media fixture root",
            path: root.to_path_buf(),
            source,
        })?;

        let root = decanonicalize(&fs::canonicalize(root).map_err(|source| {
            MediaError::Io {
                action: "resolve media fixture root",
                path: root.to_path_buf(),
                source,
            }
        })?);

        let audio_dir = root.join("audio");
        let video_dir = root.join("video");

        let mp3 = self.encode_audio(
            AudioFixtureFormat::Mp3,
            &audio_dir.join("sample.mp3"),
        )?;
        let wav = self.encode_audio(
            AudioFixtureFormat::Wav,
            &audio_dir.join("sample.wav"),
        )?;
        let flac = self.encode_audio(
            AudioFixtureFormat::Flac,
            &audio_dir.join("sample.flac"),
        )?;
        let ogg = self.encode_audio(
            AudioFixtureFormat::Ogg,
            &audio_dir.join("sample.ogg"),
        )?;
        let m4a = self.encode_audio(
            AudioFixtureFormat::M4a,
            &audio_dir.join("sample.m4a"),
        )?;
        let aac = self.encode_audio(
            AudioFixtureFormat::Aac,
            &audio_dir.join("sample.aac"),
        )?;
        let opus = self.encode_audio(
            AudioFixtureFormat::Opus,
            &audio_dir.join("sample.opus"),
        )?;

        let mono_44k_wav = self.encode_audio_with_shape(
            AudioFixtureFormat::Wav,
            &audio_dir.join("sample-44k-mono.wav"),
            44_100,
            1,
        )?;

        let mp4 = self.encode_video(
            VideoFixtureFormat::Mp4,
            true,
            &video_dir.join("sample.mp4"),
        )?;
        let mkv = self.encode_video(
            VideoFixtureFormat::Mkv,
            true,
            &video_dir.join("sample.mkv"),
        )?;
        let webm = self.encode_video(
            VideoFixtureFormat::Webm,
            true,
            &video_dir.join("sample.webm"),
        )?;
        let mov = self.encode_video(
            VideoFixtureFormat::Mov,
            true,
            &video_dir.join("sample.mov"),
        )?;
        let avi = self.encode_video(
            VideoFixtureFormat::Avi,
            true,
            &video_dir.join("sample.avi"),
        )?;

        let mp4_no_audio = self.encode_video(
            VideoFixtureFormat::Mp4,
            false,
            &video_dir.join("sample-no-audio.mp4"),
        )?;
        let mkv_no_audio = self.encode_video(
            VideoFixtureFormat::Mkv,
            false,
            &video_dir.join("sample-no-audio.mkv"),
        )?;
        let webm_no_audio = self.encode_video(
            VideoFixtureFormat::Webm,
            false,
            &video_dir.join("sample-no-audio.webm"),
        )?;
        let mov_no_audio = self.encode_video(
            VideoFixtureFormat::Mov,
            false,
            &video_dir.join("sample-no-audio.mov"),
        )?;
        let avi_no_audio = self.encode_video(
            VideoFixtureFormat::Avi,
            false,
            &video_dir.join("sample-no-audio.avi"),
        )?;

        let webm_vp8_vorbis = self.encode_vp8_vorbis_webm(
            &video_dir.join("sample-vp8-vorbis.webm"),
        )?;

        Ok(GeneratedMedia {
            root,
            audio: AudioFixtures {
                mp3,
                wav,
                flac,
                ogg,
                m4a,
                aac,
                opus,
            },
            video: VideoFixtures {
                mp4,
                mkv,
                webm,
                mov,
                avi,
                mp4_no_audio,
                mkv_no_audio,
                webm_no_audio,
                mov_no_audio,
                avi_no_audio,
                webm_vp8_vorbis,
            },
            mono_44k_wav,
        })
    }

    fn encode_with<F>(
        &self,
        destination: &Path,
        operation: &'static str,
        make_args: F,
    ) -> Result<PathBuf, MediaError>
    where
        F: FnOnce(&Path) -> Vec<OsString>,
    {
        let initial = if destination.is_absolute() {
            destination.to_path_buf()
        } else {
            env::current_dir()
                .map_err(|source| MediaError::Io {
                    action: "read current directory",
                    path: PathBuf::from("."),
                    source,
                })?
                .join(destination)
        };

        let file_name = initial
            .file_name()
            .ok_or_else(|| {
                MediaError::InvalidArgument(format!(
                    "media fixture destination has no file name: {}",
                    initial.display()
                ))
            })?
            .to_os_string();

        let parent = initial
            .parent()
            .ok_or_else(|| {
                MediaError::InvalidArgument(format!(
                    "media fixture destination has no parent: {}",
                    initial.display()
                ))
            })?
            .to_path_buf();

        fs::create_dir_all(&parent).map_err(|source| MediaError::Io {
            action: "create media fixture parent directory",
            path: parent.clone(),
            source,
        })?;

        let parent = decanonicalize(&fs::canonicalize(&parent).map_err(|source| {
            MediaError::Io {
                action: "resolve media fixture parent directory",
                path: parent,
                source,
            }
        })?);

        let final_path = parent.join(&file_name);
        ensure_destination_not_directory(&final_path)?;

        let temp_dir = TempBuilder::new()
            .prefix(".format-forge-media-")
            .tempdir_in(&parent)
            .map_err(|source| MediaError::Io {
                action: "create temporary media fixture directory",
                path: parent.clone(),
                source,
            })?;

        let temp_output = temp_dir.path().join(&file_name);
        let args = make_args(&temp_output);

        self.run_ffmpeg(&args, operation)?;

        let metadata =
            fs::metadata(&temp_output).map_err(|source| MediaError::Io {
                action: "inspect generated media fixture",
                path: temp_output.clone(),
                source,
            })?;

        if !metadata.is_file() || metadata.len() == 0 {
            return Err(MediaError::EmptyOutput { path: final_path });
        }

        remove_existing_output(&final_path)?;

        fs::rename(&temp_output, &final_path).map_err(|source| MediaError::Io {
            action: "publish generated media fixture",
            path: final_path.clone(),
            source,
        })?;

        Ok(final_path)
    }

    fn run_ffmpeg(
        &self,
        args: &[OsString],
        operation: &'static str,
    ) -> Result<(), MediaError> {
        let output = Command::new(&self.ffmpeg)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|source| MediaError::Io {
                action: "execute bundled FFmpeg",
                path: self.ffmpeg.clone(),
                source,
            })?;

        if !output.status.success() {
            return Err(MediaError::FfmpegFailed {
                operation,
                exit_code: output.status.code(),
                stderr: trimmed_lossy(&output.stderr),
            });
        }

        Ok(())
    }
}

/// `fs::canonicalize` returns verbatim (`\\?\`) paths on Windows. The
/// CLI under test rejects device-namespace paths by design, so fixture
/// paths handed to it are converted back to plain form here
/// (`\\?\C:\...` -> `C:\...`, `\\?\UNC\server\share` ->
/// `\\server\share`). A no-op on other platforms.
#[cfg(windows)]
fn decanonicalize(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

/// See the Windows variant; canonical paths are already plain here.
#[cfg(not(windows))]
fn decanonicalize(path: &Path) -> PathBuf {
    path.to_path_buf()
}

/// Construct a generator and generate the complete fixture set below `root`.
pub fn generate_all(root: &Path) -> Result<GeneratedMedia, MediaError> {
    MediaGenerator::new()?.generate_all(root)
}

/// Resolve the source-built FFmpeg binary for the current release target.
pub fn bundled_ffmpeg_path() -> Result<PathBuf, MediaError> {
    let triple = TARGET_TRIPLE.ok_or(MediaError::UnsupportedHost)?;
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("engine")
        .join(triple)
        .join(ENGINE_FILE_NAME);

    let canonical = decanonicalize(&fs::canonicalize(&path).map_err(|source| {
        MediaError::Io {
            action: "resolve bundled FFmpeg",
            path,
            source,
        }
    })?);

    let metadata = fs::metadata(&canonical).map_err(|source| MediaError::Io {
        action: "inspect bundled FFmpeg",
        path: canonical.clone(),
        source,
    })?;

    if !metadata.is_file() {
        return Err(MediaError::EngineMissing(canonical));
    }

    Ok(canonical)
}

/// Optional `ffprobe` path used only by acceptance assertions.
///
/// Returns `None` when no `ffprobe` executable is available. Fixture generation
/// never calls this function.
pub fn optional_ffprobe() -> Option<PathBuf> {
    let output = Command::new("ffprobe")
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;

    if output.status.success() {
        Some(PathBuf::from("ffprobe"))
    } else {
        None
    }
}

/// A stream record returned by the optional `ffprobe` acceptance helper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeStream {
    pub codec_type: String,
    pub codec_name: Option<String>,
    pub pix_fmt: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
}

/// A parsed `ffprobe` report for one media file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeReport {
    pub format_names: Vec<String>,
    pub streams: Vec<ProbeStream>,
}

/// Probe a media file with an explicit acceptance-only `ffprobe` path.
pub fn probe_media_with(
    ffprobe: &Path,
    media: &Path,
) -> Result<ProbeReport, MediaError> {
    let output = Command::new(ffprobe)
        .arg("-v")
        .arg("error")
        .arg("-show_entries")
        .arg(
            "format=format_name:stream=codec_type,codec_name,pix_fmt,width,height,sample_rate,channels",
        )
        .arg("-of")
        .arg("compact=p=0:nk=0")
        .arg(media)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|source| MediaError::Io {
            action: "execute ffprobe",
            path: ffprobe.to_path_buf(),
            source,
        })?;

    if !output.status.success() {
        let stderr = trimmed_lossy(&output.stderr);
        let mut detail = describe_exit(output.status.code());
        if !stderr.is_empty() {
            detail.push_str(": ");
            detail.push_str(&stderr);
        }

        return Err(MediaError::FfprobeFailed {
            path: media.to_path_buf(),
            detail,
        });
    }

    let stdout = String::from_utf8(output.stdout).map_err(|error| {
        MediaError::FfprobeFailed {
            path: media.to_path_buf(),
            detail: format!("output was not valid UTF-8: {error}"),
        }
    })?;

    parse_probe_report(media, &stdout)
}

/// Optionally probe a media file, returning `None` when `ffprobe` is unavailable.
pub fn optional_probe_media(
    media: &Path,
) -> Result<Option<ProbeReport>, MediaError> {
    let Some(ffprobe) = optional_ffprobe() else {
        return Ok(None);
    };

    probe_media_with(&ffprobe, media).map(Some)
}

/// Optionally check a converted audio output with `ffprobe`.
///
/// Returns `Ok(false)` when `ffprobe` is unavailable, `Ok(true)` when the
/// streams and codec match, and an error on mismatch or probe failure.
pub fn optional_verify_audio_output(
    media: &Path,
    expected_codec: &str,
) -> Result<bool, MediaError> {
    let Some(report) = optional_probe_media(media)? else {
        return Ok(false);
    };

    if report.streams.len() != 1
        || !report.streams[0].codec_type.eq_ignore_ascii_case("audio")
    {
        return probe_mismatch(
            media,
            format!(
                "expected exactly one audio stream, got {:?}",
                report.streams
            ),
        );
    }

    let stream = &report.streams[0];

    if !codec_matches(stream, expected_codec) {
        return probe_mismatch(
            media,
            format!(
                "expected audio codec {expected_codec}, got {:?}",
                stream.codec_name
            ),
        );
    }

    if stream.sample_rate != Some(48_000) {
        return probe_mismatch(
            media,
            format!(
                "expected 48000 Hz audio output, got {:?}",
                stream.sample_rate
            ),
        );
    }

    if stream.channels != Some(2) {
        return probe_mismatch(
            media,
            format!(
                "expected stereo audio output, got {:?} channels",
                stream.channels
            ),
        );
    }

    Ok(true)
}

/// Optionally check a converted video output with `ffprobe`.
///
/// `expected_audio_codec` is `None` for muted or silent outputs. Returns
/// `Ok(false)` when `ffprobe` is unavailable.
pub fn optional_verify_video_output(
    media: &Path,
    expected_video_codec: &str,
    expected_audio_codec: Option<&str>,
) -> Result<bool, MediaError> {
    let Some(report) = optional_probe_media(media)? else {
        return Ok(false);
    };

    if report.streams.iter().any(|stream| {
        !stream.codec_type.eq_ignore_ascii_case("video")
            && !stream.codec_type.eq_ignore_ascii_case("audio")
    }) {
        return probe_mismatch(
            media,
            format!(
                "output contains a non-video/non-audio stream: {:?}",
                report.streams
            ),
        );
    }

    let videos: Vec<_> = report
        .streams
        .iter()
        .filter(|stream| stream.codec_type.eq_ignore_ascii_case("video"))
        .collect();
    let audios: Vec<_> = report
        .streams
        .iter()
        .filter(|stream| stream.codec_type.eq_ignore_ascii_case("audio"))
        .collect();

    if videos.len() != 1 {
        return probe_mismatch(
            media,
            format!("expected exactly one video stream, got {}", videos.len()),
        );
    }

    let video = videos[0];

    if !codec_matches(video, expected_video_codec) {
        return probe_mismatch(
            media,
            format!(
                "expected video codec {expected_video_codec}, got {:?}",
                video.codec_name
            ),
        );
    }

    if video
        .pix_fmt
        .as_deref()
        .map_or(true, |value| !value.eq_ignore_ascii_case("yuv420p"))
    {
        return probe_mismatch(
            media,
            format!(
                "expected yuv420p video output, got {:?}",
                video.pix_fmt
            ),
        );
    }

    match expected_audio_codec {
        Some(expected_codec) => {
            if audios.len() != 1 {
                return probe_mismatch(
                    media,
                    format!(
                        "expected exactly one audio stream, got {}",
                        audios.len()
                    ),
                );
            }

            let audio = audios[0];

            if !codec_matches(audio, expected_codec) {
                return probe_mismatch(
                    media,
                    format!(
                        "expected audio codec {expected_codec}, got {:?}",
                        audio.codec_name
                    ),
                );
            }

            if audio.sample_rate != Some(48_000) {
                return probe_mismatch(
                    media,
                    format!(
                        "expected 48000 Hz audio output, got {:?}",
                        audio.sample_rate
                    ),
                );
            }

            if audio.channels != Some(2) {
                return probe_mismatch(
                    media,
                    format!(
                        "expected stereo audio output, got {:?} channels",
                        audio.channels
                    ),
                );
            }
        }
        None => {
            if !audios.is_empty() {
                return probe_mismatch(
                    media,
                    format!(
                        "expected no audio stream, got {}",
                        audios.len()
                    ),
                );
            }
        }
    }

    Ok(true)
}

/// Error returned by fixture generation or optional acceptance probing.
#[derive(Debug)]
pub enum MediaError {
    UnsupportedHost,
    EngineMissing(PathBuf),
    InvalidArgument(String),
    DestinationIsDirectory(PathBuf),
    EmptyOutput { path: PathBuf },
    UnsupportedHevcEncoder,
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    VersionMismatch {
        path: PathBuf,
        first_line: String,
    },
    FfmpegFailed {
        operation: &'static str,
        exit_code: Option<i32>,
        stderr: String,
    },
    FfprobeFailed {
        path: PathBuf,
        detail: String,
    },
    ProbeMismatch {
        path: PathBuf,
        detail: String,
    },
}

impl fmt::Display for MediaError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedHost => write!(
                formatter,
                "the media fixture helper supports only the release targets listed in SPEC.md"
            ),
            Self::EngineMissing(path) => write!(
                formatter,
                "bundled FFmpeg engine was not found at {}",
                path.display()
            ),
            Self::InvalidArgument(message) => write!(formatter, "{message}"),
            Self::DestinationIsDirectory(path) => write!(
                formatter,
                "media fixture destination is an existing directory: {}",
                path.display()
            ),
            Self::EmptyOutput { path } => write!(
                formatter,
                "FFmpeg produced an empty or non-regular output for {}",
                path.display()
            ),
            Self::UnsupportedHevcEncoder => write!(
                formatter,
                "the bundled FFmpeg has no HEVC encoder; use a real externally supplied HEVC sample"
            ),
            Self::Io {
                action,
                path,
                source,
            } => write!(
                formatter,
                "{action} for {} failed: {source}",
                path.display()
            ),
            Self::VersionMismatch { path, first_line } => write!(
                formatter,
                "bundled FFmpeg at {} did not report version {} (first line: {:?})",
                path.display(),
                EXPECTED_FFMPEG_VERSION,
                first_line
            ),
            Self::FfmpegFailed {
                operation,
                exit_code,
                stderr,
            } => {
                write!(
                    formatter,
                    "FFmpeg failed while attempting to {operation} ({})",
                    describe_exit(*exit_code)
                )?;
                if stderr.is_empty() {
                    write!(formatter, ": no stderr output")
                } else {
                    write!(formatter, ": {stderr}")
                }
            }
            Self::FfprobeFailed { path, detail } => write!(
                formatter,
                "ffprobe failed for {}: {detail}",
                path.display()
            ),
            Self::ProbeMismatch { path, detail } => write!(
                formatter,
                "ffprobe verification failed for {}: {detail}",
                path.display()
            ),
        }
    }
}

impl Error for MediaError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

fn base_generation_args() -> Vec<OsString> {
    let mut args = Vec::new();
    push_str_args(
        &mut args,
        &[
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-xerror",
            "-abort_on",
            "empty_output+empty_output_stream",
            "-y",
        ],
    );
    args
}

fn push_str_args(args: &mut Vec<OsString>, values: &[&str]) {
    for value in values {
        args.push(OsString::from(*value));
    }
}

fn push_audio_shape_args(
    args: &mut Vec<OsString>,
    sample_rate: u32,
    channels: u16,
) {
    args.push(OsString::from("-ar"));
    args.push(OsString::from(sample_rate.to_string()));
    args.push(OsString::from("-ac"));
    args.push(OsString::from(channels.to_string()));
}

fn append_video_encoder_args(
    args: &mut Vec<OsString>,
    format: VideoFixtureFormat,
) {
    match format {
        VideoFixtureFormat::Mp4
        | VideoFixtureFormat::Mkv
        | VideoFixtureFormat::Mov => {
            push_str_args(
                args,
                &[
                    "-c:v",
                    "libx264",
                    "-preset",
                    "medium",
                    "-crf",
                    "23",
                    "-pix_fmt",
                    "yuv420p",
                ],
            );
        }
        VideoFixtureFormat::Webm => {
            push_str_args(
                args,
                &[
                    "-c:v",
                    "libvpx-vp9",
                    "-crf",
                    "32",
                    "-b:v",
                    "0",
                    "-pix_fmt",
                    "yuv420p",
                ],
            );
        }
        VideoFixtureFormat::Avi => {
            push_str_args(
                args,
                &[
                    "-c:v",
                    "mpeg4",
                    "-q:v",
                    "4",
                    "-pix_fmt",
                    "yuv420p",
                ],
            );
        }
    }
}

fn append_video_audio_args(
    args: &mut Vec<OsString>,
    format: VideoFixtureFormat,
) {
    match format {
        VideoFixtureFormat::Webm => {
            push_str_args(args, &["-c:a", "libopus"]);
        }
        VideoFixtureFormat::Avi => {
            push_str_args(args, &["-c:a", "libmp3lame"]);
        }
        VideoFixtureFormat::Mp4
        | VideoFixtureFormat::Mkv
        | VideoFixtureFormat::Mov => {
            push_str_args(
                args,
                &["-c:a", "aac", "-profile:a", "aac_low"],
            );
        }
    }

    push_str_args(args, &["-b:a", "128k"]);
    push_audio_shape_args(
        args,
        FIXTURE_AUDIO_RATE,
        FIXTURE_AUDIO_CHANNELS,
    );
}

fn video_source() -> String {
    format!(
        "testsrc2=size={}x{}:rate={}",
        FIXTURE_WIDTH, FIXTURE_HEIGHT, FIXTURE_FRAME_RATE
    )
}

fn audio_source() -> String {
    format!(
        "sine=frequency=440:sample_rate={}",
        FIXTURE_AUDIO_RATE
    )
}

fn version_line_matches(line: &str) -> bool {
    let prefix = format!("ffmpeg version {EXPECTED_FFMPEG_VERSION}");
    let Some(rest) = line.strip_prefix(&prefix) else {
        return false;
    };

    rest.chars()
        .next()
        .map_or(true, |character| character.is_whitespace())
}

fn ensure_destination_not_directory(path: &Path) -> Result<(), MediaError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => {
            Err(MediaError::DestinationIsDirectory(path.to_path_buf()))
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(MediaError::Io {
            action: "inspect media fixture destination",
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn remove_existing_output(path: &Path) -> Result<(), MediaError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.is_dir() {
                return Err(MediaError::DestinationIsDirectory(
                    path.to_path_buf(),
                ));
            }

            fs::remove_file(path).map_err(|source| MediaError::Io {
                action: "replace existing media fixture",
                path: path.to_path_buf(),
                source,
            })
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(MediaError::Io {
            action: "inspect media fixture destination",
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn trimmed_lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

fn describe_exit(exit_code: Option<i32>) -> String {
    match exit_code {
        Some(code) => format!("exit code {code}"),
        None => "termination by signal".to_owned(),
    }
}

fn codec_matches(stream: &ProbeStream, expected: &str) -> bool {
    stream
        .codec_name
        .as_deref()
        .is_some_and(|name| name.eq_ignore_ascii_case(expected))
}

fn probe_mismatch<T>(
    path: &Path,
    detail: impl Into<String>,
) -> Result<T, MediaError> {
    Err(MediaError::ProbeMismatch {
        path: path.to_path_buf(),
        detail: detail.into(),
    })
}

fn parse_probe_report(
    media: &Path,
    output: &str,
) -> Result<ProbeReport, MediaError> {
    let mut format_names = Vec::new();
    let mut streams = Vec::new();

    for line in output.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        let mut format_name: Option<String> = None;
        let mut codec_type: Option<String> = None;
        let mut codec_name: Option<String> = None;
        let mut pix_fmt: Option<String> = None;
        let mut width: Option<u32> = None;
        let mut height: Option<u32> = None;
        let mut sample_rate: Option<u32> = None;
        let mut channels: Option<u32> = None;

        for field in line.split('|') {
            let Some((raw_key, value)) = field.split_once('=') else {
                continue;
            };

            let key = match raw_key.rsplit_once('|') {
                Some((_, tail)) => tail,
                None => raw_key,
            };

            match key {
                "format_name" => format_name = Some(value.to_owned()),
                "codec_type" => codec_type = Some(value.to_owned()),
                "codec_name" => codec_name = Some(value.to_owned()),
                "pix_fmt" => pix_fmt = Some(value.to_owned()),
                "width" => width = value.parse::<u32>().ok(),
                "height" => height = value.parse::<u32>().ok(),
                "sample_rate" => sample_rate = value.parse::<u32>().ok(),
                "channels" => channels = value.parse::<u32>().ok(),
                _ => {}
            }
        }

        if let Some(names) = format_name {
            format_names.extend(
                names
                    .split(',')
                    .filter(|part| !part.is_empty())
                    .map(str::to_owned),
            );
        }

        if let Some(codec_type) = codec_type {
            streams.push(ProbeStream {
                codec_type,
                codec_name,
                pix_fmt,
                width,
                height,
                sample_rate,
                channels,
            });
        }
    }

    if format_names.is_empty() && streams.is_empty() {
        return Err(MediaError::FfprobeFailed {
            path: media.to_path_buf(),
            detail: "no format or streams were reported".to_owned(),
        });
    }

    Ok(ProbeReport {
        format_names,
        streams,
    })
}

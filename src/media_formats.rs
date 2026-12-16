//! Static media format definitions shared by input filtering, CLI validation,
//! output suffix checking, and FFmpeg command construction.

use std::ffi::OsStr;
use std::fmt;

/// Number of target formats accepted by the `audio` command.
pub const AUDIO_TARGET_COUNT: usize = 7;

/// Number of target formats accepted by the `video` command.
pub const VIDEO_TARGET_COUNT: usize = 5;

/// All output audio tracks use a 48 kHz sample rate.
pub const AUDIO_SAMPLE_RATE_HZ: u32 = 48_000;

/// All output audio tracks are stereo.
pub const AUDIO_CHANNEL_COUNT: u8 = 2;

/// Default bitrate for lossy audio targets when `--bitrate` is omitted.
pub const DEFAULT_AUDIO_BITRATE_KBPS: u16 = 128;

/// Fixed audio bitrate used by every video target when audio is retained.
pub const VIDEO_AUDIO_BITRATE_KBPS: u16 = 128;

/// Bitrate values accepted by `--bitrate`, in kbit/s.
pub const ALLOWED_AUDIO_BITRATES_KBPS: [u16; 7] =
    [64, 96, 128, 160, 192, 256, 320];

/// Returns whether `value` is one of the permitted `--bitrate` values.
#[must_use]
pub const fn is_allowed_audio_bitrate(value: u16) -> bool {
    match value {
        64 | 96 | 128 | 160 | 192 | 256 | 320 => true,
        _ => false,
    }
}

const NO_FIXED_OPTIONS: &[&str] = &[];
const X264_FIXED_OPTIONS: &[&str] =
    &["-preset", "medium", "-crf", "23"];
const VP9_FIXED_OPTIONS: &[&str] =
    &["-crf", "32", "-b:v", "0"];
const MPEG4_FIXED_OPTIONS: &[&str] =
    &["-q:v", "4"];

/// Audio encoders used by the supported output formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioCodec {
    /// FFmpeg's `libmp3lame` MP3 encoder.
    LibMp3Lame,
    /// Signed 16-bit little-endian PCM.
    PcmS16le,
    /// Native FLAC encoder.
    Flac,
    /// `libvorbis` Vorbis encoder.
    LibVorbis,
    /// FFmpeg's native `aac` encoder, producing AAC-LC (its default profile).
    AacLc,
    /// `libopus` Opus encoder.
    LibOpus,
}

impl AudioCodec {
    /// Returns the encoder name passed after `-c:a`.
    #[must_use]
    pub const fn ffmpeg_name(self) -> &'static str {
        match self {
            Self::LibMp3Lame => "libmp3lame",
            Self::PcmS16le => "pcm_s16le",
            Self::Flac => "flac",
            Self::LibVorbis => "libvorbis",
            Self::AacLc => "aac",
            Self::LibOpus => "libopus",
        }
    }

    /// Returns whether this codec is lossy and therefore accepts a bitrate.
    #[must_use]
    pub const fn is_lossy(self) -> bool {
        matches!(
            self,
            Self::LibMp3Lame
                | Self::LibVorbis
                | Self::AacLc
                | Self::LibOpus
        )
    }

    /// Returns fixed encoder arguments that are independent of user options.
    ///
    /// Audio-specific dynamic arguments such as `-b:a` are added by the
    /// command builder. AAC-LC requires no extra flag because FFmpeg's native
    /// `aac` encoder uses AAC-LC by default.
    #[must_use]
    pub const fn fixed_options(self) -> &'static [&'static str] {
        match self {
            Self::LibMp3Lame
            | Self::PcmS16le
            | Self::Flac
            | Self::LibVorbis
            | Self::AacLc
            | Self::LibOpus => NO_FIXED_OPTIONS,
        }
    }
}

/// Video encoders used by the supported video containers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoCodec {
    /// `libx264` with fixed `preset medium` and `crf 23`.
    LibX264,
    /// `libvpx-vp9` with fixed `crf 32` and `b:v 0`.
    LibVpxVp9,
    /// `mpeg4` with fixed `q:v 4`.
    Mpeg4,
}

impl VideoCodec {
    /// Returns the encoder name passed after `-c:v`.
    #[must_use]
    pub const fn ffmpeg_name(self) -> &'static str {
        match self {
            Self::LibX264 => "libx264",
            Self::LibVpxVp9 => "libvpx-vp9",
            Self::Mpeg4 => "mpeg4",
        }
    }

    /// Returns the fixed video encoder arguments from the format table.
    #[must_use]
    pub const fn fixed_options(self) -> &'static [&'static str] {
        match self {
            Self::LibX264 => X264_FIXED_OPTIONS,
            Self::LibVpxVp9 => VP9_FIXED_OPTIONS,
            Self::Mpeg4 => MPEG4_FIXED_OPTIONS,
        }
    }
}

/// The seven target formats accepted by the `audio` command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioFormat {
    Mp3,
    Wav,
    Flac,
    Ogg,
    M4a,
    Aac,
    Opus,
}

impl AudioFormat {
    /// Parses a `--to` format name. Matching is ASCII case-insensitive and
    /// does not accept a leading dot or surrounding whitespace.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("mp3") {
            Some(Self::Mp3)
        } else if name.eq_ignore_ascii_case("wav") {
            Some(Self::Wav)
        } else if name.eq_ignore_ascii_case("flac") {
            Some(Self::Flac)
        } else if name.eq_ignore_ascii_case("ogg") {
            Some(Self::Ogg)
        } else if name.eq_ignore_ascii_case("m4a") {
            Some(Self::M4a)
        } else if name.eq_ignore_ascii_case("aac") {
            Some(Self::Aac)
        } else if name.eq_ignore_ascii_case("opus") {
            Some(Self::Opus)
        } else {
            None
        }
    }

    /// Parses a final path extension. Matching is ASCII case-insensitive.
    #[must_use]
    pub fn from_extension(extension: &OsStr) -> Option<Self> {
        extension.to_str().and_then(Self::from_name)
    }

    /// Returns whether the supplied final extension names this format.
    #[must_use]
    pub fn matches_extension(self, extension: &OsStr) -> bool {
        extension
            .to_str()
            .is_some_and(|value| value.eq_ignore_ascii_case(self.as_str()))
    }

    /// Returns the canonical target name and suffix without a leading dot.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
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

    /// Returns the canonical output suffix without a leading dot.
    ///
    /// Batch output appends this suffix after a dot to the complete original
    /// file name while preserving the original extension and case.
    #[must_use]
    pub const fn canonical_suffix(self) -> &'static str {
        self.as_str()
    }

    /// Returns the FFmpeg input demuxer name.
    #[must_use]
    pub const fn demuxer(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Wav => "wav",
            Self::Flac => "flac",
            Self::Ogg => "ogg",
            Self::M4a => "mov",
            Self::Aac => "aac",
            Self::Opus => "ogg",
        }
    }

    /// Returns the FFmpeg output muxer name passed after `-f`.
    #[must_use]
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

    /// Returns the audio codec used for this target.
    #[must_use]
    pub const fn audio_codec(self) -> AudioCodec {
        match self {
            Self::Mp3 => AudioCodec::LibMp3Lame,
            Self::Wav => AudioCodec::PcmS16le,
            Self::Flac => AudioCodec::Flac,
            Self::Ogg => AudioCodec::LibVorbis,
            Self::M4a | Self::Aac => AudioCodec::AacLc,
            Self::Opus => AudioCodec::LibOpus,
        }
    }

    /// Returns the audio encoder name passed after `-c:a`.
    #[must_use]
    pub const fn audio_encoder(self) -> &'static str {
        self.audio_codec().ffmpeg_name()
    }

    /// Returns fixed audio encoder arguments.
    #[must_use]
    pub const fn audio_fixed_options(self) -> &'static [&'static str] {
        self.audio_codec().fixed_options()
    }

    /// Returns whether this target is lossy.
    #[must_use]
    pub const fn is_lossy(self) -> bool {
        self.audio_codec().is_lossy()
    }

    /// Returns whether `--bitrate` is accepted for this target.
    ///
    /// Only lossy audio targets accept `--bitrate`; WAV and FLAC do not.
    #[must_use]
    pub const fn accepts_bitrate(self) -> bool {
        self.is_lossy()
    }

    /// Returns the default bitrate in kbit/s for a lossy target, or `None`
    /// for a lossless target where no bitrate may be supplied.
    #[must_use]
    pub const fn default_bitrate_kbps(self) -> Option<u16> {
        if self.accepts_bitrate() {
            Some(DEFAULT_AUDIO_BITRATE_KBPS)
        } else {
            None
        }
    }
}

impl fmt::Display for AudioFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The five target formats accepted by the `video` command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoFormat {
    Mp4,
    Mkv,
    Webm,
    Mov,
    Avi,
}

impl VideoFormat {
    /// Parses a `--to` format name. Matching is ASCII case-insensitive and
    /// does not accept a leading dot or surrounding whitespace.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("mp4") {
            Some(Self::Mp4)
        } else if name.eq_ignore_ascii_case("mkv") {
            Some(Self::Mkv)
        } else if name.eq_ignore_ascii_case("webm") {
            Some(Self::Webm)
        } else if name.eq_ignore_ascii_case("mov") {
            Some(Self::Mov)
        } else if name.eq_ignore_ascii_case("avi") {
            Some(Self::Avi)
        } else {
            None
        }
    }

    /// Parses a final path extension. Matching is ASCII case-insensitive.
    #[must_use]
    pub fn from_extension(extension: &OsStr) -> Option<Self> {
        extension.to_str().and_then(Self::from_name)
    }

    /// Returns whether the supplied final extension names this format.
    #[must_use]
    pub fn matches_extension(self, extension: &OsStr) -> bool {
        extension
            .to_str()
            .is_some_and(|value| value.eq_ignore_ascii_case(self.as_str()))
    }

    /// Returns the canonical target name and suffix without a leading dot.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
            Self::Webm => "webm",
            Self::Mov => "mov",
            Self::Avi => "avi",
        }
    }

    /// Returns the canonical output suffix without a leading dot.
    #[must_use]
    pub const fn canonical_suffix(self) -> &'static str {
        self.as_str()
    }

    /// Returns the FFmpeg input demuxer name.
    #[must_use]
    pub const fn demuxer(self) -> &'static str {
        match self {
            Self::Mp4 | Self::Mov => "mov",
            Self::Mkv | Self::Webm => "matroska",
            Self::Avi => "avi",
        }
    }

    /// Returns the FFmpeg output muxer name passed after `-f`.
    #[must_use]
    pub const fn muxer(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "matroska",
            Self::Webm => "webm",
            Self::Mov => "mov",
            Self::Avi => "avi",
        }
    }

    /// Returns the video encoder used for this target.
    #[must_use]
    pub const fn video_codec(self) -> VideoCodec {
        match self {
            Self::Mp4 | Self::Mkv | Self::Mov => VideoCodec::LibX264,
            Self::Webm => VideoCodec::LibVpxVp9,
            Self::Avi => VideoCodec::Mpeg4,
        }
    }

    /// Returns the video encoder name passed after `-c:v`.
    #[must_use]
    pub const fn video_encoder(self) -> &'static str {
        self.video_codec().ffmpeg_name()
    }

    /// Returns fixed video encoder arguments.
    #[must_use]
    pub const fn video_fixed_options(self) -> &'static [&'static str] {
        self.video_codec().fixed_options()
    }

    /// Returns the audio codec used when the audio track is retained.
    #[must_use]
    pub const fn audio_codec(self) -> AudioCodec {
        match self {
            Self::Mp4 | Self::Mkv | Self::Mov => AudioCodec::AacLc,
            Self::Webm => AudioCodec::LibOpus,
            Self::Avi => AudioCodec::LibMp3Lame,
        }
    }

    /// Returns the audio encoder name passed after `-c:a`.
    #[must_use]
    pub const fn audio_encoder(self) -> &'static str {
        self.audio_codec().ffmpeg_name()
    }

    /// Returns fixed audio encoder arguments for a retained video audio track.
    #[must_use]
    pub const fn audio_fixed_options(self) -> &'static [&'static str] {
        self.audio_codec().fixed_options()
    }

    /// Returns the fixed bitrate used for a retained video audio track.
    #[must_use]
    pub const fn audio_bitrate_kbps(self) -> u16 {
        VIDEO_AUDIO_BITRATE_KBPS
    }

    /// Returns whether the `video` command accepts the `--bitrate` option.
    ///
    /// It never does; video audio bitrate is fixed at 128 kbit/s.
    #[must_use]
    pub const fn accepts_bitrate(self) -> bool {
        false
    }
}

impl fmt::Display for VideoFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// All audio target formats in table order.
pub const ALL_AUDIO_FORMATS: [AudioFormat; AUDIO_TARGET_COUNT] = [
    AudioFormat::Mp3,
    AudioFormat::Wav,
    AudioFormat::Flac,
    AudioFormat::Ogg,
    AudioFormat::M4a,
    AudioFormat::Aac,
    AudioFormat::Opus,
];

/// All video target formats in table order.
pub const ALL_VIDEO_FORMATS: [VideoFormat; VIDEO_TARGET_COUNT] = [
    VideoFormat::Mp4,
    VideoFormat::Mkv,
    VideoFormat::Webm,
    VideoFormat::Mov,
    VideoFormat::Avi,
];

/// Extensions accepted by the `audio` command, including video containers
/// from which the first audio stream may be extracted.
pub const AUDIO_ENTRY_INPUT_EXTENSIONS: [&str; 12] = [
    "mp3", "wav", "flac", "ogg", "m4a", "aac", "opus", "mp4", "mkv",
    "webm", "mov", "avi",
];

/// Extensions accepted by the `video` command.
pub const VIDEO_ENTRY_INPUT_EXTENSIONS: [&str; 5] =
    ["mp4", "mkv", "webm", "mov", "avi"];

/// A classified input for the media conversion commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaInputFormat {
    /// An audio container format used by the first seven table rows.
    Audio(AudioFormat),
    /// A video container format used by the last five table rows.
    Video(VideoFormat),
}

impl MediaInputFormat {
    /// Classifies an extension for the `audio` command.
    ///
    /// Both audio containers and the five video containers are accepted so
    /// that their first audio stream can be extracted.
    #[must_use]
    pub fn from_audio_entry_extension(extension: &OsStr) -> Option<Self> {
        if let Some(audio) = AudioFormat::from_extension(extension) {
            Some(Self::Audio(audio))
        } else {
            VideoFormat::from_extension(extension).map(Self::Video)
        }
    }

    /// Classifies an extension for the `video` command.
    ///
    /// Only the five video containers are accepted.
    #[must_use]
    pub fn from_video_entry_extension(extension: &OsStr) -> Option<Self> {
        VideoFormat::from_extension(extension).map(Self::Video)
    }

    /// Classifies an extension using the complete set accepted by `audio`.
    #[must_use]
    pub fn from_extension(extension: &OsStr) -> Option<Self> {
        Self::from_audio_entry_extension(extension)
    }

    /// Returns the FFmpeg input demuxer name for this source.
    #[must_use]
    pub const fn demuxer(self) -> &'static str {
        match self {
            Self::Audio(format) => format.demuxer(),
            Self::Video(format) => format.demuxer(),
        }
    }

    /// Returns whether this source uses one of the video container formats.
    #[must_use]
    pub const fn is_video_container(self) -> bool {
        matches!(self, Self::Video(_))
    }

    /// Returns the audio format when the source is an audio container.
    #[must_use]
    pub const fn audio_format(self) -> Option<AudioFormat> {
        match self {
            Self::Audio(format) => Some(format),
            Self::Video(_) => None,
        }
    }

    /// Returns the video container format when the source is a video container.
    #[must_use]
    pub const fn video_format(self) -> Option<VideoFormat> {
        match self {
            Self::Audio(_) => None,
            Self::Video(format) => Some(format),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn extension(path: &str) -> &OsStr {
        Path::new(path)
            .extension()
            .expect("test path must have an extension")
    }

    #[test]
    fn names_and_extensions_are_ascii_case_insensitive() {
        assert_eq!(AudioFormat::from_name("MP3"), Some(AudioFormat::Mp3));
        assert_eq!(AudioFormat::from_name(".mp3"), None);
        assert_eq!(
            AudioFormat::from_extension(extension("song.FLAC")),
            Some(AudioFormat::Flac)
        );
        assert_eq!(
            VideoFormat::from_extension(extension("clip.WEBM")),
            Some(VideoFormat::Webm)
        );
        assert_eq!(VideoFormat::from_name("mp3"), None);
    }

    #[test]
    fn demuxers_muxers_and_codecs_match_the_format_table() {
        assert_eq!(AudioFormat::M4a.demuxer(), "mov");
        assert_eq!(AudioFormat::M4a.muxer(), "ipod");
        assert_eq!(AudioFormat::Aac.muxer(), "adts");
        assert_eq!(AudioFormat::Opus.demuxer(), "ogg");
        assert_eq!(AudioFormat::Opus.muxer(), "opus");
        assert_eq!(VideoFormat::Webm.demuxer(), "matroska");
        assert_eq!(VideoFormat::Webm.muxer(), "webm");
        assert_eq!(VideoFormat::Avi.video_encoder(), "mpeg4");
        assert_eq!(VideoFormat::Webm.audio_encoder(), "libopus");
        assert_eq!(VideoFormat::Mp4.audio_encoder(), "aac");
    }

    #[test]
    fn fixed_video_options_match_the_format_table() {
        assert_eq!(
            VideoFormat::Mp4.video_fixed_options(),
            &["-preset", "medium", "-crf", "23"][..]
        );
        assert_eq!(
            VideoFormat::Webm.video_fixed_options(),
            &["-crf", "32", "-b:v", "0"][..]
        );
        assert_eq!(
            VideoFormat::Avi.video_fixed_options(),
            &["-q:v", "4"][..]
        );
    }

    #[test]
    fn bitrate_support_is_limited_to_lossy_audio_targets() {
        for format in ALL_AUDIO_FORMATS {
            let expected = !matches!(format, AudioFormat::Wav | AudioFormat::Flac);
            assert_eq!(format.accepts_bitrate(), expected);
            assert_eq!(format.default_bitrate_kbps().is_some(), expected);
        }

        for format in ALL_VIDEO_FORMATS {
            assert!(!format.accepts_bitrate());
            assert_eq!(format.audio_bitrate_kbps(), 128);
        }

        assert!(is_allowed_audio_bitrate(320));
        assert!(!is_allowed_audio_bitrate(200));
    }

    #[test]
    fn audio_entry_accepts_video_containers_but_video_entry_does_not_accept_audio() {
        assert_eq!(
            MediaInputFormat::from_audio_entry_extension(extension("clip.MP4")),
            Some(MediaInputFormat::Video(VideoFormat::Mp4))
        );
        assert_eq!(
            MediaInputFormat::from_video_entry_extension(extension("song.mp3")),
            None
        );
        assert_eq!(
            MediaInputFormat::from_audio_entry_extension(extension("song.opus")),
            Some(MediaInputFormat::Audio(AudioFormat::Opus))
        );
    }
}

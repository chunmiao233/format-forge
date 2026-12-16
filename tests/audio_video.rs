//! End-to-end audio and video conversion tests.
//!
//! Exercises all required audio/video input-target combinations, extraction of
//! audio from video, default audio retention and explicit muting, silent video
//! handling, 48 kHz stereo normalization, bitrate options, even-dimension
//! padding, stripping of auxiliary media content, and media failure reporting.

#[path = "support/mod.rs"]
mod support;
#[path = "support/media.rs"]
mod media;

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use media::{
    AudioFixtureFormat, GeneratedMedia, MediaError, MediaGenerator, ProbeReport,
    VideoFixtureFormat,
};
use support::{CommandResult, Workspace};

const BITRATES: [u32; 7] = [64, 96, 128, 160, 192, 256, 320];
const BITRATE_EXTREMES: [u32; 2] = [64, 320];

const LOSSY_AUDIO_TARGETS: [AudioFixtureFormat; 5] = [
    AudioFixtureFormat::Mp3,
    AudioFixtureFormat::Ogg,
    AudioFixtureFormat::M4a,
    AudioFixtureFormat::Aac,
    AudioFixtureFormat::Opus,
];

const LOSSLESS_AUDIO_TARGETS: [AudioFixtureFormat; 2] = [
    AudioFixtureFormat::Wav,
    AudioFixtureFormat::Flac,
];

struct SharedFixtures {
    _root: PathBuf,
    media: GeneratedMedia,
    generator: MediaGenerator,
    hevc_inputs: Vec<PathBuf>,
}

static SHARED_FIXTURES: OnceLock<SharedFixtures> = OnceLock::new();
static FFPROBE: OnceLock<Option<PathBuf>> = OnceLock::new();

fn fixtures() -> &'static SharedFixtures {
    SHARED_FIXTURES.get_or_init(|| {
        let temp = tempfile::Builder::new()
            .prefix("format-forge-audio-video-")
            .tempdir()
            .expect("failed to create shared media fixture workspace");
        let root = temp.path().to_path_buf();

        let generator = MediaGenerator::new().unwrap_or_else(|error| {
            panic!("failed to initialize bundled FFmpeg helper: {error}")
        });

        let media = generator.generate_all(&root).unwrap_or_else(|error| {
            panic!("failed to generate shared media fixtures: {error}")
        });

        let mut hevc_inputs = Vec::new();
        let mut uncovered = Vec::new();
        let hevc_dir = root.join("hevc");
        for format in [VideoFixtureFormat::Mp4, VideoFixtureFormat::Mov] {
            let sample_name =
                format!("hevc-sample.{}", format.extension());
            let destination = hevc_dir.join(&sample_name);
            match generator.encode_hevc_aac(format, &destination) {
                Ok(path) => hevc_inputs.push(path),
                Err(error @ MediaError::UnsupportedHevcEncoder) => {
                    let reason = format!("{error}");
                    eprintln!("MISSING HEVC sample {sample_name}: {reason}");
                    uncovered.push(format!("{sample_name}: {reason}"));
                }
                Err(error) => panic!(
                    "failed to generate HEVC/AAC fixture for {}: {error}",
                    format.extension()
                ),
            }
        }

        if !uncovered.is_empty() {
            eprintln!(
                "UNCOVERED LIST ({} entries): {}",
                uncovered.len(),
                uncovered.join("; ")
            );
        }

        // The shared fixture root intentionally lives for the whole test
        // process and is reused by all tests in this binary.
        std::mem::forget(temp);

        SharedFixtures {
            _root: root,
            media,
            generator,
            hevc_inputs,
        }
    })
}

fn audio_fixture_path(
    media: &GeneratedMedia,
    format: AudioFixtureFormat,
) -> &Path {
    match format {
        AudioFixtureFormat::Mp3 => &media.audio.mp3,
        AudioFixtureFormat::Wav => &media.audio.wav,
        AudioFixtureFormat::Flac => &media.audio.flac,
        AudioFixtureFormat::Ogg => &media.audio.ogg,
        AudioFixtureFormat::M4a => &media.audio.m4a,
        AudioFixtureFormat::Aac => &media.audio.aac,
        AudioFixtureFormat::Opus => &media.audio.opus,
    }
}

fn video_fixture_path(
    media: &GeneratedMedia,
    format: VideoFixtureFormat,
) -> &Path {
    match format {
        VideoFixtureFormat::Mp4 => &media.video.mp4,
        VideoFixtureFormat::Mkv => &media.video.mkv,
        VideoFixtureFormat::Webm => &media.video.webm,
        VideoFixtureFormat::Mov => &media.video.mov,
        VideoFixtureFormat::Avi => &media.video.avi,
    }
}

fn video_no_audio_fixture_path(
    media: &GeneratedMedia,
    format: VideoFixtureFormat,
) -> &Path {
    match format {
        VideoFixtureFormat::Mp4 => &media.video.mp4_no_audio,
        VideoFixtureFormat::Mkv => &media.video.mkv_no_audio,
        VideoFixtureFormat::Webm => &media.video.webm_no_audio,
        VideoFixtureFormat::Mov => &media.video.mov_no_audio,
        VideoFixtureFormat::Avi => &media.video.avi_no_audio,
    }
}

fn audio_matrix_sources(fixtures: &SharedFixtures) -> Vec<PathBuf> {
    let mut paths = Vec::new();

    for format in AudioFixtureFormat::ALL {
        paths.push(
            audio_fixture_path(&fixtures.media, format).to_path_buf(),
        );
    }

    for format in VideoFixtureFormat::ALL {
        paths.push(
            video_fixture_path(&fixtures.media, format).to_path_buf(),
        );
    }

    paths.push(fixtures.media.video.webm_vp8_vorbis.clone());
    paths.extend(fixtures.hevc_inputs.iter().cloned());
    paths
}

fn video_matrix_sources(fixtures: &SharedFixtures) -> Vec<PathBuf> {
    let mut paths = Vec::new();

    for format in VideoFixtureFormat::ALL {
        paths.push(
            video_fixture_path(&fixtures.media, format).to_path_buf(),
        );
    }

    for format in VideoFixtureFormat::ALL {
        paths.push(
            video_no_audio_fixture_path(&fixtures.media, format).to_path_buf(),
        );
    }

    paths.push(fixtures.media.video.webm_vp8_vorbis.clone());
    paths.extend(fixtures.hevc_inputs.iter().cloned());
    paths
}

fn copy_one(source: &Path, destination: &Path) {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).unwrap_or_else(|error| {
            panic!(
                "failed to create parent directory {}: {error}",
                parent.display()
            )
        });
    }

    fs::copy(source, destination).unwrap_or_else(|error| {
        panic!(
            "failed to copy fixture {} to {}: {error}",
            source.display(),
            destination.display()
        )
    });
}

fn copy_inputs(sources: &[PathBuf], directory: &Path) -> Vec<String> {
    fs::create_dir_all(directory).unwrap_or_else(|error| {
        panic!(
            "failed to create input directory {}: {error}",
            directory.display()
        )
    });

    let mut names = Vec::new();

    for source in sources {
        let file_name = source
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_else(|| {
                panic!(
                    "fixture path has no UTF-8 file name: {}",
                    source.display()
                )
            });

        assert!(
            !names.iter().any(|existing| existing == file_name),
            "duplicate fixture file name {file_name:?}"
        );

        let destination = directory.join(file_name);
        copy_one(source, &destination);
        support::assert_nonempty_file(&destination);
        names.push(file_name.to_owned());
    }

    names.sort();
    names
}

fn run_audio_command(
    workspace: &Workspace,
    input: &Path,
    target: &str,
    output: &Path,
    bitrate: Option<u32>,
    jobs: usize,
) -> CommandResult {
    let mut args: Vec<OsString> = vec![
        OsString::from("audio"),
        input.as_os_str().to_os_string(),
        OsString::from("--to"),
        OsString::from(target),
        OsString::from("-o"),
        output.as_os_str().to_os_string(),
    ];

    if let Some(bitrate) = bitrate {
        args.push(OsString::from("--bitrate"));
        args.push(OsString::from(bitrate.to_string()));
    }

    args.push(OsString::from("-j"));
    args.push(OsString::from(jobs.to_string()));

    workspace.run(args)
}

fn run_video_command(
    workspace: &Workspace,
    input: &Path,
    target: &str,
    output: &Path,
    mute: bool,
    jobs: usize,
) -> CommandResult {
    let mut args: Vec<OsString> = vec![
        OsString::from("video"),
        input.as_os_str().to_os_string(),
        OsString::from("--to"),
        OsString::from(target),
        OsString::from("-o"),
        output.as_os_str().to_os_string(),
    ];

    if mute {
        args.push(OsString::from("--mute"));
    }

    args.push(OsString::from("-j"));
    args.push(OsString::from(jobs.to_string()));

    workspace.run(args)
}

#[track_caller]
fn assert_all_ok(result: &CommandResult, total: usize) {
    result.assert_success();
    result.assert_stdout_empty();
    result.assert_summary(total, total, 0, 0);

    let lines = result.stderr_lines();
    assert_eq!(
        lines.len(),
        1,
        "successful conversion must not emit per-item diagnostics:\n{}",
        result.stderr_lossy()
    );
}

fn cached_ffprobe() -> Option<&'static Path> {
    FFPROBE
        .get_or_init(|| media::optional_ffprobe())
        .as_deref()
}

fn probe_if_available(path: &Path) -> Option<ProbeReport> {
    let ffprobe = cached_ffprobe()?;
    Some(
        media::probe_media_with(ffprobe, path).unwrap_or_else(|error| {
            panic!("ffprobe failed for {}: {error}", path.display())
        }),
    )
}

fn ffmpeg_info(generator: &MediaGenerator, path: &Path) -> String {
    let output = Command::new(generator.ffmpeg_path())
        .arg("-nostdin")
        .arg("-hide_banner")
        .arg("-i")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .unwrap_or_else(|error| {
            panic!(
                "failed to execute bundled FFmpeg for {}: {error}",
                path.display()
            )
        });

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        stderr.contains("Input #0"),
        "FFmpeg did not report input information for {} (status {:?}):\n{stderr}",
        path.display(),
        output.status
    );
    stderr
}

fn stream_lines(info: &str) -> Vec<&str> {
    info.lines()
        .filter(|line| line.trim_start().starts_with("Stream #"))
        .collect()
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    haystack
        .to_ascii_lowercase()
        .contains(&needle.to_ascii_lowercase())
}

fn parse_dimensions_from_video_line(line: &str) -> Option<(u32, u32)> {
    let start = line.find("Video:").map(|index| index + "Video:".len())?;
    let bytes = line.as_bytes();
    let mut index = start;

    while index < bytes.len() {
        if !bytes[index].is_ascii_digit() {
            index += 1;
            continue;
        }

        let width_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }

        if index < bytes.len()
            && (bytes[index] == b'x' || bytes[index] == b'X')
            && index + 1 < bytes.len()
            && bytes[index + 1].is_ascii_digit()
        {
            let width_end = index;
            let height_start = index + 1;
            let mut height_end = height_start;

            while height_end < bytes.len()
                && bytes[height_end].is_ascii_digit()
            {
                height_end += 1;
            }

            let width =
                line[width_start..width_end].parse::<u32>().ok()?;
            let height =
                line[height_start..height_end].parse::<u32>().ok()?;

            if width > 0 && height > 0 {
                return Some((width, height));
            }

            index = height_end;
        }
    }

    None
}

#[track_caller]
fn verify_audio_report(
    path: &Path,
    report: &ProbeReport,
    expected_codec: &str,
) {
    assert_eq!(
        report.streams.len(),
        1,
        "expected exactly one audio stream in {}: {report:?}",
        path.display()
    );

    let stream = &report.streams[0];

    assert!(
        stream.codec_type.eq_ignore_ascii_case("audio"),
        "expected audio stream in {}, got {stream:?}",
        path.display()
    );

    assert!(
        stream
            .codec_name
            .as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case(expected_codec)),
        "expected audio codec {expected_codec} in {}, got {:?}",
        path.display(),
        stream.codec_name
    );

    assert_eq!(
        stream.sample_rate,
        Some(48_000),
        "expected 48000 Hz audio in {}, got {:?}",
        path.display(),
        stream.sample_rate
    );

    assert_eq!(
        stream.channels,
        Some(2),
        "expected stereo audio in {}, got {:?} channels",
        path.display(),
        stream.channels
    );
}

#[track_caller]
fn verify_audio_banner(
    generator: &MediaGenerator,
    path: &Path,
    expected_codec: &str,
) {
    let info = ffmpeg_info(generator, path);
    let streams = stream_lines(&info);

    assert_eq!(
        streams.len(),
        1,
        "expected exactly one stream in {}:\n{info}",
        path.display()
    );

    let line = streams[0];
    assert!(
        line.contains("Audio:"),
        "expected an audio stream in {}:\n{info}",
        path.display()
    );
    assert!(
        line.contains(&format!("Audio: {expected_codec}")),
        "expected audio codec {expected_codec} in {}:\n{info}",
        path.display()
    );
    assert!(
        line.contains("48000 Hz"),
        "expected 48000 Hz audio in {}:\n{info}",
        path.display()
    );
    assert!(
        line.contains("stereo"),
        "expected stereo audio in {}:\n{info}",
        path.display()
    );
}

#[track_caller]
fn verify_video_report(
    path: &Path,
    report: &ProbeReport,
    expected_video_codec: &str,
    expected_audio_codec: Option<&str>,
) {
    let video_streams: Vec<_> = report
        .streams
        .iter()
        .filter(|stream| stream.codec_type.eq_ignore_ascii_case("video"))
        .collect();
    let audio_streams: Vec<_> = report
        .streams
        .iter()
        .filter(|stream| stream.codec_type.eq_ignore_ascii_case("audio"))
        .collect();

    assert_eq!(
        report.streams.len(),
        video_streams.len() + audio_streams.len(),
        "unexpected non-video/non-audio stream in {}: {report:?}",
        path.display()
    );

    assert_eq!(
        video_streams.len(),
        1,
        "expected exactly one video stream in {}: {report:?}",
        path.display()
    );

    let video = video_streams[0];

    assert!(
        video
            .codec_name
            .as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case(expected_video_codec)),
        "expected video codec {expected_video_codec} in {}, got {:?}",
        path.display(),
        video.codec_name
    );

    assert!(
        video
            .pix_fmt
            .as_deref()
            .is_some_and(|pix_fmt| pix_fmt.eq_ignore_ascii_case("yuv420p")),
        "expected yuv420p video in {}, got {:?}",
        path.display(),
        video.pix_fmt
    );

    let width = video.width.unwrap_or_else(|| {
        panic!("video width missing for {}", path.display())
    });
    let height = video.height.unwrap_or_else(|| {
        panic!("video height missing for {}", path.display())
    });

    assert!(
        width > 0 && height > 0 && width % 2 == 0 && height % 2 == 0,
        "expected positive even dimensions in {}, got {width}x{height}",
        path.display()
    );

    match expected_audio_codec {
        Some(expected_codec) => {
            assert_eq!(
                audio_streams.len(),
                1,
                "expected exactly one audio stream in {}: {report:?}",
                path.display()
            );

            let audio = audio_streams[0];

            assert!(
                audio.codec_name.as_deref().is_some_and(|name| {
                    name.eq_ignore_ascii_case(expected_codec)
                }),
                "expected audio codec {expected_codec} in {}, got {:?}",
                path.display(),
                audio.codec_name
            );

            assert_eq!(
                audio.sample_rate,
                Some(48_000),
                "expected 48000 Hz audio in {}, got {:?}",
                path.display(),
                audio.sample_rate
            );

            assert_eq!(
                audio.channels,
                Some(2),
                "expected stereo audio in {}, got {:?} channels",
                path.display(),
                audio.channels
            );
        }
        None => {
            assert!(
                audio_streams.is_empty(),
                "expected no audio stream in {}, got {report:?}",
                path.display()
            );
        }
    }
}

#[track_caller]
fn verify_video_banner(
    generator: &MediaGenerator,
    path: &Path,
    expected_video_codec: &str,
    expected_audio_codec: Option<&str>,
) {
    let info = ffmpeg_info(generator, path);
    let streams = stream_lines(&info);

    let video_lines: Vec<&str> = streams
        .iter()
        .copied()
        .filter(|line| line.contains("Video:"))
        .collect();
    let audio_lines: Vec<&str> = streams
        .iter()
        .copied()
        .filter(|line| line.contains("Audio:"))
        .collect();

    assert_eq!(
        streams.len(),
        video_lines.len() + audio_lines.len(),
        "unexpected non-video/non-audio stream in {}:\n{info}",
        path.display()
    );

    assert_eq!(
        video_lines.len(),
        1,
        "expected exactly one video stream in {}:\n{info}",
        path.display()
    );

    let video_line = video_lines[0];

    assert!(
        video_line.contains(&format!("Video: {expected_video_codec}")),
        "expected video codec {expected_video_codec} in {}:\n{info}",
        path.display()
    );
    assert!(
        video_line.contains("yuv420p"),
        "expected yuv420p video in {}:\n{info}",
        path.display()
    );

    let (width, height) =
        parse_dimensions_from_video_line(video_line).unwrap_or_else(|| {
            panic!(
                "failed to parse video dimensions for {}:\n{info}",
                path.display()
            )
        });

    assert!(
        width > 0 && height > 0 && width % 2 == 0 && height % 2 == 0,
        "expected positive even dimensions in {}, got {width}x{height}",
        path.display()
    );

    match expected_audio_codec {
        Some(expected_codec) => {
            assert_eq!(
                audio_lines.len(),
                1,
                "expected exactly one audio stream in {}:\n{info}",
                path.display()
            );

            let audio_line = audio_lines[0];

            assert!(
                audio_line.contains(&format!("Audio: {expected_codec}")),
                "expected audio codec {expected_codec} in {}:\n{info}",
                path.display()
            );
            assert!(
                audio_line.contains("48000 Hz"),
                "expected 48000 Hz audio in {}:\n{info}",
                path.display()
            );
            assert!(
                audio_line.contains("stereo"),
                "expected stereo audio in {}:\n{info}",
                path.display()
            );
        }
        None => {
            assert!(
                audio_lines.is_empty(),
                "expected no audio stream in {}:\n{info}",
                path.display()
            );
        }
    }
}

fn file_prefix(path: &Path, max_len: usize) -> Vec<u8> {
    let file = File::open(path).unwrap_or_else(|error| {
        panic!("failed to open {} for inspection: {error}", path.display())
    });
    let mut limited = file.take(max_len as u64);
    let mut buffer = Vec::with_capacity(max_len);
    limited.read_to_end(&mut buffer).unwrap_or_else(|error| {
        panic!("failed to read prefix of {}: {error}", path.display())
    });
    buffer
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn starts_with_id3(prefix: &[u8]) -> bool {
    prefix.starts_with(b"ID3")
}

fn has_mpeg_frame_sync(prefix: &[u8]) -> bool {
    prefix.len() >= 2
        && prefix[0] == 0xFF
        && (prefix[1] & 0xE0) == 0xE0
}

fn has_adts_sync(prefix: &[u8]) -> bool {
    prefix.len() >= 2
        && prefix[0] == 0xFF
        && (prefix[1] & 0xF0) == 0xF0
}

#[track_caller]
fn assert_audio_magic(path: &Path, format: AudioFixtureFormat) {
    let prefix = file_prefix(path, 128);

    match format {
        AudioFixtureFormat::Mp3 => {
            assert!(
                starts_with_id3(&prefix) || has_mpeg_frame_sync(&prefix),
                "{} is not an MP3 stream: {:02X?}",
                path.display(),
                &prefix[..prefix.len().min(16)]
            );
        }
        AudioFixtureFormat::Wav => {
            assert!(
                prefix.len() >= 12
                    && &prefix[0..4] == b"RIFF"
                    && &prefix[8..12] == b"WAVE",
                "{} is not a RIFF/WAVE file",
                path.display()
            );
        }
        AudioFixtureFormat::Flac => {
            assert!(
                prefix.starts_with(b"fLaC"),
                "{} is not a FLAC file",
                path.display()
            );
        }
        AudioFixtureFormat::Ogg => {
            assert!(
                prefix.starts_with(b"OggS"),
                "{} is not an Ogg file",
                path.display()
            );
        }
        AudioFixtureFormat::M4a => {
            assert!(
                prefix.len() >= 8 && &prefix[4..8] == b"ftyp",
                "{} is not an ISO BMFF M4A file",
                path.display()
            );
        }
        AudioFixtureFormat::Aac => {
            assert!(
                starts_with_id3(&prefix) || has_adts_sync(&prefix),
                "{} is not an ADTS AAC stream: {:02X?}",
                path.display(),
                &prefix[..prefix.len().min(16)]
            );
        }
        AudioFixtureFormat::Opus => {
            assert!(
                prefix.starts_with(b"OggS") && contains_bytes(&prefix, b"OpusHead"),
                "{} is not an Ogg Opus stream",
                path.display()
            );
        }
    }
}

#[track_caller]
fn assert_video_magic(path: &Path, format: VideoFixtureFormat) {
    let prefix = file_prefix(path, 128);

    match format {
        VideoFixtureFormat::Mp4 | VideoFixtureFormat::Mov => {
            assert!(
                prefix.len() >= 12 && &prefix[4..8] == b"ftyp",
                "{} is not an ISO BMFF file",
                path.display()
            );

            let brand = &prefix[8..12];
            match format {
                VideoFixtureFormat::Mp4 => {
                    assert_ne!(
                        brand,
                        b"qt  ",
                        "MP4 output {} unexpectedly uses a QuickTime brand",
                        path.display()
                    );
                }
                VideoFixtureFormat::Mov => {
                    assert_eq!(
                        brand,
                        b"qt  ",
                        "MOV output {} does not use a QuickTime brand",
                        path.display()
                    );
                }
                _ => unreachable!(),
            }
        }
        VideoFixtureFormat::Mkv | VideoFixtureFormat::Webm => {
            assert!(
                prefix.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]),
                "{} is not an EBML file",
                path.display()
            );

            let expected_doc_type: &[u8] = match format {
                VideoFixtureFormat::Mkv => b"matroska",
                VideoFixtureFormat::Webm => b"webm",
                _ => unreachable!(),
            };

            assert!(
                contains_bytes(&prefix, expected_doc_type),
                "{} does not contain EBML DocType {:?}",
                path.display(),
                expected_doc_type
            );
        }
        VideoFixtureFormat::Avi => {
            assert!(
                prefix.len() >= 12
                    && &prefix[0..4] == b"RIFF"
                    && &prefix[8..12] == b"AVI ",
                "{} is not a RIFF/AVI file",
                path.display()
            );
        }
    }
}

#[track_caller]
fn assert_audio_output(
    generator: &MediaGenerator,
    path: &Path,
    format: AudioFixtureFormat,
) {
    support::assert_nonempty_file(path);
    assert_audio_magic(path, format);

    let expected_codec = format.ffprobe_codec();

    if let Some(report) = probe_if_available(path) {
        verify_audio_report(path, &report, expected_codec);
    } else {
        verify_audio_banner(generator, path, expected_codec);
    }
}

#[track_caller]
fn assert_video_output(
    generator: &MediaGenerator,
    path: &Path,
    format: VideoFixtureFormat,
    expect_audio: bool,
) {
    support::assert_nonempty_file(path);
    assert_video_magic(path, format);

    let expected_video_codec = format.ffprobe_video_codec();
    let expected_audio_codec = expect_audio
        .then(|| format.ffprobe_audio_codec());

    if let Some(report) = probe_if_available(path) {
        verify_video_report(
            path,
            &report,
            expected_video_codec,
            expected_audio_codec,
        );
    } else {
        verify_video_banner(
            generator,
            path,
            expected_video_codec,
            expected_audio_codec,
        );
    }
}

fn video_dimensions(
    generator: &MediaGenerator,
    path: &Path,
) -> (u32, u32) {
    if let Some(report) = probe_if_available(path) {
        let video = report
            .streams
            .iter()
            .find(|stream| stream.codec_type.eq_ignore_ascii_case("video"))
            .unwrap_or_else(|| {
                panic!("ffprobe reported no video stream for {}", path.display())
            });

        return (
            video.width.unwrap_or_else(|| {
                panic!("ffprobe reported no video width for {}", path.display())
            }),
            video.height.unwrap_or_else(|| {
                panic!("ffprobe reported no video height for {}", path.display())
            }),
        );
    }

    let info = ffmpeg_info(generator, path);
    let video_line = stream_lines(&info)
        .into_iter()
        .find(|line| line.contains("Video:"))
        .unwrap_or_else(|| {
            panic!("no video stream found in FFmpeg info for {}:\n{info}", path.display())
        });

    parse_dimensions_from_video_line(video_line).unwrap_or_else(|| {
        panic!(
            "failed to parse video dimensions for {}:\n{info}",
            path.display()
        )
    })
}

fn execute_ffmpeg_command(mut command: Command, context: &str) {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let output = command
        .output()
        .unwrap_or_else(|error| panic!("failed to execute FFmpeg while trying to {context}: {error}"));

    assert!(
        output.status.success(),
        "FFmpeg failed while trying to {context} (status {:?}):\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn generate_odd_dimension_red_input(
    generator: &MediaGenerator,
    output: &Path,
) {
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent).unwrap_or_else(|error| {
            panic!(
                "failed to create odd-fixture parent {}: {error}",
                parent.display()
            )
        });
    }

    let mut command = Command::new(generator.ffmpeg_path());
    command
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"])
        .args(["-f", "lavfi", "-i", "color=c=red:size=65x49:rate=25"])
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000",
        ])
        .args(["-map", "0:v:0", "-map", "1:a:0", "-t", "0.4"])
        .args(["-c:v", "ffv1", "-pix_fmt", "yuv444p"])
        .args([
            "-c:a",
            "libmp3lame",
            "-b:a",
            "128k",
            "-ar",
            "48000",
            "-ac",
            "2",
        ])
        .args(["-f", "matroska"])
        .arg(output);

    execute_ffmpeg_command(command, "generate an odd-dimension red fixture");
    support::assert_nonempty_file(output);
}

fn generate_rich_input(
    generator: &MediaGenerator,
    output: &Path,
    metadata: &Path,
    subtitles: &Path,
    attachment: &Path,
) {
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent).unwrap_or_else(|error| {
            panic!(
                "failed to create rich-fixture parent {}: {error}",
                parent.display()
            )
        });
    }

    let mut command = Command::new(generator.ffmpeg_path());
    command
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"])
        .args(["-f", "lavfi", "-i", "testsrc2=size=64x48:rate=25"])
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000",
        ])
        .args(["-f", "ffmetadata", "-i"])
        .arg(metadata)
        .args(["-f", "srt", "-i"])
        .arg(subtitles)
        .args(["-map", "0:v:0", "-map", "1:a:0", "-map", "3:0"])
        .args(["-map_metadata", "2", "-map_chapters", "2"])
        .args(["-t", "0.4"])
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "medium",
            "-crf",
            "23",
            "-pix_fmt",
            "yuv420p",
        ])
        .args([
            "-c:a",
            "aac",
            "-profile:a",
            "aac_low",
            "-b:a",
            "128k",
            "-ar",
            "48000",
            "-ac",
            "2",
        ])
        .args(["-c:s", "srt"])
        .args([
            "-metadata",
            "title=Secret Global Title",
            "-metadata",
            "artist=Secret Artist",
        ])
        .args(["-metadata:s:v:0", "title=Secret Video Title"])
        .args(["-metadata:s:a:0", "title=Secret Audio Title"])
        .args(["-metadata:s:s:0", "title=Secret Subtitle Title"])
        .arg("-attach")
        .arg(attachment)
        .args(["-metadata:s:t", "mimetype=text/plain"])
        .args(["-metadata:s:t", "filename=secret-attachment.txt"])
        .args(["-f", "matroska"])
        .arg(output);

    execute_ffmpeg_command(command, "generate a rich MKV fixture");
    support::assert_nonempty_file(output);
}

fn decode_first_frame_rgb(
    generator: &MediaGenerator,
    input: &Path,
    width: usize,
    height: usize,
) -> Vec<u8> {
    let output = Command::new(generator.ffmpeg_path())
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
        ])
        .arg(input)
        .args([
            "-map",
            "0:v:0",
            "-an",
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap_or_else(|error| {
            panic!(
                "failed to decode first frame of {}: {error}",
                input.display()
            )
        });

    assert!(
        output.status.success(),
        "failed to decode first frame of {} (status {:?}):\n{}",
        input.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );

    let expected_len = width * height * 3;
    assert_eq!(
        output.stdout.len(),
        expected_len,
        "unexpected raw frame length for {}",
        input.display()
    );

    output.stdout
}

#[track_caller]
fn assert_red_center_and_black_padding(
    rgb: &[u8],
    width: usize,
    height: usize,
) {
    assert_eq!(rgb.len(), width * height * 3);

    let center_x = width / 2;
    let center_y = height / 2;
    let mut red_sum = 0u64;
    let mut green_sum = 0u64;
    let mut blue_sum = 0u64;
    let mut samples = 0u64;

    for y in (center_y - 2)..=(center_y + 2) {
        for x in (center_x - 2)..=(center_x + 2) {
            let index = (y * width + x) * 3;
            red_sum += u64::from(rgb[index]);
            green_sum += u64::from(rgb[index + 1]);
            blue_sum += u64::from(rgb[index + 2]);
            samples += 1;
        }
    }

    let red = red_sum / samples;
    let green = green_sum / samples;
    let blue = blue_sum / samples;

    assert!(
        red > 150 && red > green + 80 && red > blue + 80,
        "expected red center in padded frame, got RGB averages ({red}, {green}, {blue})"
    );

    let mut padding_sum = 0u64;
    let mut padding_channels = 0u64;

    for y in 0..height {
        let index = (y * width + (width - 1)) * 3;
        padding_sum += u64::from(rgb[index])
            + u64::from(rgb[index + 1])
            + u64::from(rgb[index + 2]);
        padding_channels += 3;
    }

    for x in 0..width {
        let index = (((height - 1) * width) + x) * 3;
        padding_sum += u64::from(rgb[index])
            + u64::from(rgb[index + 1])
            + u64::from(rgb[index + 2]);
        padding_channels += 3;
    }

    let average_padding = padding_sum / padding_channels;
    assert!(
        average_padding < 60,
        "expected black right/bottom padding, got average channel value {average_padding}"
    );
}

#[test]
fn audio_covers_every_input_target_combination_and_video_extraction() {
    let fixtures = fixtures();
    let workspace = Workspace::new();

    let input_directory = workspace.path("audio-inputs");
    let sources = audio_matrix_sources(fixtures);
    let names = copy_inputs(&sources, &input_directory);
    let total = names.len();

    for target in AudioFixtureFormat::ALL {
        let output_root = workspace.path(format!(
            "audio-outputs/{}",
            target.extension()
        ));

        let result = run_audio_command(
            &workspace,
            &input_directory,
            target.extension(),
            &output_root,
            None,
            2,
        );
        assert_all_ok(&result, total);

        for name in &names {
            let output = output_root.join(format!(
                "{name}.{}",
                target.extension()
            ));
            assert_audio_output(
                &fixtures.generator,
                &output,
                target,
            );
        }
    }
}

#[test]
fn video_covers_every_container_default_audio_and_muted_outputs() {
    let fixtures = fixtures();
    let workspace = Workspace::new();

    let input_directory = workspace.path("video-inputs");
    let sources = video_matrix_sources(fixtures);
    let names = copy_inputs(&sources, &input_directory);
    let total = names.len();

    for target in VideoFixtureFormat::ALL {
        for mute in [false, true] {
            let mode = if mute { "muted" } else { "default" };
            let output_root = workspace.path(format!(
                "video-outputs/{mode}-{}",
                target.extension()
            ));

            let result = run_video_command(
                &workspace,
                &input_directory,
                target.extension(),
                &output_root,
                mute,
                2,
            );
            assert_all_ok(&result, total);

            for name in &names {
                let expect_audio =
                    !mute && !name.contains("-no-audio");
                let output = output_root.join(format!(
                    "{name}.{}",
                    target.extension()
                ));

                assert_video_output(
                    &fixtures.generator,
                    &output,
                    target,
                    expect_audio,
                );
            }
        }
    }
}

#[test]
fn audio_bitrates_resample_to_48khz_stereo_and_restrict_lossless_targets() {
    let fixtures = fixtures();
    let workspace = Workspace::new();
    let input = &fixtures.media.mono_44k_wav;

    for target in LOSSY_AUDIO_TARGETS {
        let bitrates: &[u32] =
            if target == AudioFixtureFormat::Mp3 {
                &BITRATES
            } else {
                &BITRATE_EXTREMES
            };

        let mut low_size = None;
        let mut high_size = None;

        for &bitrate in bitrates {
            let output = workspace.path(format!(
                "bitrate-outputs/{}-{}.{}",
                target.extension(),
                bitrate,
                target.extension()
            ));

            let result = run_audio_command(
                &workspace,
                input,
                target.extension(),
                &output,
                Some(bitrate),
                1,
            );
            assert_all_ok(&result, 1);

            assert_audio_output(
                &fixtures.generator,
                &output,
                target,
            );

            let size = support::assert_nonempty_file(&output);
            if bitrate == 64 {
                low_size = Some(size);
            }
            if bitrate == 320 {
                high_size = Some(size);
            }
        }

        let low = low_size.expect("missing 64 kbit/s output size");
        let high = high_size.expect("missing 320 kbit/s output size");

        assert!(
            high > low,
            "expected 320 kbit/s {} output ({high} bytes) to be larger than 64 kbit/s output ({low} bytes)",
            target.extension()
        );
    }

    for target in LOSSLESS_AUDIO_TARGETS {
        let output = workspace.path(format!(
            "bitrate-outputs/{}-lossless.{}",
            target.extension(),
            target.extension()
        ));

        let result = run_audio_command(
            &workspace,
            input,
            target.extension(),
            &output,
            None,
            1,
        );
        assert_all_ok(&result, 1);
        assert_audio_output(
            &fixtures.generator,
            &output,
            target,
        );
    }
}

#[test]
fn video_pads_odd_dimensions_with_black_and_strips_auxiliary_content() {
    let fixtures = fixtures();
    let workspace = Workspace::new();

    // Odd-dimension source: 65x49 must become 66x50 with black padding on the
    // right and bottom edges.
    let odd_input = workspace.path("odd-input/odd.mkv");
    generate_odd_dimension_red_input(
        &fixtures.generator,
        &odd_input,
    );

    let odd_output = workspace.path("odd-output/odd.mp4");
    let odd_result = run_video_command(
        &workspace,
        &odd_input,
        "mp4",
        &odd_output,
        false,
        1,
    );
    assert_all_ok(&odd_result, 1);
    assert_video_output(
        &fixtures.generator,
        &odd_output,
        VideoFixtureFormat::Mp4,
        true,
    );

    let (width, height) =
        video_dimensions(&fixtures.generator, &odd_output);
    assert_eq!(
        (width, height),
        (66, 50),
        "odd 65x49 input should be padded to 66x50"
    );
    assert!(width % 2 == 0 && height % 2 == 0);

    let rgb = decode_first_frame_rgb(
        &fixtures.generator,
        &odd_output,
        width as usize,
        height as usize,
    );
    assert_red_center_and_black_padding(
        &rgb,
        width as usize,
        height as usize,
    );

    // Rich MKV source with subtitle, attachment, chapters, and tags.
    let metadata = workspace.path("rich-input/metadata.ffmeta");
    workspace
        .write_text(
            "rich-input/metadata.ffmeta",
            ";FFMETADATA1\n\
             title=Secret Global Title\n\
             artist=Secret Artist\n\
             \n\
             [CHAPTER]\n\
             TIMEBASE=1/1000\n\
             START=0\n\
             END=300\n\
             title=Secret Chapter\n",
        )
        .expect("failed to write ffmetadata fixture");

    let subtitles = workspace.path("rich-input/subtitles.srt");
    workspace
        .write_text(
            "rich-input/subtitles.srt",
            "1\n\
             00:00:00,000 --> 00:00:00,300\n\
             Secret subtitle text\n",
        )
        .expect("failed to write subtitle fixture");

    let attachment = workspace.path("rich-input/attachment.txt");
    workspace
        .write_text(
            "rich-input/attachment.txt",
            "secret attachment payload\n",
        )
        .expect("failed to write attachment fixture");

    let rich_input = workspace.path("rich-input/rich.mkv");
    generate_rich_input(
        &fixtures.generator,
        &rich_input,
        &metadata,
        &subtitles,
        &attachment,
    );

    let input_info = ffmpeg_info(&fixtures.generator, &rich_input);
    for expected in ["subtitle", "attachment", "chapter", "secret"] {
        assert!(
            contains_ascii_case_insensitive(&input_info, expected),
            "rich input fixture is missing expected content {expected:?}:\n{input_info}"
        );
    }

    let rich_video_output = workspace.path("rich-output/rich.mkv");
    let rich_video_result = run_video_command(
        &workspace,
        &rich_input,
        "mkv",
        &rich_video_output,
        false,
        1,
    );
    assert_all_ok(&rich_video_result, 1);
    assert_video_output(
        &fixtures.generator,
        &rich_video_output,
        VideoFixtureFormat::Mkv,
        true,
    );

    let video_info =
        ffmpeg_info(&fixtures.generator, &rich_video_output);
    for forbidden in ["subtitle", "attachment", "chapter", "secret"] {
        assert!(
            !contains_ascii_case_insensitive(&video_info, forbidden),
            "video output retained auxiliary content {forbidden:?}:\n{video_info}"
        );
    }

    let rich_audio_output = workspace.path("rich-output/rich-audio.mp3");
    let rich_audio_result = run_audio_command(
        &workspace,
        &rich_input,
        "mp3",
        &rich_audio_output,
        None,
        1,
    );
    assert_all_ok(&rich_audio_result, 1);
    assert_audio_output(
        &fixtures.generator,
        &rich_audio_output,
        AudioFixtureFormat::Mp3,
    );

    let audio_info =
        ffmpeg_info(&fixtures.generator, &rich_audio_output);
    for forbidden in ["subtitle", "attachment", "chapter", "secret"] {
        assert!(
            !contains_ascii_case_insensitive(&audio_info, forbidden),
            "extracted audio retained auxiliary content {forbidden:?}:\n{audio_info}"
        );
    }
}

#[test]
fn empty_corrupt_and_silent_media_fail_as_transcode_without_aborting_batch() {
    let fixtures = fixtures();
    let workspace = Workspace::new();

    let input_directory = workspace.path("failure-input");

    workspace
        .write("failure-input/a-empty.wav", b"")
        .expect("failed to write empty WAV fixture");
    workspace
        .write(
            "failure-input/b-garbage.wav",
            b"this is not a valid wave file and must fail decoding",
        )
        .expect("failed to write corrupt WAV fixture");

    copy_one(
        &fixtures.media.audio.wav,
        &workspace.path("failure-input/c-valid.wav"),
    );

    for format in VideoFixtureFormat::ALL {
        let source =
            video_no_audio_fixture_path(&fixtures.media, format);
        let file_name = source
            .file_name()
            .expect("silent fixture has no file name");
        copy_one(
            source,
            &input_directory.join(file_name),
        );
    }

    let output_root = workspace.path("failure-output");
    let result = run_audio_command(
        &workspace,
        &input_directory,
        "mp3",
        &output_root,
        None,
        2,
    );

    result.assert_exit_code(1);
    result.assert_stdout_empty();
    result.assert_summary(8, 1, 0, 7);

    let expected_lines = vec![
        "FAIL TRANSCODE a-empty.wav",
        "FAIL TRANSCODE b-garbage.wav",
        "FAIL TRANSCODE sample-no-audio.avi",
        "FAIL TRANSCODE sample-no-audio.mkv",
        "FAIL TRANSCODE sample-no-audio.mov",
        "FAIL TRANSCODE sample-no-audio.mp4",
        "FAIL TRANSCODE sample-no-audio.webm",
        "summary total=8 ok=1 skipped=0 failed=7",
    ];

    assert_eq!(
        result.stderr_lines(),
        expected_lines,
        "unexpected diagnostics:\n{}",
        result.stderr_lossy()
    );

    let valid_output = output_root.join("c-valid.wav.mp3");
    assert_audio_output(
        &fixtures.generator,
        &valid_output,
        AudioFixtureFormat::Mp3,
    );

    let mut entries: Vec<String> = fs::read_dir(&output_root)
        .expect("failure output directory should exist")
        .map(|entry| {
            entry
                .expect("failed to read output entry")
                .file_name()
                .into_string()
                .expect("output entry name should be UTF-8")
        })
        .collect();
    entries.sort();

    assert_eq!(
        entries,
        vec!["c-valid.wav.mp3".to_owned()],
        "failed items must not leave output or temporary files behind"
    );
}

#[test]
fn invalid_audio_bitrate_usage_is_a_startup_args_error() {
    let workspace = Workspace::new();
    let input = workspace
        .write("input.wav", b"placeholder wave data")
        .expect("failed to write input placeholder");

    let cases = [
        ("mp3", "100"),
        ("mp3", "512"),
        ("mp3", "128k"),
        ("wav", "128"),
        ("flac", "64"),
    ];

    for (index, (target, bitrate)) in cases.iter().enumerate() {
        let output = workspace.path(format!(
            "invalid-output/case-{index}.{target}"
        ));

        let args: Vec<OsString> = vec![
            OsString::from("audio"),
            input.as_os_str().to_os_string(),
            OsString::from("--to"),
            OsString::from(*target),
            OsString::from("-o"),
            output.as_os_str().to_os_string(),
            OsString::from("--bitrate"),
            OsString::from(*bitrate),
        ];

        let result = workspace.run(args);
        result.assert_startup_error("ARGS");
        result.assert_stdout_empty();
        assert!(
            !output.exists(),
            "startup error must not create output {}",
            output.display()
        );
    }
}

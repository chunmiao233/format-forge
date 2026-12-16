//! Top-level orchestration for `format-forge`.
//!
//! This module parses the command line, handles help/version short-circuits,
//! dispatches command-level task runners, emits protocol diagnostics, and
//! selects the process exit code.

use std::io::{self, Write};

use crate::cli::{parse_env, Command, ParseOutcome, PdfCommand};
use crate::diagnostics::{write_startup_error, BatchDiagnostics};
use crate::error::{AppExitCode, StartupCode, StartupError};
use crate::tasks::{audio, image, pdf, split, video};

enum CompletedCommand {
    Diagnostics(BatchDiagnostics),
    Media(audio::MediaBatchReport),
}

/// Runs the complete command-line application and returns its exit code.
#[must_use]
pub fn run() -> AppExitCode {
    match parse_env() {
        Err(_) => report_startup_error(StartupError::new(StartupCode::Args)),
        Ok(ParseOutcome::Help(page)) => {
            let text = render_help(&page);
            write_stdout_document(&text);
            AppExitCode::Success
        }
        Ok(ParseOutcome::Version) => {
            let version = format!(
                "{} {}\n",
                env!("CARGO_PKG_NAME"),
                env!("CARGO_PKG_VERSION")
            );
            write_stdout_document(&version);
            AppExitCode::Success
        }
        Ok(ParseOutcome::Command(command)) => {
            match execute_command(&command) {
                Ok(CompletedCommand::Diagnostics(diagnostics)) => {
                    emit_batch(&diagnostics)
                }
                Ok(CompletedCommand::Media(report)) => {
                    emit_media_report(&report)
                }
                Err(error) => report_startup_error(error),
            }
        }
    }
}

fn execute_command(
    command: &Command,
) -> Result<CompletedCommand, StartupError> {
    match command {
        Command::Audio(command) => audio::run_audio(command)
            .map(CompletedCommand::Media),
        Command::Video(command) => video::run_video(command)
            .map(CompletedCommand::Media),
        Command::Image(command) => image::run_image(command)
            .map(CompletedCommand::Media),
        Command::Pdf(command) => match command {
            PdfCommand::Merge(command) => pdf::run_merge(command)
                .map(CompletedCommand::Diagnostics),
            PdfCommand::Split(command) => {
                split::run_split_command(command)
                    .map(CompletedCommand::Diagnostics)
            }
            PdfCommand::Rotate(command) => pdf::run_rotate(command)
                .map(CompletedCommand::Diagnostics),
            PdfCommand::Extract(command) => pdf::run_extract(command)
                .map(CompletedCommand::Diagnostics),
            PdfCommand::Compress(command) => pdf::run_compress(command)
                .map(CompletedCommand::Diagnostics),
        },
    }
}

fn emit_batch(diagnostics: &BatchDiagnostics) -> AppExitCode {
    let mut stderr = io::stderr().lock();
    let _ = diagnostics.write_to(&mut stderr);
    diagnostics.exit_code()
}

fn emit_media_report(
    report: &audio::MediaBatchReport,
) -> AppExitCode {
    let mut stderr = io::stderr().lock();
    let _ = report.write_to(&mut stderr);
    let _ = stderr.flush();

    if report.is_success() {
        AppExitCode::Success
    } else {
        std::process::exit(1);
    }
}

fn report_startup_error(error: StartupError) -> AppExitCode {
    let mut stderr = io::stderr().lock();
    let _ = write_startup_error(error, &mut stderr);
    error.exit_code()
}

fn write_stdout_document(text: &str) {
    let mut stdout = io::stdout().lock();

    let _ = stdout.write_all(text.as_bytes());

    if !text.ends_with('\n') {
        let _ = stdout.write_all(b"\n");
    }

    let _ = stdout.flush();
}

fn render_help<T: std::fmt::Debug>(page: &T) -> String {
    let key = format!("{:?}", page).to_ascii_lowercase();

    let body = if key.contains("merge") {
        r#"format-forge pdf merge

Usage:
  format-forge pdf merge <PDF1> <PDF2> [PDF...] -o <FILE>

Merges 2-64 regular PDF files in the order supplied. Repeated inputs are allowed.
The output file name must end in .pdf. Missing parent directories are created.

Options:
  -o, --output <FILE>  Required complete output PDF path
  -h, --help           Show this help

Example:
  format-forge pdf merge cover.pdf body.pdf -o document.pdf"#
    } else if key.contains("split") {
        r#"format-forge pdf split

Usage:
  format-forge pdf split <INPUT> -o <DIR> [-j <N>]

Splits every page into a new directory as page-0001.pdf, page-0002.pdf, and so on.
For a directory input, each source PDF becomes <name>.pdf.pages/.

Options:
  -o, --output <DIR>  Required output directory or batch output root
  -j, --jobs <N>      Parallel jobs, 1-8, default 2
  -h, --help          Show this help

Example:
  format-forge pdf split scan.pdf -o scan-pages"#
    } else if key.contains("rotate") {
        r#"format-forge pdf rotate

Usage:
  format-forge pdf rotate <INPUT> --angle <DEG> [--pages <LIST>] -o <PATH> [-j <N>]

Rotates selected pages clockwise. When --pages is omitted, all pages are rotated.

Options:
  --angle <DEG>       Required: 90, 180, or 270
  --pages <LIST>      Optional page selection list
  -o, --output <PATH> Required output file or batch output root
  -j, --jobs <N>      Parallel jobs, 1-8, default 2
  -h, --help          Show this help

Example:
  format-forge pdf rotate form.pdf --angle 90 --pages 1,3-5 -o rotated.pdf"#
    } else if key.contains("extract") {
        r#"format-forge pdf extract

Usage:
  format-forge pdf extract <INPUT> --pages <LIST> -o <PATH> [-j <N>]

Extracts the selected pages in the exact order listed.

Options:
  --pages <LIST>      Required page selection list
  -o, --output <PATH> Required output file or batch output root
  -j, --jobs <N>      Parallel jobs, 1-8, default 2
  -h, --help          Show this help

Example:
  format-forge pdf extract report.pdf --pages 1,4,7-9 -o selected.pdf"#
    } else if key.contains("compress") {
        r#"format-forge pdf compress

Usage:
  format-forge pdf compress <INPUT> -o <PATH> [-j <N>]

Rewrites a PDF as static pages and applies lossless compression.

Options:
  -o, --output <PATH> Required output file or batch output root
  -j, --jobs <N>      Parallel jobs, 1-8, default 2
  -h, --help          Show this help

Example:
  format-forge pdf compress large.pdf -o smaller.pdf"#
    } else if key.contains("audio") {
        r#"format-forge audio

Usage:
  format-forge audio <INPUT> --to <FMT> -o <PATH> [--bitrate <K>] [-j <N>]

Converts audio, or extracts the first audio stream from a supported video file.
Lossy audio is resampled to 48 kHz stereo; lossless output cannot restore lost data.

Options:
  --to <FMT>          Required target: mp3, wav, flac, ogg, m4a, aac, or opus
  --bitrate <K>       64, 96, 128, 160, 192, 256, or 320 kbit/s; default 128
  -o, --output <PATH> Required output file, or directory for batch input
  -j, --jobs <N>      Parallel jobs, 1-8, default 2
  -h, --help          Show this help

Example:
  format-forge audio recording.wav --to mp3 --bitrate 192 -o recording.mp3"#
    } else if key.contains("video") {
        r#"format-forge video

Usage:
  format-forge video <INPUT> --to <FMT> -o <PATH> [--mute] [-j <N>]

Converts video containers while preserving one audio track by default.

Options:
  --to <FMT>          Required target: mp4, mkv, webm, mov, or avi
  --mute              Remove all audio tracks
  -o, --output <PATH> Required output file, or directory for batch input
  -j, --jobs <N>      Parallel jobs, 1-8, default 2
  -h, --help          Show this help

Example:
  format-forge video clip.mov --to mp4 -o clip.mp4"#
    } else if key.contains("image") {
        r#"format-forge image

Usage:
  format-forge image <INPUT> --to <FMT> -o <PATH> [--resize <WxH>] [--quality <Q>] [-j <N>]

Converts still images. Resizing fits within the given box and never enlarges.

Options:
  --to <FMT>          Required target image format
  --resize <WxH>      Width x height limits, each 1-16384; default original size
  --quality <Q>       Quality 1-100 for JPEG (default 85) or AVIF (default 70)
  -o, --output <PATH> Required output file, or directory for batch input
  -j, --jobs <N>      Parallel jobs, 1-8, default 2
  -h, --help          Show this help

Example:
  format-forge image photo.png --to jpg --resize 1920x1080 --quality 90 -o photo.jpg"#
    } else if key.contains("pdf") {
        r#"format-forge pdf

Usage:
  format-forge pdf merge <PDF1> <PDF2> [PDF...] -o <FILE>
  format-forge pdf split <INPUT> -o <DIR> [-j <N>]
  format-forge pdf rotate <INPUT> --angle <DEG> [--pages <LIST>] -o <PATH> [-j <N>]
  format-forge pdf extract <INPUT> --pages <LIST> -o <PATH> [-j <N>]
  format-forge pdf compress <INPUT> -o <PATH> [-j <N>]

Subcommands:
  merge     Merge 2-64 PDFs in the supplied order
  split     Split each PDF into one file per page
  rotate    Rotate pages clockwise by 90, 180, or 270 degrees
  extract   Extract selected pages in the requested order
  compress  Apply lossless compression

Use "format-forge pdf <SUBCOMMAND> --help" for command details.

Example:
  format-forge pdf compress input.pdf -o compressed.pdf"#
    } else {
        r#"format-forge 0.1.0
Convert audio, video and images and edit PDFs offline.

Usage:
  format-forge audio <INPUT> --to <FMT> -o <PATH> [--bitrate <K>] [-j <N>]
  format-forge video <INPUT> --to <FMT> -o <PATH> [--mute] [-j <N>]
  format-forge image <INPUT> --to <FMT> -o <PATH> [--resize <WxH>] [--quality <Q>] [-j <N>]
  format-forge pdf merge <PDF1> <PDF2> [PDF...] -o <FILE>
  format-forge pdf split <INPUT> -o <DIR> [-j <N>]
  format-forge pdf rotate <INPUT> --angle <DEG> [--pages <LIST>] -o <PATH> [-j <N>]
  format-forge pdf extract <INPUT> --pages <LIST> -o <PATH> [-j <N>]
  format-forge pdf compress <INPUT> -o <PATH> [-j <N>]

Options:
  -h, --help       Show help for the current command
  -V, --version    Show version

Defaults:
  -j, --jobs 2 (1-8); --bitrate 128 kbit/s;
  JPEG --quality 85; AVIF --quality 70;
  --resize keeps the original size and never enlarges.

Examples:
  format-forge audio recording.wav --to mp3 -o recording.mp3
  format-forge image photo.png --to jpg --resize 1920x1080 -o photo.jpg
  format-forge pdf merge cover.pdf body.pdf -o document.pdf"#
    };

    let mut text = String::from(body);
    text.push_str(
        "\n\nExit codes:\n  0  Success, help, or version\n  1  One or more items were skipped or failed\n  2  Startup or argument error\n",
    );
    text
}

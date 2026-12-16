mod support;
#[path = "support/media.rs"]
mod media;

use std::collections::HashSet;
#[cfg(unix)]
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use media::{MediaGenerator, EXPECTED_FFMPEG_VERSION};
use support::{
    assert_dir_exists, assert_nonempty_file, execute, CommandResult, Workspace,
};

const ENGINE_GUIDANCE: &str =
    "Check temporary folder permissions and free space, then reinstall the matching release package.";

#[derive(Default, Debug)]
struct EngineObservation {
    engine_files: HashSet<PathBuf>,
    #[cfg(unix)]
    file_modes: HashMap<PathBuf, u32>,
    #[cfg(unix)]
    dir_modes: HashMap<PathBuf, u32>,
}

fn os(value: &str) -> OsString {
    OsString::from(value)
}

fn os_path(path: &Path) -> OsString {
    path.as_os_str().to_os_string()
}

fn configure_temp_environment(command: &mut Command, temp_root: &Path) {
    for key in ["TMPDIR", "TMP", "TEMP"] {
        command.env(key, temp_root);
    }
}

fn run_with_temp(
    workspace: &Workspace,
    temp_root: &Path,
    args: Vec<OsString>,
) -> CommandResult {
    let mut command = workspace.command(args);
    configure_temp_environment(&mut command, temp_root);
    execute(command)
}

fn run_with_temp_monitor(
    workspace: &Workspace,
    temp_root: &Path,
    args: Vec<OsString>,
) -> (CommandResult, EngineObservation) {
    let mut command = workspace.command(args);
    configure_temp_environment(&mut command, temp_root);

    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let monitor_root = temp_root.to_path_buf();

    let monitor = thread::spawn(move || {
        observe_engine(&monitor_root, stop_flag.as_ref())
    });

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            stop.store(true, Ordering::Release);
            let _ = monitor.join();
            panic!("failed to spawn format-forge: {error}");
        }
    };

    let output = match child.wait_with_output() {
        Ok(output) => output,
        Err(error) => {
            stop.store(true, Ordering::Release);
            let _ = monitor.join();
            panic!("failed to wait for format-forge: {error}");
        }
    };

    stop.store(true, Ordering::Release);
    let observation = monitor
        .join()
        .expect("engine monitor thread panicked");

    (CommandResult::from_output(output), observation)
}

fn observe_engine(root: &Path, stop: &AtomicBool) -> EngineObservation {
    let mut observation = EngineObservation::default();

    loop {
        scan_for_engine(root, 0, &mut observation);

        if stop.load(Ordering::Acquire) {
            break;
        }

        thread::sleep(Duration::from_millis(1));
    }

    scan_for_engine(root, 0, &mut observation);
    observation
}

fn scan_for_engine(dir: &Path, depth: usize, observation: &mut EngineObservation) {
    if depth > 4 {
        return;
    }

    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };

    for entry in entries.flatten() {
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(_) => continue,
        };

        let path = entry.path();

        if file_type.is_dir() {
            scan_for_engine(&path, depth + 1, observation);
            continue;
        }

        if !file_type.is_file() {
            continue;
        }

        let file_name = entry.file_name();
        let name = file_name.as_os_str();

        if name != OsStr::new("ffmpeg") && name != OsStr::new("ffmpeg.exe") {
            continue;
        }

        observation.engine_files.insert(path.clone());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            if let Ok(metadata) = fs::metadata(&path) {
                observation.file_modes.insert(
                    path.clone(),
                    metadata.permissions().mode() & 0o777,
                );
            }

            if let Some(parent) = path.parent() {
                if let Ok(metadata) = fs::metadata(parent) {
                    observation.dir_modes.insert(
                        parent.to_path_buf(),
                        metadata.permissions().mode() & 0o777,
                    );
                }
            }
        }
    }
}

#[cfg(unix)]
fn assert_engine_permissions(observation: &EngineObservation) {
    assert!(
        !observation.file_modes.is_empty(),
        "did not observe metadata for the extracted engine; files: {:?}",
        observation.engine_files
    );

    for (path, mode) in &observation.file_modes {
        assert_eq!(
            *mode,
            0o700,
            "extracted engine file {} has mode {:o}, expected 0700",
            path.display(),
            *mode
        );
    }

    assert!(
        !observation.dir_modes.is_empty(),
        "did not observe metadata for the private engine directory"
    );

    for (path, mode) in &observation.dir_modes {
        assert_eq!(
            *mode,
            0o700,
            "private engine directory {} has mode {:o}, expected 0700",
            path.display(),
            *mode
        );
    }
}

#[cfg(not(unix))]
fn assert_engine_permissions(_observation: &EngineObservation) {}

fn assert_clean_temp(root: &Path) {
    let deadline = Instant::now() + Duration::from_secs(3);

    loop {
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries,
            Err(error) => {
                panic!(
                    "failed to inspect temporary engine root {}: {error}",
                    root.display()
                );
            }
        };

        let leftovers: Vec<OsString> = entries
            .flatten()
            .map(|entry| entry.file_name())
            .collect();

        if leftovers.is_empty() {
            return;
        }

        if Instant::now() >= deadline {
            panic!(
                "temporary engine root {} was not cleaned; leftovers: {:?}",
                root.display(),
                leftovers
            );
        }

        thread::sleep(Duration::from_millis(10));
    }
}

fn write_silent_wav(path: &Path, seconds: u32) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("failed to create WAV parent directory");
    }

    let sample_rate = 48_000u32;
    let channels = 2u16;
    let frames = sample_rate * seconds;
    let data_len = frames * u32::from(channels) * 2;
    let byte_rate = sample_rate * u32::from(channels) * 2;
    let block_align = channels * 2;

    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&byte_rate.to_le_bytes());
    bytes.extend_from_slice(&block_align.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());

    assert_eq!(bytes.len(), 44);
    bytes.resize(44 + data_len as usize, 0);

    fs::write(path, bytes).expect("failed to write WAV fixture");
}

fn write_png(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("failed to create PNG parent directory");
    }

    let image = image::RgbaImage::from_pixel(
        16,
        16,
        image::Rgba([10, 20, 30, 255]),
    );
    image.save(path).expect("failed to write PNG fixture");
}

fn write_single_page_pdf(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("failed to create PDF parent directory");
    }

    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> /Contents 4 0 R >>".to_vec(),
        b"<< /Length 3 >>\nstream\nq Q\nendstream".to_vec(),
    ];

    let mut output = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());

    for (index, object) in objects.iter().enumerate() {
        offsets.push(output.len());
        output.extend(format!("{} 0 obj\n", index + 1).bytes());
        output.extend_from_slice(object);
        output.extend_from_slice(b"\nendobj\n");
    }

    let xref_offset = output.len();
    output.extend(format!("xref\n0 {}\n", objects.len() + 1).bytes());
    output.extend_from_slice(b"0000000000 65535 f \n");

    for offset in offsets {
        output.extend(format!("{offset:010} 00000 n \n").bytes());
    }

    output.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            objects.len() + 1
        )
        .bytes(),
    );

    fs::write(path, output).expect("failed to write PDF fixture");
}

#[cfg(unix)]
fn write_fake_tool(bin_dir: &Path, name: &str, marker_env: &str) {
    use std::os::unix::fs::PermissionsExt;

    let script_path = bin_dir.join(name);
    let script = format!(
        "#!/bin/sh\nif [ -n \"${0}\" ]; then printf invoked > \"${0}\"; fi\nexit 99\n",
        marker_env
    );

    fs::write(&script_path, script).expect("failed to write fake tool");
    let mut permissions = fs::metadata(&script_path)
        .expect("failed to inspect fake tool")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&script_path, permissions)
        .expect("failed to make fake tool executable");
}

#[cfg(windows)]
fn write_fake_tool(bin_dir: &Path, name: &str, marker_env: &str) {
    let script = format!(
        "@echo off\r\nif not \"%{0}%\"==\"\" echo invoked>\"%{0}%\"\r\nexit /b 99\r\n",
        marker_env
    );

    fs::write(bin_dir.join(format!("{name}.cmd")), &script)
        .expect("failed to write fake tool command script");
    fs::write(bin_dir.join(format!("{name}.bat")), &script)
        .expect("failed to write fake tool batch script");
    fs::write(bin_dir.join(format!("{name}.exe")), b"")
        .expect("failed to write fake tool executable placeholder");
}

fn path_with_prepended(dir: &Path) -> OsString {
    let mut entries = vec![dir.to_path_buf()];

    if let Some(existing) = std::env::var_os("PATH") {
        entries.extend(std::env::split_paths(&existing));
    }

    std::env::join_paths(entries).expect("failed to construct PATH")
}

#[test]
fn help_and_version_do_not_initialize_engine() {
    let workspace = Workspace::new();
    let invalid_temp = workspace.write("temp-is-file", b"not a directory").unwrap();

    let version_output =
        format!("format-forge {}\n", env!("CARGO_PKG_VERSION"));

    for flag in ["-V", "--version"] {
        let result = run_with_temp(
            &workspace,
            &invalid_temp,
            vec![os(flag)],
        );

        result
            .assert_success()
            .assert_stderr_empty();
        assert_eq!(
            result.stdout_utf8().expect("version output must be UTF-8"),
            version_output
        );
        result.assert_no_summary();
    }

    let help_cases = vec![
        vec!["-h"],
        vec!["--help"],
        vec!["audio", "--help"],
        vec!["video", "--help"],
        vec!["image", "--help"],
        vec!["pdf", "--help"],
        vec!["pdf", "merge", "--help"],
    ];

    for case in help_cases {
        let args: Vec<OsString> = case.iter().map(|value| os(value)).collect();
        let result = run_with_temp(&workspace, &invalid_temp, args);

        result
            .assert_success()
            .assert_stderr_empty();
        assert!(
            !result.stdout.is_empty(),
            "help output for {:?} must not be empty",
            case
        );
        result.assert_no_summary();
    }

    let root_help = run_with_temp(
        &workspace,
        &invalid_temp,
        vec![os("--help")],
    );
    let text = root_help.stdout_lossy();
    for expected in ["audio", "video", "image", "pdf"] {
        assert!(
            text.contains(expected),
            "root help must mention {expected}:\n{text}"
        );
    }

    assert!(fs::metadata(&invalid_temp).unwrap().is_file());
}

#[test]
fn empty_and_all_skipped_batches_do_not_initialize_engine() {
    let workspace = Workspace::new();
    let invalid_temp = workspace.write("temp-is-file", b"not a directory").unwrap();

    let empty_input = workspace.create_dir_all("empty-in").unwrap();
    let empty_output = workspace.path("empty-out");

    let empty_result = run_with_temp(
        &workspace,
        &invalid_temp,
        vec![
            os("audio"),
            os_path(&empty_input),
            os("--to"),
            os("mp3"),
            os("-o"),
            os_path(&empty_output),
            os("-j"),
            os("2"),
        ],
    );

    empty_result
        .assert_success()
        .assert_stdout_empty()
        .assert_summary(0, 0, 0, 0);
    assert_dir_exists(&empty_output);

    let skip_input = workspace.create_dir_all("skip-in").unwrap();
    workspace.write("skip-in/readme.txt", b"unsupported").unwrap();
    workspace
        .write("skip-in/song.wav", b"invalid audio that must not be decoded")
        .unwrap();
    workspace.write("skip-out/song.wav.mp3", b"old").unwrap();

    let skip_output = workspace.path("skip-out");

    let skip_result = run_with_temp(
        &workspace,
        &invalid_temp,
        vec![
            os("audio"),
            os_path(&skip_input),
            os("--to"),
            os("mp3"),
            os("-o"),
            os_path(&skip_output),
            os("-j"),
            os("2"),
        ],
    );

    skip_result
        .assert_exit_code(1)
        .assert_stdout_empty()
        .assert_summary(2, 0, 2, 0);

    let lines = skip_result.stderr_lines();
    assert_eq!(lines.len(), 3, "unexpected stderr:\n{}", skip_result.stderr_lossy());
    assert_eq!(lines[0], "SKIP UNSUPPORTED readme.txt");
    assert_eq!(lines[1], "SKIP EXISTS song.wav");
    assert_eq!(lines[2], "summary total=2 ok=0 skipped=2 failed=0");

    assert_eq!(
        fs::read(workspace.path("skip-out/song.wav.mp3")).unwrap(),
        b"old"
    );
}

#[test]
fn image_and_pdf_operations_do_not_initialize_engine() {
    let workspace = Workspace::new();
    let invalid_temp = workspace.write("temp-is-file", b"not a directory").unwrap();

    let png_input = workspace.path("image-in/photo.png");
    write_png(&png_input);
    let jpg_output = workspace.path("image-out/photo.jpg");

    let image_result = run_with_temp(
        &workspace,
        &invalid_temp,
        vec![
            os("image"),
            os_path(&png_input),
            os("--to"),
            os("jpg"),
            os("-o"),
            os_path(&jpg_output),
        ],
    );

    image_result
        .assert_success()
        .assert_stdout_empty()
        .assert_summary(1, 1, 0, 0);
    assert_nonempty_file(&jpg_output);

    let pdf_one = workspace.path("pdf-in/one.pdf");
    let pdf_two = workspace.path("pdf-in/two.pdf");
    write_single_page_pdf(&pdf_one);
    write_single_page_pdf(&pdf_two);

    let merged_pdf = workspace.path("pdf-out/merged.pdf");
    let merge_result = run_with_temp(
        &workspace,
        &invalid_temp,
        vec![
            os("pdf"),
            os("merge"),
            os_path(&pdf_one),
            os_path(&pdf_two),
            os("-o"),
            os_path(&merged_pdf),
        ],
    );

    merge_result
        .assert_success()
        .assert_stdout_empty()
        .assert_summary(1, 1, 0, 0);
    assert_nonempty_file(&merged_pdf);
    assert!(fs::read(&merged_pdf).unwrap().starts_with(b"%PDF-"));

    let compressed_pdf = workspace.path("pdf-out/compressed.pdf");
    let compress_result = run_with_temp(
        &workspace,
        &invalid_temp,
        vec![
            os("pdf"),
            os("compress"),
            os_path(&pdf_one),
            os("-o"),
            os_path(&compressed_pdf),
        ],
    );

    compress_result
        .assert_success()
        .assert_stdout_empty()
        .assert_summary(1, 1, 0, 0);
    assert_nonempty_file(&compressed_pdf);
    assert!(fs::read(&compressed_pdf).unwrap().starts_with(b"%PDF-"));

    assert!(fs::metadata(&invalid_temp).unwrap().is_file());
}

#[test]
fn embedded_engine_reports_fixed_version() {
    assert_eq!(EXPECTED_FFMPEG_VERSION, "8.1.2");

    let generator =
        MediaGenerator::new().expect("bundled engine must pass version verification");
    generator
        .verify_version()
        .expect("bundled engine must report the fixed FFmpeg version");
}

#[test]
fn batch_initializes_one_shared_engine_with_private_permissions_and_cleans_up() {
    let workspace = Workspace::new();
    let temp_root = workspace.create_dir_all("tmp-root").unwrap();
    let input_root = workspace.create_dir_all("in").unwrap();

    for index in 0..8 {
        write_silent_wav(
            &input_root.join(format!("song{index}.wav")),
            4,
        );
    }

    let output_root = workspace.path("out");

    let (result, observation) = run_with_temp_monitor(
        &workspace,
        &temp_root,
        vec![
            os("audio"),
            os_path(&input_root),
            os("--to"),
            os("opus"),
            os("-o"),
            os_path(&output_root),
            os("--bitrate"),
            os("320"),
            os("-j"),
            os("4"),
        ],
    );

    result
        .assert_success()
        .assert_stdout_empty()
        .assert_summary(8, 8, 0, 0);

    for index in 0..8 {
        assert_nonempty_file(
            &output_root.join(format!("song{index}.wav.opus")),
        );
    }

    assert_eq!(
        observation.engine_files.len(),
        1,
        "expected exactly one shared temporary engine, observed: {:?}",
        observation.engine_files
    );

    assert_engine_permissions(&observation);
    assert_clean_temp(&temp_root);
}

#[test]
fn engine_initialization_failure_marks_every_pending_item_and_keeps_skips() {
    let workspace = Workspace::new();
    let invalid_temp = workspace.write("temp-is-file", b"not a directory").unwrap();

    let input_root = workspace.create_dir_all("in").unwrap();
    write_silent_wav(&input_root.join("a.wav"), 1);
    write_silent_wav(&input_root.join("b.wav"), 1);
    fs::write(input_root.join("notes.txt"), b"unsupported").unwrap();

    let output_root = workspace.path("out");

    let result = run_with_temp(
        &workspace,
        &invalid_temp,
        vec![
            os("audio"),
            os_path(&input_root),
            os("--to"),
            os("mp3"),
            os("-o"),
            os_path(&output_root),
            os("-j"),
            os("2"),
        ],
    );

    result
        .assert_exit_code(1)
        .assert_stdout_empty()
        .assert_summary(3, 0, 1, 2);

    let lines = result.stderr_lines();
    assert_eq!(lines.len(), 4, "unexpected stderr:\n{}", result.stderr_lossy());

    assert!(
        lines[0].starts_with("FAIL ENGINE a.wav "),
        "unexpected first line: {:?}",
        lines[0]
    );
    assert!(
        lines[0].ends_with(ENGINE_GUIDANCE),
        "ENGINE line must end with the fixed guidance: {:?}",
        lines[0]
    );

    assert!(
        lines[1].starts_with("FAIL ENGINE b.wav "),
        "unexpected second line: {:?}",
        lines[1]
    );
    assert!(
        lines[1].ends_with(ENGINE_GUIDANCE),
        "ENGINE line must end with the fixed guidance: {:?}",
        lines[1]
    );

    assert_eq!(lines[2], "SKIP UNSUPPORTED notes.txt");
    assert_eq!(lines[3], "summary total=3 ok=0 skipped=1 failed=2");

    assert!(!output_root.join("a.wav.mp3").exists());
    assert!(!output_root.join("b.wav.mp3").exists());
}

#[test]
fn transcode_failure_cleans_up_temporary_engine() {
    let workspace = Workspace::new();
    let temp_root = workspace.create_dir_all("tmp-root").unwrap();

    let input = workspace.path("in/bad.wav");
    if let Some(parent) = input.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&input, b"this is not a valid wave file").unwrap();

    let output = workspace.path("out/bad.mp3");

    let (result, _observation) = run_with_temp_monitor(
        &workspace,
        &temp_root,
        vec![
            os("audio"),
            os_path(&input),
            os("--to"),
            os("mp3"),
            os("-o"),
            os_path(&output),
        ],
    );

    result
        .assert_exit_code(1)
        .assert_stdout_empty()
        .assert_summary(1, 0, 0, 1);

    let lines = result.stderr_lines();
    assert_eq!(lines.len(), 2, "unexpected stderr:\n{}", result.stderr_lossy());
    assert_eq!(lines[0], "FAIL TRANSCODE bad.wav");
    assert_eq!(lines[1], "summary total=1 ok=0 skipped=0 failed=1");

    assert!(!output.exists());
    assert_clean_temp(&temp_root);
}

#[test]
fn conversion_never_consults_ffmpeg_or_ffprobe_from_path() {
    let workspace = Workspace::new();
    let temp_root = workspace.create_dir_all("tmp-root").unwrap();

    let input = workspace.path("path-in/source.wav");
    write_silent_wav(&input, 1);

    let output = workspace.path("path-out/result.mp3");

    let fake_bin = workspace.create_dir_all("fake-bin").unwrap();
    write_fake_tool(&fake_bin, "ffmpeg", "FAKE_FFMPEG_MARKER");
    write_fake_tool(&fake_bin, "ffprobe", "FAKE_FFPROBE_MARKER");

    let ffmpeg_marker = workspace.path("ffmpeg-was-invoked");
    let ffprobe_marker = workspace.path("ffprobe-was-invoked");

    let mut command = workspace.command(vec![
        os("audio"),
        os_path(&input),
        os("--to"),
        os("mp3"),
        os("-o"),
        os_path(&output),
    ]);

    configure_temp_environment(&mut command, &temp_root);
    command
        .env("PATH", path_with_prepended(&fake_bin))
        .env("FAKE_FFMPEG_MARKER", &ffmpeg_marker)
        .env("FAKE_FFPROBE_MARKER", &ffprobe_marker);

    let result = execute(command);

    result
        .assert_success()
        .assert_stdout_empty()
        .assert_summary(1, 1, 0, 0);

    assert_nonempty_file(&output);
    assert!(
        !ffmpeg_marker.exists(),
        "format-forge consulted an ffmpeg executable from PATH"
    );
    assert!(
        !ffprobe_marker.exists(),
        "format-forge consulted an ffprobe executable from PATH"
    );

    assert_clean_temp(&temp_root);
}

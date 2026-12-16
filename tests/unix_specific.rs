#![cfg(unix)]

mod support;
#[path = "support/assets.rs"]
mod assets;

use std::ffi::{CString, OsStr, OsString};
use std::fs;
use std::os::raw::{c_char, c_int};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use support::{
    assert_nonempty_file, execute, symlink_dir, symlink_file, CommandResult, Workspace,
};

const ENGINE_GUIDANCE: &str = "Check temporary folder permissions and free space, then reinstall the matching release package.";

#[cfg(target_os = "macos")]
type NativeMode = u16;
#[cfg(not(target_os = "macos"))]
type NativeMode = u32;

unsafe extern "C" {
    fn mkfifo(pathname: *const c_char, mode: NativeMode) -> c_int;
    fn geteuid() -> u32;
}

fn create_fifo(path: &Path) {
    let raw = CString::new(path.as_os_str().as_bytes())
        .unwrap_or_else(|_| panic!("FIFO path contains NUL: {path:?}"));
    let result = unsafe { mkfifo(raw.as_ptr(), 0o600) };
    if result != 0 {
        panic!(
            "failed to create FIFO at {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        );
    }
}

fn running_as_root() -> bool {
    unsafe { geteuid() == 0 }
}

fn wav_silence(seconds: u32) -> Vec<u8> {
    const SAMPLE_RATE: u32 = 48_000;
    const CHANNELS: u16 = 2;
    const BITS_PER_SAMPLE: u16 = 16;

    let block_align = CHANNELS * (BITS_PER_SAMPLE / 8);
    let byte_rate = SAMPLE_RATE * u32::from(block_align);
    let data_len = SAMPLE_RATE * seconds * u32::from(CHANNELS) * 2;

    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36u32 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&CHANNELS.to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&BITS_PER_SAMPLE.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.resize(44 + data_len as usize, 0);
    wav
}

fn run_with_timeout(mut command: Command, timeout: Duration) -> CommandResult {
    let program = command.get_program().to_os_string();
    let mut child = command
        .spawn()
        .unwrap_or_else(|error| panic!("failed to spawn {program:?}: {error}"));
    let started = Instant::now();

    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("timed out after {timeout:?} waiting for {program:?}");
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("failed while waiting for {program:?}: {error}");
            }
        }
    }

    let output = child
        .wait_with_output()
        .unwrap_or_else(|error| panic!("failed to collect output from {program:?}: {error}"));
    CommandResult::from_output(output)
}

fn record_engine_temp_permissions(
    temp_root: &Path,
    saw_directory: &mut bool,
    saw_private_directory: &mut bool,
    saw_ffmpeg: &mut bool,
    saw_private_ffmpeg: &mut bool,
) {
    let entries = match fs::read_dir(temp_root) {
        Ok(entries) => entries,
        Err(_) => return,
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };

        if !metadata.is_dir() {
            continue;
        }

        *saw_directory = true;
        if metadata.permissions().mode() & 0o777 == 0o700 {
            *saw_private_directory = true;
        }

        let children = match fs::read_dir(&path) {
            Ok(children) => children,
            Err(_) => continue,
        };

        for child in children.flatten() {
            if child.file_name().as_os_str() != OsStr::new("ffmpeg") {
                continue;
            }

            let child_metadata = match fs::symlink_metadata(child.path()) {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };

            if !child_metadata.is_file() {
                continue;
            }

            *saw_ffmpeg = true;
            if child_metadata.permissions().mode() & 0o777 == 0o700 {
                *saw_private_ffmpeg = true;
            }
        }
    }
}

// APFS requires valid UTF-8 file names, so a non-UTF-8 path cannot
// be constructed on macOS; the premise of this test is Linux-only.
#[cfg(not(target_os = "macos"))]
#[test]
fn non_utf8_subpath_reports_path_failure_and_continues_batch() {
    let workspace = Workspace::new();
    workspace.create_dir_all("in").unwrap();
    workspace
        .write("in/top.png", assets::png_rgb8_bytes())
        .unwrap();

    let bad_component = OsString::from_vec(vec![b'b', b'a', b'd', b'-', 0xFF]);
    let bad_directory = workspace.path("in").join(&bad_component);
    fs::create_dir_all(&bad_directory).unwrap();
    fs::write(
        bad_directory.join("nested.png"),
        assets::png_rgb8_bytes(),
    )
    .unwrap();

    let result = workspace.run(["image", "in", "--to", "png", "-o", "out"]);

    result.assert_stdout_empty();
    result.assert_exit_code(1);
    result.assert_summary(2, 1, 0, 1);

    let expected = "FAIL PATH bad-\u{FFFD}/nested.png\nsummary total=2 ok=1 skipped=0 failed=1\n";
    assert_eq!(result.stderr_utf8().unwrap(), expected);

    assert_nonempty_file(&workspace.path("out/top.png.png"));
    assert!(!workspace.path("out").join(&bad_component).exists());
}

// APFS requires valid UTF-8 file names, so a non-UTF-8 path cannot
// be constructed on macOS; the premise of this test is Linux-only.
#[cfg(not(target_os = "macos"))]
#[test]
fn non_utf8_input_and_output_roots_are_startup_errors() {
    let workspace = Workspace::new();

    let bad_input_name = OsString::from_vec(b"root-\xfe".to_vec());
    let bad_input = workspace.root().join(&bad_input_name);
    fs::create_dir_all(&bad_input).unwrap();
    fs::write(bad_input.join("page.png"), assets::png_rgb8_bytes()).unwrap();

    let args: Vec<OsString> = vec![
        "image".into(),
        bad_input.into_os_string(),
        "--to".into(),
        "png".into(),
        "-o".into(),
        workspace.path("out-from-bad-input").into_os_string(),
    ];
    let result = workspace.run(args);
    result.assert_stdout_empty();
    result.assert_startup_error("INPUT");
    assert!(!workspace.path("out-from-bad-input").exists());

    let source = workspace
        .write("source.png", assets::png_rgb8_bytes())
        .unwrap();
    let bad_output_component = OsString::from_vec(b"dest-\xfd".to_vec());
    let bad_output = workspace
        .root()
        .join(&bad_output_component)
        .join("result.png");

    let args: Vec<OsString> = vec![
        "image".into(),
        source.into_os_string(),
        "--to".into(),
        "png".into(),
        "-o".into(),
        bad_output.into_os_string(),
    ];
    let result = workspace.run(args);
    result.assert_stdout_empty();
    result.assert_startup_error("OUTPUT");
    assert!(!workspace.root().join(&bad_output_component).exists());
}

#[test]
fn fifo_entries_are_skipped_as_special_and_single_fifo_is_rejected() {
    let workspace = Workspace::new();
    workspace.create_dir_all("in").unwrap();
    workspace
        .write("in/valid.png", assets::png_rgb8_bytes())
        .unwrap();

    let fifo = workspace.path("in/pipe.png");
    create_fifo(&fifo);

    let command = workspace.command(["image", "in", "--to", "png", "-o", "out"]);
    let result = run_with_timeout(command, Duration::from_secs(20));

    result.assert_stdout_empty();
    result.assert_exit_code(1);
    result.assert_summary(2, 1, 1, 0);
    assert_eq!(
        result.stderr_utf8().unwrap(),
        "SKIP SPECIAL pipe.png\nsummary total=2 ok=1 skipped=1 failed=0\n"
    );
    assert_nonempty_file(&workspace.path("out/valid.png.png"));
    assert!(!workspace.path("out/pipe.png.png").exists());

    let command = workspace.command(["image", "in/pipe.png", "--to", "png", "-o", "single.png"]);
    let result = run_with_timeout(command, Duration::from_secs(20));
    result.assert_stdout_empty();
    result.assert_startup_error("INPUT");
    assert!(!workspace.path("single.png").exists());
}

#[test]
fn symlink_entries_are_skipped_as_special_without_traversal() {
    let workspace = Workspace::new();
    workspace.create_dir_all("in").unwrap();
    workspace
        .write("in/ok.png", assets::png_rgb8_bytes())
        .unwrap();

    symlink_file(
        workspace.path("in/ok.png"),
        workspace.path("in/link.png"),
    )
    .unwrap();

    symlink_file(
        workspace.path("missing-target.png"),
        workspace.path("in/broken.png"),
    )
    .unwrap();

    workspace.create_dir_all("external").unwrap();
    workspace
        .write("external/nested.png", assets::png_rgb8_bytes())
        .unwrap();
    symlink_dir(
        workspace.path("external"),
        workspace.path("in/dir-link.png"),
    )
    .unwrap();

    let result = workspace.run(["image", "in", "--to", "png", "-o", "out"]);

    result.assert_stdout_empty();
    result.assert_exit_code(1);
    result.assert_summary(4, 1, 3, 0);
    assert_eq!(
        result.stderr_utf8().unwrap(),
        concat!(
            "SKIP SPECIAL broken.png\n",
            "SKIP SPECIAL dir-link.png\n",
            "SKIP SPECIAL link.png\n",
            "summary total=4 ok=1 skipped=3 failed=0\n",
        )
    );

    assert_nonempty_file(&workspace.path("out/ok.png.png"));
    assert!(!workspace.path("out/link.png.png").exists());
    assert!(!workspace.path("out/broken.png.png").exists());
    assert!(!workspace.path("out/dir-link.png").exists());
}

#[test]
fn symlink_input_root_and_symlinked_output_parent_are_startup_errors() {
    let workspace = Workspace::new();
    workspace
        .write("real.png", assets::png_rgb8_bytes())
        .unwrap();
    symlink_file(
        workspace.path("real.png"),
        workspace.path("input-link.png"),
    )
    .unwrap();

    let result = workspace.run([
        "image",
        "input-link.png",
        "--to",
        "png",
        "-o",
        "from-link.png",
    ]);
    result.assert_stdout_empty();
    result.assert_startup_error("INPUT");
    assert!(!workspace.path("from-link.png").exists());

    workspace
        .write("source.png", assets::png_rgb8_bytes())
        .unwrap();
    let real_output_directory = workspace.create_dir_all("real-out").unwrap();
    symlink_dir(
        &real_output_directory,
        workspace.path("out-link"),
    )
    .unwrap();

    let result = workspace.run([
        "image",
        "source.png",
        "--to",
        "png",
        "-o",
        "out-link/result.png",
    ]);
    result.assert_stdout_empty();
    result.assert_startup_error("OUTPUT");
    assert_eq!(fs::read_dir(&real_output_directory).unwrap().count(), 0);
}

#[test]
fn dangling_output_symlink_is_reported_as_exists() {
    let workspace = Workspace::new();
    workspace
        .write("source.png", assets::png_rgb8_bytes())
        .unwrap();

    let missing_target = workspace.path("missing-target.png");
    let output = workspace.path("target.png");
    symlink_file(&missing_target, &output).unwrap();

    let result = workspace.run(["image", "source.png", "--to", "png", "-o", "target.png"]);

    result.assert_stdout_empty();
    result.assert_exit_code(1);
    result.assert_summary(1, 0, 1, 0);
    assert_eq!(
        result.stderr_utf8().unwrap(),
        "SKIP EXISTS source.png\nsummary total=1 ok=0 skipped=1 failed=0\n"
    );
    assert!(fs::symlink_metadata(&output).is_ok());
    assert!(!output.exists());
    assert_eq!(fs::read_link(&output).unwrap(), missing_target);
}

#[test]
fn hard_linked_output_to_input_is_startup_output_error() {
    let workspace = Workspace::new();
    let source = workspace
        .write("source.png", assets::png_rgb8_bytes())
        .unwrap();
    let target = workspace.path("target.png");
    fs::hard_link(&source, &target).unwrap();

    let original = fs::read(&source).unwrap();
    let result = workspace.run(["image", "source.png", "--to", "png", "-o", "target.png"]);

    result.assert_stdout_empty();
    result.assert_startup_error("OUTPUT");
    assert_eq!(fs::read(&source).unwrap(), original);
    assert_eq!(fs::read(&target).unwrap(), original);
}

#[test]
fn engine_temp_directory_and_binary_have_private_permissions_and_are_removed() {
    let workspace = Workspace::new();
    workspace.create_dir_all("in").unwrap();
    workspace
        .write("in/sample.wav", wav_silence(5))
        .unwrap();

    let temporary_root = workspace.path("tmp-root");
    fs::create_dir_all(&temporary_root).unwrap();

    let mut command = workspace.command([
        "audio",
        "in/sample.wav",
        "--to",
        "mp3",
        "-o",
        "out.mp3",
    ]);
    command.env("TMPDIR", &temporary_root);

    let mut child = command.spawn().expect("failed to start audio conversion");
    let mut saw_directory = false;
    let mut saw_private_directory = false;
    let mut saw_ffmpeg = false;
    let mut saw_private_ffmpeg = false;
    let started = Instant::now();
    let timeout = Duration::from_secs(60);

    loop {
        record_engine_temp_permissions(
            &temporary_root,
            &mut saw_directory,
            &mut saw_private_directory,
            &mut saw_ffmpeg,
            &mut saw_private_ffmpeg,
        );

        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("timed out waiting for audio conversion");
                }
                thread::sleep(Duration::from_millis(1));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("failed while waiting for audio conversion: {error}");
            }
        }
    }

    let output = child
        .wait_with_output()
        .expect("failed to collect audio conversion output");
    let result = CommandResult::from_output(output);

    result.assert_stdout_empty();
    result.assert_success();
    result.assert_summary(1, 1, 0, 0);
    assert_eq!(
        result.stderr_utf8().unwrap(),
        "summary total=1 ok=1 skipped=0 failed=0\n"
    );

    assert!(
        saw_directory,
        "engine temporary directory was never observed under {}",
        temporary_root.display()
    );
    assert!(
        saw_private_directory,
        "engine temporary directory did not have mode 0700"
    );
    assert!(
        saw_ffmpeg,
        "embedded ffmpeg executable was never observed in the temporary directory"
    );
    assert!(
        saw_private_ffmpeg,
        "embedded ffmpeg executable did not have mode 0700"
    );

    assert_nonempty_file(&workspace.path("out.mp3"));

    let leftovers: Vec<_> = fs::read_dir(&temporary_root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert!(
        leftovers.is_empty(),
        "temporary engine artifacts were left behind: {leftovers:?}"
    );
}

#[test]
fn non_executable_temporary_area_reports_engine_and_preserves_skips() {
    let workspace = Workspace::new();
    workspace.create_dir_all("in").unwrap();
    workspace.write("in/a.wav", wav_silence(1)).unwrap();
    workspace.write("in/b.wav", wav_silence(1)).unwrap();
    workspace
        .write("in/readme.txt", b"not audio".as_slice())
        .unwrap();

    workspace.create_dir_all("out").unwrap();
    workspace
        .write("out/a.wav.mp3", b"old".as_slice())
        .unwrap();

    let blocked_temporary_root = workspace.path("blocked-tmp");
    let used_directory = !running_as_root();

    if used_directory {
        fs::create_dir_all(&blocked_temporary_root).unwrap();
        // 0o000, not 0o300: a write+execute directory still allows creating
        // files inside it, which let the engine staging succeed on
        // non-root CI runners. No permissions at all makes TMPDIR truly
        // unusable, matching the root branch's not-a-directory block.
        fs::set_permissions(
            &blocked_temporary_root,
            fs::Permissions::from_mode(0o000),
        )
        .unwrap();
    } else {
        fs::write(&blocked_temporary_root, b"not a directory".as_slice()).unwrap();
    }

    let mut command = workspace.command(["audio", "in", "--to", "mp3", "-o", "out"]);
    command.env("TMPDIR", &blocked_temporary_root);
    let result = execute(command);

    if used_directory {
        fs::set_permissions(
            &blocked_temporary_root,
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
    }

    result.assert_stdout_empty();
    result.assert_exit_code(1);
    result.assert_summary(3, 0, 2, 1);

    let lines = result.stderr_lines();
    assert_eq!(lines.len(), 4, "unexpected stderr:\n{}", result.stderr_lossy());
    assert_eq!(lines[0], "SKIP EXISTS a.wav");
    assert_eq!(
        lines[1],
        format!("FAIL ENGINE b.wav {ENGINE_GUIDANCE}")
    );
    assert_eq!(lines[2], "SKIP UNSUPPORTED readme.txt");
    assert_eq!(lines[3], "summary total=3 ok=0 skipped=2 failed=1");

    assert_eq!(
        workspace.read_bytes("out/a.wav.mp3").unwrap(),
        b"old".to_vec()
    );
    assert!(!workspace.exists("out/b.wav.mp3"));
}

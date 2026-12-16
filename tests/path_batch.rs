//! Integration tests for root validation, batching, path mapping, collisions,
//! and deterministic diagnostics.

mod support;

#[path = "support/assets.rs"]
mod assets;

use std::fs;

use support::{
    assert_dir_exists, assert_nonempty_file, hard_link, symlink_dir, symlink_file, CommandResult,
    Workspace,
};

#[track_caller]
fn assert_stderr_text(result: &CommandResult, expected: &str) {
    let actual = result
        .stderr_utf8()
        .unwrap_or_else(|error| panic!("stderr is not valid UTF-8: {error}"));
    assert_eq!(actual, expected);
}

#[test]
fn root_checks_reject_missing_input_and_invalid_outputs() {
    let ws = Workspace::new();

    let result = ws.run(["image", "missing.png", "--to", "png", "-o", "out.png"]);
    result.assert_startup_error("INPUT").assert_stdout_empty();
    assert!(!ws.exists("out.png"));

    ws.write("source.png", assets::png_rgb8_bytes()).unwrap();
    ws.create_dir("target.jpg").unwrap();
    let result = ws.run(["image", "source.png", "--to", "jpg", "-o", "target.jpg"]);
    result.assert_startup_error("OUTPUT").assert_stdout_empty();
    assert_dir_exists(&ws.path("target.jpg"));

    ws.write("batch/source.png", assets::png_rgb8_bytes()).unwrap();
    ws.write("batch-output", b"not a directory").unwrap();
    let result = ws.run(["image", "batch", "--to", "jpg", "-o", "batch-output"]);
    result.assert_startup_error("OUTPUT").assert_stdout_empty();
    assert_eq!(
        fs::read(ws.path("batch-output")).unwrap().as_slice(),
        b"not a directory".as_slice()
    );
}

#[test]
fn symlink_roots_are_rejected() {
    let ws = Workspace::new();

    ws.write("real/photo.png", assets::png_rgb8_bytes()).unwrap();
    let input_link = ws.path("input-link");
    if symlink_dir(ws.path("real"), &input_link).is_err() {
        return;
    }

    let result = ws.run(["image", "input-link", "--to", "jpg", "-o", "out"]);
    result.assert_startup_error("INPUT").assert_stdout_empty();
    assert!(!ws.exists("out"));

    ws.write("batch/photo.png", assets::png_rgb8_bytes()).unwrap();
    ws.create_dir("real-out").unwrap();
    let output_link = ws.path("out-link");
    if symlink_dir(ws.path("real-out"), &output_link).is_err() {
        return;
    }

    let result = ws.run(["image", "batch", "--to", "jpg", "-o", "out-link"]);
    result.assert_startup_error("OUTPUT").assert_stdout_empty();
    assert_eq!(fs::read_dir(ws.path("real-out")).unwrap().count(), 0);
}

#[test]
fn batch_output_overlap_is_rejected_using_real_and_normalized_paths() {
    let ws = Workspace::new();

    ws.write("data/photo.png", assets::png_rgb8_bytes()).unwrap();
    ws.write("outer/inner/photo.png", assets::png_rgb8_bytes())
        .unwrap();

    for (input, output) in [
        ("data", "data"),
        ("data", "data/out"),
        ("data", "data/../data/nested"),
        ("outer/inner", "outer"),
    ] {
        let result = ws.run(["image", input, "--to", "jpg", "-o", output]);
        result.assert_startup_error("OUTPUT").assert_stdout_empty();
    }

    assert!(!ws.exists("data/out"));
    assert!(!ws.exists("data/nested"));

    let alias_target = ws.path("alias-target");
    ws.write("alias-target/data/photo.png", assets::png_rgb8_bytes())
        .unwrap();
    let alias = ws.path("alias");
    if symlink_dir(&alias_target, &alias).is_ok() {
        let result = ws.run([
            "image",
            "alias-target/data",
            "--to",
            "jpg",
            "-o",
            "alias/data/out",
        ]);
        result.assert_startup_error("OUTPUT").assert_stdout_empty();
        assert!(!ws.exists("alias-target/data/out"));
    }
}

#[test]
fn hard_linked_and_identical_targets_are_rejected() {
    let ws = Workspace::new();

    let source_bytes = assets::png_rgb8_bytes();
    ws.write("photo.png", &source_bytes).unwrap();
    let source = ws.path("photo.png");
    let target = ws.path("photo.jpg");
    hard_link(&source, &target).unwrap();

    let result = ws.run(["image", "photo.png", "--to", "jpg", "-o", "photo.jpg"]);
    result.assert_startup_error("OUTPUT").assert_stdout_empty();
    assert_eq!(fs::read(&source).unwrap(), source_bytes);
    assert_eq!(fs::read(&target).unwrap(), source_bytes);

    let result = ws.run(["image", "photo.png", "--to", "png", "-o", "photo.png"]);
    result.assert_startup_error("OUTPUT").assert_stdout_empty();
    assert_eq!(fs::read(&source).unwrap(), source_bytes);
}

#[test]
fn hidden_files_and_directories_are_recursed() {
    let ws = Workspace::new();
    let png = assets::png_rgb8_bytes();

    ws.write("input/.dot.png", &png).unwrap();
    ws.write("input/.hidden/pic.PNG", &png).unwrap();
    ws.write("input/visible.png", &png).unwrap();
    ws.create_dir("input/empty").unwrap();

    let result = ws.run(["image", "input", "--to", "jpg", "-o", "out"]);
    result
        .assert_success()
        .assert_stdout_empty()
        .assert_summary(3, 3, 0, 0);

    assert_nonempty_file(&ws.path("out/.dot.png.jpg"));
    assert_nonempty_file(&ws.path("out/.hidden/pic.PNG.jpg"));
    assert_nonempty_file(&ws.path("out/visible.png.jpg"));
    assert!(!ws.exists("out/empty"));
}

#[test]
fn extension_filter_reports_unsupported_and_accepts_ascii_case() {
    let ws = Workspace::new();
    let png = assets::png_rgb8_bytes();

    ws.write("input/good.png", &png).unwrap();
    ws.write("input/ALSO.PNG", &png).unwrap();
    ws.write("input/omit.txt", b"ignored").unwrap();
    ws.write("input/NOEXT", b"ignored").unwrap();

    let result = ws.run(["image", "input", "--to", "jpg", "-o", "out"]);
    result
        .assert_exit_code(1)
        .assert_stdout_empty()
        .assert_summary(4, 2, 2, 0);

    assert_stderr_text(
        &result,
        concat!(
            "SKIP UNSUPPORTED NOEXT\n",
            "SKIP UNSUPPORTED omit.txt\n",
            "summary total=4 ok=2 skipped=2 failed=0\n",
        ),
    );

    assert_nonempty_file(&ws.path("out/ALSO.PNG.jpg"));
    assert_nonempty_file(&ws.path("out/good.png.jpg"));
    assert!(!ws.exists("out/omit.txt.jpg"));
    assert!(!ws.exists("out/NOEXT.jpg"));
}

#[test]
fn dangling_target_symlink_is_skipped_as_exists() {
    let ws = Workspace::new();

    ws.write("input/photo.png", assets::png_rgb8_bytes()).unwrap();
    ws.create_dir("out").unwrap();
    let target = ws.path("out/photo.png.jpg");
    let missing = ws.path("missing-target");
    if symlink_file(&missing, &target).is_err() {
        return;
    }

    let result = ws.run(["image", "input", "--to", "jpg", "-o", "out"]);
    result
        .assert_exit_code(1)
        .assert_stdout_empty()
        .assert_summary(1, 0, 1, 0);

    assert_stderr_text(
        &result,
        concat!(
            "SKIP EXISTS photo.png\n",
            "summary total=1 ok=0 skipped=1 failed=0\n",
        ),
    );

    let metadata = fs::symlink_metadata(&target).expect("dangling symlink should remain");
    assert!(metadata.file_type().is_symlink());
    assert!(!target.exists());
}

#[test]
fn case_insensitive_target_mapping_collisions_fail_together() {
    let ws = Workspace::new();
    let png = assets::png_rgb8_bytes();

    ws.write("input/a/Photo.png", &png).unwrap();
    ws.write("input/A/photo.png", &png).unwrap();

    // Filesystems that fold case cannot hold distinct source entries for this test.
    if fs::read_dir(ws.path("input")).unwrap().count() < 2 {
        return;
    }

    let result = ws.run(["image", "input", "--to", "jpg", "-o", "out"]);
    result
        .assert_exit_code(1)
        .assert_stdout_empty()
        .assert_summary(2, 0, 0, 2);

    assert_stderr_text(
        &result,
        concat!(
            "FAIL COLLISION A/photo.png\n",
            "FAIL COLLISION a/Photo.png\n",
            "summary total=2 ok=0 skipped=0 failed=2\n",
        ),
    );

    assert!(!ws.exists("out/A/photo.png.jpg"));
    assert!(!ws.exists("out/a/Photo.png.jpg"));
}

#[test]
fn file_target_occupying_parent_collides_with_child_target() {
    let ws = Workspace::new();
    let png = assets::png_rgb8_bytes();

    ws.write("input/foo.png", &png).unwrap();
    ws.write("input/foo.png.jpg/bar.png", &png).unwrap();

    let result = ws.run(["image", "input", "--to", "jpg", "-o", "out"]);
    result
        .assert_exit_code(1)
        .assert_stdout_empty()
        .assert_summary(2, 0, 0, 2);

    assert_stderr_text(
        &result,
        concat!(
            "FAIL COLLISION foo.png\n",
            "FAIL COLLISION foo.png.jpg/bar.png\n",
            "summary total=2 ok=0 skipped=0 failed=2\n",
        ),
    );

    assert!(!ws.exists("out/foo.png.jpg"));
}

#[test]
fn diagnostics_are_sorted_stably_regardless_of_parallel_completion() {
    let ws = Workspace::new();
    let png = assets::png_rgb8_bytes();
    let corrupt = assets::corrupt_png_bytes();

    ws.write("input/d/valid.png", &png).unwrap();
    ws.write("input/c/bad.png", &corrupt).unwrap();
    ws.write("input/b/valid.png", &png).unwrap();
    ws.write("input/b/existing.png", &png).unwrap();
    ws.write("input/a/bad.png", &corrupt).unwrap();
    ws.write("input/a/README", b"readme").unwrap();
    ws.write("out/b/existing.png.jpg", b"keep").unwrap();

    let result = ws.run([
        "image", "input", "--to", "jpg", "-o", "out", "-j", "8",
    ]);
    result
        .assert_exit_code(1)
        .assert_stdout_empty()
        .assert_summary(6, 2, 2, 2);

    assert_stderr_text(
        &result,
        concat!(
            "SKIP UNSUPPORTED a/README\n",
            "FAIL INVALID_IMAGE a/bad.png\n",
            "SKIP EXISTS b/existing.png\n",
            "FAIL INVALID_IMAGE c/bad.png\n",
            "summary total=6 ok=2 skipped=2 failed=2\n",
        ),
    );

    assert_nonempty_file(&ws.path("out/b/valid.png.jpg"));
    assert_nonempty_file(&ws.path("out/d/valid.png.jpg"));
    assert_eq!(
        fs::read(ws.path("out/b/existing.png.jpg")).unwrap().as_slice(),
        b"keep".as_slice()
    );
    assert!(!ws.exists("out/a/bad.png.jpg"));
    assert!(!ws.exists("out/c/bad.png.jpg"));
}

//! Atomic publication, temporary-file cleanup and concurrency behavior.

#[path = "support/mod.rs"]
mod support;

#[path = "support/assets.rs"]
mod assets;

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::thread;
use std::time::{Duration, Instant};

use image::{DynamicImage, GenericImageView, ImageFormat, Rgba, RgbaImage};

use support::{assert_nonempty_file, CommandResult, Workspace};

fn path_arg(path: &Path) -> OsString {
    path.as_os_str().to_os_string()
}

fn image_args(input: &Path, to: &str, output: &Path) -> Vec<OsString> {
    vec![
        OsString::from("image"),
        path_arg(input),
        OsString::from("--to"),
        OsString::from(to),
        OsString::from("-o"),
        path_arg(output),
    ]
}

fn split_args(input: &Path, output: &Path) -> Vec<OsString> {
    vec![
        OsString::from("pdf"),
        OsString::from("split"),
        path_arg(input),
        OsString::from("-o"),
        path_arg(output),
    ]
}

fn sorted_entry_names(dir: &Path) -> Vec<String> {
    let mut names = fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("failed to read directory {}: {error}", dir.display()))
        .map(|entry| {
            entry
                .unwrap_or_else(|error| {
                    panic!("failed to read entry in {}: {error}", dir.display())
                })
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect::<Vec<_>>();
    names.sort();
    names
}

#[track_caller]
fn assert_entries_eq(dir: &Path, expected: &[&str]) {
    let actual = sorted_entry_names(dir);
    let expected = expected
        .iter()
        .map(|name| (*name).to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        actual,
        expected,
        "unexpected directory entries in {}",
        dir.display()
    );
}

#[track_caller]
fn assert_stderr_has_prefix(result: &CommandResult, prefix: &str) {
    let stderr = result
        .stderr_utf8()
        .unwrap_or_else(|_| panic!("stderr is not UTF-8: {:?}", result.stderr_lossy()));
    assert!(
        stderr.lines().any(|line| line.starts_with(prefix)),
        "expected stderr line starting with {prefix:?}, got:\n{stderr}"
    );
}

#[track_caller]
fn create_new_file(path: &Path, contents: &[u8]) {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .unwrap_or_else(|error| panic!("failed to create {}: {error}", path.display()));
    file.write_all(contents)
        .unwrap_or_else(|error| panic!("failed to write {}: {error}", path.display()));
    file.sync_all()
        .unwrap_or_else(|error| panic!("failed to sync {}: {error}", path.display()));
}

#[track_caller]
fn wait_for_temp_entry(
    child: &mut Child,
    dir: &Path,
    final_target: &Path,
    timeout: Duration,
) -> PathBuf {
    let deadline = Instant::now() + timeout;

    loop {
        let entries = fs::read_dir(dir).unwrap_or_else(|error| {
            panic!("failed to inspect {} while waiting for temp entry: {error}", dir.display())
        });

        for entry in entries {
            let entry = entry.unwrap_or_else(|error| {
                panic!("failed to read entry in {}: {error}", dir.display())
            });
            let path = entry.path();

            if path == final_target {
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "final target {} appeared before a temporary entry could be observed",
                    final_target.display()
                );
            }

            return path;
        }

        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "timed out waiting for a temporary entry in {} for target {}",
                dir.display(),
                final_target.display()
            );
        }

        thread::sleep(Duration::from_millis(1));
    }
}

fn write_large_png(path: &Path) {
    let image = RgbaImage::from_pixel(4096, 4096, Rgba([17, 34, 51, 255]));
    let mut file = File::create(path)
        .unwrap_or_else(|error| panic!("failed to create {}: {error}", path.display()));
    DynamicImage::ImageRgba8(image)
        .write_to(&mut file, ImageFormat::Png)
        .unwrap_or_else(|error| panic!("failed to encode {}: {error}", path.display()));
    file.sync_all()
        .unwrap_or_else(|error| panic!("failed to sync {}: {error}", path.display()));
}

#[test]
fn image_success_publishes_cleanly_and_preserves_source() {
    let workspace = Workspace::new();
    let source_bytes = assets::png_rgba8_bytes();
    let source = workspace
        .write("in/photo.png", source_bytes.as_slice())
        .expect("failed to write source image");
    let output = workspace.path("nested/out/result.bmp");

    let result = workspace.run(image_args(&source, "bmp", &output));
    result
        .assert_exit_code(0)
        .assert_stdout_empty()
        .assert_summary(1, 1, 0, 0);

    assert_nonempty_file(&output);
    assert_eq!(
        fs::read(&source).expect("failed to reread source"),
        source_bytes,
        "successful conversion must not modify the source"
    );

    let decoded = image::open(&output)
        .unwrap_or_else(|error| panic!("failed to decode {}", output.display()));
    assert_eq!(decoded.dimensions(), (2, 2));

    assert_entries_eq(output.parent().unwrap(), &["result.bmp"]);
}

#[test]
fn image_invalid_input_leaves_no_temp_artifacts() {
    let workspace = Workspace::new();
    let source_bytes = assets::corrupt_png_bytes();
    let source = workspace
        .write("in/bad.png", source_bytes.as_slice())
        .expect("failed to write invalid image");
    workspace
        .create_dir_all("out")
        .expect("failed to create output directory");
    let output = workspace.path("out/bad.bmp");

    let result = workspace.run(image_args(&source, "bmp", &output));
    result
        .assert_exit_code(1)
        .assert_stdout_empty()
        .assert_summary(1, 0, 0, 1);
    assert_stderr_has_prefix(&result, "FAIL INVALID_IMAGE ");

    assert!(!output.exists(), "failed conversion must not publish output");
    assert_entries_eq(&workspace.path("out"), &[]);
    assert_eq!(
        fs::read(&source).expect("failed to reread source"),
        source_bytes
    );
}

#[test]
fn existing_target_is_skipped_and_left_untouched() {
    let workspace = Workspace::new();
    let source_bytes = assets::png_rgba8_bytes();
    let source = workspace
        .write("in/photo.png", source_bytes.as_slice())
        .expect("failed to write source image");
    workspace
        .create_dir_all("out")
        .expect("failed to create output directory");

    let output = workspace.path("out/photo.bmp");
    let old_target = b"pre-existing target bytes must remain unchanged";
    fs::write(&output, old_target).expect("failed to create old target");

    let result = workspace.run(image_args(&source, "bmp", &output));
    result
        .assert_exit_code(1)
        .assert_stdout_empty()
        .assert_summary(1, 0, 1, 0);
    assert_stderr_has_prefix(&result, "SKIP EXISTS ");

    assert_eq!(
        fs::read(&output).expect("failed to reread old target"),
        old_target
    );
    assert_entries_eq(&workspace.path("out"), &["photo.bmp"]);
    assert_eq!(
        fs::read(&source).expect("failed to reread source"),
        source_bytes
    );
}

#[test]
fn in_place_target_is_rejected_without_modifying_source() {
    let workspace = Workspace::new();
    let source_bytes = assets::png_rgba8_bytes();
    let source = workspace
        .write("photo.png", source_bytes.as_slice())
        .expect("failed to write source image");

    let result = workspace.run(image_args(&source, "png", &source));
    result
        .assert_stdout_empty()
        .assert_startup_error("OUTPUT");

    assert_eq!(
        fs::read(&source).expect("failed to reread source"),
        source_bytes
    );
    assert_entries_eq(workspace.root(), &["photo.png"]);
}

#[test]
fn publish_race_reports_exists_and_preserves_competing_target() {
    let workspace = Workspace::new();
    workspace
        .create_dir_all("in")
        .expect("failed to create input directory");
    workspace
        .create_dir_all("out")
        .expect("failed to create output directory");

    let input = workspace.path("in/large.png");
    write_large_png(&input);
    let source_bytes = fs::read(&input).expect("failed to read generated input");

    let target = workspace.path("out/result.bmp");
    let mut child = workspace
        .command(image_args(&input, "bmp", &target))
        .spawn()
        .expect("failed to spawn image conversion");

    let _temp_entry = wait_for_temp_entry(
        &mut child,
        &workspace.path("out"),
        &target,
        Duration::from_secs(60),
    );

    let sentinel = b"competing target created during publication";
    create_new_file(&target, sentinel);

    let result = CommandResult::from_output(
        child
            .wait_with_output()
            .expect("failed to wait for image conversion"),
    );
    result
        .assert_exit_code(1)
        .assert_stdout_empty()
        .assert_summary(1, 0, 1, 0);
    assert_stderr_has_prefix(&result, "SKIP EXISTS ");

    assert_eq!(
        fs::read(&target).expect("failed to read competing target"),
        sentinel,
        "publication must not overwrite a competing target"
    );
    assert_entries_eq(&workspace.path("out"), &["result.bmp"]);
    assert_eq!(
        fs::read(&input).expect("failed to reread source"),
        source_bytes
    );
}

#[test]
fn split_success_publishes_all_pages_and_cleans_temporaries() {
    let workspace = Workspace::new();
    let source_bytes = assets::pdf_basic_bytes(5);
    let source = workspace
        .write("in/document.pdf", source_bytes.as_slice())
        .expect("failed to write source PDF");
    workspace
        .create_dir_all("out")
        .expect("failed to create output directory");

    let output_dir = workspace.path("out/pages");
    let result = workspace.run(split_args(&source, &output_dir));
    result
        .assert_exit_code(0)
        .assert_stdout_empty()
        .assert_stdout_empty()
        .assert_summary(1, 1, 0, 0);

    assert_entries_eq(&workspace.path("out"), &["pages"]);
    assert_entries_eq(
        &output_dir,
        &[
            "page-0001.pdf",
            "page-0002.pdf",
            "page-0003.pdf",
            "page-0004.pdf",
            "page-0005.pdf",
        ],
    );

    for index in 1..=5 {
        let page_path = output_dir.join(format!("page-{index:04}.pdf"));
        assert_nonempty_file(&page_path);
        let document = lopdf::Document::load(&page_path)
            .unwrap_or_else(|error| panic!("failed to reload {}: {error}", page_path.display()));
        assert_eq!(document.get_pages().len(), 1);
    }

    assert_eq!(
        fs::read(&source).expect("failed to reread source"),
        source_bytes
    );
}

#[test]
fn split_invalid_document_does_not_publish_partial_directory() {
    let workspace = Workspace::new();
    let source_bytes = assets::pdf_cyclic_page_tree_bytes();
    let source = workspace
        .write("in/bad.pdf", source_bytes.as_slice())
        .expect("failed to write invalid PDF");
    workspace
        .create_dir_all("out")
        .expect("failed to create output directory");

    let output_dir = workspace.path("out/pages");
    let result = workspace.run(split_args(&source, &output_dir));
    result
        .assert_exit_code(1)
        .assert_stdout_empty()
        .assert_summary(1, 0, 0, 1);
    assert_stderr_has_prefix(&result, "FAIL INVALID_PDF ");

    assert!(
        !output_dir.exists(),
        "failed split must not leave a partially published directory"
    );
    assert_entries_eq(&workspace.path("out"), &[]);
    assert_eq!(
        fs::read(&source).expect("failed to reread source"),
        source_bytes
    );
}

#[test]
fn split_publish_race_preserves_foreign_file_and_cleans_staged_pages() {
    let workspace = Workspace::new();
    let source_bytes = assets::pdf_many_pages_bytes(200);
    let source = workspace
        .write("in/many.pdf", source_bytes.as_slice())
        .expect("failed to write source PDF");
    workspace
        .create_dir_all("out")
        .expect("failed to create output directory");

    let output_dir = workspace.path("out/pages");
    let mut child = workspace
        .command(split_args(&source, &output_dir))
        .spawn()
        .expect("failed to spawn PDF split");

    let _temp_entry = wait_for_temp_entry(
        &mut child,
        &workspace.path("out"),
        &output_dir,
        Duration::from_secs(60),
    );

    fs::create_dir(&output_dir).unwrap_or_else(|error| {
        panic!(
            "failed to create competing final directory {}: {error}",
            output_dir.display()
        )
    });
    let foreign_file = output_dir.join("keep.txt");
    let foreign_bytes = b"foreign file that cleanup must not delete";
    create_new_file(&foreign_file, foreign_bytes);

    let result = CommandResult::from_output(
        child
            .wait_with_output()
            .expect("failed to wait for PDF split"),
    );
    result
        .assert_exit_code(1)
        .assert_stdout_empty()
        .assert_summary(1, 0, 1, 0);
    assert_stderr_has_prefix(&result, "SKIP EXISTS ");

    assert_entries_eq(&workspace.path("out"), &["pages"]);
    assert_entries_eq(&output_dir, &["keep.txt"]);
    assert_eq!(
        fs::read(&foreign_file).expect("failed to read foreign file"),
        foreign_bytes,
        "cleanup must preserve files not created by this run"
    );
    assert_eq!(
        fs::read(&source).expect("failed to reread source"),
        source_bytes
    );
}

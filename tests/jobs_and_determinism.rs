//! Tests for worker-pool configuration, source-level task dispatch and
//! deterministic diagnostics.

mod support;

#[path = "support/assets.rs"]
mod assets;

use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::Path;

use support::{assert_dir_exists, assert_nonempty_file, Workspace};

fn os(value: impl AsRef<OsStr>) -> OsString {
    value.as_ref().to_os_string()
}

fn image_args(input: &Path, output: &Path, jobs: &str) -> Vec<OsString> {
    vec![
        os("image"),
        os(input.as_os_str()),
        os("--to"),
        os("png"),
        os("-o"),
        os(output.as_os_str()),
        os("-j"),
        os(jobs),
    ]
}

fn split_args(input: &Path, output: &Path, jobs: usize) -> Vec<OsString> {
    let jobs = jobs.to_string();
    vec![
        os("pdf"),
        os("split"),
        os(input.as_os_str()),
        os("-o"),
        os(output.as_os_str()),
        os("-j"),
        os(jobs.as_str()),
    ]
}

#[test]
fn pool_sizes_one_through_eight_are_accepted_for_source_batch() {
    let workspace = Workspace::new();
    let input = workspace.path("input");

    for index in 1..=8 {
        let relative = format!("input/sample-{index}.png");
        workspace
            .write(relative.as_str(), assets::png_rgb8_bytes())
            .unwrap();
    }

    for jobs in 1..=8 {
        let output_name = format!("out-{jobs}");
        let output = workspace.path(output_name.as_str());
        let jobs_text = jobs.to_string();

        let result = workspace.run(image_args(&input, &output, &jobs_text));
        result
            .assert_success()
            .assert_stdout_empty()
            .assert_summary(8, 8, 0, 0);

        for index in 1..=8 {
            let file_name = format!("sample-{index}.png.png");
            assert_nonempty_file(&output.join(file_name.as_str()));
        }
    }
}

#[test]
fn jobs_outside_one_to_eight_are_startup_errors() {
    let workspace = Workspace::new();
    workspace
        .write("input/sample.png", assets::png_rgb8_bytes())
        .unwrap();
    let input = workspace.path("input");

    for invalid in ["0", "9"] {
        let output_name = format!("out-{invalid}");
        let output = workspace.path(output_name.as_str());

        let result = workspace.run(image_args(&input, &output, invalid));
        result
            .assert_startup_error("ARGS")
            .assert_stdout_empty();

        assert!(
            !output.exists(),
            "startup error must not create output root {}",
            output.display()
        );
    }
}

#[test]
fn diagnostics_are_identical_for_sequential_and_parallel_completion_orders() {
    let workspace = Workspace::new();

    workspace
        .write("input/bad-a.png", assets::corrupt_png_bytes())
        .unwrap();
    workspace
        .write("input/bad-z.png", assets::corrupt_png_bytes())
        .unwrap();
    workspace
        .write("input/ok.png", assets::png_rgb8_bytes())
        .unwrap();
    workspace
        .write("input/taken.png", assets::png_rgb8_bytes())
        .unwrap();
    workspace
        .write("input/readme.txt", b"unsupported fixture\n".as_slice())
        .unwrap();

    let out_j1 = workspace.path("out-j1");
    let out_j8 = workspace.path("out-j8");

    for output in [&out_j1, &out_j8] {
        workspace
            .write(
                output
                    .strip_prefix(workspace.root())
                    .unwrap()
                    .join("taken.png.png")
                    .to_str()
                    .expect("test paths are UTF-8"),
                b"occupied".as_slice(),
            )
            .unwrap();
    }

    let input = workspace.path("input");

    // With one worker, items complete in dispatch order. With eight workers,
    // fast failures and preflight skips can complete in a different order.
    // The emitted diagnostics must nevertheless be byte-for-byte identical.
    let sequential = workspace.run(image_args(&input, &out_j1, "1"));
    let parallel = workspace.run(image_args(&input, &out_j8, "8"));

    sequential.assert_exit_code(1).assert_stdout_empty();
    parallel.assert_exit_code(1).assert_stdout_empty();

    let expected = concat!(
        "FAIL INVALID_IMAGE bad-a.png\n",
        "FAIL INVALID_IMAGE bad-z.png\n",
        "SKIP UNSUPPORTED readme.txt\n",
        "SKIP EXISTS taken.png\n",
        "summary total=5 ok=1 skipped=2 failed=2\n",
    );

    assert_eq!(
        sequential.stderr_utf8().expect("stderr must be UTF-8"),
        expected,
        "unexpected diagnostics with -j 1"
    );
    assert_eq!(
        parallel.stderr_utf8().expect("stderr must be UTF-8"),
        expected,
        "unexpected diagnostics with -j 8"
    );
    assert_eq!(
        sequential.stderr_bytes(),
        parallel.stderr_bytes(),
        "diagnostic bytes must not depend on worker completion order"
    );

    for output in [&out_j1, &out_j8] {
        assert_nonempty_file(&output.join("ok.png.png"));
        assert!(!output.join("bad-a.png.png").exists());
        assert!(!output.join("bad-z.png.png").exists());
        assert_eq!(
            fs::read_to_string(output.join("taken.png.png")).unwrap(),
            "occupied"
        );
    }
}

#[test]
fn split_of_one_multipage_file_counts_as_one_source_task() {
    let workspace = Workspace::new();
    workspace
        .write("single/source.pdf", assets::pdf_basic_bytes(5))
        .unwrap();

    let input = workspace.path("single/source.pdf");
    let output = workspace.path("single-pages");

    let result = workspace.run(split_args(&input, &output, 8));
    result
        .assert_success()
        .assert_stdout_empty()
        .assert_summary(1, 1, 0, 0);

    assert_dir_exists(&output);
    for page in 1..=5 {
        let file_name = format!("page-{page:04}.pdf");
        assert_nonempty_file(&output.join(file_name.as_str()));
    }
}

#[test]
fn split_batch_dispatches_one_task_per_source_file_with_eight_workers() {
    let workspace = Workspace::new();

    for index in 1..=8usize {
        let pages = (index % 3) + 1;
        let relative = format!("batch/source-{index}.pdf");
        workspace
            .write(relative.as_str(), assets::pdf_basic_bytes(pages))
            .unwrap();
    }

    let input = workspace.path("batch");
    let output = workspace.path("batch-pages");

    let result = workspace.run(split_args(&input, &output, 8));
    result
        .assert_success()
        .assert_stdout_empty()
        .assert_summary(8, 8, 0, 0);

    for index in 1..=8usize {
        let pages = (index % 3) + 1;
        let directory_name = format!("source-{index}.pdf.pages");
        let pages_dir = output.join(directory_name.as_str());
        assert_dir_exists(&pages_dir);

        for page in 1..=pages {
            let file_name = format!("page-{page:04}.pdf");
            assert_nonempty_file(&pages_dir.join(file_name.as_str()));
        }
    }
}

#[test]
fn pdf_merge_rejects_jobs_options() {
    let workspace = Workspace::new();
    let pdf = assets::pdf_basic_bytes(1);

    workspace.write("first.pdf", pdf.as_slice()).unwrap();
    workspace.write("second.pdf", pdf.as_slice()).unwrap();

    let first = workspace.path("first.pdf");
    let second = workspace.path("second.pdf");

    for (index, flag) in ["-j", "--jobs"].into_iter().enumerate() {
        let output_name = format!("merged-{index}.pdf");
        let output = workspace.path(output_name.as_str());

        let args = vec![
            os("pdf"),
            os("merge"),
            os(first.as_os_str()),
            os(second.as_os_str()),
            os("-o"),
            os(output.as_os_str()),
            os(flag),
            os("2"),
        ];

        let result = workspace.run(args);
        result
            .assert_startup_error("ARGS")
            .assert_stdout_empty();

        assert!(
            !output.exists(),
            "merge with {flag} must not create {}",
            output.display()
        );
    }
}

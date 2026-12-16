#![cfg(windows)]
//! Windows-specific integration tests.
//!
//! Covers directory junctions and reparse points, UNC and device-namespace
//! rejection, hard-link identity checks, reserved device names, and
//! case-insensitive existing-target behavior.

mod support;

#[path = "support/assets.rs"]
mod assets;

use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use assets::png_rgb8_bytes;
use support::{assert_dir_exists, assert_nonempty_file, hard_link, Workspace};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

fn image_to_bmp_args<I, O>(input: I, output: O) -> Vec<OsString>
where
    I: AsRef<OsStr>,
    O: AsRef<OsStr>,
{
    vec![
        OsString::from("image"),
        input.as_ref().to_os_string(),
        OsString::from("--to"),
        OsString::from("bmp"),
        OsString::from("-o"),
        output.as_ref().to_os_string(),
    ]
}

fn write_png(workspace: &Workspace, relative: &str) -> PathBuf {
    workspace
        .write(relative, png_rgb8_bytes())
        .unwrap_or_else(|error| panic!("failed to write PNG fixture {relative:?}: {error}"))
}

fn create_directory_junction(link: &Path, target: &Path) {
    assert!(
        !link.exists(),
        "junction path already exists: {}",
        link.display()
    );
    assert!(
        target.is_dir(),
        "junction target is not a directory: {}",
        target.display()
    );

    // PowerShell's New-Item creates the junction directly; the
    // previous cmd.exe `mklink /J` invocation mis-parsed the command
    // line for links nested inside a subdirectory ("Invalid switch")
    // when the tests run under the MSYS2 shell environment.
    let command = format!(
        "New-Item -ItemType Junction -Path '{}' -Target '{}'",
        link.display(),
        target.display()
    );
    let output = Command::new("powershell.exe")
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-Command")
        .arg(command)
        .output()
        .expect("failed to execute powershell.exe for New-Item -ItemType Junction");

    assert!(
        output.status.success(),
        "New-Item -ItemType Junction failed for {} -> {}\nstatus: {:?}\nstdout:\n{}\nstderr:\n{}",
        link.display(),
        target.display(),
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let metadata = fs::symlink_metadata(link).unwrap_or_else(|error| {
        panic!(
            "failed to inspect created junction {}: {error}",
            link.display()
        )
    });
    assert_ne!(
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT,
        0,
        "created path is not a reparse point: {}",
        link.display()
    );
}

fn remove_directory_junction(link: &Path) {
    if let Ok(metadata) = fs::symlink_metadata(link) {
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            let _ = fs::remove_dir(link);
        }
    }
}

#[test]
fn junction_as_input_root_is_rejected_with_input_error() {
    let workspace = Workspace::new();
    write_png(&workspace, "real-input/picture.png");

    let link = workspace.path("input-link");
    create_directory_junction(&link, &workspace.path("real-input"));

    let result = workspace.run(image_to_bmp_args(link.as_path(), Path::new("out")));
    result.assert_startup_error("INPUT");
    assert!(
        !workspace.exists("out"),
        "output root must not be created after an input-root rejection"
    );

    remove_directory_junction(&link);
}

#[test]
fn junction_inside_input_directory_is_skipped_as_special() {
    let workspace = Workspace::new();
    write_png(&workspace, "input/regular.png");
    write_png(&workspace, "linked-target/hidden.png");

    let link = workspace.path("input/linked.png");
    create_directory_junction(&link, &workspace.path("linked-target"));

    let result = workspace.run(image_to_bmp_args(
        Path::new("input"),
        Path::new("output"),
    ));
    result
        .assert_exit_code(1)
        .assert_stdout_empty()
        .assert_summary(2, 1, 1, 0);

    let lines = result.stderr_lines();
    assert_eq!(
        lines.len(),
        2,
        "unexpected stderr:\n{}",
        result.stderr_lossy()
    );
    assert_eq!(lines[0], "SKIP SPECIAL linked.png");

    assert!(
        !workspace.exists("output/linked.png"),
        "junction entry must not become an output directory"
    );
    assert!(
        !workspace.exists("output/linked.png/hidden.png.bmp"),
        "junction target must not be traversed"
    );
    assert_nonempty_file(&workspace.path("output/regular.png.bmp"));

    remove_directory_junction(&link);
}

#[test]
fn output_parent_through_junction_is_rejected_with_output_error() {
    let workspace = Workspace::new();
    let source = write_png(&workspace, "source.png");
    workspace.create_dir_all("real-output").unwrap();

    let link = workspace.path("output-link");
    create_directory_junction(&link, &workspace.path("real-output"));

    let target = link.join("converted.bmp");
    let result = workspace.run(image_to_bmp_args(source.as_path(), target.as_path()));
    result.assert_startup_error("OUTPUT");

    assert!(!workspace.exists("real-output/converted.bmp"));
    assert_eq!(
        fs::read_dir(workspace.path("real-output"))
            .unwrap()
            .count(),
        0,
        "nothing may be written through the junction"
    );

    remove_directory_junction(&link);
}

#[test]
fn unc_and_device_namespace_paths_are_rejected() {
    let workspace = Workspace::new();
    let local_input = write_png(&workspace, "local.png");
    let local_output = workspace.path("local.bmp");

    let unc_input =
        OsString::from(r"\\localhost\format-forge-missing-share\photo.png");
    workspace
        .run(image_to_bmp_args(unc_input, local_output.as_path()))
        .assert_startup_error("INPUT");

    let unc_output =
        OsString::from(r"\\localhost\format-forge-missing-share\result.bmp");
    workspace
        .run(image_to_bmp_args(local_input.as_path(), unc_output))
        .assert_startup_error("OUTPUT");

    let device_input = OsString::from(r"\\.\NUL.png");
    workspace
        .run(image_to_bmp_args(device_input, local_output.as_path()))
        .assert_startup_error("INPUT");

    let device_output = OsString::from(r"\\.\NUL.bmp");
    workspace
        .run(image_to_bmp_args(local_input.as_path(), device_output))
        .assert_startup_error("OUTPUT");

    assert!(
        !local_output.exists(),
        "rejected UNC/device invocations must not create a local output"
    );
}

#[test]
fn hard_linked_single_output_is_rejected_as_same_file() {
    let workspace = Workspace::new();
    let source = write_png(&workspace, "source.png");
    let alias = workspace.path("alias.bmp");
    hard_link(&source, &alias).expect("failed to create hard link for output alias");

    let original_contents = fs::read(&source).unwrap();

    let result = workspace.run(image_to_bmp_args(
        Path::new("source.png"),
        Path::new("alias.bmp"),
    ));
    result.assert_startup_error("OUTPUT");

    assert_eq!(fs::read(&source).unwrap(), original_contents);
    assert_eq!(fs::read(&alias).unwrap(), original_contents);
}

#[test]
fn reserved_windows_device_names_are_rejected_for_outputs() {
    let workspace = Workspace::new();
    write_png(&workspace, "source.png");

    let reserved_names = [
        "CON.bmp",
        "PRN.bmp",
        "AUX.bmp",
        "NUL.bmp",
        "COM1.bmp",
        "COM9.bmp",
        "LPT1.bmp",
        "LPT9.bmp",
        "con.bmp",
        "CoM5.BmP",
    ];

    for name in reserved_names {
        let output = workspace.path(name);
        workspace
            .run(image_to_bmp_args(Path::new("source.png"), output.as_path()))
            .assert_startup_error("OUTPUT");
    }

    let nested_output = workspace.path("aux").join("result.bmp");
    workspace
        .run(image_to_bmp_args(
            Path::new("source.png"),
            nested_output.as_path(),
        ))
        .assert_startup_error("OUTPUT");
}

#[test]
fn batch_existing_target_is_detected_case_insensitively() {
    let workspace = Workspace::new();
    write_png(&workspace, "input/Photo.PNG");

    let marker = b"existing batch target marker".to_vec();
    workspace
        .write("output/photo.png.BMP", marker.as_slice())
        .unwrap();

    let result = workspace.run(image_to_bmp_args(
        Path::new("input"),
        Path::new("output"),
    ));
    result
        .assert_exit_code(1)
        .assert_stdout_empty()
        .assert_summary(1, 0, 1, 0);

    let lines = result.stderr_lines();
    assert_eq!(
        lines,
        vec![
            "SKIP EXISTS Photo.PNG",
            "summary total=1 ok=0 skipped=1 failed=0",
        ],
        "unexpected stderr:\n{}",
        result.stderr_lossy()
    );

    assert_eq!(
        workspace.read_bytes("output/photo.png.BMP").unwrap(),
        marker
    );
    assert_eq!(
        fs::read_dir(workspace.path("output")).unwrap().count(),
        1,
        "skipping an existing target must not leave temporary files"
    );
}

#[test]
fn single_existing_target_is_detected_case_insensitively() {
    let workspace = Workspace::new();
    write_png(&workspace, "source/Photo.PNG");

    let marker = b"existing single target marker".to_vec();
    workspace
        .write("output/result.bmp", marker.as_slice())
        .unwrap();

    let output = workspace.path("output/RESULT.BMP");
    let result = workspace.run(image_to_bmp_args(
        Path::new("source/Photo.PNG"),
        output.as_path(),
    ));
    result
        .assert_exit_code(1)
        .assert_stdout_empty()
        .assert_summary(1, 0, 1, 0);

    let lines = result.stderr_lines();
    assert_eq!(
        lines,
        vec![
            "SKIP EXISTS Photo.PNG",
            "summary total=1 ok=0 skipped=1 failed=0",
        ],
        "unexpected stderr:\n{}",
        result.stderr_lossy()
    );

    assert_eq!(
        workspace.read_bytes("output/result.bmp").unwrap(),
        marker
    );
    assert_eq!(
        fs::read_dir(workspace.path("output")).unwrap().count(),
        1,
        "skipping an existing target must not create another file"
    );
}

#[test]
fn existing_directory_at_single_output_is_rejected_case_insensitively() {
    let workspace = Workspace::new();
    write_png(&workspace, "source.png");
    workspace.create_dir_all("output/RESULT.BMP").unwrap();

    let output = workspace.path("output/result.bmp");
    let result = workspace.run(image_to_bmp_args(
        Path::new("source.png"),
        output.as_path(),
    ));
    result.assert_startup_error("OUTPUT");

    assert_dir_exists(&workspace.path("output/RESULT.BMP"));
}

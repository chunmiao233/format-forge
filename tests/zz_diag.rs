//! TEMPORARY macOS diagnostic: reports the raw io errors hidden behind
//! ReasonCode::Io in the staging path. Always fails with a report.

use std::fmt::Write as _;
use std::path::PathBuf;

use format_forge::platform;
use format_forge::staging::{SplitStaging, StagedFile};

fn err_text(result: &std::io::Result<impl Sized>) -> String {
    match result {
        Ok(_) => "Ok".to_owned(),
        Err(error) => format!(
            "Err kind={:?} raw_os={:?} display={error}",
            error.kind(),
            error.raw_os_error()
        ),
    }
}

#[test]
fn zz_diag_report() {
    let mut report = String::new();
    let dir = tempfile::tempdir().expect("tempdir");
    let root: PathBuf = dir.path().to_path_buf();
    let _ = writeln!(report, "tempdir = {}", root.display());
    let _ = writeln!(
        report,
        "TMPDIR env = {:?}",
        std::env::var_os("TMPDIR")
    );
    let _ = writeln!(
        report,
        "canonicalize(/var) = {:?}",
        std::fs::canonicalize("/var").map(|p| p.display().to_string())
    );

    // Walk components like find_link_component does.
    let mut current = PathBuf::new();
    for component in root.components() {
        current.push(component.as_os_str());
        match std::fs::symlink_metadata(&current) {
            Ok(md) => {
                let _ = writeln!(
                    report,
                    "component {} -> symlink={} dir={} file={}",
                    current.display(),
                    md.file_type().is_symlink(),
                    md.is_dir(),
                    md.is_file()
                );
            }
            Err(error) => {
                let _ = writeln!(
                    report,
                    "component {} -> metadata Err {error:?}",
                    current.display()
                );
            }
        }
    }

    let _ = writeln!(
        report,
        "find_link_component(root) = {:?}",
        platform::find_link_component(&root)
            .map(|opt| opt.map(|p| p.display().to_string()))
    );

    let nested_parent = root.join("nested");
    let _ = writeln!(
        report,
        "create_dir_all_safe(nested) = {}",
        err_text(&platform::create_dir_all_safe(&nested_parent))
    );

    let flat_target = root.join("output.png");
    let _ = writeln!(
        report,
        "create_parent_dirs_safe(flat) = {}",
        err_text(&platform::create_parent_dirs_safe(&flat_target))
    );

    let nested_target = root.join("nested/output.png");
    let _ = writeln!(
        report,
        "StagedFile::new(nested) = {}",
        match StagedFile::new(&nested_target) {
            Ok(_) => "Ok".to_owned(),
            Err(error) => format!(
                "Err kind={:?} raw_os={:?} display={error}",
                error.kind(),
                error.raw_os_error()
            ),
        }
    );

    let _ = writeln!(
        report,
        "StagedFile::new(flat) = {}",
        match StagedFile::new(&flat_target) {
            Ok(_) => "Ok".to_owned(),
            Err(error) => format!(
                "Err kind={:?} raw_os={:?} display={error}",
                error.kind(),
                error.raw_os_error()
            ),
        }
    );

    // Split staging flow, step by step.
    let split_final = root.join("out/pages");
    let hl_src = root.join("hl-source.bin");
    std::fs::write(&hl_src, b"diag").expect("write hl source");
    let hl_dst = root.join("hl-dest.bin");
    let _ = writeln!(
        report,
        "hard_link = {}",
        err_text(&std::fs::hard_link(&hl_src, &hl_dst))
    );
    let _ = writeln!(
        report,
        "move_file_no_clobber = {}",
        err_text(&platform::move_file_no_clobber(&hl_src, &root.join("hl-moved.bin")))
    );

    match SplitStaging::new(&split_final) {
        Ok(mut staging) => {
            let _ = writeln!(report, "SplitStaging::new = Ok");
            let _ = writeln!(
                report,
                "write_page_bytes(1) = {}",
                err_text(&staging.write_page_bytes(1, b"%PDF-diag"))
            );
            let _ = writeln!(
                report,
                "commit_verified = {}",
                match staging.commit_verified(|_dir, _n| Ok(())) {
                    Ok(()) => "Ok".to_owned(),
                    Err(error) => format!("Err {error:?}"),
                }
            );
        }
        Err(error) => {
            let _ = writeln!(
                report,
                "SplitStaging::new = Err kind={:?} raw_os={:?} display={error}",
                error.kind(),
                error.raw_os_error()
            );
        }
    }

    panic!("ZZ DIAG REPORT:\n{report}");
}

mod support;

use std::ffi::OsString;

use support::{CommandResult, Workspace, assert_dir_exists, hard_link};

fn run_args(ws: &Workspace, args: &[&str]) -> CommandResult {
    ws.run(args.iter().copied())
}

#[track_caller]
fn assert_startup_code(ws: &Workspace, args: &[&str], code: &str) {
    let result = run_args(ws, args);
    result.assert_stdout_empty();
    result.assert_startup_error(code);
}

#[track_caller]
fn assert_args_error(ws: &Workspace, args: &[&str]) {
    assert_startup_code(ws, args, "ARGS");
}

#[track_caller]
fn assert_help(
    ws: &Workspace,
    args: &[&str],
    required: &[&str],
    require_default_word: bool,
) {
    let result = run_args(ws, args);
    result.assert_success().assert_stderr_empty();

    let stdout = result.stdout_utf8().unwrap_or_else(|error| {
        panic!(
            "help for {args:?} was not valid UTF-8: {error}\nstderr:\n{}",
            result.stderr_lossy()
        )
    });
    let lower = stdout.to_ascii_lowercase();

    for word in ["usage", "exit", "example"] {
        assert!(
            lower.contains(word),
            "help for {args:?} must mention {word:?}\nstdout:\n{stdout}"
        );
    }

    if require_default_word {
        assert!(
            lower.contains("default"),
            "help for {args:?} must list defaults\nstdout:\n{stdout}"
        );
    }

    for token in required {
        let token = token.to_ascii_lowercase();
        assert!(
            lower.contains(token.as_str()),
            "help for {args:?} must contain {token:?}\nstdout:\n{stdout}"
        );
    }
}

#[track_caller]
fn assert_help_both(
    ws: &Workspace,
    prefix: &[&str],
    required: &[&str],
    require_default_word: bool,
) {
    for flag in ["-h", "--help"] {
        let mut args = prefix.to_vec();
        args.push(flag);
        assert_help(ws, &args, required, require_default_word);
    }
}

#[test]
fn version_flags_print_exact_package_version() {
    let ws = Workspace::new();
    let expected = format!("format-forge {}\n", env!("CARGO_PKG_VERSION"));

    for flag in ["-V", "--version"] {
        let result = run_args(&ws, &[flag]);
        result.assert_success().assert_stderr_empty();
        assert_eq!(
            result.stdout_utf8().expect("version stdout must be UTF-8"),
            expected.as_str()
        );
    }
}

#[test]
fn root_help_lists_all_entries_and_contract_sections() {
    let ws = Workspace::new();
    let required = &["audio", "video", "image", "pdf", "--help", "--version"];
    assert_help_both(&ws, &[], required, false);
}

#[test]
fn subcommand_help_covers_every_level_and_alias() {
    let ws = Workspace::new();

    let audio_required = &[
        "--to", "--bitrate", "--output", "--jobs", "mp3", "128", "2",
    ];
    assert_help_both(&ws, &["audio"], audio_required, true);

    let video_required = &["--to", "--mute", "--output", "--jobs", "mp4", "2"];
    assert_help_both(&ws, &["video"], video_required, true);

    let image_required = &[
        "--to", "--resize", "--quality", "--output", "--jobs", "jpg", "avif", "85", "70",
        "2",
    ];
    assert_help_both(&ws, &["image"], image_required, true);

    let pdf_required = &["merge", "split", "rotate", "extract", "compress"];
    assert_help_both(&ws, &["pdf"], pdf_required, false);

    let merge_required = &["merge", "--output", "pdf1", "pdf2"];
    assert_help_both(&ws, &["pdf", "merge"], merge_required, false);

    let split_required = &["split", "input", "--output", "--jobs", "2"];
    assert_help_both(&ws, &["pdf", "split"], split_required, true);

    let rotate_required = &[
        "rotate", "--angle", "--pages", "--output", "--jobs", "90", "180", "270", "2",
    ];
    assert_help_both(&ws, &["pdf", "rotate"], rotate_required, true);

    let extract_required = &["extract", "--pages", "--output", "--jobs", "2"];
    assert_help_both(&ws, &["pdf", "extract"], extract_required, true);

    let compress_required = &["compress", "--output", "--jobs", "2"];
    assert_help_both(&ws, &["pdf", "compress"], compress_required, true);
}

#[test]
fn empty_invocation_missing_and_unknown_subcommands_are_args_errors() {
    let ws = Workspace::new();
    let cases: Vec<Vec<&str>> = vec![
        vec![],
        vec!["pdf"],
        vec!["bogus"],
        vec!["split", "in.pdf", "-o", "out"],
        vec!["merge", "a.pdf", "b.pdf", "-o", "out.pdf"],
    ];

    for case in &cases {
        assert_args_error(&ws, case.as_slice());
    }
}

#[test]
fn unknown_duplicate_abbreviated_and_extra_options_are_args_errors() {
    let ws = Workspace::new();
    let cases: Vec<Vec<&str>> = vec![
        vec!["--bogus"],
        vec![
            "audio", "in.wav", "--to", "mp3", "-o", "out.mp3", "--bogus",
        ],
        vec!["audio", "in.wav", "--to", "mp3", "-o", "out.mp3", "-x"],
        vec![
            "audio", "in.wav", "--to", "mp3", "--to", "mp3", "-o", "out.mp3",
        ],
        vec![
            "audio", "in.wav", "--to", "mp3", "-o", "a.mp3", "-o", "b.mp3",
        ],
        vec![
            "audio", "in.wav", "--to", "mp3", "-o", "out.mp3", "-j", "2", "--jobs", "3",
        ],
        vec![
            "video", "in.mp4", "--to", "mp4", "-o", "out.mp4", "--mute", "--mute",
        ],
        vec![
            "audio", "in.wav", "--to", "mp3", "--out", "out.mp3",
        ],
        vec!["au", "in.wav", "--to", "mp3", "-o", "out.mp3"],
        vec![
            "audio", "in.wav", "extra.wav", "--to", "mp3", "-o", "out.mp3",
        ],
        vec!["pdf", "split", "a.pdf", "b.pdf", "-o", "out"],
    ];

    for case in &cases {
        assert_args_error(&ws, case.as_slice());
    }
}

#[test]
fn missing_values_and_required_arguments_are_args_errors() {
    let ws = Workspace::new();
    let cases: Vec<Vec<&str>> = vec![
        vec!["audio"],
        vec!["audio", "--to", "mp3", "-o", "out.mp3"],
        vec!["audio", "in.wav", "--to"],
        vec!["audio", "in.wav", "--to", "mp3"],
        vec!["audio", "in.wav", "--to", "mp3", "-o"],
        vec![
            "audio", "in.wav", "--to", "mp3", "-o", "out.mp3", "--bitrate",
        ],
        vec![
            "audio", "in.wav", "--to", "mp3", "-o", "out.mp3", "-j",
        ],
        vec!["video", "in.mp4", "--to", "mp4"],
        vec!["image", "in.png", "--to", "png"],
        vec!["pdf", "split", "-o", "out"],
        vec!["pdf", "split", "in.pdf"],
        vec!["pdf", "split", "in.pdf", "-o"],
        vec!["pdf", "rotate", "in.pdf", "-o", "out.pdf"],
        vec!["pdf", "rotate", "in.pdf", "--angle"],
        vec!["pdf", "extract", "in.pdf", "-o", "out.pdf"],
        vec!["pdf", "extract", "in.pdf", "--pages"],
        vec!["pdf", "merge", "-o", "out.pdf"],
        vec!["pdf", "merge", "a.pdf", "-o", "out.pdf"],
        vec!["pdf", "compress", "in.pdf"],
        vec!["pdf", "compress", "-o", "out.pdf"],
    ];

    for case in &cases {
        assert_args_error(&ws, case.as_slice());
    }
}

#[test]
fn double_dash_terminates_option_parsing() {
    let ws = Workspace::new();

    assert_startup_code(
        &ws,
        &[
            "audio",
            "--to",
            "mp3",
            "-o",
            "out.mp3",
            "--",
            "-missing.wav",
        ],
        "INPUT",
    );

    assert_startup_code(
        &ws,
        &[
            "audio",
            "--to",
            "mp3",
            "-o",
            "out.mp3",
            "--",
            "--help",
        ],
        "INPUT",
    );
}

#[test]
fn jobs_are_accepted_by_all_non_merge_entries() {
    let ws = Workspace::new();
    let cases: Vec<Vec<&str>> = vec![
        vec![
            "audio", "missing.wav", "--to", "mp3", "-o", "out.mp3", "-j", "1",
        ],
        vec![
            "video",
            "missing.mp4",
            "--to",
            "mp4",
            "--output",
            "out.mp4",
            "--jobs",
            "8",
            "--mute",
        ],
        vec![
            "image",
            "missing.png",
            "--to",
            "png",
            "--output",
            "out.png",
            "-j",
            "8",
        ],
        vec!["pdf", "split", "missing.pdf", "-o", "out-split", "-j", "1"],
        vec![
            "pdf",
            "rotate",
            "missing.pdf",
            "--angle",
            "90",
            "-o",
            "out-rot.pdf",
            "--jobs",
            "8",
        ],
        vec![
            "pdf",
            "extract",
            "missing.pdf",
            "--pages",
            "1",
            "-o",
            "out-ext.pdf",
            "-j",
            "8",
        ],
        vec![
            "pdf",
            "compress",
            "missing.pdf",
            "-o",
            "out-comp.pdf",
            "-j",
            "1",
        ],
    ];

    for case in &cases {
        assert_startup_code(&ws, case.as_slice(), "INPUT");
    }
}

#[test]
fn options_used_by_the_wrong_entry_are_args_errors() {
    let ws = Workspace::new();
    ws.write("in.wav", b"x").unwrap();
    ws.write("in.mp4", b"x").unwrap();
    ws.write("in.png", b"x").unwrap();
    ws.write("in.pdf", b"x").unwrap();

    let cases: Vec<Vec<&str>> = vec![
        vec!["audio", "in.wav", "--to", "mp3", "--mute", "-o", "out.mp3"],
        vec![
            "audio", "in.wav", "--to", "mp3", "--resize", "1x1", "-o", "out.mp3",
        ],
        vec![
            "video", "in.mp4", "--to", "mp4", "--bitrate", "128", "-o", "out.mp4",
        ],
        vec!["image", "in.png", "--to", "png", "--mute", "-o", "out.png"],
        vec![
            "pdf", "merge", "in.pdf", "in.pdf", "-j", "2", "-o", "out.pdf",
        ],
        vec![
            "pdf", "merge", "in.pdf", "in.pdf", "--pages", "1", "-o", "out.pdf",
        ],
        vec!["pdf", "split", "in.pdf", "--pages", "1", "-o", "outdir"],
        vec![
            "pdf",
            "extract",
            "in.pdf",
            "--pages",
            "1",
            "--angle",
            "90",
            "-o",
            "out.pdf",
        ],
        vec!["pdf", "compress", "in.pdf", "--pages", "1", "-o", "out.pdf"],
        vec!["pdf", "compress", "in.pdf", "--to", "pdf", "-o", "out.pdf"],
        vec!["pdf", "--version"],
        vec!["audio", "--version"],
        vec!["--jobs", "2"],
    ];

    for case in &cases {
        assert_args_error(&ws, case.as_slice());
    }
}

#[test]
fn bitrate_and_quality_target_restrictions_are_enforced() {
    let ws = Workspace::new();
    ws.write("in.wav", b"x").unwrap();
    ws.write("in.png", b"x").unwrap();

    for target in ["mp3", "ogg", "m4a", "aac", "opus"] {
        let output = format!("out.{target}");
        let args = [
            "audio",
            "missing.wav",
            "--to",
            target,
            "--bitrate",
            "128",
            "-o",
            output.as_str(),
        ];
        assert_startup_code(&ws, &args, "INPUT");
    }

    let lossless_bitrate_cases: Vec<Vec<&str>> = vec![
        vec![
            "audio", "in.wav", "--to", "wav", "--bitrate", "128", "-o", "out.wav",
        ],
        vec![
            "audio",
            "in.wav",
            "--to",
            "flac",
            "--bitrate",
            "128",
            "-o",
            "out.flac",
        ],
    ];
    for case in &lossless_bitrate_cases {
        assert_args_error(&ws, case.as_slice());
    }

    assert_startup_code(
        &ws,
        &[
            "image",
            "missing.png",
            "--to",
            "jpg",
            "--quality",
            "85",
            "-o",
            "out.jpg",
        ],
        "INPUT",
    );
    assert_startup_code(
        &ws,
        &[
            "image",
            "missing.png",
            "--to",
            "jpeg",
            "--quality",
            "85",
            "-o",
            "out.jpeg",
        ],
        "INPUT",
    );
    assert_startup_code(
        &ws,
        &[
            "image",
            "missing.png",
            "--to",
            "avif",
            "--quality",
            "70",
            "-o",
            "out.avif",
        ],
        "INPUT",
    );

    for target in ["png", "webp", "gif", "bmp", "tiff", "tif"] {
        let output = format!("out.{target}");
        let args = [
            "image",
            "in.png",
            "--to",
            target,
            "--quality",
            "85",
            "-o",
            output.as_str(),
        ];
        assert_args_error(&ws, &args);
    }
}

#[test]
fn jobs_values_are_ascii_decimal_and_within_range() {
    let ws = Workspace::new();

    for value in ["1", "8"] {
        let args = [
            "audio",
            "missing.wav",
            "--to",
            "mp3",
            "-o",
            "out.mp3",
            "-j",
            value,
        ];
        assert_startup_code(&ws, &args, "INPUT");
    }

    for value in [
        "0",
        "9",
        "-1",
        "+2",
        "2.0",
        " 2",
        "2 ",
        "２",
        "0x2",
        "999999999999999999999999999999999999",
    ] {
        let args = [
            "audio",
            "missing.wav",
            "--to",
            "mp3",
            "-o",
            "out.mp3",
            "-j",
            value,
        ];
        assert_args_error(&ws, &args);
    }
}

#[test]
fn bitrate_values_are_ascii_decimal_and_from_the_allowed_set() {
    let ws = Workspace::new();

    for value in ["64", "96", "128", "160", "192", "256", "320"] {
        let args = [
            "audio",
            "missing.wav",
            "--to",
            "mp3",
            "--bitrate",
            value,
            "-o",
            "out.mp3",
        ];
        assert_startup_code(&ws, &args, "INPUT");
    }

    for value in [
        "0",
        "63",
        "65",
        "100",
        "321",
        "128k",
        "+128",
        "-128",
        "128.0",
        " 128",
        "128 ",
        "１２８",
        "999999999999999999999999999999999999",
    ] {
        let args = [
            "audio",
            "missing.wav",
            "--to",
            "mp3",
            "--bitrate",
            value,
            "-o",
            "out.mp3",
        ];
        assert_args_error(&ws, &args);
    }
}

#[test]
fn resize_accepts_only_ascii_bounded_lowercase_x_pairs() {
    let ws = Workspace::new();

    for value in ["1x1", "800x600", "16384x16384"] {
        let args = [
            "image",
            "missing.png",
            "--to",
            "png",
            "--resize",
            value,
            "-o",
            "out.png",
        ];
        assert_startup_code(&ws, &args, "INPUT");
    }

    for value in [
        "0x1",
        "1x0",
        "16385x1",
        "1x16385",
        "1X1",
        "1x",
        "x1",
        "1",
        "1x1x1",
        "1,1",
        "-1x2",
        "1x-2",
        "+1x2",
        "1x+2",
        "1.0x2",
        "1x 2",
        " 1x2",
        "1x2 ",
        "１x１",
        "99999999999999999999x1",
        "1x99999999999999999999",
    ] {
        let args = [
            "image",
            "missing.png",
            "--to",
            "png",
            "--resize",
            value,
            "-o",
            "out.png",
        ];
        assert_args_error(&ws, &args);
    }
}

#[test]
fn quality_values_are_ascii_decimal_and_one_to_one_hundred() {
    let ws = Workspace::new();

    for (target, value) in [
        ("jpg", "1"),
        ("jpg", "100"),
        ("avif", "1"),
        ("avif", "100"),
    ] {
        let output = format!("out.{target}");
        let args = [
            "image",
            "missing.png",
            "--to",
            target,
            "--quality",
            value,
            "-o",
            output.as_str(),
        ];
        assert_startup_code(&ws, &args, "INPUT");
    }

    for value in [
        "0",
        "101",
        "-1",
        "+85",
        "85.0",
        " 85",
        "85 ",
        "８５",
        "999999999999999999999999999999999999",
    ] {
        let args = [
            "image",
            "missing.png",
            "--to",
            "jpg",
            "--quality",
            value,
            "-o",
            "out.jpg",
        ];
        assert_args_error(&ws, &args);
    }
}

#[test]
fn rotate_angle_is_ascii_decimal_and_one_of_90_180_270() {
    let ws = Workspace::new();

    for value in ["90", "180", "270"] {
        let args = [
            "pdf",
            "rotate",
            "missing.pdf",
            "--angle",
            value,
            "-o",
            "out.pdf",
        ];
        assert_startup_code(&ws, &args, "INPUT");
    }

    for value in [
        "0",
        "45",
        "89",
        "91",
        "360",
        "1800",
        "-90",
        "+90",
        "90.0",
        " 90",
        "90 ",
        "９０",
        "999999999999999999999999999999999999",
    ] {
        let args = [
            "pdf",
            "rotate",
            "missing.pdf",
            "--angle",
            value,
            "-o",
            "out.pdf",
        ];
        assert_args_error(&ws, &args);
    }
}

#[test]
fn page_lists_use_strict_syntax_without_expanding_huge_ranges() {
    let ws = Workspace::new();

    for value in ["1", "2-3", "3,1-2,5"] {
        let args = [
            "pdf",
            "extract",
            "missing.pdf",
            "--pages",
            value,
            "-o",
            "out.pdf",
        ];
        assert_startup_code(&ws, &args, "INPUT");
    }

    ws.write("in.pdf", b"x").unwrap();

    for value in [
        "",
        "0",
        " 1",
        "1 ",
        "1, 2",
        "1,,2",
        ",1",
        "1,",
        "-1",
        "+1",
        "1-0",
        "2-1",
        "1-2-3",
        "1,2,1",
        "1,2-3,2",
        "1-3,2",
        "1.0",
        "１",
        "999999999999999999999999",
        "1-999999999999999999999999",
    ] {
        let args = [
            "pdf",
            "extract",
            "in.pdf",
            "--pages",
            value,
            "-o",
            "out.pdf",
        ];
        assert_args_error(&ws, &args);
    }

    assert_args_error(
        &ws,
        &[
            "pdf",
            "rotate",
            "in.pdf",
            "--angle",
            "90",
            "--pages",
            "1,,2",
            "-o",
            "out.pdf",
        ],
    );
}

#[test]
fn target_formats_extensions_and_aliases_follow_contract() {
    let ws = Workspace::new();

    for target in ["mp3", "wav", "flac", "ogg", "m4a", "aac", "opus"] {
        let output = format!("out.{target}");
        let args = [
            "audio",
            "missing.wav",
            "--to",
            target,
            "-o",
            output.as_str(),
        ];
        assert_startup_code(&ws, &args, "INPUT");
    }

    for target in ["mp4", "mkv", "webm", "mov", "avi"] {
        let output = format!("out.{target}");
        let args = [
            "video",
            "missing.mp4",
            "--to",
            target,
            "-o",
            output.as_str(),
        ];
        assert_startup_code(&ws, &args, "INPUT");
    }

    for target in ["png", "jpg", "webp", "gif", "bmp", "tiff", "avif"] {
        let output = format!("out.{target}");
        let args = [
            "image",
            "missing.png",
            "--to",
            target,
            "-o",
            output.as_str(),
        ];
        assert_startup_code(&ws, &args, "INPUT");
    }

    let accepted: Vec<Vec<&str>> = vec![
        vec![
            "audio", "missing.WAV", "--to", "MP3", "-o", "out.Mp3",
        ],
        vec![
            "video", "missing.MP4", "--to", "MP4", "-o", "out.MP4",
        ],
        vec![
            "image", "missing.PNG", "--to", "JPG", "-o", "out.JPG",
        ],
        vec![
            "image", "missing.png", "--to", "jpeg", "-o", "out.JPEG",
        ],
        vec![
            "image", "missing.png", "--to", "jpg", "-o", "out.jpeg",
        ],
        vec![
            "image", "missing.png", "--to", "tif", "-o", "out.TIFF",
        ],
        vec![
            "image", "missing.png", "--to", "tiff", "-o", "out.tif",
        ],
        vec!["pdf", "compress", "missing.PDF", "-o", "out.PDF"],
    ];
    for case in &accepted {
        assert_startup_code(&ws, case.as_slice(), "INPUT");
    }

    let rejected: Vec<Vec<&str>> = vec![
        vec!["audio", "missing.wav", "--to", "mp4", "-o", "out.mp4"],
        vec!["audio", "missing.wav", "--to", ".mp3", "-o", "out.mp3"],
        vec!["video", "missing.mp4", "--to", "mp3", "-o", "out.mp3"],
        vec!["image", "missing.png", "--to", "svg", "-o", "out.svg"],
        vec!["image", "missing.png", "--to", " jpg", "-o", "out.jpg"],
    ];
    for case in &rejected {
        assert_args_error(&ws, case.as_slice());
    }
}

#[test]
fn single_file_outputs_must_match_the_requested_target_suffix() {
    let ws = Workspace::new();
    ws.write("in.wav", b"x").unwrap();
    ws.write("in.mp4", b"x").unwrap();
    ws.write("in.png", b"x").unwrap();
    ws.write("in.pdf", b"x").unwrap();

    let cases: Vec<Vec<&str>> = vec![
        vec!["audio", "in.wav", "--to", "mp3", "-o", "out.wav"],
        vec!["audio", "in.wav", "--to", "mp3", "-o", "out"],
        vec!["video", "in.mp4", "--to", "mp4", "-o", "out.avi"],
        vec!["image", "in.png", "--to", "jpg", "-o", "out.png"],
        vec!["image", "in.png", "--to", "png", "-o", "out.jpg"],
        vec![
            "pdf", "rotate", "in.pdf", "--angle", "90", "-o", "out.txt",
        ],
        vec![
            "pdf", "extract", "in.pdf", "--pages", "1", "-o", "out.txt",
        ],
        vec!["pdf", "compress", "in.pdf", "-o", "out.txt"],
        vec!["pdf", "merge", "in.pdf", "in.pdf", "-o", "out.txt"],
    ];

    for case in &cases {
        assert_args_error(&ws, case.as_slice());
    }
}

#[test]
fn startup_path_errors_and_output_guards_use_expected_codes() {
    let ws = Workspace::new();

    assert_startup_code(
        &ws,
        &["audio", "missing.wav", "--to", "mp3", "-o", "out.mp3"],
        "INPUT",
    );
    assert_startup_code(
        &ws,
        &[
            "pdf", "rotate", "missing.pdf", "--angle", "90", "-o", "out.pdf",
        ],
        "INPUT",
    );

    ws.write("notes.txt", b"x").unwrap();
    ws.write("doc.pdf", b"x").unwrap();
    assert_startup_code(
        &ws,
        &["pdf", "merge", "notes.txt", "doc.pdf", "-o", "out.pdf"],
        "INPUT",
    );

    ws.write("in.wav", b"x").unwrap();
    ws.create_dir("target.mp3").unwrap();
    assert_startup_code(
        &ws,
        &["audio", "in.wav", "--to", "mp3", "-o", "target.mp3"],
        "OUTPUT",
    );

    ws.create_dir("batch").unwrap();
    ws.write("output_file", b"x").unwrap();
    assert_startup_code(
        &ws,
        &["audio", "batch", "--to", "mp3", "-o", "output_file"],
        "OUTPUT",
    );

    ws.write("song.mp3", b"x").unwrap();
    assert_startup_code(
        &ws,
        &["audio", "song.mp3", "--to", "mp3", "-o", "song.mp3"],
        "OUTPUT",
    );

    ws.write("source.wav", b"x").unwrap();
    hard_link(ws.path("source.wav"), ws.path("linked.mp3")).unwrap();
    assert_startup_code(
        &ws,
        &["audio", "source.wav", "--to", "mp3", "-o", "linked.mp3"],
        "OUTPUT",
    );

    ws.create_dir("tree").unwrap();
    assert_startup_code(
        &ws,
        &["audio", "tree", "--to", "mp3", "-o", "tree"],
        "OUTPUT",
    );
    assert_startup_code(
        &ws,
        &["audio", "tree", "--to", "mp3", "-o", "tree/out"],
        "OUTPUT",
    );

    ws.create_dir_all("outer/inner").unwrap();
    assert_startup_code(
        &ws,
        &["audio", "outer/inner", "--to", "mp3", "-o", "outer"],
        "OUTPUT",
    );
}

#[test]
fn merge_enforces_two_to_sixty_four_inputs_and_rejects_non_pdf_arguments() {
    let ws = Workspace::new();

    ws.write("notes.txt", b"x").unwrap();
    ws.write("doc.pdf", b"x").unwrap();
    assert_startup_code(
        &ws,
        &["pdf", "merge", "notes.txt", "doc.pdf", "-o", "out.pdf"],
        "INPUT",
    );

    assert_startup_code(
        &ws,
        &["pdf", "merge", "missing.pdf", "missing.pdf", "-o", "out.pdf"],
        "INPUT",
    );

    let mut args: Vec<OsString> = vec!["pdf".into(), "merge".into()];
    for index in 0..64 {
        args.push(format!("missing-{index}.pdf").into());
    }
    args.push("-o".into());
    args.push("out.pdf".into());
    let result = ws.run(args);
    result.assert_stdout_empty();
    result.assert_startup_error("INPUT");

    for index in 0..65 {
        ws.write(format!("f{index}.pdf"), b"x").unwrap();
    }
    let mut args: Vec<OsString> = vec!["pdf".into(), "merge".into()];
    for index in 0..65 {
        args.push(format!("f{index}.pdf").into());
    }
    args.push("-o".into());
    args.push("out.pdf".into());
    let result = ws.run(args);
    result.assert_stdout_empty();
    result.assert_startup_error("ARGS");
}

#[test]
fn empty_directories_succeed_with_zero_summary_and_create_output_roots() {
    let ws = Workspace::new();
    ws.create_dir("input").unwrap();

    let invocations: Vec<Vec<&str>> = vec![
        vec!["audio", "input", "--to", "mp3", "-o", "out-audio"],
        vec!["video", "input", "--to", "mp4", "-o", "out-video"],
        vec!["image", "input", "--to", "jpg", "-o", "out-image"],
    ];

    for invocation in &invocations {
        let result = run_args(&ws, invocation);
        result.assert_success().assert_stdout_empty();
        assert_eq!(
            result.stderr_utf8().expect("summary must be UTF-8"),
            "summary total=0 ok=0 skipped=0 failed=0\n"
        );
    }

    assert_dir_exists(&ws.path("out-audio"));
    assert_dir_exists(&ws.path("out-video"));
    assert_dir_exists(&ws.path("out-image"));
}

#[test]
fn skipped_items_produce_exit_one_with_summary() {
    let ws = Workspace::new();
    ws.create_dir("input").unwrap();
    ws.write("input/readme.txt", b"x").unwrap();

    let result = run_args(
        &ws,
        &["audio", "input", "--to", "mp3", "-o", "out"],
    );
    result.assert_exit_code(1).assert_stdout_empty();
    assert_eq!(
        result.stderr_utf8().expect("diagnostics must be UTF-8"),
        "SKIP UNSUPPORTED readme.txt\nsummary total=1 ok=0 skipped=1 failed=0\n"
    );
}

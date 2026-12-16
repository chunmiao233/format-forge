//! PDF task execution for merge and for single-file or batch rotate,
//! extract, and compress operations.
//!
//! Merge is handled as one whole-batch item. Other operations enumerate a
//! directory recursively, preflight mappings and existing targets, then run
//! one task per source PDF on a fixed Rayon pool. Every normal result is
//! written by the PDF operation to a same-directory temporary file and is
//! published without overwriting after it has rewritten and re-read the PDF.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::panic::{self, AssertUnwindSafe};

use rayon::prelude::*;
use rayon::ThreadPool;

use crate::cli::types::{
    JobCount, PdfCompressCommand, PdfExtractCommand, PdfMergeCommand,
    PdfRotateCommand, MAX_PDF_MERGE_INPUTS, MIN_PDF_MERGE_INPUTS,
};
use crate::diagnostics::{BatchDiagnostics, DiagnosticPath};
use crate::error::{ReasonCode, StartupCode, StartupError};
use crate::page_list::PageList;
use crate::pdf;
use crate::platform;

const PDF_SUFFIX: &str = "pdf";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputKind {
    File,
    Directory,
}

struct ValidatedInput {
    absolute: PathBuf,
    kind: InputKind,
}

struct ValidatedOutput {
    absolute: PathBuf,
    trailing_separator: bool,
}

struct SourceFile {
    absolute: PathBuf,
    relative: PathBuf,
    diagnostic: DiagnosticPath,
}

struct PlannedTask {
    source: PathBuf,
    target: PathBuf,
    diagnostic: DiagnosticPath,
}

struct ImmediateIssue {
    reason: ReasonCode,
    diagnostic: DiagnosticPath,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Conclusion {
    Ok,
    Issue(ReasonCode),
}

enum BatchOperation {
    Rotate {
        angle: pdf::RotationAngle,
        pages: Option<PageList>,
    },
    Extract {
        pages: PageList,
    },
    Compress,
}

impl BatchOperation {
    fn run(
        &self,
        source: &Path,
        output: &Path,
    ) -> Result<(), pdf::PdfOperationError> {
        match self {
            Self::Rotate { angle, pages } => {
                pdf::rotate(source, angle.clone(), pages.as_ref(), output)
            }
            Self::Extract { pages } => pdf::extract(source, pages, output),
            Self::Compress => pdf::compress(source, output),
        }
    }
}

/// Executes `pdf merge` as one whole-batch item.
pub fn run_merge(
    command: &PdfMergeCommand,
) -> Result<BatchDiagnostics, StartupError> {
    let output = validate_output_path(command.output())?;

    if output.trailing_separator || !has_pdf_extension(&output.absolute) {
        return Err(StartupError::new(StartupCode::Args));
    }

    let raw_inputs = command.inputs();
    if raw_inputs.len() < MIN_PDF_MERGE_INPUTS
        || raw_inputs.len() > MAX_PDF_MERGE_INPUTS
    {
        return Err(StartupError::new(StartupCode::Args));
    }

    let mut inputs = Vec::with_capacity(raw_inputs.len());
    for input in raw_inputs {
        let validated = validate_input_root(input)?;
        if validated.kind != InputKind::File
            || !has_pdf_extension(&validated.absolute)
        {
            return Err(StartupError::new(StartupCode::Input));
        }
        inputs.push(validated.absolute);
    }

    validate_merge_target(&inputs, &output.absolute)?;
    prepare_file_parent(&output.absolute)?;

    let mut diagnostics = BatchDiagnostics::new();
    let display = DiagnosticPath::from_file_name(&output.absolute)
        .ok_or_else(|| StartupError::new(StartupCode::Output))?;

    match fs::symlink_metadata(&output.absolute) {
        Ok(_) => {
            diagnostics.record_issue(ReasonCode::Exists, display);
            return Ok(diagnostics);
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => {
            diagnostics.record_issue(ReasonCode::Io, display);
            return Ok(diagnostics);
        }
    }

    let conclusion = run_with_panic_capture(|| {
        execute_merge_task(&inputs, &output.absolute)
    });
    record_conclusion(&mut diagnostics, &display, conclusion);

    Ok(diagnostics)
}

/// Executes `pdf rotate` for one file or a directory tree.
pub fn run_rotate(
    command: &PdfRotateCommand,
) -> Result<BatchDiagnostics, StartupError> {
    let degrees = i32::from(command.angle().degrees());
    let angle = pdf::RotationAngle::new(degrees)
        .ok_or_else(|| StartupError::new(StartupCode::Args))?;
    let pages = command.pages().as_page_list().cloned();

    run_file_or_directory(
        command.input(),
        command.output(),
        command.jobs(),
        BatchOperation::Rotate { angle, pages },
    )
}

/// Executes `pdf extract` for one file or a directory tree.
pub fn run_extract(
    command: &PdfExtractCommand,
) -> Result<BatchDiagnostics, StartupError> {
    let pages = command.pages().clone();

    run_file_or_directory(
        command.input(),
        command.output(),
        command.jobs(),
        BatchOperation::Extract { pages },
    )
}

/// Executes `pdf compress` for one file or a directory tree.
pub fn run_compress(
    command: &PdfCompressCommand,
) -> Result<BatchDiagnostics, StartupError> {
    run_file_or_directory(
        command.input(),
        command.output(),
        command.jobs(),
        BatchOperation::Compress,
    )
}

fn run_file_or_directory(
    input: &OsStr,
    output: &OsStr,
    jobs: JobCount,
    operation: BatchOperation,
) -> Result<BatchDiagnostics, StartupError> {
    let output = validate_output_path(output)?;
    let input = validate_input_root(input)?;

    match input.kind {
        InputKind::File => {
            run_file_input(input, output, jobs, &operation)
        }
        InputKind::Directory => {
            run_directory_input(input, output, jobs, &operation)
        }
    }
}

fn run_file_input(
    input: ValidatedInput,
    output: ValidatedOutput,
    jobs: JobCount,
    operation: &BatchOperation,
) -> Result<BatchDiagnostics, StartupError> {
    if output.trailing_separator || !has_pdf_extension(&output.absolute) {
        return Err(StartupError::new(StartupCode::Args));
    }

    validate_file_target(&input.absolute, &output.absolute)?;

    // Build the fixed-size pool before creating any output directories so a
    // startup pool failure has no conversion-side effects.
    let pool = build_pool(jobs)?;
    prepare_file_parent(&output.absolute)?;

    let mut diagnostics = BatchDiagnostics::new();
    let display = DiagnosticPath::from_file_name(&input.absolute)
        .ok_or_else(|| StartupError::new(StartupCode::Input))?;

    if !has_pdf_extension(&input.absolute) {
        diagnostics.record_issue(ReasonCode::Unsupported, display);
        return Ok(diagnostics);
    }

    match fs::symlink_metadata(&output.absolute) {
        Ok(_) => {
            diagnostics.record_issue(ReasonCode::Exists, display);
            return Ok(diagnostics);
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => {
            diagnostics.record_issue(ReasonCode::Io, display);
            return Ok(diagnostics);
        }
    }

    let planned = vec![PlannedTask {
        source: input.absolute,
        target: output.absolute,
        diagnostic: display,
    }];

    run_planned_tasks(
        &pool,
        &planned,
        operation,
        &mut diagnostics,
    );

    Ok(diagnostics)
}

fn run_directory_input(
    input: ValidatedInput,
    output: ValidatedOutput,
    jobs: JobCount,
    operation: &BatchOperation,
) -> Result<BatchDiagnostics, StartupError> {
    validate_directory_target(&input.absolute, &output.absolute)?;

    let pool = build_pool(jobs)?;
    prepare_output_directory(&output.absolute)?;

    let (candidates, immediate_issues) =
        collect_sources(&input.absolute);
    let mut diagnostics = BatchDiagnostics::new();

    for issue in immediate_issues {
        diagnostics.record_issue(issue.reason, issue.diagnostic);
    }

    let (planned, planning_issues) =
        plan_candidates(&output.absolute, candidates);

    for issue in planning_issues {
        diagnostics.record_issue(issue.reason, issue.diagnostic);
    }

    run_planned_tasks(
        &pool,
        &planned,
        operation,
        &mut diagnostics,
    );

    Ok(diagnostics)
}

fn execute_merge_task(
    inputs: &[PathBuf],
    target: &Path,
) -> Conclusion {
    let Some(parent) = target.parent() else {
        return Conclusion::Issue(ReasonCode::Io);
    };

    if check_existing_path_no_links(parent).is_err() {
        return Conclusion::Issue(ReasonCode::Io);
    }

    match fs::symlink_metadata(target) {
        Ok(_) => return Conclusion::Issue(ReasonCode::Exists),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Conclusion::Issue(ReasonCode::Io),
    }

    match pdf::merge(inputs, target) {
        Ok(()) => Conclusion::Ok,
        Err(error) => Conclusion::Issue(error.reason_code()),
    }
}

fn process_planned_task(
    task: &PlannedTask,
    operation: &BatchOperation,
) -> Conclusion {
    let Some(parent) = task.target.parent() else {
        return Conclusion::Issue(ReasonCode::Io);
    };

    if check_existing_path_no_links(parent).is_err() {
        return Conclusion::Issue(ReasonCode::Io);
    }

    match fs::symlink_metadata(&task.target) {
        Ok(_) => return Conclusion::Issue(ReasonCode::Exists),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Conclusion::Issue(ReasonCode::Io),
    }

    match operation.run(&task.source, &task.target) {
        Ok(()) => Conclusion::Ok,
        Err(error) => Conclusion::Issue(error.reason_code()),
    }
}

fn run_planned_tasks(
    pool: &ThreadPool,
    planned: &[PlannedTask],
    operation: &BatchOperation,
    diagnostics: &mut BatchDiagnostics,
) {
    if planned.is_empty() {
        return;
    }

    let outcomes = {
        let _guard = PanicHookGuard::new();
        pool.install(|| {
            planned
                .par_iter()
                .map(|task| {
                    match panic::catch_unwind(AssertUnwindSafe(|| {
                        process_planned_task(task, operation)
                    })) {
                        Ok(conclusion) => conclusion,
                        Err(_) => Conclusion::Issue(ReasonCode::Internal),
                    }
                })
                .collect::<Vec<Conclusion>>()
        })
    };

    for (task, outcome) in planned.iter().zip(outcomes.into_iter()) {
        record_conclusion(
            diagnostics,
            &task.diagnostic,
            outcome,
        );
    }
}

fn record_conclusion(
    diagnostics: &mut BatchDiagnostics,
    path: &DiagnosticPath,
    conclusion: Conclusion,
) {
    match conclusion {
        Conclusion::Ok => diagnostics.record_ok(),
        Conclusion::Issue(reason) => {
            diagnostics.record_issue(reason, path.clone());
        }
    }
}

fn build_pool(jobs: JobCount) -> Result<ThreadPool, StartupError> {
    rayon::ThreadPoolBuilder::new()
        .num_threads(jobs.as_usize())
        .build()
        .map_err(|_| StartupError::new(StartupCode::Pool))
}

fn validate_input_root(
    input: &OsStr,
) -> Result<ValidatedInput, StartupError> {
    let raw = input
        .to_str()
        .ok_or_else(|| StartupError::new(StartupCode::Input))?;

    if is_rejected_path(raw) {
        return Err(StartupError::new(StartupCode::Input));
    }

    let path = PathBuf::from(input);
    let absolute = platform::absolute_normalized(&path)
        .map_err(|_| StartupError::new(StartupCode::Input))?;

    let metadata = fs::symlink_metadata(&absolute)
        .map_err(|_| StartupError::new(StartupCode::Input))?;

    if metadata_is_link(&metadata) {
        return Err(StartupError::new(StartupCode::Input));
    }

    if metadata.is_dir() {
        fs::read_dir(&absolute)
            .map_err(|_| StartupError::new(StartupCode::Input))?;

        Ok(ValidatedInput {
            absolute,
            kind: InputKind::Directory,
        })
    } else if metadata.is_file() {
        File::open(&absolute)
            .map_err(|_| StartupError::new(StartupCode::Input))?;

        Ok(ValidatedInput {
            absolute,
            kind: InputKind::File,
        })
    } else {
        Err(StartupError::new(StartupCode::Input))
    }
}

fn validate_output_path(
    output: &OsStr,
) -> Result<ValidatedOutput, StartupError> {
    let raw = output
        .to_str()
        .ok_or_else(|| StartupError::new(StartupCode::Output))?;

    if is_rejected_path(raw) {
        return Err(StartupError::new(StartupCode::Output));
    }

    let trailing_separator = has_trailing_path_separator(raw);
    let path = PathBuf::from(output);
    let absolute = platform::absolute_normalized(&path)
        .map_err(|_| StartupError::new(StartupCode::Output))?;

    if absolute.file_name().is_none() {
        return Err(StartupError::new(StartupCode::Output));
    }

    Ok(ValidatedOutput {
        absolute,
        trailing_separator,
    })
}

fn is_rejected_path(raw: &str) -> bool {
    if raw.is_empty() || raw == "-" || raw.contains('\0') {
        return true;
    }

    // UNC paths, Windows device paths, and network-style roots.
    if raw.starts_with("//") || raw.starts_with("\\\\") {
        return true;
    }

    // URLs and other scheme-qualified locations.
    if raw.contains("://") {
        return true;
    }

    false
}

fn has_trailing_path_separator(raw: &str) -> bool {
    raw.ends_with('/') || (cfg!(windows) && raw.ends_with('\\'))
}

fn has_pdf_extension(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case(PDF_SUFFIX)
        })
}

fn metadata_is_link(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }

    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;

        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }

    false
}

fn validate_file_target(
    source: &Path,
    target: &Path,
) -> Result<(), StartupError> {
    match fs::symlink_metadata(target) {
        Ok(metadata) => {
            if !metadata_is_link(&metadata) && metadata.is_dir() {
                return Err(StartupError::new(StartupCode::Output));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => {
            return Err(StartupError::new(StartupCode::Output));
        }
    }

    if same_file_identity(source, target) {
        return Err(StartupError::new(StartupCode::Output));
    }

    let parent = target
        .parent()
        .ok_or_else(|| StartupError::new(StartupCode::Output))?;

    check_existing_path_no_links(parent)
        .map_err(|_| StartupError::new(StartupCode::Output))?;

    Ok(())
}

fn validate_merge_target(
    inputs: &[PathBuf],
    target: &Path,
) -> Result<(), StartupError> {
    match fs::symlink_metadata(target) {
        Ok(metadata) => {
            if !metadata_is_link(&metadata) && metadata.is_dir() {
                return Err(StartupError::new(StartupCode::Output));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => {
            return Err(StartupError::new(StartupCode::Output));
        }
    }

    for input in inputs {
        if same_file_identity(input, target) {
            return Err(StartupError::new(StartupCode::Output));
        }
    }

    let parent = target
        .parent()
        .ok_or_else(|| StartupError::new(StartupCode::Output))?;

    check_existing_path_no_links(parent)
        .map_err(|_| StartupError::new(StartupCode::Output))?;

    Ok(())
}

fn validate_directory_target(
    input: &Path,
    output: &Path,
) -> Result<(), StartupError> {
    match fs::symlink_metadata(output) {
        Ok(metadata) => {
            if metadata_is_link(&metadata) || !metadata.is_dir() {
                return Err(StartupError::new(StartupCode::Output));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => {
            return Err(StartupError::new(StartupCode::Output));
        }
    }

    let parent = output
        .parent()
        .ok_or_else(|| StartupError::new(StartupCode::Output))?;

    check_existing_path_no_links(parent)
        .map_err(|_| StartupError::new(StartupCode::Output))?;

    let input_real = fs::canonicalize(input)
        .map_err(|_| StartupError::new(StartupCode::Input))?;
    let output_real = resolve_path_for_overlap(output)
        .map_err(|_| StartupError::new(StartupCode::Output))?;

    if paths_overlap(&input_real, &output_real) {
        return Err(StartupError::new(StartupCode::Output));
    }

    Ok(())
}

fn prepare_file_parent(target: &Path) -> Result<(), StartupError> {
    platform::create_parent_dirs_safe(target)
        .map_err(|_| StartupError::new(StartupCode::Output))?;
    platform::ensure_target_parent_safe(target)
        .map_err(|_| StartupError::new(StartupCode::Output))?;
    Ok(())
}

fn prepare_output_directory(
    target: &Path,
) -> Result<(), StartupError> {
    platform::create_parent_dirs_safe(target)
        .map_err(|_| StartupError::new(StartupCode::Output))?;
    platform::ensure_target_parent_safe(target)
        .map_err(|_| StartupError::new(StartupCode::Output))?;

    match fs::symlink_metadata(target) {
        Ok(metadata) => verify_real_directory_metadata(&metadata),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match fs::create_dir(target) {
                Ok(()) => Ok(()),
                Err(error)
                    if error.kind() == io::ErrorKind::AlreadyExists =>
                {
                    let metadata = fs::symlink_metadata(target)
                        .map_err(|_| {
                            StartupError::new(StartupCode::Output)
                        })?;
                    verify_real_directory_metadata(&metadata)
                }
                Err(_) => {
                    Err(StartupError::new(StartupCode::Output))
                }
            }
        }
        Err(_) => Err(StartupError::new(StartupCode::Output)),
    }
}

fn verify_real_directory_metadata(
    metadata: &fs::Metadata,
) -> Result<(), StartupError> {
    if metadata_is_link(metadata) || !metadata.is_dir() {
        Err(StartupError::new(StartupCode::Output))
    } else {
        Ok(())
    }
}

fn same_file_identity(left: &Path, right: &Path) -> bool {
    match (
        platform::file_identity(left),
        platform::file_identity(right),
    ) {
        (Ok(left_id), Ok(right_id)) => left_id == right_id,
        _ => false,
    }
}

/// Checks every existing component of `path` and rejects links/junctions or
/// non-directory existing components. Missing trailing components are allowed.
fn check_existing_path_no_links(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty() {
        return Ok(());
    }

    let absolute = platform::absolute_normalized(path)?;

    for ancestor in absolute.ancestors() {
        if ancestor.as_os_str().is_empty() {
            break;
        }

        match fs::symlink_metadata(ancestor) {
            Ok(metadata) => {
                // macOS system links (/var, /tmp, /etc) are part of
                // the OS layout and are exempt from the link check,
                // mirroring platform::find_link_component.
                let link = metadata_is_link(&metadata);
                if link && !platform::is_macos_system_link(ancestor) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "path traverses a link or junction",
                    ));
                }

                let is_dir = if link {
                    fs::metadata(ancestor).is_ok_and(|m| m.is_dir())
                } else {
                    metadata.is_dir()
                };
                if !is_dir {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "path component is not a directory",
                    ));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }

    Ok(())
}

fn resolve_path_for_overlap(path: &Path) -> io::Result<PathBuf> {
    let absolute = platform::absolute_normalized(path)?;
    let mut missing = Vec::<OsString>::new();
    let mut cursor = absolute.as_path();

    loop {
        match fs::symlink_metadata(cursor) {
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let Some(name) = cursor.file_name() else {
                    return Err(error);
                };
                missing.push(name.to_os_string());

                let Some(parent) = cursor.parent() else {
                    return Err(error);
                };
                cursor = parent;
            }
            Err(error) => return Err(error),
        }
    }

    let mut resolved = fs::canonicalize(cursor)?;
    for component in missing.iter().rev() {
        resolved.push(component);
    }

    Ok(resolved)
}

fn paths_overlap(left: &Path, right: &Path) -> bool {
    is_path_prefix(left, right) || is_path_prefix(right, left)
}

fn is_path_prefix(prefix: &Path, path: &Path) -> bool {
    let mut right_components = path.components();

    for left_component in prefix.components() {
        let Some(right_component) = right_components.next() else {
            return false;
        };

        if !components_equal(&left_component, &right_component) {
            return false;
        }
    }

    true
}

#[cfg(not(windows))]
fn components_equal(
    left: &Component<'_>,
    right: &Component<'_>,
) -> bool {
    left.as_os_str() == right.as_os_str()
}

#[cfg(windows)]
fn components_equal(
    left: &Component<'_>,
    right: &Component<'_>,
) -> bool {
    let left = left.as_os_str().to_string_lossy();
    let right = right.as_os_str().to_string_lossy();
    left.eq_ignore_ascii_case(&right)
}

fn collect_sources(
    root: &Path,
) -> (Vec<SourceFile>, Vec<ImmediateIssue>) {
    let mut candidates = Vec::new();
    let mut immediate = Vec::new();

    walk_directory(
        root,
        Path::new(""),
        &mut candidates,
        &mut immediate,
    );

    (candidates, immediate)
}

fn walk_directory(
    directory: &Path,
    relative_directory: &Path,
    candidates: &mut Vec<SourceFile>,
    immediate: &mut Vec<ImmediateIssue>,
) {
    let mut entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(_) => {
            let reason = if relative_directory.to_str().is_some() {
                ReasonCode::Io
            } else {
                ReasonCode::Path
            };
            immediate.push(ImmediateIssue {
                reason,
                diagnostic: DiagnosticPath::from_relative_path(
                    relative_directory,
                ),
            });
            return;
        }
    };

    loop {
        let entry = match entries.next() {
            None => break,
            Some(Ok(entry)) => entry,
            Some(Err(_)) => {
                let reason = if relative_directory.to_str().is_some() {
                    ReasonCode::Io
                } else {
                    ReasonCode::Path
                };
                immediate.push(ImmediateIssue {
                    reason,
                    diagnostic: DiagnosticPath::from_relative_path(
                        relative_directory,
                    ),
                });
                break;
            }
        };

        let file_name = entry.file_name();
        let relative = if relative_directory.as_os_str().is_empty() {
            PathBuf::from(&file_name)
        } else {
            relative_directory.join(&file_name)
        };
        let source_path = entry.path();
        let diagnostic = DiagnosticPath::from_relative_path(&relative);
        let relative_is_utf8 = relative.to_str().is_some();

        let metadata = match fs::symlink_metadata(&source_path) {
            Ok(metadata) => metadata,
            Err(_) => {
                immediate.push(ImmediateIssue {
                    reason: if relative_is_utf8 {
                        ReasonCode::Io
                    } else {
                        ReasonCode::Path
                    },
                    diagnostic,
                });
                continue;
            }
        };

        if metadata_is_link(&metadata) {
            immediate.push(ImmediateIssue {
                reason: if relative_is_utf8 {
                    ReasonCode::Special
                } else {
                    ReasonCode::Path
                },
                diagnostic,
            });
            continue;
        }

        if metadata.is_dir() {
            walk_directory(
                &source_path,
                &relative,
                candidates,
                immediate,
            );
            continue;
        }

        if !relative_is_utf8 {
            immediate.push(ImmediateIssue {
                reason: ReasonCode::Path,
                diagnostic,
            });
            continue;
        }

        if !metadata.is_file() {
            immediate.push(ImmediateIssue {
                reason: ReasonCode::Special,
                diagnostic,
            });
            continue;
        }

        if has_pdf_extension(&source_path) {
            candidates.push(SourceFile {
                absolute: source_path,
                relative,
                diagnostic,
            });
        } else {
            immediate.push(ImmediateIssue {
                reason: ReasonCode::Unsupported,
                diagnostic,
            });
        }
    }
}

fn plan_candidates(
    output_root: &Path,
    candidates: Vec<SourceFile>,
) -> (Vec<PlannedTask>, Vec<ImmediateIssue>) {
    if candidates.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let mapped: Vec<PathBuf> = candidates
        .iter()
        .map(|candidate| mapped_relative_path(&candidate.relative))
        .collect();
    let keys: Vec<String> = mapped
        .iter()
        .map(|path| normalized_relative_key(path))
        .collect();

    let mut buckets: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, key) in keys.iter().enumerate() {
        buckets.entry(key.clone()).or_default().push(index);
    }

    let mut colliding = vec![false; candidates.len()];

    for indices in buckets.values() {
        if indices.len() > 1 {
            for index in indices {
                colliding[*index] = true;
            }
        }
    }

    // A file target may not occupy the parent path of another target.
    for (index, key) in keys.iter().enumerate() {
        for (offset, byte) in key.bytes().enumerate() {
            if byte != b'/' || offset == 0 {
                continue;
            }

            let prefix = &key[..offset];
            if let Some(parent_indices) = buckets.get(prefix) {
                colliding[index] = true;
                for parent_index in parent_indices {
                    colliding[*parent_index] = true;
                }
            }
        }
    }

    let mut planned = Vec::new();
    let mut issues = Vec::new();

    for (index, candidate) in candidates.into_iter().enumerate() {
        if colliding[index] {
            issues.push(ImmediateIssue {
                reason: ReasonCode::Collision,
                diagnostic: candidate.diagnostic,
            });
            continue;
        }

        let target = output_root.join(&mapped[index]);
        let Some(parent) = target.parent() else {
            issues.push(ImmediateIssue {
                reason: ReasonCode::Io,
                diagnostic: candidate.diagnostic,
            });
            continue;
        };

        if check_existing_path_no_links(parent).is_err() {
            issues.push(ImmediateIssue {
                reason: ReasonCode::Io,
                diagnostic: candidate.diagnostic,
            });
            continue;
        }

        match fs::symlink_metadata(&target) {
            Ok(_) => {
                issues.push(ImmediateIssue {
                    reason: ReasonCode::Exists,
                    diagnostic: candidate.diagnostic,
                });
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                planned.push(PlannedTask {
                    source: candidate.absolute,
                    target,
                    diagnostic: candidate.diagnostic,
                });
            }
            Err(_) => {
                issues.push(ImmediateIssue {
                    reason: ReasonCode::Io,
                    diagnostic: candidate.diagnostic,
                });
            }
        }
    }

    (planned, issues)
}

fn mapped_relative_path(relative: &Path) -> PathBuf {
    let Some(file_name) =
        relative.file_name().and_then(OsStr::to_str)
    else {
        return relative.to_path_buf();
    };

    let mut appended = OsString::from(file_name);
    appended.push(".pdf");

    match relative.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            parent.join(appended)
        }
        _ => PathBuf::from(appended),
    }
}

fn normalized_relative_key(path: &Path) -> String {
    let mut key = String::new();

    for component in path.components() {
        if let Component::Normal(part) = component {
            if !key.is_empty() {
                key.push('/');
            }
            key.push_str(part.to_str().unwrap_or(""));
        }
    }

    key.chars()
        .map(|character| {
            if character.is_ascii_uppercase() {
                character.to_ascii_lowercase()
            } else {
                character
            }
        })
        .collect()
}

fn run_with_panic_capture<F>(operation: F) -> Conclusion
where
    F: FnOnce() -> Conclusion,
{
    let _guard = PanicHookGuard::new();

    match panic::catch_unwind(AssertUnwindSafe(operation)) {
        Ok(conclusion) => conclusion,
        Err(_) => Conclusion::Issue(ReasonCode::Internal),
    }
}

struct PanicHookGuard;

impl PanicHookGuard {
    fn new() -> Self {
        // Panics caught at task boundaries are converted to INTERNAL; their
        // default hook output must not leak into the protocol stderr stream.
        panic::set_hook(Box::new(|_| {}));
        Self
    }
}

impl Drop for PanicHookGuard {
    fn drop(&mut self) {
        let _ = panic::take_hook();
    }
}

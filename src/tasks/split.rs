//! Per-item and command-level execution for `format-forge pdf split`.
//!
//! One input PDF is split into `page-0001.pdf`, `page-0002.pdf`, ... inside a
//! sibling temporary directory. Every staged page is re-opened and validated
//! before the final directory is created exclusively and populated without
//! overwriting existing entries.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Component, Path, PathBuf};

use lopdf::{Dictionary, Document, Object};
use rayon::prelude::*;
use rayon::ThreadPool;

use crate::cli::PdfSplitCommand;
use crate::diagnostics::{BatchDiagnostics, DiagnosticPath};
use crate::error::{ReasonCode, StartupCode, StartupError};
use crate::path::validate::{
    validate_batch_output_root, validate_input_root,
    validate_split_output_target,
};
use crate::pdf::{
    load_pdf, split, verify_pdf_file, PageLimit, MAX_SPLIT_PAGES,
};
use crate::platform::{self, RootKind};
use crate::staging::{split_page_path, SplitStaging};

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

/// Executes the `pdf split` command for one file or a directory tree.
pub fn run_split_command(
    command: &PdfSplitCommand,
) -> Result<BatchDiagnostics, StartupError> {
    let input_value = command.input();
    let input: &Path = input_value.as_ref();
    let output_value = command.output_dir();
    let output: &Path = output_value.as_ref();

    let root_kind = validate_input_root(input)?;
    let jobs: usize = command.jobs().into();

    match root_kind {
        RootKind::File => {
            run_single_file(input, output, jobs)
        }
        RootKind::Directory => {
            run_directory(input, output, jobs)
        }
    }
}

fn run_single_file(
    input: &Path,
    output: &Path,
    jobs: usize,
) -> Result<BatchDiagnostics, StartupError> {
    let same = platform::same_file(input, output)
        .map_err(|_| StartupError::new(StartupCode::Output))?;

    if same {
        return Err(StartupError::new(StartupCode::Output));
    }

    let validated = validate_split_output_target(output)?;
    let target = validated.path().to_path_buf();

    let pool = build_pool(jobs)?;
    validated.create_missing_parent_dirs()?;

    let display = DiagnosticPath::from_file_name(input)
        .ok_or_else(|| StartupError::new(StartupCode::Input))?;

    let mut diagnostics = BatchDiagnostics::new();

    if !has_pdf_extension(input) {
        diagnostics.record_issue(ReasonCode::Unsupported, display);
        return Ok(diagnostics);
    }

    match fs::symlink_metadata(&target) {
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

    let task = PlannedTask {
        source: input.to_path_buf(),
        target,
        diagnostic: display,
    };

    run_planned_tasks(
        &pool,
        std::slice::from_ref(&task),
        &mut diagnostics,
    );

    Ok(diagnostics)
}

fn run_directory(
    input: &Path,
    output: &Path,
    jobs: usize,
) -> Result<BatchDiagnostics, StartupError> {
    let validated = validate_batch_output_root(input, output)?;
    let output_root = validated.path().to_path_buf();

    let pool = build_pool(jobs)?;
    validated.create_output_root()?;

    let (candidates, immediate_issues) = collect_sources(input);
    let mut diagnostics = BatchDiagnostics::new();

    for issue in immediate_issues {
        diagnostics.record_issue(issue.reason, issue.diagnostic);
    }

    let (planned, planning_issues) =
        plan_candidates(&output_root, candidates);

    for issue in planning_issues {
        diagnostics.record_issue(issue.reason, issue.diagnostic);
    }

    run_planned_tasks(&pool, &planned, &mut diagnostics);

    Ok(diagnostics)
}

fn build_pool(jobs: usize) -> Result<ThreadPool, StartupError> {
    rayon::ThreadPoolBuilder::new()
        .num_threads(jobs)
        .build()
        .map_err(|_| StartupError::new(StartupCode::Pool))
}

fn run_planned_tasks(
    pool: &ThreadPool,
    planned: &[PlannedTask],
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
                .map(execute_planned_task)
                .collect::<Vec<Conclusion>>()
        })
    };

    for (task, outcome) in planned.iter().zip(outcomes.into_iter()) {
        match outcome {
            Conclusion::Ok => diagnostics.record_ok(),
            Conclusion::Issue(reason) => {
                diagnostics.record_issue(reason, task.diagnostic.clone());
            }
        }
    }
}

fn execute_planned_task(task: &PlannedTask) -> Conclusion {
    match fs::symlink_metadata(&task.target) {
        Ok(_) => return Conclusion::Issue(ReasonCode::Exists),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Conclusion::Issue(ReasonCode::Io),
    }

    let Some(parent) = task.target.parent() else {
        return Conclusion::Issue(ReasonCode::Io);
    };

    if check_existing_path_no_links(parent).is_err() {
        return Conclusion::Issue(ReasonCode::Io);
    }

    if platform::create_parent_dirs_safe(&task.target).is_err() {
        return Conclusion::Issue(ReasonCode::Io);
    }

    if platform::ensure_target_parent_safe(&task.target).is_err() {
        return Conclusion::Issue(ReasonCode::Io);
    }

    match run_split(&task.source, &task.target) {
        Ok(()) => Conclusion::Ok,
        Err(reason) => Conclusion::Issue(reason),
    }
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
    appended.push(".pages");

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

fn has_pdf_extension(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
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

struct PanicHookGuard;

impl PanicHookGuard {
    fn new() -> Self {
        panic::set_hook(Box::new(|_| {}));
        Self
    }
}

impl Drop for PanicHookGuard {
    fn drop(&mut self) {
        let _ = panic::take_hook();
    }
}

/// Executes one PDF split item.
///
/// `source` is a regular PDF input file and `final_dir` is the mapped split
/// output directory. Path and root validation, including overlap and already
/// existing targets, is performed by preflight before this entry. A target
/// occupied concurrently is still reported as [`ReasonCode::Exists`].
///
/// The return value identifies the single conclusion for this item; successful
/// items produce no diagnostic line. Unexpected unwind panics are reported as
/// [`ReasonCode::Internal`].
pub fn run_split<P, Q>(source: P, final_dir: Q) -> Result<(), ReasonCode>
where
    P: AsRef<Path>,
    Q: AsRef<Path>,
{
    let source = source.as_ref();
    let final_dir = final_dir.as_ref();

    match panic::catch_unwind(AssertUnwindSafe(|| {
        split_inner(source, final_dir)
    })) {
        Ok(result) => result,
        Err(_) => Err(ReasonCode::Internal),
    }
}

/// Module-style entry point for task dispatchers.
pub fn run<P, Q>(source: P, final_dir: Q) -> Result<(), ReasonCode>
where
    P: AsRef<Path>,
    Q: AsRef<Path>,
{
    run_split(source, final_dir)
}

/// Descriptive alias for callers that name PDF operations explicitly.
pub fn split_pdf<P, Q>(source: P, final_dir: Q) -> Result<(), ReasonCode>
where
    P: AsRef<Path>,
    Q: AsRef<Path>,
{
    run_split(source, final_dir)
}

fn split_inner(source: &Path, final_dir: &Path) -> Result<(), ReasonCode> {
    let validated = load_pdf(source, PageLimit::Split)
        .map_err(|error| error.reason_code())?;

    let pages = split(&validated)
        .map_err(|error| error.reason_code())?;

    if pages.is_empty() {
        return Err(ReasonCode::InvalidPdf);
    }
    if pages.len() > MAX_SPLIT_PAGES {
        return Err(ReasonCode::Limit);
    }

    let expected_pages = read_page_fingerprints(source)
        .map_err(|_| ReasonCode::InvalidPdf)?;
    if expected_pages.len() != pages.len() {
        return Err(ReasonCode::InvalidPdf);
    }

    let mut staging = SplitStaging::new(final_dir)
        .map_err(|_| ReasonCode::Io)?;

    for (index, page_bytes) in pages.iter().enumerate() {
        let page_number = index + 1;
        staging
            .write_page_bytes(page_number, page_bytes)
            .map_err(|_| ReasonCode::Io)?;
    }

    staging
        .commit_verified(move |temp_dir, page_count| {
            verify_staged_pages(
                temp_dir,
                page_count,
                &expected_pages,
            )
        })
        .map_err(|error| error.reason_code())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PageFingerprint {
    rotation: u16,
    media_box: Option<PageBox>,
    crop_box: Option<PageBox>,
    resources_hash: u64,
    content_hash: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PageBox {
    values: [PdfNumber; 4],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PdfNumber {
    Integer(i64),
    Real(u64),
}

#[derive(Debug, Clone, Copy, Default)]
struct InheritedAttributes<'a> {
    rotation: Option<i64>,
    media_box: Option<&'a Object>,
    crop_box: Option<&'a Object>,
    resources: Option<&'a Object>,
}

fn verify_staged_pages(
    temp_dir: &Path,
    page_count: usize,
    expected_pages: &[PageFingerprint],
) -> Result<(), ReasonCode> {
    if page_count == 0 {
        return Err(ReasonCode::InvalidPdf);
    }
    if page_count > MAX_SPLIT_PAGES {
        return Err(ReasonCode::Limit);
    }
    if expected_pages.len() != page_count {
        return Err(ReasonCode::InvalidPdf);
    }

    for (index, expected) in expected_pages.iter().enumerate() {
        let page_number = index + 1;
        let page_path = split_page_path(temp_dir, page_number);

        verify_pdf_file(&page_path)
            .map_err(|error| error.reason_code())?;

        let actual_pages = read_page_fingerprints(&page_path)
            .map_err(|_| ReasonCode::InvalidPdf)?;

        if actual_pages.len() != 1 || actual_pages[0] != *expected {
            return Err(ReasonCode::InvalidPdf);
        }
    }

    Ok(())
}

fn read_page_fingerprints(path: &Path) -> Result<Vec<PageFingerprint>, ()> {
    let document = Document::load(path).map_err(|_| ())?;
    collect_page_fingerprints(&document)
}

fn collect_page_fingerprints(
    document: &Document,
) -> Result<Vec<PageFingerprint>, ()> {
    let catalog = document.catalog().map_err(|_| ())?;
    let root_pages = catalog.get(b"Pages").map_err(|_| ())?;

    let mut stack: Vec<(&Object, InheritedAttributes<'_>)> =
        vec![(root_pages, InheritedAttributes::default())];
    let mut visited: HashSet<(u32, u16)> = HashSet::new();
    let mut resource_cache: HashMap<(u32, u16), u64> = HashMap::new();
    let mut fingerprints = Vec::new();

    while let Some((object, inherited)) = stack.pop() {
        let resolved =
            resolve_page_tree_node(document, object, &mut visited)?;
        let dictionary = match resolved {
            Object::Dictionary(dictionary) => dictionary,
            _ => return Err(()),
        };

        let node_type = match dictionary.get(b"Type") {
            Ok(value) => match resolve_object(document, value)? {
                Object::Name(name) => Some(name.as_slice()),
                Object::Null => None,
                _ => return Err(()),
            },
            Err(_) => None,
        };

        let rotation =
            optional_integer(document, dictionary, b"Rotate")?
                .or(inherited.rotation);
        let media_box =
            own_inherited_object(document, dictionary, b"MediaBox")?
                .or(inherited.media_box);
        let crop_box =
            own_inherited_object(document, dictionary, b"CropBox")?
                .or(inherited.crop_box);
        let resources =
            own_inherited_object(document, dictionary, b"Resources")?
                .or(inherited.resources);

        let effective = InheritedAttributes {
            rotation,
            media_box,
            crop_box,
            resources,
        };

        let is_pages = match node_type {
            Some(name) if name == &b"Page"[..] => false,
            Some(name) if name == &b"Pages"[..] => true,
            Some(_) => return Err(()),
            None => dictionary.get(b"Kids").is_ok(),
        };

        if is_pages {
            let kids_object =
                dictionary.get(b"Kids").map_err(|_| ())?;
            let kids = match resolve_object(document, kids_object)? {
                Object::Array(kids) => kids,
                _ => return Err(()),
            };

            for kid in kids.iter().rev() {
                stack.push((kid, effective));
            }
            continue;
        }

        let rotation =
            normalize_rotation(effective.rotation.unwrap_or(0));
        let media_box =
            parse_page_box(document, effective.media_box)?;
        let explicit_crop_box =
            parse_page_box(document, effective.crop_box)?;
        let crop_box = explicit_crop_box.or(media_box);
        let resources_hash = page_resources_hash(
            document,
            effective.resources,
            &mut resource_cache,
        )?;
        let content_hash =
            page_content_hash(document, dictionary)?;

        fingerprints.push(PageFingerprint {
            rotation,
            media_box,
            crop_box,
            resources_hash,
            content_hash,
        });

        if fingerprints.len() > MAX_SPLIT_PAGES {
            return Err(());
        }
    }

    Ok(fingerprints)
}

fn resolve_page_tree_node<'a>(
    document: &'a Document,
    object: &'a Object,
    visited: &mut HashSet<(u32, u16)>,
) -> Result<&'a Object, ()> {
    let mut current = object;

    for _ in 0..32 {
        match current {
            Object::Reference(id) => {
                if !visited.insert(*id) {
                    return Err(());
                }
                current = document
                    .get_object(*id)
                    .map_err(|_| ())?;
            }
            _ => return Ok(current),
        }
    }

    Err(())
}

fn resolve_object<'a>(
    document: &'a Document,
    object: &'a Object,
) -> Result<&'a Object, ()> {
    let mut current = object;

    for _ in 0..32 {
        match current {
            Object::Reference(id) => {
                current = document
                    .get_object(*id)
                    .map_err(|_| ())?;
            }
            _ => return Ok(current),
        }
    }

    Err(())
}

fn optional_integer(
    document: &Document,
    dictionary: &Dictionary,
    key: &[u8],
) -> Result<Option<i64>, ()> {
    match dictionary.get(key) {
        Err(_) => Ok(None),
        Ok(object) => match resolve_object(document, object)? {
            Object::Integer(value) => Ok(Some(*value)),
            Object::Null => Ok(None),
            _ => Err(()),
        },
    }
}

fn own_inherited_object<'a>(
    document: &'a Document,
    dictionary: &'a Dictionary,
    key: &[u8],
) -> Result<Option<&'a Object>, ()> {
    match dictionary.get(key) {
        Err(_) => Ok(None),
        Ok(object) => match resolve_object(document, object)? {
            Object::Null => Ok(None),
            _ => Ok(Some(object)),
        },
    }
}

fn parse_page_box(
    document: &Document,
    object: Option<&Object>,
) -> Result<Option<PageBox>, ()> {
    let Some(object) = object else {
        return Ok(None);
    };

    let resolved = resolve_object(document, object)?;
    if matches!(resolved, Object::Null) {
        return Ok(None);
    }

    let entries = match resolved {
        Object::Array(entries) => entries,
        _ => return Err(()),
    };

    if entries.len() != 4 {
        return Err(());
    }

    let mut values = [PdfNumber::Integer(0); 4];

    for (index, entry) in entries.iter().enumerate() {
        let value = resolve_object(document, entry)?;
        values[index] = match value {
            Object::Integer(number) => PdfNumber::Integer(*number),
            Object::Real(number) => {
                PdfNumber::Real(f64::from(*number).to_bits())
            }
            _ => return Err(()),
        };
    }

    Ok(Some(PageBox { values }))
}

fn normalize_rotation(rotation: i64) -> u16 {
    rotation.rem_euclid(360) as u16
}

const HASH_TAG_CYCLE: u64 = 0;
const HASH_TAG_NULL: u64 = 1;
const HASH_TAG_BOOLEAN: u64 = 2;
const HASH_TAG_INTEGER: u64 = 3;
const HASH_TAG_REAL: u64 = 4;
const HASH_TAG_NAME: u64 = 5;
const HASH_TAG_STRING: u64 = 6;
const HASH_TAG_ARRAY: u64 = 7;
const HASH_TAG_DICTIONARY: u64 = 8;
const HASH_TAG_STREAM: u64 = 9;

fn page_resources_hash(
    document: &Document,
    resources: Option<&Object>,
    cache: &mut HashMap<(u32, u16), u64>,
) -> Result<u64, ()> {
    let Some(object) = resources else {
        return Ok(empty_dictionary_hash());
    };

    match resolve_object(document, object)? {
        Object::Null => Ok(empty_dictionary_hash()),
        Object::Dictionary(_) => {
            let mut active = HashSet::new();
            let (hash, _) = hash_pdf_object(
                document,
                object,
                &mut active,
                cache,
                0,
            )?;
            Ok(hash)
        }
        _ => Err(()),
    }
}

fn empty_dictionary_hash() -> u64 {
    let mut state = hash_tagged(HASH_TAG_DICTIONARY);
    absorb_u64(&mut state, 0);
    state
}

fn hash_tagged(tag: u64) -> u64 {
    let mut state = FNV_OFFSET_BASIS;
    absorb_u64(&mut state, tag);
    state
}

fn hash_pdf_object(
    document: &Document,
    object: &Object,
    active: &mut HashSet<(u32, u16)>,
    cache: &mut HashMap<(u32, u16), u64>,
    depth: usize,
) -> Result<(u64, bool), ()> {
    if depth > 128 {
        return Err(());
    }

    match object {
        Object::Reference(id) => {
            let id = *id;

            if active.contains(&id) {
                return Ok((hash_tagged(HASH_TAG_CYCLE), true));
            }

            if let Some(hash) = cache.get(&id) {
                return Ok((*hash, false));
            }

            active.insert(id);
            let result = document
                .get_object(id)
                .map_err(|_| ())
                .and_then(|target| {
                    hash_pdf_object(
                        document,
                        target,
                        active,
                        cache,
                        depth + 1,
                    )
                });
            active.remove(&id);

            let (hash, saw_cycle) = result?;

            if !saw_cycle {
                cache.insert(id, hash);
            }

            Ok((hash, saw_cycle))
        }
        Object::Null => {
            Ok((hash_tagged(HASH_TAG_NULL), false))
        }
        Object::Boolean(value) => {
            let mut state = hash_tagged(HASH_TAG_BOOLEAN);
            absorb_u64(&mut state, if *value { 1 } else { 0 });
            Ok((state, false))
        }
        Object::Integer(value) => {
            let mut state = hash_tagged(HASH_TAG_INTEGER);
            absorb_u64(&mut state, *value as u64);
            Ok((state, false))
        }
        Object::Real(value) => {
            let mut state = hash_tagged(HASH_TAG_REAL);
            let bits = f64::from(*value).to_bits();
            absorb_u64(&mut state, bits);
            Ok((state, false))
        }
        Object::Name(name) => {
            let mut state = hash_tagged(HASH_TAG_NAME);
            absorb_bytes(&mut state, name);
            Ok((state, false))
        }
        Object::String(bytes, _) => {
            let mut state = hash_tagged(HASH_TAG_STRING);
            absorb_bytes(&mut state, bytes);
            Ok((state, false))
        }
        Object::Array(entries) => {
            let mut state = hash_tagged(HASH_TAG_ARRAY);
            absorb_u64(&mut state, entries.len() as u64);
            let mut saw_cycle = false;

            for entry in entries {
                let (child_hash, child_cycle) =
                    hash_pdf_object(
                        document,
                        entry,
                        active,
                        cache,
                        depth + 1,
                    )?;
                absorb_u64(&mut state, child_hash);
                saw_cycle |= child_cycle;
            }

            Ok((state, saw_cycle))
        }
        Object::Dictionary(dictionary) => {
            hash_pdf_dictionary(
                document,
                dictionary,
                active,
                cache,
                depth,
            )
        }
        Object::Stream(stream) => {
            let mut state = hash_tagged(HASH_TAG_STREAM);
            let (dictionary_hash, saw_cycle) =
                hash_pdf_dictionary(
                    document,
                    &stream.dict,
                    active,
                    cache,
                    depth + 1,
                )?;
            absorb_u64(&mut state, dictionary_hash);
            absorb_bytes(&mut state, &stream.content);
            Ok((state, saw_cycle))
        }
    }
}

fn hash_pdf_dictionary(
    document: &Document,
    dictionary: &Dictionary,
    active: &mut HashSet<(u32, u16)>,
    cache: &mut HashMap<(u32, u16), u64>,
    depth: usize,
) -> Result<(u64, bool), ()> {
    let mut entries: Vec<_> = dictionary.iter().collect();
    entries.sort_by(|left, right| {
        left.0[..].cmp(&right.0[..])
    });

    let mut state = hash_tagged(HASH_TAG_DICTIONARY);
    absorb_u64(&mut state, entries.len() as u64);
    let mut saw_cycle = false;

    for (key, value) in entries {
        absorb_bytes(&mut state, key);
        let (child_hash, child_cycle) =
            hash_pdf_object(
                document,
                value,
                active,
                cache,
                depth + 1,
            )?;
        absorb_u64(&mut state, child_hash);
        saw_cycle |= child_cycle;
    }

    Ok((state, saw_cycle))
}

const FNV_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
const FNV_PRIME: u64 = 0x100000001b3;

fn page_content_hash(
    document: &Document,
    dictionary: &Dictionary,
) -> Result<u64, ()> {
    let mut state = FNV_OFFSET_BASIS;

    let contents = dictionary.get(b"Contents").ok();
    let Some(contents) = contents else {
        absorb_u64(&mut state, 0);
        return Ok(state);
    };

    match resolve_object(document, contents)? {
        Object::Null => {
            absorb_u64(&mut state, 0);
        }
        Object::Stream(stream) => {
            absorb_u64(&mut state, 1);
            absorb_bytes(&mut state, &stream.content);
        }
        Object::Array(entries) => {
            absorb_u64(&mut state, entries.len() as u64);
            for entry in entries {
                match resolve_object(document, entry)? {
                    Object::Stream(stream) => {
                        absorb_bytes(&mut state, &stream.content);
                    }
                    _ => return Err(()),
                }
            }
        }
        _ => return Err(()),
    }

    Ok(state)
}

fn absorb_u64(state: &mut u64, value: u64) {
    for byte in value.to_le_bytes() {
        *state ^= u64::from(byte);
        *state = (*state).wrapping_mul(FNV_PRIME);
    }
}

fn absorb_bytes(state: &mut u64, bytes: &[u8]) {
    absorb_u64(state, bytes.len() as u64);
    for &byte in bytes {
        *state ^= u64::from(byte);
        *state = (*state).wrapping_mul(FNV_PRIME);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staged_verification_rejects_zero_pages() {
        assert_eq!(
            verify_staged_pages(Path::new("."), 0, &[]),
            Err(ReasonCode::InvalidPdf)
        );
    }

    #[test]
    fn staged_verification_rejects_more_than_split_limit() {
        assert_eq!(
            verify_staged_pages(
                Path::new("."),
                MAX_SPLIT_PAGES + 1,
                &[],
            ),
            Err(ReasonCode::Limit)
        );
    }

    #[test]
    fn staged_verification_rejects_missing_expected_snapshot() {
        assert_eq!(
            verify_staged_pages(Path::new("."), 1, &[]),
            Err(ReasonCode::InvalidPdf)
        );
    }
}

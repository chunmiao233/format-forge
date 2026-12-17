use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::native;
use crate::settings::ExportMode;

pub const IMAGE_MAX_BYTES: u64 = 64 * 1024 * 1024;
pub const PDF_MAX_BYTES: u64 = 128 * 1024 * 1024;
pub const MERGE_TOTAL_MAX_BYTES: u64 = 256 * 1024 * 1024;
pub const MERGE_MIN_FILES: usize = 2;
pub const MERGE_MAX_FILES: usize = 64;
pub const IMAGE_MAX_DIMENSION: u32 = 16_384;
pub const IMAGE_MAX_PIXELS: u64 = 40_000_000;
pub const PDF_MAX_PAGES: u64 = 1_000;
pub const SPLIT_MAX_PAGES: u64 = 200;
pub const MAX_COMPONENT_UTF16: usize = 255;
pub const MAX_PATH_UTF16: usize = 32_767;

const IMAGE_INPUTS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "gif", "bmp", "tiff", "tif", "avif",
];
const AUDIO_INPUTS: &[&str] = &[
    "mp3", "wav", "flac", "ogg", "m4a", "aac", "opus",
];
const VIDEO_INPUTS: &[&str] = &["mp4", "mkv", "webm", "mov", "avi"];
const PDF_INPUTS: &[&str] = &["pdf"];
const AUDIO_BITRATES: [i64; 7] = [64, 96, 128, 160, 192, 256, 320];
const PDF_OPERATIONS: [PdfOperation; 5] = [
    PdfOperation::Merge,
    PdfOperation::Split,
    PdfOperation::Rotate,
    PdfOperation::Extract,
    PdfOperation::Compress,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Section {
    Image,
    Audio,
    Video,
    Pdf,
}

impl Section {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::Pdf => "pdf",
        }
    }

    pub const fn inputs(self) -> &'static [&'static str] {
        match self {
            Self::Image => IMAGE_INPUTS,
            Self::Audio => AUDIO_INPUTS,
            Self::Video => VIDEO_INPUTS,
            Self::Pdf => PDF_INPUTS,
        }
    }

    pub const fn targets(self) -> &'static [&'static str] {
        match self {
            Self::Image => &crate::settings::IMAGE_TARGETS,
            Self::Audio => &crate::settings::AUDIO_TARGETS,
            Self::Video => &crate::settings::VIDEO_TARGETS,
            Self::Pdf => &[],
        }
    }

    pub const fn default_target(self) -> Option<&'static str> {
        match self {
            Self::Image => Some("jpg"),
            Self::Audio => Some("mp3"),
            Self::Video => Some("mp4"),
            Self::Pdf => None,
        }
    }

    pub const fn fixed_target(self) -> Option<&'static str> {
        match self {
            Self::Pdf => Some("pdf"),
            _ => None,
        }
    }

    fn capability(self) -> SectionCapability {
        match self {
            Self::Pdf => SectionCapability {
                id: self,
                inputs: self.inputs().to_vec(),
                targets: Vec::new(),
                default_target: None,
                fixed_target: Some("pdf"),
                operations: PDF_OPERATIONS.to_vec(),
                default_operation: Some(PdfOperation::Merge),
                max_input_bytes: Some(PDF_MAX_BYTES),
                merge_min_files: Some(MERGE_MIN_FILES as u64),
                merge_max_files: Some(MERGE_MAX_FILES as u64),
            },
            _ => SectionCapability {
                id: self,
                inputs: self.inputs().to_vec(),
                targets: self.targets().to_vec(),
                default_target: self.default_target(),
                fixed_target: None,
                operations: Vec::new(),
                default_operation: None,
                max_input_bytes: match self {
                    Self::Image => Some(IMAGE_MAX_BYTES),
                    _ => None,
                },
                merge_min_files: None,
                merge_max_files: None,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PdfOperation {
    Merge,
    Split,
    Rotate,
    Extract,
    Compress,
}

impl PdfOperation {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Split => "split",
            Self::Rotate => "rotate",
            Self::Extract => "extract",
            Self::Compress => "compress",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityTable {
    pub sections: Vec<SectionCapability>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionCapability {
    pub id: Section,
    pub inputs: Vec<&'static str>,
    pub targets: Vec<&'static str>,
    pub default_target: Option<&'static str>,
    pub fixed_target: Option<&'static str>,
    pub operations: Vec<PdfOperation>,
    pub default_operation: Option<PdfOperation>,
    pub max_input_bytes: Option<u64>,
    pub merge_min_files: Option<u64>,
    pub merge_max_files: Option<u64>,
}

pub fn capability_table() -> CapabilityTable {
    CapabilityTable {
        sections: [
            Section::Image,
            Section::Audio,
            Section::Video,
            Section::Pdf,
        ]
        .into_iter()
        .map(Section::capability)
        .collect(),
    }
}

pub fn capability(section: Section) -> SectionCapability {
    section.capability()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReasonCode {
    #[serde(rename = "ARGS")]
    Args,
    #[serde(rename = "INPUT")]
    Input,
    #[serde(rename = "OUTPUT")]
    Output,
    #[serde(rename = "POOL")]
    Pool,
    #[serde(rename = "SPECIAL")]
    Special,
    #[serde(rename = "UNSUPPORTED")]
    Unsupported,
    #[serde(rename = "EXISTS")]
    Exists,
    #[serde(rename = "PATH")]
    Path,
    #[serde(rename = "COLLISION")]
    Collision,
    #[serde(rename = "IO")]
    Io,
    #[serde(rename = "LIMIT")]
    Limit,
    #[serde(rename = "ENGINE")]
    Engine,
    #[serde(rename = "TRANSCODE")]
    Transcode,
    #[serde(rename = "INVALID_IMAGE")]
    InvalidImage,
    #[serde(rename = "ENCODE")]
    Encode,
    #[serde(rename = "INVALID_PDF")]
    InvalidPdf,
    #[serde(rename = "ENCRYPTED")]
    Encrypted,
    #[serde(rename = "PAGE_RANGE")]
    PageRange,
    #[serde(rename = "PDF_WRITE")]
    PdfWrite,
    #[serde(rename = "INTERNAL")]
    Internal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum LimitKey {
    #[serde(rename = "image")]
    Image,
    #[serde(rename = "pdf.merge")]
    PdfMerge,
    #[serde(rename = "pdf.split")]
    PdfSplit,
    #[serde(rename = "pdf.other")]
    PdfOther,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MeasureUnit {
    Bytes,
    Files,
    Pages,
    Pixels,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanIssue {
    pub code: ReasonCode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<LimitKey>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measured: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measured_unit: Option<MeasureUnit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bound: Option<u64>,
}

impl PlanIssue {
    pub fn new(code: ReasonCode) -> Self {
        Self {
            code,
            field: None,
            limit: None,
            measured: None,
            measured_unit: None,
            bound: None,
        }
    }

    pub fn with_field(mut self, field: &str) -> Self {
        self.field = Some(field.to_owned());
        self
    }
}

pub type ApiError = PlanIssue;

fn field_issue(field: &str) -> PlanIssue {
    PlanIssue::new(ReasonCode::Args).with_field(field)
}

fn limit_issue(
    key: LimitKey,
    measured: u64,
    unit: MeasureUnit,
    bound: u64,
) -> PlanIssue {
    PlanIssue {
        code: ReasonCode::Limit,
        field: None,
        limit: Some(key),
        measured: Some(measured),
        measured_unit: Some(unit),
        bound: Some(bound),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RejectReason {
    WrongType,
    Unsupported,
    Directory,
    NoExtension,
    Link,
    Special,
    Unreadable,
    Duplicate,
    Path,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AcceptedItem {
    pub id: u64,
    pub name: String,
    pub path: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RejectedPath {
    pub name: String,
    pub reason: RejectReason,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectResult {
    pub accepted: Vec<AcceptedItem>,
    pub rejected: Vec<RejectedPath>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResizeRequest {
    pub width: String,
    pub height: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConversionOptions {
    pub resize: Option<ResizeRequest>,
    pub quality: Option<String>,
    pub bitrate: Option<i64>,
    pub mute: Option<bool>,
    pub angle: Option<i64>,
    pub pages: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NamingRules {
    pub prefix: String,
    pub suffix: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExportRequest {
    pub mode: ExportMode,
    pub directory: Option<String>,
}

impl Default for ExportRequest {
    fn default() -> Self {
        Self {
            mode: ExportMode::Source,
            directory: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanRequest {
    pub section: Section,
    #[serde(default)]
    pub source_ids: Vec<u64>,
    #[serde(default)]
    pub operation: Option<PdfOperation>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub options: ConversionOptions,
    #[serde(default)]
    pub rules: NamingRules,
    #[serde(default)]
    pub overrides: BTreeMap<String, Option<String>>,
    #[serde(default)]
    pub export: ExportRequest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RowDisposition {
    Ready,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputKind {
    File,
    Directory,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedOutput {
    pub kind: OutputKind,
    pub path: String,
    pub directory: String,
    pub file_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_page: Option<String>,
    pub state: RowDisposition,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<PlanIssue>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanRow {
    pub id: u64,
    pub name: String,
    pub path: String,
    pub bytes: u64,
    pub input_extension: String,
    pub state: RowDisposition,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<PlanIssue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duplicate_of: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<PlannedOutput>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanCounts {
    pub total: usize,
    pub ready: usize,
    pub skipped: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanResponse {
    pub revision: u64,
    pub section: Section,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<PdfOperation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub rows: Vec<PlanRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merged_output: Option<PlannedOutput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merged_issue: Option<PlanIssue>,
    pub shared_issues: Vec<PlanIssue>,
    pub counts: PlanCounts,
    pub can_start: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PageRange {
    pub start: u64,
    pub end: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageSelection {
    pub raw: String,
    pub ranges: Vec<PageRange>,
}

impl PageSelection {
    pub fn max_page(&self) -> u64 {
        self.ranges
            .iter()
            .map(|range| range.end)
            .max()
            .unwrap_or(0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ResizeValue {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum PreparedOptions {
    Image {
        resize: Option<ResizeValue>,
        quality: Option<u8>,
    },
    Audio {
        bitrate: Option<u32>,
    },
    Video {
        mute: bool,
    },
    Pdf {
        operation: PdfOperation,
        angle: Option<u16>,
        pages: Option<PageSelection>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FrozenTaskKind {
    Single,
    Merge,
    Split,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrozenSource {
    pub id: u64,
    pub name: String,
    pub path: String,
    pub bytes: u64,
    pub canonical_extension: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrozenOutput {
    pub kind: OutputKind,
    pub path: String,
    pub directory: String,
    pub file_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_page: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrozenTask {
    pub id: u64,
    pub kind: FrozenTaskKind,
    pub sources: Vec<FrozenSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<FrozenOutput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<PlanIssue>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrozenBatch {
    pub revision: u64,
    pub section: Section,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<PdfOperation>,
    pub target: String,
    pub options: PreparedOptions,
    pub tasks: Vec<FrozenTask>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct FileIdentity {
    volume: u64,
    index: u64,
}

#[derive(Debug, Clone)]
struct Probe {
    name: String,
    bytes: u64,
    identity: Option<FileIdentity>,
    canonical_path: String,
    canonical_key: String,
}

#[derive(Debug, Clone)]
struct SourceRecord {
    id: u64,
    section: Section,
    name: String,
    path: String,
    bytes: u64,
    canonical_ext: String,
    identity: Option<FileIdentity>,
    canonical_key: String,
}

impl SourceRecord {
    fn dedupe_key(&self) -> String {
        match self.identity {
            Some(identity) => format!("i:{}:{}", identity.volume, identity.index),
            None => format!("p:{}", self.canonical_key),
        }
    }
}

struct PlannerInner {
    next_id: u64,
    revision: u64,
    records: BTreeMap<u64, SourceRecord>,
    active: Vec<u64>,
}

impl PlannerInner {
    fn new() -> Self {
        Self {
            next_id: 1,
            revision: 0,
            records: BTreeMap::new(),
            active: Vec::new(),
        }
    }
}

pub struct Planner {
    inner: Mutex<PlannerInner>,
}

impl Default for Planner {
    fn default() -> Self {
        Self::new()
    }
}

impl Planner {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(PlannerInner::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, PlannerInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn clear(&self) {
        let mut inner = self.lock();
        inner.active.clear();
        inner.records.clear();
        inner.revision = inner.revision.saturating_add(1);
    }

    pub fn inspect(
        &self,
        section: Section,
        operation: Option<PdfOperation>,
        paths: Vec<String>,
    ) -> Result<InspectResult, ApiError> {
        if section != Section::Pdf && operation.is_some() {
            return Err(field_issue("operation"));
        }

        let mut inner = self.lock();
        if let Some(existing) = inner
            .active
            .iter()
            .filter_map(|id| inner.records.get(id))
            .next()
        {
            if existing.section != section {
                return Err(field_issue("section"));
            }
        }

        let allow_duplicates =
            section == Section::Pdf
                && operation.unwrap_or(PdfOperation::Merge) == PdfOperation::Merge;
        let mut accepted = Vec::new();
        let mut rejected = Vec::new();
        let mut changed = false;

        for path in paths {
            let displayed = display_name(&path);
            let probe = match probe_source(&path) {
                Ok(probe) => probe,
                Err(reason) => {
                    rejected.push(RejectedPath {
                        name: if displayed.is_empty() {
                            path
                        } else {
                            displayed
                        },
                        reason,
                        detail: String::new(),
                    });
                    continue;
                }
            };

            let extension = match split_extension(&probe.name) {
                Some((_, extension)) if !extension.is_empty() => {
                    extension.to_ascii_lowercase()
                }
                _ => {
                    rejected.push(RejectedPath {
                        name: probe.name,
                        reason: RejectReason::NoExtension,
                        detail: String::new(),
                    });
                    continue;
                }
            };

            let canonical = match canonical_input_extension(section, &extension) {
                Some(canonical) => canonical,
                None => {
                    if let Some(other) = section_for_extension(&extension) {
                        rejected.push(RejectedPath {
                            name: probe.name,
                            reason: RejectReason::WrongType,
                            detail: other.code().to_owned(),
                        });
                    } else {
                        rejected.push(RejectedPath {
                            name: probe.name,
                            reason: RejectReason::Unsupported,
                            detail: section.code().to_owned(),
                        });
                    }
                    continue;
                }
            };

            if !allow_duplicates {
                let key = probe_dedupe_key(&probe);
                let duplicate_id = inner
                    .active
                    .iter()
                    .filter_map(|id| inner.records.get(id))
                    .find(|record| record.dedupe_key() == key)
                    .map(|record| record.id);
                if let Some(first) = duplicate_id {
                    rejected.push(RejectedPath {
                        name: probe.name,
                        reason: RejectReason::Duplicate,
                        detail: first.to_string(),
                    });
                    continue;
                }
            }

            let id = inner.next_id;
            inner.next_id = inner
                .next_id
                .checked_add(1)
                .ok_or_else(|| PlanIssue::new(ReasonCode::Internal))?;
            let record = SourceRecord {
                id,
                section,
                name: probe.name.clone(),
                path: path.clone(),
                bytes: probe.bytes,
                canonical_ext: canonical.to_owned(),
                identity: probe.identity,
                canonical_key: probe.canonical_key,
            };
            inner.records.insert(id, record);
            inner.active.push(id);
            accepted.push(AcceptedItem {
                id,
                name: probe.name,
                path,
                bytes: probe.bytes,
            });
            changed = true;
        }

        if changed {
            inner.revision = inner.revision.saturating_add(1);
        }
        Ok(InspectResult { accepted, rejected })
    }

    pub fn plan(&self, request: PlanRequest) -> Result<PlanResponse, ApiError> {
        let mut inner = self.lock();
        let (response, _) = build_plan_locked(&mut inner, request)?;
        Ok(response)
    }

    pub fn freeze(&self, request: PlanRequest) -> Result<FrozenBatch, ApiError> {
        let mut inner = self.lock();
        let (response, frozen) = build_plan_locked(&mut inner, request)?;
        if !response.can_start {
            return Err(first_blocker(&response));
        }
        frozen.ok_or_else(|| PlanIssue::new(ReasonCode::Internal))
    }
}

#[derive(Debug, Clone)]
struct RowBuild {
    record: SourceRecord,
    probe: Option<Probe>,
    bytes: u64,
    issue: Option<PlanIssue>,
    duplicate_of: Option<u64>,
    output: Option<PlannedOutput>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TaskKey {
    Row(usize),
    Merged,
}

#[derive(Debug, Clone, Copy)]
enum OverrideChoice<'a> {
    Default,
    Explicit(&'a str),
}

fn build_plan_locked(
    inner: &mut PlannerInner,
    request: PlanRequest,
) -> Result<(PlanResponse, Option<FrozenBatch>), ApiError> {
    let section = request.section;
    let source_ids = request.source_ids.clone();

    if source_ids.is_empty() {
        inner.active.clear();
        inner.records.clear();
        inner.revision = inner.revision.saturating_add(1);
        let response = PlanResponse {
            revision: inner.revision,
            section,
            operation: None,
            target: None,
            rows: Vec::new(),
            merged_output: None,
            merged_issue: None,
            shared_issues: Vec::new(),
            counts: PlanCounts::default(),
            can_start: false,
        };
        return Ok((response, None));
    }

    let mut id_set = BTreeSet::new();
    for id in &source_ids {
        if !id_set.insert(*id) {
            return Err(field_issue("sourceIds"));
        }
        let Some(record) = inner.records.get(id) else {
            return Err(field_issue("sourceIds"));
        };
        if record.section != section {
            return Err(field_issue("sourceIds"));
        }
    }

    inner.records.retain(|id, _| id_set.contains(id));
    inner.active = source_ids.clone();
    let records: Vec<SourceRecord> = inner
        .active
        .iter()
        .filter_map(|id| inner.records.get(id).cloned())
        .collect();
    inner.revision = inner.revision.saturating_add(1);
    let revision = inner.revision;

    let mut shared = Vec::new();
    let operation = if section == Section::Pdf {
        Some(request.operation.unwrap_or(PdfOperation::Merge))
    } else {
        if request.operation.is_some() {
            shared.push(field_issue("operation"));
        }
        None
    };
    let target = resolve_target(section, request.target.as_deref(), &mut shared);
    let prepared = prepare_options(
        section,
        target.as_deref(),
        operation,
        &request.options,
        &mut shared,
    );
    let is_merge = section == Section::Pdf && operation == Some(PdfOperation::Merge);
    if is_merge && records.len() < MERGE_MIN_FILES {
        shared.push(field_issue("sourceIds"));
    }
    let (export_mode, export_canonical) = validate_export(&request.export, &mut shared);

    let mut builds: Vec<RowBuild> = records
        .into_iter()
        .map(|record| {
            let initial_bytes = record.bytes;
            match probe_source(&record.path) {
                Ok(probe) => RowBuild {
                    record,
                    bytes: probe.bytes,
                    probe: Some(probe),
                    issue: None,
                    duplicate_of: None,
                    output: None,
                },
                Err(reason) => RowBuild {
                    record,
                    bytes: initial_bytes,
                    probe: None,
                    issue: Some(source_issue(reason)),
                    duplicate_of: None,
                    output: None,
                },
            }
        })
        .collect();

    let mut hard_block = false;
    if !is_merge {
        let mut seen = BTreeMap::new();
        for index in 0..builds.len() {
            let Some(probe) = builds[index].probe.as_ref() else {
                continue;
            };
            let key = probe_dedupe_key(probe);
            if let Some(first) = seen.get(&key).copied() {
                builds[index].duplicate_of = Some(first);
                set_issue(
                    &mut builds[index].issue,
                    PlanIssue::new(ReasonCode::Args).with_field("duplicate"),
                );
                hard_block = true;
            } else {
                seen.insert(key, builds[index].record.id);
            }
        }
    }

    let mut merged_issue = if is_merge && builds.len() > MERGE_MAX_FILES {
        Some(limit_issue(
            LimitKey::PdfMerge,
            builds.len() as u64,
            MeasureUnit::Files,
            MERGE_MAX_FILES as u64,
        ))
    } else {
        None
    };
    let mut merged_output = None;

    if !is_merge {
        for row in &mut builds {
            if row.probe.is_none() {
                continue;
            }
            let source_parent = row.probe.as_ref().and_then(parent_of_probe);
            let parent = match export_mode {
                ExportMode::Source => source_parent,
                ExportMode::Custom => export_canonical.clone(),
            };
            let Some(parent) = parent else {
                continue;
            };
            let Some(target_text) = target.as_deref() else {
                continue;
            };
            let base = match split_extension(&row.record.name) {
                Some((base, _)) if !base.is_empty() => base.to_owned(),
                _ => {
                    set_issue(
                        &mut row.issue,
                        PlanIssue::new(ReasonCode::Path).with_field("name"),
                    );
                    continue;
                }
            };
            let input_ext = row.record.canonical_ext.clone();
            let record_id = row.record.id;
            let choice = lookup_override(&request.overrides, record_id);
            if matches!(choice, OverrideChoice::Explicit("")) {
                set_issue(
                    &mut row.issue,
                    PlanIssue::new(ReasonCode::Path).with_field("name"),
                );
                continue;
            }
            let subject = match choice {
                OverrideChoice::Explicit(value) => value.to_owned(),
                OverrideChoice::Default => default_subject(
                    section,
                    operation,
                    &input_ext,
                    target_text,
                    &base,
                    false,
                ),
            };
            let (tail, kind) = if section == Section::Pdf
                && operation == Some(PdfOperation::Split)
            {
                (".pages".to_owned(), OutputKind::Directory)
            } else {
                (format!(".{target_text}"), OutputKind::File)
            };
            let component = match build_component(
                &request.rules.prefix,
                &subject,
                &request.rules.suffix,
                &tail,
            ) {
                Ok(component) => component,
                Err(()) => {
                    set_issue(
                        &mut row.issue,
                        PlanIssue::new(ReasonCode::Path).with_field("name"),
                    );
                    continue;
                }
            };
            match make_output(&parent, &component, kind) {
                Ok(output) => row.output = Some(output),
                Err(()) => {
                    set_issue(
                        &mut row.issue,
                        PlanIssue::new(ReasonCode::Path).with_field("name"),
                    );
                }
            }
        }
    } else if target.is_some() {
        if let Some(first) = builds.first() {
            let source_parent = first.probe.as_ref().and_then(parent_of_probe);
            let parent = match export_mode {
                ExportMode::Source => source_parent,
                ExportMode::Custom => export_canonical.clone(),
            };
            if let Some(parent) = parent {
                if let Some((base, _)) = split_extension(&first.record.name) {
                    let choice = merge_override(&request.overrides, first.record.id);
                    if matches!(choice, OverrideChoice::Explicit("")) {
                        set_issue(
                            &mut merged_issue,
                            PlanIssue::new(ReasonCode::Path).with_field("name"),
                        );
                    } else {
                        let subject = match choice {
                            OverrideChoice::Explicit(value) => value.to_owned(),
                            OverrideChoice::Default => default_subject(
                                section,
                                operation,
                                &first.record.canonical_ext,
                                "pdf",
                                base,
                                true,
                            ),
                        };
                        match build_component(
                            &request.rules.prefix,
                            &subject,
                            &request.rules.suffix,
                            ".pdf",
                        )
                        .and_then(|component| make_output(&parent, &component, OutputKind::File))
                        {
                            Ok(output) => merged_output = Some(output),
                            Err(()) => set_issue(
                                &mut merged_issue,
                                PlanIssue::new(ReasonCode::Path).with_field("name"),
                            ),
                        }
                    }
                } else {
                    set_issue(
                        &mut merged_issue,
                        PlanIssue::new(ReasonCode::Path).with_field("name"),
                    );
                }
            }
        }
    }

    if is_merge {
        for row in &builds {
            if let Some(issue) = row.issue.as_ref() {
                set_issue(&mut merged_issue, issue.clone());
            }
        }
    }

    let source_keys: BTreeSet<String> = builds
        .iter()
        .filter_map(|row| row.probe.as_ref().map(|probe| probe.canonical_key.clone()))
        .collect();
    let source_identities: BTreeSet<FileIdentity> = builds
        .iter()
        .filter_map(|row| row.probe.as_ref().and_then(|probe| probe.identity))
        .collect();

    for row in &mut builds {
        if row.issue.is_none() {
            let result = row.output.as_ref().map(|output| {
                validate_output_against_sources(output, &source_keys, &source_identities)
            });
            if let Some(Err(issue)) = result {
                set_issue(&mut row.issue, issue);
            }
        }
    }
    if is_merge && merged_issue.is_none() {
        if let Some(output) = merged_output.as_ref() {
            if let Err(issue) =
                validate_output_against_sources(output, &source_keys, &source_identities)
            {
                set_issue(&mut merged_issue, issue);
            }
        }
    }

    let mut entries = Vec::new();
    for (index, row) in builds.iter().enumerate() {
        if row.issue.is_none() {
            if let Some(output) = row.output.as_ref() {
                entries.push((
                    normalize_compare(&output.path),
                    TaskKey::Row(index),
                ));
            }
        }
    }
    if is_merge && merged_issue.is_none() {
        if let Some(output) = merged_output.as_ref() {
            entries.push((normalize_compare(&output.path), TaskKey::Merged));
        }
    }
    let conflicts = find_collisions(entries);
    for key in conflicts {
        match key {
            TaskKey::Row(index) => {
                set_issue(
                    &mut builds[index].issue,
                    PlanIssue::new(ReasonCode::Collision),
                );
            }
            TaskKey::Merged => {
                set_issue(
                    &mut merged_issue,
                    PlanIssue::new(ReasonCode::Collision),
                );
            }
        }
    }

    for row in &mut builds {
        if row.issue.is_none() {
            if let Some(output) = row.output.as_ref() {
                if let Some(issue) = occupancy_issue(output) {
                    set_issue(&mut row.issue, issue);
                }
            }
        }
    }
    if is_merge && merged_issue.is_none() {
        if let Some(output) = merged_output.as_ref() {
            if let Some(issue) = occupancy_issue(output) {
                set_issue(&mut merged_issue, issue);
            }
        }
    }

    let requested_max = match &prepared {
        Some(PreparedOptions::Pdf {
            pages: Some(selection),
            ..
        }) => Some(selection.max_page()),
        _ => None,
    };
    for row in &mut builds {
        if row.issue.is_some() {
            continue;
        }
        match section {
            Section::Image => {
                if row.bytes > IMAGE_MAX_BYTES {
                    set_issue(
                        &mut row.issue,
                        limit_issue(
                            LimitKey::Image,
                            row.bytes,
                            MeasureUnit::Bytes,
                            IMAGE_MAX_BYTES,
                        ),
                    );
                }
            }
            Section::Pdf if !is_merge => {
                let key = if operation == Some(PdfOperation::Split) {
                    LimitKey::PdfSplit
                } else {
                    LimitKey::PdfOther
                };
                if row.bytes > PDF_MAX_BYTES {
                    set_issue(
                        &mut row.issue,
                        limit_issue(key, row.bytes, MeasureUnit::Bytes, PDF_MAX_BYTES),
                    );
                } else if matches!(
                    operation,
                    Some(PdfOperation::Rotate) | Some(PdfOperation::Extract)
                ) && requested_max.is_some_and(|max_page| max_page > PDF_MAX_PAGES)
                {
                    set_issue(
                        &mut row.issue,
                        PlanIssue::new(ReasonCode::PageRange),
                    );
                }
            }
            _ => {}
        }
    }

    if is_merge && merged_issue.is_none() && merged_output.is_some() {
        let max_source = builds
            .iter()
            .map(|row| row.bytes)
            .max()
            .unwrap_or(0);
        let total = builds
            .iter()
            .fold(0_u64, |sum, row| sum.saturating_add(row.bytes));
        if max_source > PDF_MAX_BYTES {
            set_issue(
                &mut merged_issue,
                limit_issue(
                    LimitKey::PdfMerge,
                    max_source,
                    MeasureUnit::Bytes,
                    PDF_MAX_BYTES,
                ),
            );
        } else if total > MERGE_TOTAL_MAX_BYTES {
            set_issue(
                &mut merged_issue,
                limit_issue(
                    LimitKey::PdfMerge,
                    total,
                    MeasureUnit::Bytes,
                    MERGE_TOTAL_MAX_BYTES,
                ),
            );
        }
    }

    let mut plan_rows = Vec::with_capacity(builds.len());
    for row in builds {
        let state = disposition_of(row.issue.as_ref());
        let mut output = row.output;
        if let Some(value) = output.as_mut() {
            value.state = state;
            value.issue = row.issue.clone();
        }
        plan_rows.push(PlanRow {
            id: row.record.id,
            name: row.record.name,
            path: row.record.path,
            bytes: row.bytes,
            input_extension: row.record.canonical_ext,
            state,
            issue: row.issue,
            duplicate_of: row.duplicate_of,
            output,
        });
    }

    let merged_state = disposition_of(merged_issue.as_ref());
    if let Some(output) = merged_output.as_mut() {
        output.state = merged_state;
        output.issue = merged_issue.clone();
    }

    let mut counts = PlanCounts::default();
    if is_merge {
        counts.total = 1;
        match merged_state {
            RowDisposition::Ready => counts.ready = 1,
            RowDisposition::Skipped => counts.skipped = 1,
            RowDisposition::Failed => counts.failed = 1,
        }
    } else {
        counts.total = plan_rows.len();
        for row in &plan_rows {
            match row.state {
                RowDisposition::Ready => counts.ready += 1,
                RowDisposition::Skipped => counts.skipped += 1,
                RowDisposition::Failed => counts.failed += 1,
            }
        }
    }

    let can_start = shared.is_empty() && !hard_block && counts.ready > 0;
    let response = PlanResponse {
        revision,
        section,
        operation,
        target: target.clone(),
        rows: plan_rows,
        merged_output,
        merged_issue: merged_issue.clone(),
        shared_issues: shared,
        counts,
        can_start,
    };

    let frozen = if can_start {
        let Some(options) = prepared else {
            return Err(PlanIssue::new(ReasonCode::Internal));
        };
        let Some(target_text) = response.target.clone() else {
            return Err(PlanIssue::new(ReasonCode::Internal));
        };
        let mut tasks = Vec::new();
        if is_merge {
            let sources = response.rows.iter().map(frozen_source).collect();
            tasks.push(FrozenTask {
                id: response.rows.first().map(|row| row.id).unwrap_or(0),
                kind: FrozenTaskKind::Merge,
                sources,
                output: response.merged_output.as_ref().map(frozen_output),
                issue: response.merged_issue.clone(),
            });
        } else {
            for row in &response.rows {
                let kind = if section == Section::Pdf
                    && operation == Some(PdfOperation::Split)
                {
                    FrozenTaskKind::Split
                } else {
                    FrozenTaskKind::Single
                };
                tasks.push(FrozenTask {
                    id: row.id,
                    kind,
                    sources: vec![frozen_source(row)],
                    output: row.output.as_ref().map(frozen_output),
                    issue: row.issue.clone(),
                });
            }
        }
        Some(FrozenBatch {
            revision,
            section,
            operation,
            target: target_text,
            options,
            tasks,
        })
    } else {
        None
    };

    Ok((response, frozen))
}

fn frozen_source(row: &PlanRow) -> FrozenSource {
    FrozenSource {
        id: row.id,
        name: row.name.clone(),
        path: row.path.clone(),
        bytes: row.bytes,
        canonical_extension: row.input_extension.clone(),
    }
}

fn frozen_output(output: &PlannedOutput) -> FrozenOutput {
    FrozenOutput {
        kind: output.kind,
        path: output.path.clone(),
        directory: output.directory.clone(),
        file_name: output.file_name.clone(),
        sample_page: output.sample_page.clone(),
    }
}

fn first_blocker(response: &PlanResponse) -> PlanIssue {
    if let Some(issue) = response.shared_issues.first() {
        return issue.clone();
    }
    if let Some(issue) = response.merged_issue.as_ref() {
        return issue.clone();
    }
    if let Some(issue) = response
        .rows
        .iter()
        .find_map(|row| row.issue.as_ref())
    {
        return issue.clone();
    }
    PlanIssue::new(ReasonCode::Args)
}

fn disposition_of(issue: Option<&PlanIssue>) -> RowDisposition {
    match issue {
        None => RowDisposition::Ready,
        Some(issue)
            if matches!(
                issue.code,
                ReasonCode::Special | ReasonCode::Unsupported | ReasonCode::Exists
            ) =>
        {
            RowDisposition::Skipped
        }
        Some(_) => RowDisposition::Failed,
    }
}

fn set_issue(slot: &mut Option<PlanIssue>, issue: PlanIssue) {
    if slot.is_none() {
        *slot = Some(issue);
    }
}

fn source_issue(reason: RejectReason) -> PlanIssue {
    match reason {
        RejectReason::Directory | RejectReason::Link | RejectReason::Special => {
            PlanIssue::new(ReasonCode::Special)
        }
        RejectReason::Path => PlanIssue::new(ReasonCode::Path),
        _ => PlanIssue::new(ReasonCode::Input),
    }
}

fn resolve_target(
    section: Section,
    requested: Option<&str>,
    shared: &mut Vec<PlanIssue>,
) -> Option<String> {
    match section {
        Section::Pdf => match requested {
            None => Some("pdf".to_owned()),
            Some(value) if value.eq_ignore_ascii_case("pdf") => Some("pdf".to_owned()),
            Some(_) => {
                shared.push(field_issue("target"));
                None
            }
        },
        _ => {
            let raw = requested.or_else(|| section.default_target());
            let Some(raw) = raw else {
                shared.push(field_issue("target"));
                return None;
            };
            let lower = raw.to_ascii_lowercase();
            if section.targets().iter().any(|target| *target == lower) {
                Some(lower)
            } else {
                shared.push(field_issue("target"));
                None
            }
        }
    }
}

fn validate_export(
    export: &ExportRequest,
    shared: &mut Vec<PlanIssue>,
) -> (ExportMode, Option<String>) {
    match export.mode {
        ExportMode::Source => {
            if export.directory.is_some() {
                shared.push(field_issue("export.directory"));
            }
            (ExportMode::Source, None)
        }
        ExportMode::Custom => {
            let Some(directory) = export.directory.as_deref() else {
                shared.push(
                    PlanIssue::new(ReasonCode::Output).with_field("export.directory"),
                );
                return (ExportMode::Custom, None);
            };
            match validate_directory(directory) {
                Ok(canonical) => (ExportMode::Custom, Some(canonical)),
                Err(_) => {
                    shared.push(
                        PlanIssue::new(ReasonCode::Output).with_field("export.directory"),
                    );
                    (ExportMode::Custom, None)
                }
            }
        }
    }
}

fn prepare_options(
    section: Section,
    target: Option<&str>,
    operation: Option<PdfOperation>,
    options: &ConversionOptions,
    shared: &mut Vec<PlanIssue>,
) -> Option<PreparedOptions> {
    let mut valid = true;
    match section {
        Section::Image => {
            let Some(target) = target else {
                return None;
            };
            if options.bitrate.is_some() {
                valid = false;
                shared.push(field_issue("bitrate"));
            }
            if options.mute.is_some() {
                valid = false;
                shared.push(field_issue("mute"));
            }
            if options.angle.is_some() {
                valid = false;
                shared.push(field_issue("angle"));
            }
            if options.pages.is_some() {
                valid = false;
                shared.push(field_issue("pages"));
            }
            let resize = match options.resize.as_ref() {
                None => None,
                Some(request) => {
                    let width = parse_bounded(&request.width, 1, IMAGE_MAX_DIMENSION);
                    let height = parse_bounded(&request.height, 1, IMAGE_MAX_DIMENSION);
                    if width.is_none() {
                        valid = false;
                        shared.push(field_issue("resize.width"));
                    }
                    if height.is_none() {
                        valid = false;
                        shared.push(field_issue("resize.height"));
                    }
                    match (width, height) {
                        (Some(width), Some(height)) => Some(ResizeValue { width, height }),
                        _ => None,
                    }
                }
            };
            let quality = if target == "jpg" || target == "avif" {
                let default = if target == "jpg" { 85 } else { 70 };
                match options.quality.as_deref() {
                    None => Some(default),
                    Some(raw) => match parse_bounded(raw, 1, 100) {
                        Some(value) => Some(value as u8),
                        None => {
                            valid = false;
                            shared.push(field_issue("quality"));
                            None
                        }
                    },
                }
            } else {
                if options.quality.is_some() {
                    valid = false;
                    shared.push(field_issue("quality"));
                }
                None
            };
            if valid {
                Some(PreparedOptions::Image { resize, quality })
            } else {
                None
            }
        }
        Section::Audio => {
            let Some(target) = target else {
                return None;
            };
            if options.resize.is_some() {
                valid = false;
                shared.push(field_issue("resize.width"));
            }
            if options.quality.is_some() {
                valid = false;
                shared.push(field_issue("quality"));
            }
            if options.mute.is_some() {
                valid = false;
                shared.push(field_issue("mute"));
            }
            if options.angle.is_some() {
                valid = false;
                shared.push(field_issue("angle"));
            }
            if options.pages.is_some() {
                valid = false;
                shared.push(field_issue("pages"));
            }
            let compressed = matches!(target, "mp3" | "ogg" | "m4a" | "aac" | "opus");
            let bitrate = if compressed {
                match options.bitrate {
                    None => Some(128),
                    Some(value) if AUDIO_BITRATES.contains(&value) => Some(value as u32),
                    Some(_) => {
                        valid = false;
                        shared.push(field_issue("bitrate"));
                        None
                    }
                }
            } else {
                if options.bitrate.is_some() {
                    valid = false;
                    shared.push(field_issue("bitrate"));
                }
                None
            };
            if valid {
                Some(PreparedOptions::Audio { bitrate })
            } else {
                None
            }
        }
        Section::Video => {
            if target.is_none() {
                return None;
            }
            if options.resize.is_some() {
                valid = false;
                shared.push(field_issue("resize.width"));
            }
            if options.quality.is_some() {
                valid = false;
                shared.push(field_issue("quality"));
            }
            if options.bitrate.is_some() {
                valid = false;
                shared.push(field_issue("bitrate"));
            }
            if options.angle.is_some() {
                valid = false;
                shared.push(field_issue("angle"));
            }
            if options.pages.is_some() {
                valid = false;
                shared.push(field_issue("pages"));
            }
            if valid {
                Some(PreparedOptions::Video {
                    mute: options.mute.unwrap_or(false),
                })
            } else {
                None
            }
        }
        Section::Pdf => {
            let Some(operation) = operation else {
                shared.push(field_issue("operation"));
                return None;
            };
            if options.resize.is_some() {
                valid = false;
                shared.push(field_issue("resize.width"));
            }
            if options.quality.is_some() {
                valid = false;
                shared.push(field_issue("quality"));
            }
            if options.bitrate.is_some() {
                valid = false;
                shared.push(field_issue("bitrate"));
            }
            if options.mute.is_some() {
                valid = false;
                shared.push(field_issue("mute"));
            }

            let mut angle = None;
            let mut pages = None;
            match operation {
                PdfOperation::Rotate => {
                    let raw_angle = options.angle.unwrap_or(90);
                    if matches!(raw_angle, 90 | 180 | 270) {
                        angle = Some(raw_angle as u16);
                    } else {
                        valid = false;
                        shared.push(field_issue("angle"));
                    }
                    if let Some(raw) = options.pages.as_deref() {
                        match parse_page_list(raw) {
                            Ok(selection) => pages = Some(selection),
                            Err(()) => {
                                valid = false;
                                shared.push(field_issue("pages"));
                            }
                        }
                    }
                }
                PdfOperation::Extract => {
                    if options.angle.is_some() {
                        valid = false;
                        shared.push(field_issue("angle"));
                    }
                    match options.pages.as_deref() {
                        Some(raw) => match parse_page_list(raw) {
                            Ok(selection) => pages = Some(selection),
                            Err(()) => {
                                valid = false;
                                shared.push(field_issue("pages"));
                            }
                        },
                        None => {
                            valid = false;
                            shared.push(field_issue("pages"));
                        }
                    }
                }
                PdfOperation::Merge
                | PdfOperation::Split
                | PdfOperation::Compress => {
                    if options.angle.is_some() {
                        valid = false;
                        shared.push(field_issue("angle"));
                    }
                    if options.pages.is_some() {
                        valid = false;
                        shared.push(field_issue("pages"));
                    }
                }
            }
            if valid {
                Some(PreparedOptions::Pdf {
                    operation,
                    angle,
                    pages,
                })
            } else {
                None
            }
        }
    }
}

fn parse_bounded(raw: &str, low: u32, high: u32) -> Option<u32> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let value = raw.parse::<u64>().ok()?;
    if value < u64::from(low) || value > u64::from(high) {
        return None;
    }
    u32::try_from(value).ok()
}

pub fn parse_page_list(input: &str) -> Result<PageSelection, ()> {
    if input.is_empty() {
        return Err(());
    }
    let mut ranges = Vec::new();
    let mut ordered = BTreeMap::new();
    for part in input.split(',') {
        if part.is_empty() {
            return Err(());
        }
        let mut pieces = part.split('-');
        let first = pieces.next().unwrap_or("");
        let second = pieces.next();
        if pieces.next().is_some() {
            return Err(());
        }
        let (start, end) = match second {
            None => {
                let value = parse_page_endpoint(first)?;
                (value, value)
            }
            Some(second) => {
                let start = parse_page_endpoint(first)?;
                let end = parse_page_endpoint(second)?;
                if start > end {
                    return Err(());
                }
                (start, end)
            }
        };
        if start == 0 || end == 0 {
            return Err(());
        }
        if let Some((_, previous_end)) = ordered.range(..=start).next_back() {
            if *previous_end >= start {
                return Err(());
            }
        }
        if let Some((next_start, _)) = ordered.range(start..).next() {
            if *next_start <= end {
                return Err(());
            }
        }
        ordered.insert(start, end);
        ranges.push(PageRange { start, end });
    }
    Ok(PageSelection {
        raw: input.to_owned(),
        ranges,
    })
}

fn parse_page_endpoint(raw: &str) -> Result<u64, ()> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(());
    }
    raw.parse::<u64>().map_err(|_| ())
}

fn lookup_override<'a>(
    overrides: &'a BTreeMap<String, Option<String>>,
    id: u64,
) -> OverrideChoice<'a> {
    let key = id.to_string();
    match overrides.get(&key) {
        Some(Some(value)) => OverrideChoice::Explicit(value),
        _ => OverrideChoice::Default,
    }
}

fn merge_override<'a>(
    overrides: &'a BTreeMap<String, Option<String>>,
    first_id: u64,
) -> OverrideChoice<'a> {
    if let Some(value) = overrides.get("0") {
        return override_from_value(value);
    }
    let first_key = first_id.to_string();
    if let Some(value) = overrides.get(&first_key) {
        return override_from_value(value);
    }
    if let Some(value) = overrides.values().next() {
        return override_from_value(value);
    }
    OverrideChoice::Default
}

fn override_from_value<'a>(value: &'a Option<String>) -> OverrideChoice<'a> {
    match value {
        Some(text) => OverrideChoice::Explicit(text),
        None => OverrideChoice::Default,
    }
}

fn default_subject(
    section: Section,
    operation: Option<PdfOperation>,
    input_ext: &str,
    target: &str,
    base: &str,
    merge_first: bool,
) -> String {
    let append_one = match section {
        Section::Image | Section::Audio | Section::Video => input_ext == target,
        Section::Pdf => match operation {
            Some(PdfOperation::Merge) => merge_first,
            Some(PdfOperation::Split) => false,
            _ => true,
        },
    };
    if append_one {
        format!("{base}-1")
    } else {
        base.to_owned()
    }
}

fn build_component(
    prefix: &str,
    subject: &str,
    suffix: &str,
    tail: &str,
) -> Result<String, ()> {
    validate_name_part(subject)?;
    let stem = format!("{prefix}{subject}{suffix}");
    validate_name_part(&stem)?;
    let full = format!("{stem}{tail}");
    if !component_chars_ok(&full) {
        return Err(());
    }
    if is_reserved_component(&full) {
        return Err(());
    }
    if full.encode_utf16().count() > MAX_COMPONENT_UTF16 {
        return Err(());
    }
    Ok(full)
}

fn validate_name_part(part: &str) -> Result<(), ()> {
    if part.is_empty()
        || part.chars().all(|character| character.is_whitespace())
        || part == "."
        || part == ".."
        || part.ends_with('.')
        || part.ends_with(' ')
    {
        Err(())
    } else {
        Ok(())
    }
}

fn component_chars_ok(text: &str) -> bool {
    for character in text.chars() {
        if character.is_control()
            || matches!(
                character,
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
            )
        {
            return false;
        }
    }
    true
}

fn is_reserved_component(full: &str) -> bool {
    let head = full
        .split('.')
        .next()
        .unwrap_or(full)
        .trim_end_matches(|character: char| character == ' ' || character == '.')
        .to_ascii_uppercase();
    if matches!(
        head.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "CLOCK$"
            | "CONIN$"
            | "CONOUT$"
            | "COM¹"
            | "COM²"
            | "COM³"
            | "LPT¹"
            | "LPT²"
            | "LPT³"
    ) {
        return true;
    }
    let bytes = head.as_bytes();
    if bytes.len() == 4
        && (head.starts_with("COM") || head.starts_with("LPT"))
    {
        let digit = bytes[3];
        return digit >= b'1' && digit <= b'9';
    }
    false
}

fn make_output(
    parent: &str,
    component: &str,
    kind: OutputKind,
) -> Result<PlannedOutput, ()> {
    let path = Path::new(parent).join(component);
    let path_text = path.to_str().ok_or(())?.to_owned();
    if path_text.encode_utf16().count() > MAX_PATH_UTF16 {
        return Err(());
    }
    let sample_page = if kind == OutputKind::Directory {
        let sample = "page-0001.pdf";
        let sample_path = Path::new(&path_text).join(sample);
        if sample_path.to_str().ok_or(())?.encode_utf16().count() > MAX_PATH_UTF16 {
            return Err(());
        }
        Some(sample.to_owned())
    } else {
        None
    };
    Ok(PlannedOutput {
        kind,
        path: path_text,
        directory: parent.to_owned(),
        file_name: component.to_owned(),
        sample_page,
        state: RowDisposition::Ready,
        issue: None,
    })
}

fn parent_of_probe(probe: &Probe) -> Option<String> {
    Path::new(&probe.canonical_path)
        .parent()
        .and_then(|parent| parent.to_str())
        .map(str::to_owned)
}

fn validate_output_against_sources(
    output: &PlannedOutput,
    source_keys: &BTreeSet<String>,
    source_identities: &BTreeSet<FileIdentity>,
) -> Result<(), PlanIssue> {
    let target_key = normalize_compare(&output.path);
    if source_keys.contains(&target_key) {
        return Err(PlanIssue::new(ReasonCode::Output));
    }
    match fs::symlink_metadata(&output.path) {
        Ok(metadata) => {
            if !is_reparse_point(&metadata) {
                if output.kind == OutputKind::File && metadata.is_dir() {
                    return Err(PlanIssue::new(ReasonCode::Output));
                }
                if metadata.is_file() {
                    if let Some(identity) = metadata_identity(&metadata) {
                        if source_identities.contains(&identity) {
                            return Err(PlanIssue::new(ReasonCode::Output));
                        }
                    }
                }
            }
            Ok(())
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(_) => Err(PlanIssue::new(ReasonCode::Io)),
    }
}

fn occupancy_issue(output: &PlannedOutput) -> Option<PlanIssue> {
    match fs::symlink_metadata(&output.path) {
        Ok(metadata) => {
            if output.kind == OutputKind::File
                && !is_reparse_point(&metadata)
                && metadata.is_dir()
            {
                Some(PlanIssue::new(ReasonCode::Output))
            } else {
                Some(PlanIssue::new(ReasonCode::Exists))
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(_) => Some(PlanIssue::new(ReasonCode::Io)),
    }
}

fn find_collisions(entries: Vec<(String, TaskKey)>) -> BTreeSet<TaskKey> {
    let mut sorted = entries;
    sorted.sort_by(|left, right| left.0.cmp(&right.0));
    let mut groups: Vec<(String, Vec<TaskKey>)> = Vec::new();
    for (key, task) in sorted {
        if let Some((last_key, members)) = groups.last_mut() {
            if *last_key == key {
                members.push(task);
                continue;
            }
        }
        groups.push((key, vec![task]));
    }

    let mut conflicts = BTreeSet::new();
    for (_, members) in &groups {
        if members.len() > 1 {
            for task in members {
                conflicts.insert(*task);
            }
        }
    }

    let mut stack: Vec<usize> = Vec::new();
    for index in 0..groups.len() {
        while let Some(&top) = stack.last() {
            if is_descendant_path(&groups[index].0, &groups[top].0) {
                break;
            }
            stack.pop();
        }
        if !stack.is_empty() {
            for &ancestor in &stack {
                for task in &groups[ancestor].1 {
                    conflicts.insert(*task);
                }
            }
            for task in &groups[index].1 {
                conflicts.insert(*task);
            }
        }
        stack.push(index);
    }
    conflicts
}

fn is_descendant_path(child: &str, parent: &str) -> bool {
    child.len() > parent.len()
        && child.starts_with(parent)
        && child.as_bytes().get(parent.len()) == Some(&b'\\')
}

fn probe_source(path_text: &str) -> Result<Probe, RejectReason> {
    let (path, metadata) = walk_checked(path_text)?;
    if metadata.is_dir() {
        return Err(RejectReason::Directory);
    }
    if !metadata.is_file() {
        return Err(RejectReason::Special);
    }
    let file = File::open(&path).map_err(|_| RejectReason::Unreadable)?;
    let handle_metadata = file.metadata().map_err(|_| RejectReason::Unreadable)?;
    if !handle_metadata.is_file() {
        return Err(RejectReason::Special);
    }
    let name = display_name(path_text);
    if name.is_empty() {
        return Err(RejectReason::Path);
    }
    let canonical = fs::canonicalize(&path).map_err(|_| RejectReason::Unreadable)?;
    let canonical_path = clean_canonical(&canonical).ok_or(RejectReason::Path)?;
    let canonical_key = normalize_compare(&canonical_path);
    Ok(Probe {
        name,
        bytes: handle_metadata.len(),
        identity: metadata_identity(&handle_metadata),
        canonical_path,
        canonical_key,
    })
}

fn validate_directory(path_text: &str) -> Result<String, RejectReason> {
    let (path, metadata) = walk_checked(path_text)?;
    if !metadata.is_dir() {
        return Err(RejectReason::Special);
    }
    let canonical = fs::canonicalize(&path).map_err(|_| RejectReason::Unreadable)?;
    clean_canonical(&canonical).ok_or(RejectReason::Path)
}

fn walk_checked(path_text: &str) -> Result<(PathBuf, Metadata), RejectReason> {
    if !valid_local_absolute_shape(path_text) {
        return Err(RejectReason::Path);
    }
    let raw = Path::new(path_text);
    #[cfg(windows)]
    native::ensure_local_drive(raw).map_err(|_| RejectReason::Path)?;

    let components: Vec<Component<'_>> = raw.components().collect();
    if components.is_empty() {
        return Err(RejectReason::Path);
    }
    let mut current = PathBuf::new();
    let mut last_metadata = None;

    for (index, component) in components.iter().enumerate() {
        match component {
            Component::Prefix(_) | Component::RootDir => {
                current.push(component.as_os_str());
            }
            Component::CurDir | Component::ParentDir => {
                return Err(RejectReason::Path);
            }
            Component::Normal(_) => {
                current.push(component.as_os_str());
                let metadata =
                    fs::symlink_metadata(&current).map_err(|_| RejectReason::Unreadable)?;
                if is_reparse_point(&metadata) {
                    return Err(RejectReason::Link);
                }
                let is_last = index + 1 == components.len();
                if !is_last && !metadata.is_dir() {
                    return Err(RejectReason::Unreadable);
                }
                last_metadata = Some(metadata);
            }
        }
    }

    let (final_path, final_metadata) = match last_metadata {
        Some(metadata) => (current, metadata),
        None => {
            let metadata =
                fs::symlink_metadata(&current).map_err(|_| RejectReason::Unreadable)?;
            if is_reparse_point(&metadata) {
                return Err(RejectReason::Link);
            }
            (current, metadata)
        }
    };
    Ok((final_path, final_metadata))
}

fn valid_local_absolute_shape(path_text: &str) -> bool {
    if path_text.is_empty() || path_text.as_bytes().contains(&0) {
        return false;
    }
    #[cfg(windows)]
    {
        let bytes = path_text.as_bytes();
        bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/')
    }
    #[cfg(not(windows))]
    {
        path_text.starts_with('/')
    }
}

fn clean_canonical(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    #[cfg(windows)]
    if let Some(rest) = text.strip_prefix("\\\\?\\") {
        if rest.as_bytes().get(1) == Some(&b':') {
            return Some(rest.to_owned());
        }
    }
    Some(text.to_owned())
}

fn normalize_compare(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    for character in input.chars() {
        match character {
            '/' => output.push('\\'),
            value if value.is_ascii_uppercase() => {
                output.push(value.to_ascii_lowercase());
            }
            value => output.push(value),
        }
    }
    while output.len() > 3 && output.ends_with('\\') {
        output.pop();
    }
    output
}

fn display_name(path_text: &str) -> String {
    let trimmed = path_text.trim_end_matches(|character: char| {
        character == '\\' || character == '/'
    });
    if trimmed.is_empty() {
        return path_text.to_owned();
    }
    let name = trimmed
        .rsplit(|character: char| character == '\\' || character == '/')
        .next()
        .unwrap_or(trimmed);
    if name.is_empty() {
        path_text.to_owned()
    } else {
        name.to_owned()
    }
}

fn split_extension(name: &str) -> Option<(&str, &str)> {
    let index = name.rfind('.')?;
    if index == 0 || index + 1 >= name.len() {
        return None;
    }
    Some((&name[..index], &name[index + 1..]))
}

fn canonical_input_extension(section: Section, lower: &str) -> Option<&'static str> {
    match section {
        Section::Image => match lower {
            "png" => Some("png"),
            "jpg" | "jpeg" => Some("jpg"),
            "webp" => Some("webp"),
            "gif" => Some("gif"),
            "bmp" => Some("bmp"),
            "tiff" | "tif" => Some("tiff"),
            "avif" => Some("avif"),
            _ => None,
        },
        Section::Audio => match lower {
            "mp3" => Some("mp3"),
            "wav" => Some("wav"),
            "flac" => Some("flac"),
            "ogg" => Some("ogg"),
            "m4a" => Some("m4a"),
            "aac" => Some("aac"),
            "opus" => Some("opus"),
            _ => None,
        },
        Section::Video => match lower {
            "mp4" => Some("mp4"),
            "mkv" => Some("mkv"),
            "webm" => Some("webm"),
            "mov" => Some("mov"),
            "avi" => Some("avi"),
            _ => None,
        },
        Section::Pdf => match lower {
            "pdf" => Some("pdf"),
            _ => None,
        },
    }
}

fn section_for_extension(lower: &str) -> Option<Section> {
    for section in [
        Section::Image,
        Section::Audio,
        Section::Video,
        Section::Pdf,
    ] {
        if canonical_input_extension(section, lower).is_some() {
            return Some(section);
        }
    }
    None
}

fn probe_dedupe_key(probe: &Probe) -> String {
    match probe.identity {
        Some(identity) => format!("i:{}:{}", identity.volume, identity.index),
        None => format!("p:{}", probe.canonical_key),
    }
}

#[cfg(windows)]
fn metadata_identity(metadata: &Metadata) -> Option<FileIdentity> {
    use std::os::windows::fs::MetadataExt;

    Some(FileIdentity {
        volume: u64::from(metadata.volume_serial_number()?),
        index: metadata.file_index()?,
    })
}

#[cfg(unix)]
fn metadata_identity(metadata: &Metadata) -> Option<FileIdentity> {
    use std::os::unix::fs::MetadataExt;

    Some(FileIdentity {
        volume: metadata.dev(),
        index: metadata.ino(),
    })
}

#[cfg(not(any(windows, unix)))]
fn metadata_identity(_metadata: &Metadata) -> Option<FileIdentity> {
    None
}

#[cfg(windows)]
fn is_reparse_point(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    metadata.file_type().is_symlink()
        || (metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
fn is_reparse_point(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_aliases_and_sections() {
        assert_eq!(
            canonical_input_extension(Section::Image, "jpeg"),
            Some("jpg")
        );
        assert_eq!(
            canonical_input_extension(Section::Image, "tif"),
            Some("tiff")
        );
        assert_eq!(section_for_extension("wav"), Some(Section::Audio));
        assert_eq!(section_for_extension("mp4"), Some(Section::Video));
        assert_eq!(section_for_extension("pdf"), Some(Section::Pdf));
        assert_eq!(section_for_extension("txt"), None);
    }

    #[test]
    fn page_list_preserves_order_and_rejects_overlap() {
        let parsed = parse_page_list("3,1-2,5").expect("valid pages");
        assert_eq!(
            parsed.ranges,
            vec![
                PageRange { start: 3, end: 3 },
                PageRange { start: 1, end: 2 },
                PageRange { start: 5, end: 5 },
            ]
        );
        assert_eq!(parsed.max_page(), 5);
        assert!(parse_page_list("2-2").is_ok());
        for invalid in [
            "",
            "0",
            "1,,2",
            "3-1",
            "01,1",
            "1-3,3",
            " 1",
            "1-2-3",
            "18446744073709551616",
            "１",
        ] {
            assert!(parse_page_list(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn naming_rules_apply_prefix_suffix_and_reserved_names() {
        assert_eq!(
            build_component("新-", "封面", "-小", ".jpg").as_deref(),
            Ok("新-封面-小.jpg")
        );
        assert!(build_component("", "CON", "", ".jpg").is_err());
        assert!(build_component("", "a.", "", ".jpg").is_err());
        assert!(build_component("", "  ", "", ".jpg").is_err());
        assert!(build_component("", "a/b", "", ".jpg").is_err());
    }

    #[test]
    fn collision_marks_equal_and_nested_targets() {
        let conflicts = find_collisions(vec![
            ("c:\\a".to_owned(), TaskKey::Row(0)),
            ("c:\\a\\b".to_owned(), TaskKey::Row(1)),
            ("c:\\ab".to_owned(), TaskKey::Row(2)),
            ("c:\\c".to_owned(), TaskKey::Row(3)),
            ("c:\\c".to_owned(), TaskKey::Row(4)),
        ]);
        assert!(conflicts.contains(&TaskKey::Row(0)));
        assert!(conflicts.contains(&TaskKey::Row(1)));
        assert!(!conflicts.contains(&TaskKey::Row(2)));
        assert!(conflicts.contains(&TaskKey::Row(3)));
        assert!(conflicts.contains(&TaskKey::Row(4)));
    }
}

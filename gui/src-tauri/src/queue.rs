use std::collections::VecDeque;
use std::fs::{self, File, Metadata};
use std::io::{self, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

use serde::Serialize;

use format_forge::engine::{
    AudioTranscodeSpec, CommandBuildError, FfmpegInvocation, TranscodeSpec, VideoTranscodeSpec,
    build_invocation,
};
use format_forge::error::ReasonCode as CoreReasonCode;
use format_forge::image_formats::ImageFormat;
use format_forge::image_ops::ImageConversionOptions;
use format_forge::media_formats::{AudioFormat, MediaInputFormat, VideoFormat};
use format_forge::page_list::PageList;
use format_forge::pdf::{self, RotationAngle};
use format_forge::tasks::image::convert_image_item;
use format_forge::tasks::split::run_split;

use crate::media::{
    CancelReply, ControlPhase, ItemControl, MediaEngine, ProgressHandle, TranscodeOutcome,
    run_transcode,
};
use crate::plan::{
    ApiError, FrozenBatch, FrozenOutput, FrozenSource, FrozenTask, FrozenTaskKind, LimitKey,
    MeasureUnit, OutputKind, PdfOperation, PlanIssue, PreparedOptions,
    ReasonCode as PlanReasonCode, Section,
};

pub const IMAGE_MAX_BYTES: u64 = 64 * 1024 * 1024;
pub const PDF_MAX_BYTES: u64 = 128 * 1024 * 1024;
pub const MERGE_TOTAL_MAX_BYTES: u64 = 256 * 1024 * 1024;
pub const MERGE_MIN_FILES: usize = 2;
pub const MERGE_MAX_FILES: usize = 64;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn api_field(field: &str) -> ApiError {
    PlanIssue::new(PlanReasonCode::Args).with_field(field)
}

fn internal_issue(field: &str) -> PlanIssue {
    PlanIssue::new(PlanReasonCode::Internal).with_field(field)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ItemState {
    Pending,
    Preparing,
    Processing,
    Saving,
    Succeeded,
    Skipped,
    Failed,
    Cancelling,
    Cancelled,
}

impl ItemState {
    fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Skipped | Self::Failed | Self::Cancelled
        )
    }

    fn is_unfinished(self) -> bool {
        !self.is_terminal()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ItemReason {
    Args,
    Input,
    Output,
    Pool,
    Special,
    Unsupported,
    Exists,
    Path,
    Collision,
    Io,
    Limit,
    Engine,
    Transcode,
    InvalidImage,
    Encode,
    InvalidPdf,
    Encrypted,
    PageRange,
    PdfWrite,
    Internal,
    CleanupFailed,
}

impl ItemReason {
    fn from_plan(code: PlanReasonCode) -> Self {
        match code {
            PlanReasonCode::Args => Self::Args,
            PlanReasonCode::Input => Self::Input,
            PlanReasonCode::Output => Self::Output,
            PlanReasonCode::Pool => Self::Pool,
            PlanReasonCode::Special => Self::Special,
            PlanReasonCode::Unsupported => Self::Unsupported,
            PlanReasonCode::Exists => Self::Exists,
            PlanReasonCode::Path => Self::Path,
            PlanReasonCode::Collision => Self::Collision,
            PlanReasonCode::Io => Self::Io,
            PlanReasonCode::Limit => Self::Limit,
            PlanReasonCode::Engine => Self::Engine,
            PlanReasonCode::Transcode => Self::Transcode,
            PlanReasonCode::InvalidImage => Self::InvalidImage,
            PlanReasonCode::Encode => Self::Encode,
            PlanReasonCode::InvalidPdf => Self::InvalidPdf,
            PlanReasonCode::Encrypted => Self::Encrypted,
            PlanReasonCode::PageRange => Self::PageRange,
            PlanReasonCode::PdfWrite => Self::PdfWrite,
            PlanReasonCode::Internal => Self::Internal,
        }
    }

    fn from_core(code: CoreReasonCode) -> Self {
        Self::from_plan(core_to_plan(code))
    }
}

fn core_to_plan(code: CoreReasonCode) -> PlanReasonCode {
    match code {
        CoreReasonCode::Special => PlanReasonCode::Special,
        CoreReasonCode::Unsupported => PlanReasonCode::Unsupported,
        CoreReasonCode::Exists => PlanReasonCode::Exists,
        CoreReasonCode::Path => PlanReasonCode::Path,
        CoreReasonCode::Collision => PlanReasonCode::Collision,
        CoreReasonCode::Io => PlanReasonCode::Io,
        CoreReasonCode::Limit => PlanReasonCode::Limit,
        CoreReasonCode::Engine => PlanReasonCode::Engine,
        CoreReasonCode::Transcode => PlanReasonCode::Transcode,
        CoreReasonCode::InvalidImage => PlanReasonCode::InvalidImage,
        CoreReasonCode::Encode => PlanReasonCode::Encode,
        CoreReasonCode::InvalidPdf => PlanReasonCode::InvalidPdf,
        CoreReasonCode::Encrypted => PlanReasonCode::Encrypted,
        CoreReasonCode::PageRange => PlanReasonCode::PageRange,
        CoreReasonCode::PdfWrite => PlanReasonCode::PdfWrite,
        CoreReasonCode::Internal => PlanReasonCode::Internal,
        _ => PlanReasonCode::Internal,
    }
}

fn state_for_reason(reason: ItemReason) -> ItemState {
    match reason {
        ItemReason::Special | ItemReason::Unsupported | ItemReason::Exists => ItemState::Skipped,
        _ => ItemState::Failed,
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemDetail {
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl ItemDetail {
    fn from_issue(issue: &PlanIssue) -> Option<Self> {
        let detail = Self {
            field: issue.field.clone(),
            limit: issue.limit,
            measured: issue.measured,
            measured_unit: issue.measured_unit,
            bound: issue.bound,
            path: None,
        };
        if detail.is_empty() {
            None
        } else {
            Some(detail)
        }
    }

    fn is_empty(&self) -> bool {
        self.field.is_none()
            && self.limit.is_none()
            && self.measured.is_none()
            && self.measured_unit.is_none()
            && self.bound.is_none()
            && self.path.is_none()
    }
}

#[derive(Debug, Clone)]
struct ItemFailure {
    reason: ItemReason,
    detail: Option<ItemDetail>,
}

impl ItemFailure {
    fn simple(reason: ItemReason) -> Self {
        Self {
            reason,
            detail: None,
        }
    }

    fn from_plan(code: PlanReasonCode) -> Self {
        Self::simple(ItemReason::from_plan(code))
    }

    fn from_core(code: CoreReasonCode) -> Self {
        Self::simple(ItemReason::from_core(code))
    }

    fn field(code: PlanReasonCode, field: &str) -> Self {
        Self {
            reason: ItemReason::from_plan(code),
            detail: Some(ItemDetail {
                field: Some(field.to_owned()),
                ..ItemDetail::default()
            }),
        }
    }

    fn cleaned(path: &Path) -> Self {
        let text = path
            .to_str()
            .map(str::to_owned)
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        Self {
            reason: ItemReason::CleanupFailed,
            detail: Some(ItemDetail {
                path: Some(text),
                ..ItemDetail::default()
            }),
        }
    }

    fn from_plan_issue(issue: &PlanIssue, default_limit: LimitKey) -> Self {
        let mut failure = Self {
            reason: ItemReason::from_plan(issue.code),
            detail: ItemDetail::from_issue(issue),
        };
        failure.ensure_limit(default_limit);
        failure
    }

    fn ensure_limit(&mut self, key: LimitKey) {
        if self.reason != ItemReason::Limit {
            return;
        }
        let detail = self.detail.get_or_insert_with(ItemDetail::default);
        if detail.limit.is_none() {
            detail.limit = Some(key);
        }
    }
}

fn limit_failure(
    reason: ItemReason,
    key: LimitKey,
    measured: Option<u64>,
    unit: Option<MeasureUnit>,
    bound: Option<u64>,
) -> ItemFailure {
    ItemFailure {
        reason,
        detail: Some(ItemDetail {
            limit: Some(key),
            measured,
            measured_unit: unit,
            bound,
            ..ItemDetail::default()
        }),
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemSnapshot {
    pub id: u64,
    pub state: ItemState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub processed_us: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_us: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<ItemReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<ItemDetail>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub waiting_for_exit: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueCounts {
    pub total: usize,
    pub succeeded: usize,
    pub skipped: usize,
    pub failed: usize,
    pub cancelled: usize,
    pub unfinished: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueSnapshot {
    pub batch_id: u64,
    pub revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<ItemSnapshot>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counts: Option<QueueCounts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartResponse {
    pub batch_id: u64,
    pub snapshot: QueueSnapshot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CancelOutcome {
    Accepted,
    AlreadyCancelling,
    AlreadyCancelled,
    EnteredSave,
    Finished,
    NotCancellable,
    InvalidBatch,
    ItemNotFound,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultDirectory {
    pub path: String,
    pub available: bool,
}

struct ItemSlot {
    task: FrozenTask,
    state: ItemState,
    reason: Option<ItemReason>,
    detail: Option<ItemDetail>,
    output: Option<String>,
    control: Option<Arc<ItemControl>>,
    progress: Option<ProgressHandle>,
    cached_processed: Option<u64>,
    cached_duration: Option<u64>,
    cached_percent: Option<u8>,
}

struct BatchData {
    revision: u64,
    items: Vec<ItemSlot>,
    fifo: VecDeque<usize>,
    ready_workers: usize,
    running: usize,
    released: bool,
    aborted: bool,
    done: bool,
}

struct Batch {
    id: u64,
    section: Section,
    operation: Option<PdfOperation>,
    target: String,
    options: PreparedOptions,
    data: Mutex<BatchData>,
    cv: Condvar,
}

impl Batch {
    fn is_done(&self) -> bool {
        lock(&self.data).done
    }
}

struct Lifecycle {
    draining: bool,
    exit_ready: bool,
    handles: Vec<JoinHandle<()>>,
}

struct QueueInner {
    media: Arc<MediaEngine>,
    current: Mutex<Option<Arc<Batch>>>,
    lifecycle: Mutex<Lifecycle>,
    lifecycle_cv: Condvar,
    start_guard: Mutex<()>,
    next_batch: AtomicU64,
}

#[derive(Clone)]
pub struct QueueManager {
    inner: Arc<QueueInner>,
}

pub type Queue = QueueManager;

impl QueueManager {
    pub fn new(media: Arc<MediaEngine>) -> Self {
        Self {
            inner: Arc::new(QueueInner {
                media,
                current: Mutex::new(None),
                lifecycle: Mutex::new(Lifecycle {
                    draining: false,
                    exit_ready: false,
                    handles: Vec::new(),
                }),
                lifecycle_cv: Condvar::new(),
                start_guard: Mutex::new(()),
                next_batch: AtomicU64::new(1),
            }),
        }
    }

    pub fn start(&self, frozen: FrozenBatch) -> Result<StartResponse, ApiError> {
        let _start_guard = lock(&self.inner.start_guard);

        if lock(&self.inner.lifecycle).draining {
            return Err(api_field("draining"));
        }

        let old_batch = lock(&self.inner.current).clone();
        if let Some(existing) = old_batch {
            if !existing.is_done() {
                return Err(api_field("running"));
            }
        }

        let old_handles = {
            let mut lifecycle = lock(&self.inner.lifecycle);
            if lifecycle.draining {
                return Err(api_field("draining"));
            }
            std::mem::take(&mut lifecycle.handles)
        };
        for handle in old_handles {
            let _ = handle.join();
        }

        let batch_id = self.inner.next_batch.fetch_add(1, Ordering::SeqCst);
        let section = frozen.section;
        let operation = frozen.operation;
        let target = frozen.target;
        let options = frozen.options;
        let tasks = frozen.tasks;

        let mut items = Vec::with_capacity(tasks.len());
        let mut fifo = VecDeque::new();

        for (index, task) in tasks.into_iter().enumerate() {
            let pending = task.issue.is_none();
            let output = task.output.as_ref().map(|value| value.path.clone());
            let default_limit = default_limit_key(section, operation, task.kind);

            let (state, reason, detail) = if let Some(issue) = task.issue.as_ref() {
                let failure = ItemFailure::from_plan_issue(issue, default_limit);
                (
                    state_for_reason(failure.reason),
                    Some(failure.reason),
                    failure.detail,
                )
            } else {
                fifo.push_back(index);
                (ItemState::Pending, None, None)
            };

            let is_media = pending && matches!(section, Section::Audio | Section::Video);
            items.push(ItemSlot {
                task,
                state,
                reason,
                detail,
                output,
                control: is_media.then(|| Arc::new(ItemControl::new())),
                progress: is_media.then(ProgressHandle::new),
                cached_processed: None,
                cached_duration: None,
                cached_percent: None,
            });
        }

        let batch = Arc::new(Batch {
            id: batch_id,
            section,
            operation,
            target,
            options,
            data: Mutex::new(BatchData {
                revision: 1,
                items,
                fifo,
                ready_workers: 0,
                running: 0,
                released: false,
                aborted: false,
                done: false,
            }),
            cv: Condvar::new(),
        });

        let mut handles = Vec::with_capacity(2);
        for index in 0..2 {
            let inner = Arc::clone(&self.inner);
            let worker_batch = Arc::clone(&batch);
            let spawned = thread::Builder::new()
                .name(format!("forge-worker-{index}"))
                .spawn(move || worker_main(inner, worker_batch));
            match spawned {
                Ok(handle) => handles.push(handle),
                Err(_) => {
                    abort_pool(&batch, &mut handles);
                    return Err(PlanIssue::new(PlanReasonCode::Pool));
                }
            }
        }

        {
            let mut data = lock(&batch.data);
            while data.ready_workers < 2 && !data.aborted {
                data = batch
                    .cv
                    .wait(data)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
            if data.aborted {
                drop(data);
                abort_pool(&batch, &mut handles);
                return Err(PlanIssue::new(PlanReasonCode::Pool));
            }
        }

        {
            let mut lifecycle = lock(&self.inner.lifecycle);
            if lifecycle.draining {
                drop(lifecycle);
                abort_pool(&batch, &mut handles);
                return Err(api_field("draining"));
            }
            lifecycle.handles = handles;
        }

        *lock(&self.inner.current) = Some(Arc::clone(&batch));

        {
            let mut data = lock(&batch.data);
            data.released = true;
            batch.cv.notify_all();
        }

        let snapshot = self.snapshot(Some(batch_id), None)?;
        Ok(StartResponse { batch_id, snapshot })
    }

    pub fn snapshot(
        &self,
        expected_batch: Option<u64>,
        since_revision: Option<u64>,
    ) -> Result<QueueSnapshot, ApiError> {
        let batch = lock(&self.inner.current)
            .clone()
            .ok_or_else(|| api_field("batch"))?;

        let mut data = lock(&batch.data);
        let mut changed = false;
        for slot in &mut data.items {
            if sync_slot(slot) {
                changed = true;
            }
        }
        if changed {
            bump_revision(&mut data);
        }

        let revision = data.revision;
        let same_batch = expected_batch.is_none() || expected_batch == Some(batch.id);
        let full = since_revision.is_none() || !same_batch || since_revision != Some(revision);

        let (items, counts, finished) = if full {
            let item_snapshots = data.items.iter().map(item_snapshot).collect::<Vec<_>>();
            let counts = count_items(&data);
            let finished = counts.unfinished == 0;
            (Some(item_snapshots), Some(counts), Some(finished))
        } else {
            (None, None, None)
        };

        Ok(QueueSnapshot {
            batch_id: batch.id,
            revision,
            items,
            counts,
            finished,
        })
    }

    pub fn snapshot_current(&self, since_revision: Option<u64>) -> Result<QueueSnapshot, ApiError> {
        self.snapshot(None, since_revision)
    }

    pub fn cancel(&self, batch_id: u64, id: u64) -> CancelOutcome {
        let Some(batch) = lock(&self.inner.current).clone() else {
            return CancelOutcome::InvalidBatch;
        };
        if batch.id != batch_id {
            return CancelOutcome::InvalidBatch;
        }

        let mut data = lock(&batch.data);
        let (outcome, changed, wake) = {
            let Some(slot) = data.items.iter_mut().find(|slot| slot.task.id == id) else {
                return CancelOutcome::ItemNotFound;
            };

            let state = slot.state;
            match state {
                ItemState::Cancelled => (CancelOutcome::AlreadyCancelled, false, false),
                ItemState::Succeeded | ItemState::Skipped | ItemState::Failed => {
                    (CancelOutcome::Finished, false, false)
                }
                ItemState::Saving => (CancelOutcome::EnteredSave, false, false),
                ItemState::Cancelling => (CancelOutcome::AlreadyCancelling, false, false),
                ItemState::Pending => {
                    let Some(control) = slot.control.clone() else {
                        return CancelOutcome::NotCancellable;
                    };
                    match control.request_cancel() {
                        CancelReply::Accepted => {
                            slot.state = ItemState::Cancelled;
                            slot.reason = None;
                            slot.detail = None;
                            (CancelOutcome::Accepted, true, true)
                        }
                        CancelReply::AlreadyCancelling => {
                            if slot.state != ItemState::Cancelling {
                                slot.state = ItemState::Cancelling;
                                (CancelOutcome::AlreadyCancelling, true, true)
                            } else {
                                (CancelOutcome::AlreadyCancelling, false, false)
                            }
                        }
                        CancelReply::EnteredSave => {
                            slot.state = ItemState::Saving;
                            (CancelOutcome::EnteredSave, true, false)
                        }
                        CancelReply::Finished => (CancelOutcome::Finished, false, false),
                    }
                }
                ItemState::Preparing | ItemState::Processing => {
                    let Some(control) = slot.control.clone() else {
                        return CancelOutcome::NotCancellable;
                    };
                    match control.request_cancel() {
                        CancelReply::Accepted => {
                            slot.state = ItemState::Cancelling;
                            (CancelOutcome::Accepted, true, false)
                        }
                        CancelReply::AlreadyCancelling => {
                            if slot.state != ItemState::Cancelling {
                                slot.state = ItemState::Cancelling;
                                (CancelOutcome::AlreadyCancelling, true, false)
                            } else {
                                (CancelOutcome::AlreadyCancelling, false, false)
                            }
                        }
                        CancelReply::EnteredSave => {
                            slot.state = ItemState::Saving;
                            (CancelOutcome::EnteredSave, true, false)
                        }
                        CancelReply::Finished => (CancelOutcome::Finished, false, false),
                    }
                }
            }
        };

        if changed {
            bump_revision(&mut data);
        }
        drop(data);

        if wake {
            batch.cv.notify_all();
        }
        outcome
    }

    pub fn finish_then_exit(&self) -> Result<(), ApiError> {
        let _start_guard = lock(&self.inner.start_guard);

        {
            let mut lifecycle = lock(&self.inner.lifecycle);
            lifecycle.draining = true;
        }

        let current = lock(&self.inner.current).clone();
        let done = current.as_ref().map_or(true, |batch| batch.is_done());

        if done {
            let mut lifecycle = lock(&self.inner.lifecycle);
            if lifecycle.draining {
                lifecycle.exit_ready = true;
                self.inner.lifecycle_cv.notify_all();
            }
        }

        Ok(())
    }

    pub fn wait_until_drained(&self) {
        let handles = {
            let mut lifecycle = lock(&self.inner.lifecycle);
            while !lifecycle.exit_ready {
                lifecycle = self
                    .inner
                    .lifecycle_cv
                    .wait(lifecycle)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
            std::mem::take(&mut lifecycle.handles)
        };

        for handle in handles {
            let _ = handle.join();
        }
    }

    pub fn is_draining(&self) -> bool {
        lock(&self.inner.lifecycle).draining
    }

    pub fn is_running(&self) -> bool {
        !self.current_done()
    }

    pub fn current_done(&self) -> bool {
        lock(&self.inner.current)
            .as_ref()
            .map_or(true, |batch| batch.is_done())
    }

    pub fn current_batch_id(&self) -> Option<u64> {
        lock(&self.inner.current).as_ref().map(|batch| batch.id)
    }

    pub fn result_directories(
        &self,
        batch_id: u64,
        ids: &[u64],
    ) -> Result<Vec<ResultDirectory>, ApiError> {
        let batch = lock(&self.inner.current)
            .clone()
            .ok_or_else(|| api_field("batch"))?;
        if batch.id != batch_id {
            return Err(api_field("batch"));
        }

        let directories = {
            let data = lock(&batch.data);
            let targets: Vec<u64> = if ids.is_empty() {
                data.items
                    .iter()
                    .filter(|slot| slot.state == ItemState::Succeeded)
                    .map(|slot| slot.task.id)
                    .collect()
            } else {
                ids.to_vec()
            };

            let mut directories = Vec::with_capacity(targets.len());
            for id in targets {
                let Some(slot) = data.items.iter().find(|slot| slot.task.id == id) else {
                    return Err(api_field("ids"));
                };
                if slot.state != ItemState::Succeeded {
                    return Err(api_field("ids"));
                }
                let Some(output) = slot.task.output.as_ref() else {
                    return Err(internal_issue("output"));
                };
                let directory = match output.kind {
                    OutputKind::Directory => output.path.clone(),
                    OutputKind::File => Path::new(&output.path)
                        .parent()
                        .and_then(|parent| parent.to_str())
                        .map(str::to_owned)
                        .ok_or_else(|| internal_issue("output"))?,
                };
                directories.push(directory);
            }
            directories
        };

        let mut seen = Vec::new();
        let mut results = Vec::new();
        for directory in directories {
            let key = normalize_compare(&directory);
            if seen.iter().any(|existing| existing == &key) {
                continue;
            }
            seen.push(key);
            let available = match fs::symlink_metadata(Path::new(&directory)) {
                Ok(metadata) => metadata.is_dir() && !is_reparse_point(&metadata),
                Err(_) => false,
            };
            results.push(ResultDirectory {
                path: directory,
                available,
            });
        }
        Ok(results)
    }
}

fn abort_pool(batch: &Batch, handles: &mut Vec<JoinHandle<()>>) {
    {
        let mut data = lock(&batch.data);
        data.aborted = true;
        batch.cv.notify_all();
    }
    for handle in handles.drain(..) {
        let _ = handle.join();
    }
}

fn bump_revision(data: &mut BatchData) {
    data.revision = data.revision.saturating_add(1);
}

fn notify_lifecycle_done(inner: &QueueInner) {
    let mut lifecycle = lock(&inner.lifecycle);
    if lifecycle.draining {
        lifecycle.exit_ready = true;
        inner.lifecycle_cv.notify_all();
    }
}

fn sync_slot(slot: &mut ItemSlot) -> bool {
    let mut changed = false;

    if let Some(control) = slot.control.as_ref() {
        let phase = control.phase();
        let next = match (slot.state, phase) {
            (ItemState::Preparing, ControlPhase::Running) => Some(ItemState::Processing),
            (ItemState::Preparing, ControlPhase::Cancelling)
            | (ItemState::Processing, ControlPhase::Cancelling) => Some(ItemState::Cancelling),
            (ItemState::Preparing, ControlPhase::Saving)
            | (ItemState::Processing, ControlPhase::Saving) => Some(ItemState::Saving),
            _ => None,
        };
        if let Some(next) = next {
            if next != slot.state {
                slot.state = next;
                changed = true;
            }
        }
    }

    if let Some(progress) = slot.progress.as_ref() {
        let snapshot = progress.snapshot();
        if slot.cached_processed != snapshot.processed_us
            || slot.cached_duration != snapshot.duration_us
            || slot.cached_percent != snapshot.percent
        {
            slot.cached_processed = snapshot.processed_us;
            slot.cached_duration = snapshot.duration_us;
            slot.cached_percent = snapshot.percent;
            changed = true;
        }
    }

    changed
}

fn item_snapshot(slot: &ItemSlot) -> ItemSnapshot {
    let waiting_for_exit = slot.state == ItemState::Cancelling
        && slot
            .control
            .as_ref()
            .is_some_and(|control| control.waiting_for_exit());
    ItemSnapshot {
        id: slot.task.id,
        state: slot.state,
        processed_us: slot.cached_processed,
        duration_us: slot.cached_duration,
        percent: slot.cached_percent,
        reason: slot.reason,
        detail: slot.detail.clone(),
        output: slot.output.clone(),
        waiting_for_exit,
    }
}

fn count_items(data: &BatchData) -> QueueCounts {
    let mut counts = QueueCounts {
        total: data.items.len(),
        ..QueueCounts::default()
    };
    for slot in &data.items {
        match slot.state {
            ItemState::Succeeded => counts.succeeded += 1,
            ItemState::Skipped => counts.skipped += 1,
            ItemState::Failed => counts.failed += 1,
            ItemState::Cancelled => counts.cancelled += 1,
            state if state.is_unfinished() => counts.unfinished += 1,
            _ => {}
        }
    }
    counts
}

enum Job {
    Run {
        index: usize,
        task: FrozenTask,
        control: Option<Arc<ItemControl>>,
        progress: Option<ProgressHandle>,
        is_media: bool,
    },
    Exit,
}

fn next_job(inner: &Arc<QueueInner>, batch: &Arc<Batch>) -> Job {
    let mut data = lock(&batch.data);
    loop {
        if data.done || data.aborted {
            return Job::Exit;
        }

        let mut chosen = None;
        while let Some(index) = data.fifo.pop_front() {
            let pending = data
                .items
                .get(index)
                .is_some_and(|slot| slot.state == ItemState::Pending);
            if pending {
                chosen = Some(index);
                break;
            }
        }

        if let Some(index) = chosen {
            let is_media = matches!(batch.section, Section::Audio | Section::Video);
            let task;
            let control;
            let progress;
            {
                let slot = &mut data.items[index];
                slot.state = if is_media {
                    ItemState::Preparing
                } else {
                    ItemState::Processing
                };
                task = slot.task.clone();
                control = slot.control.clone();
                progress = slot.progress.clone();
            }
            data.running = data.running.saturating_add(1);
            bump_revision(&mut data);
            return Job::Run {
                index,
                task,
                control,
                progress,
                is_media,
            };
        }

        if data.running == 0 && data.items.iter().all(|slot| slot.state.is_terminal()) {
            data.done = true;
            batch.cv.notify_all();
            drop(data);
            notify_lifecycle_done(inner);
            return Job::Exit;
        }

        data = batch
            .cv
            .wait(data)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }
}

fn worker_main(inner: Arc<QueueInner>, batch: Arc<Batch>) {
    {
        let mut data = lock(&batch.data);
        data.ready_workers = data.ready_workers.saturating_add(1);
        batch.cv.notify_all();
        while !data.released && !data.aborted {
            data = batch
                .cv
                .wait(data)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        if data.aborted {
            return;
        }
    }

    loop {
        let Job::Run {
            index,
            task,
            control,
            progress,
            is_media,
        } = next_job(&inner, &batch)
        else {
            return;
        };

        let caught = catch_unwind(AssertUnwindSafe(|| {
            execute_job(&inner, &batch, &task, control.as_deref(), progress.as_ref())
        }));

        let result = match caught {
            Ok(result) => result,
            Err(_) => ExecutionResult::Failure(ItemFailure::from_plan(PlanReasonCode::Internal)),
        };

        let finished = {
            let mut data = lock(&batch.data);
            {
                let slot = &mut data.items[index];
                apply_result(slot, &batch, result);
                if slot.state == ItemState::Succeeded && is_media && slot.progress.is_some() {
                    slot.cached_percent = Some(100);
                }
            }
            bump_revision(&mut data);
            data.running = data.running.saturating_sub(1);
            let finished =
                data.running == 0 && data.items.iter().all(|slot| slot.state.is_terminal());
            if finished {
                data.done = true;
            }
            batch.cv.notify_all();
            finished
        };

        if finished {
            notify_lifecycle_done(&inner);
        }
    }
}

enum ExecutionResult {
    Success,
    Cancelled,
    Failure(ItemFailure),
}

fn apply_result(slot: &mut ItemSlot, batch: &Batch, result: ExecutionResult) {
    match result {
        ExecutionResult::Success => {
            slot.state = ItemState::Succeeded;
            slot.reason = None;
            slot.detail = None;
        }
        ExecutionResult::Cancelled => {
            slot.state = ItemState::Cancelled;
            slot.reason = None;
            slot.detail = None;
        }
        ExecutionResult::Failure(mut failure) => {
            let key = default_limit_key(batch.section, batch.operation, slot.task.kind);
            failure.ensure_limit(key);
            slot.state = state_for_reason(failure.reason);
            slot.reason = Some(failure.reason);
            slot.detail = failure.detail;
        }
    }
}

fn default_limit_key(
    section: Section,
    operation: Option<PdfOperation>,
    kind: FrozenTaskKind,
) -> LimitKey {
    match section {
        Section::Image => LimitKey::Image,
        Section::Pdf if kind == FrozenTaskKind::Merge => LimitKey::PdfMerge,
        Section::Pdf if kind == FrozenTaskKind::Split || operation == Some(PdfOperation::Split) => {
            LimitKey::PdfSplit
        }
        Section::Pdf => LimitKey::PdfOther,
        _ => LimitKey::Image,
    }
}

fn execute_job(
    inner: &QueueInner,
    batch: &Batch,
    task: &FrozenTask,
    control: Option<&ItemControl>,
    progress: Option<&ProgressHandle>,
) -> ExecutionResult {
    if let Err(failure) = precheck(batch, task) {
        return ExecutionResult::Failure(failure);
    }

    match batch.section {
        Section::Image => match run_image(batch, task) {
            Ok(()) => ExecutionResult::Success,
            Err(failure) => ExecutionResult::Failure(failure),
        },
        Section::Pdf => match run_pdf(batch, task) {
            Ok(()) => ExecutionResult::Success,
            Err(failure) => ExecutionResult::Failure(failure),
        },
        Section::Audio | Section::Video => run_media(inner, batch, task, control, progress),
    }
}

fn precheck(batch: &Batch, task: &FrozenTask) -> Result<(), ItemFailure> {
    let mut lengths = Vec::with_capacity(task.sources.len());

    for source in &task.sources {
        let path = Path::new(&source.path);
        let metadata = fs::symlink_metadata(path)
            .map_err(|_| ItemFailure::from_plan(PlanReasonCode::Input))?;
        if is_reparse_point(&metadata) || !metadata.file_type().is_file() {
            return Err(ItemFailure::from_plan(PlanReasonCode::Special));
        }
        let file = File::open(path).map_err(|_| ItemFailure::from_plan(PlanReasonCode::Input))?;
        let handle_metadata = file
            .metadata()
            .map_err(|_| ItemFailure::from_plan(PlanReasonCode::Input))?;
        if !handle_metadata.is_file() {
            return Err(ItemFailure::from_plan(PlanReasonCode::Special));
        }
        lengths.push(handle_metadata.len());
    }

    let output = task
        .output
        .as_ref()
        .ok_or_else(|| ItemFailure::field(PlanReasonCode::Internal, "output"))?;

    let parent = Path::new(&output.directory);
    let parent_metadata =
        fs::symlink_metadata(parent).map_err(|_| ItemFailure::from_plan(PlanReasonCode::Output))?;
    if !parent_metadata.is_dir() || is_reparse_point(&parent_metadata) {
        return Err(ItemFailure::from_plan(PlanReasonCode::Output));
    }

    if output_conflicts_source(batch, &output.path) {
        return Err(ItemFailure::from_plan(PlanReasonCode::Output));
    }

    let output_path = Path::new(&output.path);
    match fs::symlink_metadata(output_path) {
        Ok(metadata) => {
            if output.kind == OutputKind::File && !is_reparse_point(&metadata) && metadata.is_dir()
            {
                return Err(ItemFailure::from_plan(PlanReasonCode::Output));
            }
            return Err(ItemFailure::from_plan(PlanReasonCode::Exists));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => {
            return Err(ItemFailure::from_plan(PlanReasonCode::Io));
        }
    }

    check_limits(batch, task, &lengths)?;
    Ok(())
}

fn check_limits(batch: &Batch, task: &FrozenTask, lengths: &[u64]) -> Result<(), ItemFailure> {
    match batch.section {
        Section::Image => {
            let length = lengths.first().copied().unwrap_or(0);
            if length > IMAGE_MAX_BYTES {
                return Err(limit_failure(
                    ItemReason::Limit,
                    LimitKey::Image,
                    Some(length),
                    Some(MeasureUnit::Bytes),
                    Some(IMAGE_MAX_BYTES),
                ));
            }
        }
        Section::Audio | Section::Video => {}
        Section::Pdf => match task.kind {
            FrozenTaskKind::Merge => {
                if task.sources.len() < MERGE_MIN_FILES {
                    return Err(ItemFailure::field(PlanReasonCode::Args, "sourceIds"));
                }
                if task.sources.len() > MERGE_MAX_FILES {
                    return Err(limit_failure(
                        ItemReason::Limit,
                        LimitKey::PdfMerge,
                        Some(task.sources.len() as u64),
                        Some(MeasureUnit::Files),
                        Some(MERGE_MAX_FILES as u64),
                    ));
                }
                let mut total = 0_u64;
                for length in lengths {
                    if *length > PDF_MAX_BYTES {
                        return Err(limit_failure(
                            ItemReason::Limit,
                            LimitKey::PdfMerge,
                            Some(*length),
                            Some(MeasureUnit::Bytes),
                            Some(PDF_MAX_BYTES),
                        ));
                    }
                    total = total.saturating_add(*length);
                }
                if total > MERGE_TOTAL_MAX_BYTES {
                    return Err(limit_failure(
                        ItemReason::Limit,
                        LimitKey::PdfMerge,
                        Some(total),
                        Some(MeasureUnit::Bytes),
                        Some(MERGE_TOTAL_MAX_BYTES),
                    ));
                }
            }
            FrozenTaskKind::Split => {
                let length = lengths.first().copied().unwrap_or(0);
                if length > PDF_MAX_BYTES {
                    return Err(limit_failure(
                        ItemReason::Limit,
                        LimitKey::PdfSplit,
                        Some(length),
                        Some(MeasureUnit::Bytes),
                        Some(PDF_MAX_BYTES),
                    ));
                }
            }
            FrozenTaskKind::Single => {
                let length = lengths.first().copied().unwrap_or(0);
                if length > PDF_MAX_BYTES {
                    return Err(limit_failure(
                        ItemReason::Limit,
                        LimitKey::PdfOther,
                        Some(length),
                        Some(MeasureUnit::Bytes),
                        Some(PDF_MAX_BYTES),
                    ));
                }
            }
        },
    }
    Ok(())
}

fn output_conflicts_source(batch: &Batch, output: &str) -> bool {
    let output_key = normalize_compare(output);
    let output_metadata = fs::symlink_metadata(Path::new(output)).ok();
    let output_is_plain = output_metadata
        .as_ref()
        .is_some_and(|metadata| !is_reparse_point(metadata));
    let output_identity = output_metadata
        .as_ref()
        .filter(|_| output_is_plain)
        .and_then(|metadata| metadata_identity(Path::new(output), metadata, false));
    let output_canonical = if output_is_plain {
        fs::canonicalize(output)
            .ok()
            .and_then(|path| path.to_str().map(normalize_compare))
    } else {
        None
    };

    let sources: Vec<FrozenSource> = {
        let data = lock(&batch.data);
        data.items
            .iter()
            .flat_map(|slot| slot.task.sources.iter().cloned())
            .collect()
    };

    for source in sources {
        if normalize_compare(&source.path) == output_key {
            return true;
        }

        if let Some(output_canonical) = output_canonical.as_ref() {
            if let Ok(path) = fs::canonicalize(&source.path) {
                if let Some(text) = path.to_str() {
                    if normalize_compare(text) == *output_canonical {
                        return true;
                    }
                }
            }
        }

        if let Some(output_identity) = output_identity {
            if let Ok(metadata) = fs::symlink_metadata(&source.path) {
                if metadata_identity(Path::new(&source.path), &metadata, false)
                    == Some(output_identity)
                {
                    return true;
                }
            }
        }
    }

    false
}

fn run_image(batch: &Batch, task: &FrozenTask) -> Result<(), ItemFailure> {
    let output = require_output(task)?;
    let source = task
        .sources
        .first()
        .ok_or_else(|| ItemFailure::field(PlanReasonCode::Internal, "source"))?;

    let (resize, quality) = match &batch.options {
        PreparedOptions::Image { resize, quality } => (*resize, *quality),
        _ => {
            return Err(ItemFailure::field(PlanReasonCode::Internal, "options"));
        }
    };

    let format = ImageFormat::from_target_name(&batch.target)
        .ok_or_else(|| ItemFailure::field(PlanReasonCode::Args, "target"))?;
    let dimensions = resize.map(|value| (value.width, value.height));
    let options = ImageConversionOptions::new(format, dimensions, quality);

    convert_image_item(Path::new(&source.path), Path::new(&output.path), options)
        .into_core_unit()
        .map_err(ItemFailure::from_core)
}

fn run_pdf(batch: &Batch, task: &FrozenTask) -> Result<(), ItemFailure> {
    let output = require_output(task)?;

    match task.kind {
        FrozenTaskKind::Merge => {
            let mut inputs = Vec::with_capacity(task.sources.len());
            for source in &task.sources {
                inputs.push(PathBuf::from(&source.path));
            }
            write_pdf_output_with(output, |staged| {
                pdf::merge(&inputs, staged)
                    .map_err(|error| ItemFailure::from_core(error.reason_code()))
            })
        }
        FrozenTaskKind::Split => {
            let source = task
                .sources
                .first()
                .ok_or_else(|| ItemFailure::field(PlanReasonCode::Internal, "source"))?;
            run_split(Path::new(&source.path), Path::new(&output.path))
                .into_core_unit()
                .map_err(ItemFailure::from_core)
        }
        FrozenTaskKind::Single => {
            let source = task
                .sources
                .first()
                .ok_or_else(|| ItemFailure::field(PlanReasonCode::Internal, "source"))?;
            let source_path = Path::new(&source.path);
            let (operation, angle, pages) = match &batch.options {
                PreparedOptions::Pdf {
                    operation,
                    angle,
                    pages,
                } => (*operation, *angle, pages.as_ref()),
                _ => {
                    return Err(ItemFailure::field(PlanReasonCode::Internal, "options"));
                }
            };

            match operation {
                PdfOperation::Rotate => {
                    let degrees = angle.unwrap_or(90);
                    let rotation = RotationAngle::try_from(i32::from(degrees))
                        .map_err(|_| ItemFailure::field(PlanReasonCode::Args, "angle"))?;
                    let selected = match pages {
                        Some(selection) => Some(
                            PageList::parse(&selection.raw)
                                .map_err(|_| ItemFailure::field(PlanReasonCode::Args, "pages"))?,
                        ),
                        None => None,
                    };
                    write_pdf_output_with(output, |staged| {
                        pdf::rotate(source_path, rotation, selected.as_ref(), staged)
                            .map_err(|error| ItemFailure::from_core(error.reason_code()))
                    })
                }
                PdfOperation::Extract => {
                    let selection =
                        pages.ok_or_else(|| ItemFailure::field(PlanReasonCode::Args, "pages"))?;
                    let parsed = PageList::parse(&selection.raw)
                        .map_err(|_| ItemFailure::field(PlanReasonCode::Args, "pages"))?;
                    write_pdf_output_with(output, |staged| {
                        pdf::extract(source_path, &parsed, staged)
                            .map_err(|error| ItemFailure::from_core(error.reason_code()))
                    })
                }
                PdfOperation::Compress => write_pdf_output_with(output, |staged| {
                    pdf::compress(source_path, staged)
                        .map_err(|error| ItemFailure::from_core(error.reason_code()))
                }),
                PdfOperation::Merge | PdfOperation::Split => {
                    Err(ItemFailure::field(PlanReasonCode::Internal, "operation"))
                }
            }
        }
    }
}

fn write_pdf_output_with<F>(output: &FrozenOutput, write: F) -> Result<(), ItemFailure>
where
    F: FnOnce(&Path) -> Result<(), ItemFailure>,
{
    let final_path = Path::new(&output.path);
    let parent = final_path
        .parent()
        .ok_or_else(|| ItemFailure::field(PlanReasonCode::Internal, "output"))?;

    // Reserve a unique name inside the target directory, then free it again:
    // the core PDF writers refuse to overwrite an existing path, so they
    // receive the reserved-but-absent staged path and create it themselves.
    let staged = tempfile::Builder::new()
        .prefix(".format-forge-")
        .tempfile_in(parent)
        .map_err(|error| ItemFailure::from_core(io_reason(error.kind())))?;
    let staged_path = staged.path().to_path_buf();
    drop(staged);
    // Dropping the NamedTempFile already deleted the reserved file, so the
    // name is free: NotFound from the explicit removal is the expected
    // outcome, not an I/O failure. Only a real removal error is fatal.
    match std::fs::remove_file(&staged_path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(ItemFailure::from_core(io_reason(error.kind())));
        }
    }

    if let Err(error) = write(&staged_path) {
        let _ = std::fs::remove_file(&staged_path);
        return Err(error);
    }

    // Publish without overwriting: hard-link into place, then drop the
    // staged name. Both paths share a directory, so linking cannot cross
    // filesystems.
    if let Err(error) = std::fs::hard_link(&staged_path, final_path) {
        let _ = std::fs::remove_file(&staged_path);
        return Err(ItemFailure::from_core(io_reason(error.kind())));
    }
    let _ = std::fs::remove_file(&staged_path);
    Ok(())
}

fn require_output(task: &FrozenTask) -> Result<&FrozenOutput, ItemFailure> {
    task.output
        .as_ref()
        .ok_or_else(|| ItemFailure::field(PlanReasonCode::Internal, "output"))
}

fn command_build_reason(error: CommandBuildError) -> CoreReasonCode {
    match error {
        CommandBuildError::ProgramNotAbsolute | CommandBuildError::ProgramNotLocal => {
            CoreReasonCode::Engine
        }
        CommandBuildError::SourceNotAbsolute
        | CommandBuildError::SourceNotLocal
        | CommandBuildError::OutputNotAbsolute
        | CommandBuildError::OutputNotLocal => CoreReasonCode::Path,
        CommandBuildError::BitrateNotAllowed(_)
        | CommandBuildError::BitrateNotAcceptedForLossless(_) => CoreReasonCode::Limit,
    }
}

fn run_media(
    inner: &QueueInner,
    batch: &Batch,
    task: &FrozenTask,
    control: Option<&ItemControl>,
    progress: Option<&ProgressHandle>,
) -> ExecutionResult {
    let Some(control) = control else {
        return ExecutionResult::Failure(ItemFailure::field(PlanReasonCode::Internal, "control"));
    };
    let Some(progress) = progress else {
        return ExecutionResult::Failure(ItemFailure::field(PlanReasonCode::Internal, "progress"));
    };
    let Some(source) = task.sources.first() else {
        return ExecutionResult::Failure(ItemFailure::field(PlanReasonCode::Internal, "source"));
    };
    let Some(output) = task.output.as_ref() else {
        return ExecutionResult::Failure(ItemFailure::field(PlanReasonCode::Internal, "output"));
    };

    let source_path = Path::new(&source.path);
    let output_path = Path::new(&output.path);
    let target = batch.target.clone();
    let options = &batch.options;

    let outcome = run_transcode(
        inner.media.as_ref(),
        control,
        progress,
        source_path,
        output_path,
        |executable, temporary| {
            let spec = match options {
                PreparedOptions::Audio { bitrate } => {
                    let target_format =
                        AudioFormat::from_name(&target).ok_or(CoreReasonCode::Internal)?;
                    let source_extension =
                        source_path.extension().ok_or(CoreReasonCode::Internal)?;
                    let source_format =
                        MediaInputFormat::from_audio_entry_extension(source_extension)
                            .ok_or(CoreReasonCode::Internal)?;
                    let bitrate_kbps = (*bitrate)
                        .map(u16::try_from)
                        .transpose()
                        .map_err(|_| CoreReasonCode::Internal)?;
                    TranscodeSpec::Audio(AudioTranscodeSpec {
                        source: source_format,
                        target: target_format,
                        bitrate_kbps,
                    })
                }
                PreparedOptions::Video { mute } => {
                    let target_format =
                        VideoFormat::from_name(&target).ok_or(CoreReasonCode::Internal)?;
                    let source_extension =
                        source_path.extension().ok_or(CoreReasonCode::Internal)?;
                    let source_format = VideoFormat::from_extension(source_extension)
                        .ok_or(CoreReasonCode::Internal)?;
                    TranscodeSpec::Video(VideoTranscodeSpec {
                        source: source_format,
                        target: target_format,
                        mute: *mute,
                    })
                }
                _ => return Err(CoreReasonCode::Internal),
            };
            build_invocation(executable, source_path, temporary, spec).map_err(command_build_reason)
        },
    );

    match outcome {
        TranscodeOutcome::Success { .. } => ExecutionResult::Success,
        TranscodeOutcome::Cancelled => ExecutionResult::Cancelled,
        TranscodeOutcome::Failed { reason } => {
            ExecutionResult::Failure(ItemFailure::from_core(reason))
        }
        TranscodeOutcome::CleanupFailed { path } => {
            ExecutionResult::Failure(ItemFailure::cleaned(&path))
        }
    }
}

fn io_reason(kind: io::ErrorKind) -> CoreReasonCode {
    match kind {
        io::ErrorKind::AlreadyExists => CoreReasonCode::Exists,
        _ => CoreReasonCode::Io,
    }
}

trait IntoCoreUnit {
    fn into_core_unit(self) -> Result<(), CoreReasonCode>;
}

impl IntoCoreUnit for Result<(), CoreReasonCode> {
    fn into_core_unit(self) -> Result<(), CoreReasonCode> {
        self
    }
}

impl IntoCoreUnit for Result<(), io::Error> {
    fn into_core_unit(self) -> Result<(), CoreReasonCode> {
        self.map_err(|error| io_reason(error.kind()))
    }
}

trait IntoInvocationResult {
    fn into_invocation_result(self) -> Result<FfmpegInvocation, CoreReasonCode>;
}

impl IntoInvocationResult for FfmpegInvocation {
    fn into_invocation_result(self) -> Result<FfmpegInvocation, CoreReasonCode> {
        Ok(self)
    }
}

impl IntoInvocationResult for Result<FfmpegInvocation, CoreReasonCode> {
    fn into_invocation_result(self) -> Result<FfmpegInvocation, CoreReasonCode> {
        self
    }
}

impl IntoInvocationResult for Result<FfmpegInvocation, io::Error> {
    fn into_invocation_result(self) -> Result<FfmpegInvocation, CoreReasonCode> {
        self.map_err(|error| io_reason(error.kind()))
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileIdentity {
    volume: u64,
    index: u64,
}

#[cfg(windows)]
fn metadata_identity(path: &Path, _metadata: &Metadata, follow: bool) -> Option<FileIdentity> {
    // The std Windows MetadataExt volume/index accessors are unstable, so
    // the identity comes from the core crate's handle-based platform code.
    let identity = if follow {
        format_forge::platform::file_identity(path)
    } else {
        format_forge::platform::file_identity_no_follow(path)
    }
    .ok()?;
    Some(FileIdentity {
        volume: identity.volume(),
        index: identity.index(),
    })
}

#[cfg(unix)]
fn metadata_identity(_path: &Path, metadata: &Metadata, _follow: bool) -> Option<FileIdentity> {
    use std::os::unix::fs::MetadataExt;

    Some(FileIdentity {
        volume: metadata.dev(),
        index: metadata.ino(),
    })
}

#[cfg(not(any(windows, unix)))]
fn metadata_identity(_path: &Path, _metadata: &Metadata, _follow: bool) -> Option<FileIdentity> {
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

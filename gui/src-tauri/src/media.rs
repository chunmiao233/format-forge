use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use format_forge::engine::{EngineProgram, EngineRuntime, FfmpegInvocation};
use format_forge::error::ReasonCode;
use format_forge::staging::StagedFile;

const POLL_INTERVAL: Duration = Duration::from_millis(25);
const CLEANUP_RETRY_INTERVAL: Duration = Duration::from_millis(200);
const CLEANUP_RETRIES: usize = 3;
const MAX_LINE_BYTES: usize = 8192;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

trait ToReasonCode {
    fn to_reason_code(self) -> ReasonCode;
}

impl ToReasonCode for ReasonCode {
    fn to_reason_code(self) -> ReasonCode {
        self
    }
}

impl ToReasonCode for io::Error {
    fn to_reason_code(self) -> ReasonCode {
        match self.kind() {
            io::ErrorKind::AlreadyExists => ReasonCode::Exists,
            _ => ReasonCode::Io,
        }
    }
}

struct EngineSlot {
    runtime: Option<EngineRuntime>,
    engine_dir: Option<PathBuf>,
    initialization_failed: bool,
    destroyed: bool,
}

pub struct MediaEngine {
    slot: Mutex<EngineSlot>,
}

impl MediaEngine {
    pub fn new(runtime: EngineRuntime) -> Self {
        Self {
            slot: Mutex::new(EngineSlot {
                runtime: Some(runtime),
                engine_dir: None,
                initialization_failed: false,
                destroyed: false,
            }),
        }
    }

    fn acquire_program(&self) -> Result<EngineProgram, ReasonCode> {
        let mut slot = lock(&self.slot);
        if slot.destroyed || slot.initialization_failed {
            return Err(ReasonCode::Engine);
        }

        let result = match slot.runtime.as_mut() {
            Some(runtime) => runtime
                .program()
                .map_err(|_| ReasonCode::Engine),
            None => Err(ReasonCode::Engine),
        };

        match result {
            Ok(program) => {
                let executable = program.executable().to_path_buf();
                slot.engine_dir = executable.parent().map(Path::to_path_buf);
                Ok(program)
            }
            Err(reason) => {
                slot.initialization_failed = true;
                Err(reason)
            }
        }
    }

    pub fn shutdown(&self) -> Result<(), PathBuf> {
        let (runtime, engine_dir) = {
            let mut slot = lock(&self.slot);
            slot.destroyed = true;
            (slot.runtime.take(), slot.engine_dir.take())
        };

        drop(runtime);

        match engine_dir {
            Some(dir) if std::fs::symlink_metadata(&dir).is_ok() => Err(dir),
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProgressSnapshot {
    pub processed_us: Option<u64>,
    pub duration_us: Option<u64>,
    pub percent: Option<u8>,
}

struct ProgressInner {
    data: Mutex<ProgressData>,
}

#[derive(Default)]
struct ProgressData {
    processed_us: Option<u64>,
    duration_us: Option<u64>,
    committed: bool,
}

#[derive(Clone)]
pub struct ProgressHandle {
    inner: Arc<ProgressInner>,
}

impl ProgressHandle {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(ProgressInner {
                data: Mutex::new(ProgressData::default()),
            }),
        }
    }

    fn reset(&self) {
        *lock(&self.inner.data) = ProgressData::default();
    }

    fn note_processed(&self, processed_us: u64) {
        let mut data = lock(&self.inner.data);
        if data
            .processed_us
            .map_or(true, |current| processed_us > current)
        {
            data.processed_us = Some(processed_us);
        }
    }

    fn note_duration(&self, duration_us: u64) {
        let mut data = lock(&self.inner.data);
        if data.duration_us.is_none() && duration_us > 0 {
            data.duration_us = Some(duration_us);
        }
    }

    fn mark_committed(&self) {
        lock(&self.inner.data).committed = true;
    }

    pub fn snapshot(&self) -> ProgressSnapshot {
        let data = lock(&self.inner.data);
        let percent = if data.committed {
            Some(100)
        } else {
            match (data.processed_us, data.duration_us) {
                (Some(processed), Some(duration)) if duration > 0 => {
                    let value =
                        (processed as u128 * 100u128) / duration as u128;
                    Some(value.min(99) as u8)
                }
                _ => None,
            }
        };

        ProgressSnapshot {
            processed_us: data.processed_us,
            duration_us: data.duration_us,
            percent,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlPhase {
    Pending,
    Preparing,
    Running,
    Cancelling,
    Saving,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelReply {
    Accepted,
    AlreadyCancelling,
    EnteredSave,
    Finished,
}

struct ControlState {
    phase: ControlPhase,
}

pub struct ItemControl {
    state: Mutex<ControlState>,
    waiting_exit: AtomicBool,
}

impl ItemControl {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(ControlState {
                phase: ControlPhase::Pending,
            }),
            waiting_exit: AtomicBool::new(false),
        }
    }

    pub fn phase(&self) -> ControlPhase {
        lock(&self.state).phase
    }

    pub fn waiting_for_exit(&self) -> bool {
        self.waiting_exit.load(Ordering::SeqCst)
    }

    pub fn request_cancel(&self) -> CancelReply {
        let mut state = lock(&self.state);
        match state.phase {
            ControlPhase::Pending => {
                state.phase = ControlPhase::Cancelled;
                CancelReply::Accepted
            }
            ControlPhase::Preparing | ControlPhase::Running => {
                state.phase = ControlPhase::Cancelling;
                CancelReply::Accepted
            }
            ControlPhase::Cancelling => CancelReply::AlreadyCancelling,
            ControlPhase::Saving => CancelReply::EnteredSave,
            ControlPhase::Succeeded
            | ControlPhase::Failed
            | ControlPhase::Cancelled => CancelReply::Finished,
        }
    }

    fn begin_prepare(&self) -> bool {
        let mut state = lock(&self.state);
        if state.phase == ControlPhase::Pending {
            state.phase = ControlPhase::Preparing;
            true
        } else {
            false
        }
    }

    fn wants_cancel(&self) -> bool {
        matches!(
            lock(&self.state).phase,
            ControlPhase::Cancelling | ControlPhase::Cancelled
        )
    }

    fn mark_running(&self) -> bool {
        let mut state = lock(&self.state);
        match state.phase {
            ControlPhase::Preparing => {
                state.phase = ControlPhase::Running;
                true
            }
            ControlPhase::Cancelling => false,
            _ => false,
        }
    }

    fn gate_commit(&self) -> CommitDecision {
        let mut state = lock(&self.state);
        match state.phase {
            ControlPhase::Preparing | ControlPhase::Running => {
                state.phase = ControlPhase::Saving;
                CommitDecision::Allowed
            }
            _ => CommitDecision::Cancelled,
        }
    }

    fn finish_failure_or_cancel(&self) -> bool {
        let mut state = lock(&self.state);
        match state.phase {
            ControlPhase::Cancelling | ControlPhase::Cancelled => {
                state.phase = ControlPhase::Cancelled;
                true
            }
            _ => {
                state.phase = ControlPhase::Failed;
                false
            }
        }
    }

    fn finish_success(&self) {
        lock(&self.state).phase = ControlPhase::Succeeded;
    }

    fn finish_commit_failure(&self) {
        lock(&self.state).phase = ControlPhase::Failed;
    }

    fn force_failed(&self) {
        lock(&self.state).phase = ControlPhase::Failed;
    }

    fn set_waiting_exit(&self, value: bool) {
        self.waiting_exit.store(value, Ordering::SeqCst);
    }
}

enum CommitDecision {
    Allowed,
    Cancelled,
}

#[derive(Debug)]
pub enum TranscodeOutcome {
    Success { output: PathBuf },
    Cancelled,
    Failed { reason: ReasonCode },
    CleanupFailed { path: PathBuf },
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    created: Option<SystemTime>,
    modified: Option<SystemTime>,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.file_type().is_file() {
        return None;
    }
    Some(FileStamp {
        len: metadata.len(),
        created: metadata.created().ok(),
        modified: metadata.modified().ok(),
    })
}

fn cleanup_temp_path(
    path: &Path,
    expected: Option<FileStamp>,
) -> Result<(), PathBuf> {
    if std::fs::symlink_metadata(path).is_err() {
        return Ok(());
    }

    let Some(expected) = expected else {
        return Err(path.to_path_buf());
    };

    if file_stamp(path) != Some(expected) {
        return Err(path.to_path_buf());
    }

    for _ in 0..CLEANUP_RETRIES {
        thread::sleep(CLEANUP_RETRY_INTERVAL);

        if std::fs::symlink_metadata(path).is_err() {
            return Ok(());
        }
        if file_stamp(path) != Some(expected) {
            return Err(path.to_path_buf());
        }

        if std::fs::remove_file(path).is_ok()
            && std::fs::symlink_metadata(path).is_err()
        {
            return Ok(());
        }
    }

    if std::fs::symlink_metadata(path).is_err() {
        Ok(())
    } else {
        Err(path.to_path_buf())
    }
}

struct StagedGuard {
    staged: Option<StagedFile>,
    temp_path: PathBuf,
}

impl StagedGuard {
    fn new(staged: StagedFile) -> Self {
        let temp_path = staged.temp_path().to_path_buf();
        Self {
            staged: Some(staged),
            temp_path,
        }
    }

    fn temp_path(&self) -> &Path {
        &self.temp_path
    }

    fn cleanup_inner(&mut self) -> Result<(), PathBuf> {
        let stamp = file_stamp(&self.temp_path);
        let staged = self.staged.take();
        drop(staged);
        cleanup_temp_path(&self.temp_path, stamp)
    }

    fn cleanup(mut self) -> Result<(), PathBuf> {
        self.cleanup_inner()
    }

    fn into_staged(mut self) -> (StagedFile, PathBuf, Option<FileStamp>) {
        let stamp = file_stamp(&self.temp_path);
        let staged = self
            .staged
            .take()
            .expect("staged file guard must contain a file");
        (staged, self.temp_path.clone(), stamp)
    }
}

impl Drop for StagedGuard {
    fn drop(&mut self) {
        if self.staged.is_some() {
            let _ = self.cleanup_inner();
        }
    }
}

fn settle_failure(
    control: &ItemControl,
    guard: StagedGuard,
    reason: ReasonCode,
) -> TranscodeOutcome {
    let cancelled = control.finish_failure_or_cancel();
    match guard.cleanup() {
        Ok(()) => {
            if cancelled {
                TranscodeOutcome::Cancelled
            } else {
                TranscodeOutcome::Failed { reason }
            }
        }
        Err(path) => {
            control.force_failed();
            TranscodeOutcome::CleanupFailed { path }
        }
    }
}

fn settle_early_failure(
    control: &ItemControl,
    reason: ReasonCode,
) -> TranscodeOutcome {
    if control.finish_failure_or_cancel() {
        TranscodeOutcome::Cancelled
    } else {
        TranscodeOutcome::Failed { reason }
    }
}

fn validate_source(source: &Path) -> Result<(), ReasonCode> {
    match std::fs::symlink_metadata(source) {
        Ok(metadata) if metadata.file_type().is_file() => Ok(()),
        Ok(_) => Err(ReasonCode::Input),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Err(ReasonCode::Input)
        }
        Err(_) => Err(ReasonCode::Io),
    }
}

fn validate_target_absent(path: &Path) -> Result<(), ReasonCode> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(ReasonCode::Output),
        Ok(metadata) if metadata.file_type().is_dir() => {
            Err(ReasonCode::Output)
        }
        Ok(_) => Err(ReasonCode::Exists),
    }
}

fn validate_staged_output(path: &Path) -> Result<(), ReasonCode> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Err(ReasonCode::Transcode)
        }
        Err(_) => Err(ReasonCode::Io),
        Ok(metadata) => {
            if metadata.file_type().is_file() && metadata.len() > 0 {
                Ok(())
            } else {
                Err(ReasonCode::Transcode)
            }
        }
    }
}

fn make_gui_command(
    invocation: &FfmpegInvocation,
) -> Result<Command, ReasonCode> {
    let original = invocation.command();
    let mut args: Vec<OsString> =
        original.get_args().map(OsStr::to_os_string).collect();

    let first_input = args
        .iter()
        .position(|arg| arg.as_os_str() == OsStr::new("-i"))
        .unwrap_or(args.len());

    let mut loglevel_value_index = None;
    let mut index = 0usize;
    while index < args.len() {
        if args[index].as_os_str() == OsStr::new("-loglevel") {
            if loglevel_value_index.is_some()
                || index + 1 >= args.len()
                || args[index + 1].as_os_str() != OsStr::new("error")
            {
                return Err(ReasonCode::Internal);
            }
            loglevel_value_index = Some(index + 1);
            index += 2;
        } else {
            index += 1;
        }
    }

    let value_index =
        loglevel_value_index.ok_or(ReasonCode::Internal)?;
    if value_index >= first_input {
        return Err(ReasonCode::Internal);
    }
    args[value_index] = OsString::from("info");

    let mut full_args = Vec::with_capacity(args.len() + 5);
    for item in [
        "-nostats",
        "-stats_period",
        "0.25",
        "-progress",
        "pipe:1",
    ] {
        full_args.push(OsString::from(item));
    }
    full_args.extend(args);

    let mut command = Command::new(original.get_program());
    command.args(full_args);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        command.creation_flags(CREATE_NO_WINDOW);
    }

    Ok(command)
}

fn stop_child(child: &mut Child, control: &ItemControl) {
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                control.set_waiting_exit(false);
                return;
            }
            Ok(None) => {
                if child.kill().is_err() {
                    match child.try_wait() {
                        Ok(Some(_)) => {
                            control.set_waiting_exit(false);
                            return;
                        }
                        _ => control.set_waiting_exit(true),
                    }
                }
            }
            Err(_) => {
                let _ = child.kill();
                control.set_waiting_exit(true);
            }
        }
        thread::sleep(POLL_INTERVAL);
    }
}

enum WaitDisposition {
    Exited(ExitStatus),
    Cancelled,
    ReaderFailed,
    WaitFailed,
}

fn wait_for_child(
    child: &mut Child,
    control: &ItemControl,
    reader_failed: &AtomicBool,
) -> WaitDisposition {
    loop {
        if control.wants_cancel() {
            stop_child(child, control);
            return WaitDisposition::Cancelled;
        }
        if reader_failed.load(Ordering::SeqCst) {
            stop_child(child, control);
            return WaitDisposition::ReaderFailed;
        }

        match child.try_wait() {
            Ok(Some(status)) => {
                control.set_waiting_exit(false);
                return WaitDisposition::Exited(status);
            }
            Ok(None) => {}
            Err(_) => {
                stop_child(child, control);
                return WaitDisposition::WaitFailed;
            }
        }

        thread::sleep(POLL_INTERVAL);
    }
}

fn drain_lines<R, F>(
    mut reader: R,
    failure: &AtomicBool,
    mut on_line: F,
) where
    R: Read,
    F: FnMut(&[u8]),
{
    let mut chunk = [0u8; 8192];
    let mut line = Vec::with_capacity(256);
    let mut overlong = false;

    loop {
        let count = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                continue;
            }
            Err(_) => {
                failure.store(true, Ordering::SeqCst);
                return;
            }
        };

        for &byte in &chunk[..count] {
            if byte == b'\n' {
                if !overlong {
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    on_line(&line);
                }
                line.clear();
                overlong = false;
            } else if !overlong {
                if line.len() >= MAX_LINE_BYTES {
                    line.clear();
                    overlong = true;
                } else {
                    line.push(byte);
                }
            }
        }
    }

    if !overlong && !line.is_empty() {
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        on_line(&line);
    }
}

fn trim_cr(line: &[u8]) -> &[u8] {
    match line.last() {
        Some(b'\r') => &line[..line.len() - 1],
        _ => line,
    }
}

pub fn parse_nonnegative_u64(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() {
        return None;
    }

    let mut value = 0u64;
    for &byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value
            .checked_mul(10)?
            .checked_add(u64::from(byte - b'0'))?;
    }
    Some(value)
}

fn parse_two_digits(bytes: &[u8]) -> Option<u32> {
    if bytes.len() < 2
        || !bytes[0].is_ascii_digit()
        || !bytes[1].is_ascii_digit()
    {
        return None;
    }
    Some(u32::from(bytes[0] - b'0') * 10 + u32::from(bytes[1] - b'0'))
}

pub fn parse_duration_line(line: &[u8]) -> Option<u64> {
    const PREFIX: &[u8] = b"  Duration: ";
    let line = trim_cr(line);
    if !line.starts_with(PREFIX) {
        return None;
    }

    let value = &line[PREFIX.len()..];
    if value.starts_with(b"N/A") {
        return None;
    }

    let mut index = 0usize;
    let hours_start = index;
    while index < value.len() && value[index].is_ascii_digit() {
        index += 1;
    }
    if index == hours_start {
        return None;
    }
    let hours =
        parse_nonnegative_u64(&value[hours_start..index])?;

    if value.get(index) != Some(&b':') {
        return None;
    }
    index += 1;

    let minutes = parse_two_digits(value.get(index..index + 2)?)?;
    if minutes > 59 {
        return None;
    }
    index += 2;

    if value.get(index) != Some(&b':') {
        return None;
    }
    index += 1;

    let seconds = parse_two_digits(value.get(index..index + 2)?)?;
    if seconds > 59 {
        return None;
    }
    index += 2;

    if value.get(index) != Some(&b'.') {
        return None;
    }
    index += 1;

    let fraction_start = index;
    let mut fraction_digits = 0usize;
    let mut fraction_us = 0u64;
    while index < value.len() && value[index].is_ascii_digit() {
        if fraction_digits < 6 {
            fraction_us = fraction_us * 10
                + u64::from(value[index] - b'0');
        }
        fraction_digits += 1;
        index += 1;
    }
    if index == fraction_start {
        return None;
    }
    while fraction_digits < 6 {
        fraction_us *= 10;
        fraction_digits += 1;
    }

    if value.get(index) != Some(&b',') {
        return None;
    }

    let whole_seconds = hours
        .checked_mul(3600)?
        .checked_add(u64::from(minutes) * 60)?
        .checked_add(u64::from(seconds))?;
    let micros = whole_seconds
        .checked_mul(1_000_000)?
        .checked_add(fraction_us)?;

    if micros == 0 {
        None
    } else {
        Some(micros)
    }
}

#[derive(Default)]
pub struct StdoutProgressParser {
    group_max: Option<u64>,
    ended: bool,
}

impl StdoutProgressParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(
        &mut self,
        line: &[u8],
        progress: &ProgressHandle,
    ) {
        if self.ended {
            return;
        }

        let line = trim_cr(line);
        let Some(separator) =
            line.iter().position(|byte| *byte == b'=')
        else {
            return;
        };

        let key = &line[..separator];
        let value = &line[separator + 1..];

        if key == b"progress"
            && (value == b"continue" || value == b"end")
        {
            if let Some(processed) = self.group_max.take() {
                progress.note_processed(processed);
            }
            if value == b"end" {
                self.ended = true;
            }
            return;
        }

        if key == b"out_time_us" {
            if let Some(processed) = parse_nonnegative_u64(value) {
                self.group_max = Some(
                    self.group_max
                        .map_or(processed, |old| old.max(processed)),
                );
            }
        }
    }
}

#[derive(Default)]
pub struct DurationScanner {
    seen_first_input: bool,
    finished: bool,
}

impl DurationScanner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(
        &mut self,
        line: &[u8],
        progress: &ProgressHandle,
    ) {
        if self.finished {
            return;
        }

        let line = trim_cr(line);
        if !self.seen_first_input {
            if line.starts_with(b"Input #0,") {
                self.seen_first_input = true;
            }
            return;
        }

        if line.starts_with(b"Stream mapping:")
            || line.starts_with(b"Output #0")
        {
            self.finished = true;
            return;
        }

        if line.starts_with(b"  Duration: ") {
            self.finished = true;
            if let Some(duration_us) = parse_duration_line(line) {
                progress.note_duration(duration_us);
            }
        }
    }
}

pub fn run_transcode<F>(
    engine: &MediaEngine,
    control: &ItemControl,
    progress: &ProgressHandle,
    source: &Path,
    final_output: &Path,
    build: F,
) -> TranscodeOutcome
where
    F: FnOnce(
        &Path,
        &Path,
    ) -> Result<FfmpegInvocation, ReasonCode>,
{
    if !control.begin_prepare() {
        return TranscodeOutcome::Cancelled;
    }
    progress.reset();

    if control.wants_cancel() {
        return settle_early_failure(control, ReasonCode::Transcode);
    }

    if let Err(reason) = validate_source(source) {
        return settle_early_failure(control, reason);
    }
    if let Err(reason) = validate_target_absent(final_output) {
        return settle_early_failure(control, reason);
    }

    if control.wants_cancel() {
        return settle_early_failure(control, ReasonCode::Transcode);
    }

    let program = match engine.acquire_program() {
        Ok(program) => program,
        Err(_) => {
            return settle_early_failure(
                control,
                ReasonCode::Engine,
            );
        }
    };

    if control.wants_cancel() {
        return settle_early_failure(control, ReasonCode::Transcode);
    }

    let staged = match StagedFile::new(final_output)
        .map_err(ToReasonCode::to_reason_code)
    {
        Ok(staged) => staged,
        Err(reason) => {
            return settle_early_failure(control, reason);
        }
    };
    let guard = StagedGuard::new(staged);

    let executable = program.executable().to_path_buf();
    let invocation =
        match build(&executable, guard.temp_path()) {
            Ok(invocation) => invocation,
            Err(reason) => {
                return settle_failure(control, guard, reason);
            }
        };

    let mut command = match make_gui_command(&invocation) {
        Ok(command) => command,
        Err(reason) => {
            return settle_failure(control, guard, reason);
        }
    };
    drop(invocation);

    if control.wants_cancel() {
        return settle_failure(
            control,
            guard,
            ReasonCode::Transcode,
        );
    }

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => {
            return settle_failure(
                control,
                guard,
                ReasonCode::Engine,
            );
        }
    };

    let (Some(stdout), Some(stderr)) =
        (child.stdout.take(), child.stderr.take())
    else {
        stop_child(&mut child, control);
        return settle_failure(
            control,
            guard,
            ReasonCode::Engine,
        );
    };

    if control.wants_cancel() {
        stop_child(&mut child, control);
        drop(stdout);
        drop(stderr);
        return settle_failure(
            control,
            guard,
            ReasonCode::Transcode,
        );
    }

    let reader_failure = Arc::new(AtomicBool::new(false));

    let out_failure = Arc::clone(&reader_failure);
    let out_progress = progress.clone();
    let out_handle: JoinHandle<()> = match thread::Builder::new()
        .name("forge-progress".to_owned())
        .spawn(move || {
            let mut parser = StdoutProgressParser::new();
            drain_lines(stdout, &out_failure, |line| {
                parser.feed(line, &out_progress);
            });
        }) {
        Ok(handle) => handle,
        Err(_) => {
            stop_child(&mut child, control);
            drop(stderr);
            return settle_failure(
                control,
                guard,
                ReasonCode::Engine,
            );
        }
    };

    let err_failure = Arc::clone(&reader_failure);
    let err_progress = progress.clone();
    let err_handle: JoinHandle<()> = match thread::Builder::new()
        .name("forge-duration".to_owned())
        .spawn(move || {
            let mut scanner = DurationScanner::new();
            drain_lines(stderr, &err_failure, |line| {
                scanner.feed(line, &err_progress);
            });
        }) {
        Ok(handle) => handle,
        Err(_) => {
            stop_child(&mut child, control);
            let _ = out_handle.join();
            return settle_failure(
                control,
                guard,
                ReasonCode::Engine,
            );
        }
    };

    if !control.mark_running() {
        stop_child(&mut child, control);
    }

    let disposition =
        wait_for_child(&mut child, control, &reader_failure);

    let out_panicked = out_handle.join().is_err();
    let err_panicked = err_handle.join().is_err();
    let reader_failed = reader_failure.load(Ordering::SeqCst);

    let status = match disposition {
        WaitDisposition::Cancelled => {
            return settle_failure(
                control,
                guard,
                ReasonCode::Transcode,
            );
        }
        WaitDisposition::ReaderFailed => {
            return settle_failure(
                control,
                guard,
                ReasonCode::Engine,
            );
        }
        WaitDisposition::WaitFailed => {
            return settle_failure(
                control,
                guard,
                ReasonCode::Engine,
            );
        }
        WaitDisposition::Exited(status) => status,
    };

    if reader_failed {
        return settle_failure(
            control,
            guard,
            ReasonCode::Engine,
        );
    }
    if out_panicked || err_panicked {
        return settle_failure(
            control,
            guard,
            ReasonCode::Internal,
        );
    }
    if !status.success() {
        return settle_failure(
            control,
            guard,
            ReasonCode::Transcode,
        );
    }

    if let Err(reason) =
        validate_staged_output(guard.temp_path())
    {
        return settle_failure(control, guard, reason);
    }

    if control.wants_cancel() {
        return settle_failure(
            control,
            guard,
            ReasonCode::Transcode,
        );
    }

    match control.gate_commit() {
        CommitDecision::Cancelled => {
            return settle_failure(
                control,
                guard,
                ReasonCode::Transcode,
            );
        }
        CommitDecision::Allowed => {}
    }

    let (staged, temp_path, stamp) = guard.into_staged();
    let commit_result = {
        let mut staged = staged;
        staged
            .commit()
            .map_err(ToReasonCode::to_reason_code)
    };

    match commit_result {
        Ok(()) => {
            progress.mark_committed();
            control.finish_success();
            TranscodeOutcome::Success {
                output: final_output.to_path_buf(),
            }
        }
        Err(reason) => {
            control.finish_commit_failure();
            match cleanup_temp_path(&temp_path, stamp) {
                Ok(()) => TranscodeOutcome::Failed { reason },
                Err(path) => {
                    control.force_failed();
                    TranscodeOutcome::CleanupFailed { path }
                }
            }
        }
    }
}

//! Parallel execution of preflighted task items.
//!
//! This module initializes the embedded engine at most once per batch and
//! only when a batch has eligible items and the caller requests transcoding
//! engine support. Items are executed in one task per source item on a
//! fixed-size Rayon pool. Unexpected unwinding panics at the task entry are
//! converted to `INTERNAL`, while known `ReasonCode` failures are preserved.
//! Results are collected in source order and rendered by `BatchDiagnostics`,
//! so completion order cannot affect diagnostics.

use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rayon::prelude::*;

use crate::diagnostics::BatchDiagnostics;
use crate::engine::runtime::EngineRuntime;
use crate::error::{ReasonCode, StartupError};
use crate::jobs::build_pool;
use crate::tasks::preflight::{PreflightOutcome, PreflightWorkItem};

static PANIC_HOOK_LOCK: Mutex<()> = Mutex::new(());

type PanicHook = Box<dyn Fn(&panic::PanicHookInfo<'_>) + Send + Sync + 'static>;

struct SilentPanicHook {
    previous: Option<PanicHook>,
}

impl SilentPanicHook {
    fn install() -> Self {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(|_| {}));
        Self {
            previous: Some(previous),
        }
    }
}

impl Drop for SilentPanicHook {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.take() {
            panic::set_hook(previous);
        }
    }
}

fn lock_panic_hook() -> MutexGuard<'static, ()> {
    PANIC_HOOK_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn execute_guarded<F>(task: F) -> Result<(), ReasonCode>
where
    F: FnOnce() -> Result<(), ReasonCode>,
{
    match panic::catch_unwind(AssertUnwindSafe(task)) {
        Ok(result) => result,
        Err(_) => Err(ReasonCode::Internal),
    }
}

/// Executes a batch whose tasks do not use the embedded FFmpeg engine.
///
/// This is used by image and PDF operations. No engine initialization is
/// performed, and `execute` receives each eligible item exactly once.
pub fn run_local_tasks<F>(
    outcome: PreflightOutcome,
    jobs: usize,
    execute: F,
) -> Result<BatchDiagnostics, StartupError>
where
    F: Fn(&PreflightWorkItem) -> Result<(), ReasonCode> + Sync,
{
    run_preflight_items(outcome, jobs, None, move |item, _engine| {
        execute(item)
    })
}

/// Initializes one process-local embedded engine on demand and executes a
/// transcoding batch.
///
/// The engine is initialized only when there is at least one eligible item.
/// If initialization fails, every eligible item is recorded as `ENGINE` and
/// existing preflight conclusions remain unchanged. The engine temporary
/// directory is released after all items have completed.
pub fn run_transcode_tasks<F>(
    outcome: PreflightOutcome,
    jobs: usize,
    execute: F,
) -> Result<BatchDiagnostics, StartupError>
where
    F: Fn(&PreflightWorkItem, &Path) -> Result<(), ReasonCode> + Sync,
{
    let runtime = EngineRuntime::new();
    run_transcode_tasks_with_runtime(outcome, jobs, &runtime, execute)
}

/// Executes a transcoding batch using a caller-owned [`EngineRuntime`].
///
/// The runtime's lazy initializer still guarantees that the embedded engine
/// is extracted and version-checked at most once per process.
pub fn run_transcode_tasks_with_runtime<F>(
    outcome: PreflightOutcome,
    jobs: usize,
    runtime: &EngineRuntime,
    execute: F,
) -> Result<BatchDiagnostics, StartupError>
where
    F: Fn(&PreflightWorkItem, &Path) -> Result<(), ReasonCode> + Sync,
{
    run_preflight_items(outcome, jobs, Some(runtime), move |item, engine| {
        match engine {
            Some(engine_path) => execute(item, engine_path),
            None => Err(ReasonCode::Engine),
        }
    })
}

/// Executes preflighted items on a fixed-size Rayon pool.
///
/// `runtime` selects whether embedded engine initialization is needed:
///
/// - `None`: tasks run without an engine and receive `None` as the engine
///   path.
/// - `Some(runtime)`: if at least one eligible item exists, the engine is
///   initialized once before dispatch. Every task then receives the absolute
///   extracted executable path. Initialization failure records `ENGINE` for
///   every eligible item without dispatching any task.
///
/// The thread pool is built first so pool initialization failures remain
/// startup errors with exit code 2. Per-item panics are caught at the task
/// entry and become `INTERNAL`; returned `ReasonCode` values are never
/// replaced.
pub fn run_preflight_items<F>(
    outcome: PreflightOutcome,
    jobs: usize,
    runtime: Option<&EngineRuntime>,
    execute: F,
) -> Result<BatchDiagnostics, StartupError>
where
    F: Fn(&PreflightWorkItem, Option<&Path>) -> Result<(), ReasonCode> + Sync,
{
    let (items, mut diagnostics) = outcome.into_parts();
    let pool = build_pool(jobs)?;

    if items.is_empty() {
        return Ok(diagnostics);
    }

    let engine_program = if let Some(runtime) = runtime {
        match runtime.program() {
            Ok(program) => Some(program),
            Err(_) => {
                for item in &items {
                    diagnostics.record_issue(
                        ReasonCode::Engine,
                        item.diagnostic_path().clone(),
                    );
                }
                return Ok(diagnostics);
            }
        }
    } else {
        None
    };

    let engine_path = engine_program
        .as_ref()
        .map(|program| program.executable());

    let results = {
        let _hook_lock = lock_panic_hook();
        let _silent_hook = SilentPanicHook::install();

        pool.install(|| {
            items
                .par_iter()
                .map(|item| {
                    execute_guarded(|| execute(item, engine_path))
                })
                .collect::<Vec<Result<(), ReasonCode>>>()
        })
    };

    for (item, result) in items.iter().zip(results) {
        match result {
            Ok(()) => diagnostics.record_ok(),
            Err(reason) => diagnostics.record_issue(
                reason,
                item.diagnostic_path().clone(),
            ),
        }
    }

    Ok(diagnostics)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use std::time::Duration;

    use crate::error::StartupCode;
    use crate::platform::PathEntryKind;
    use crate::tasks::preflight::{
        preflight, EntryFilter, EnumerationRecord, OutputLayout,
    };

    fn batch_outcome(
        names: &[&str],
    ) -> (tempfile::TempDir, PreflightOutcome) {
        let directory = tempfile::tempdir().expect("temporary directory");
        let output_root = directory.path().join("out");

        let records = names.iter().map(|name| {
            EnumerationRecord::entry(
                directory.path().join(name),
                PathBuf::from(name),
                PathEntryKind::RegularFile,
            )
        });

        let outcome = preflight(
            records,
            EntryFilter::Audio,
            &OutputLayout::batch_files(output_root, "mp3"),
        );

        (directory, outcome)
    }

    #[test]
    fn aggregates_results_independently_of_completion_order() {
        let (_directory, outcome) =
            batch_outcome(&["c.wav", "a.wav", "b.wav"]);

        let diagnostics = run_local_tasks(outcome, 2, |item| {
            match item.relative_path().to_str() {
                Some("a.wav") => Ok(()),
                Some("b.wav") => {
                    thread::sleep(Duration::from_millis(25));
                    Err(ReasonCode::Io)
                }
                Some("c.wav") => Err(ReasonCode::Encode),
                _ => unreachable!("unexpected source item"),
            }
        })
        .expect("valid jobs and empty startup failures");

        assert_eq!(diagnostics.ok(), 1);
        assert_eq!(diagnostics.skipped(), 0);
        assert_eq!(diagnostics.failed(), 2);
        assert_eq!(
            diagnostics.render(),
            "FAIL IO b.wav\n\
             FAIL ENCODE c.wav\n\
             summary total=3 ok=1 skipped=0 failed=2\n"
        );
    }

    #[test]
    fn keeps_preflight_skips_and_executes_only_eligible_items() {
        let (_directory, outcome) =
            batch_outcome(&["notes.txt", "song.wav"]);
        let calls = AtomicUsize::new(0);

        let diagnostics = run_local_tasks(outcome, 2, |item| {
            calls.fetch_add(1, Ordering::Relaxed);
            assert_eq!(item.relative_path(), Path::new("song.wav"));
            Ok(())
        })
        .expect("valid jobs");

        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(
            diagnostics.render(),
            "SKIP UNSUPPORTED notes.txt\n\
             summary total=2 ok=1 skipped=1 failed=0\n"
        );
    }

    #[test]
    fn empty_eligible_batch_does_not_dispatch_tasks() {
        let (_directory, outcome) = batch_outcome(&["notes.txt"]);
        let calls = AtomicUsize::new(0);

        let diagnostics = run_local_tasks(outcome, 2, |_| {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })
        .expect("valid jobs");

        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert_eq!(
            diagnostics.render(),
            "SKIP UNSUPPORTED notes.txt\n\
             summary total=1 ok=0 skipped=1 failed=0\n"
        );
    }

    #[test]
    fn unexpected_panic_becomes_internal_without_stopping_other_items() {
        let (_directory, outcome) =
            batch_outcome(&["boom.wav", "ok.wav"]);

        let diagnostics = run_local_tasks(outcome, 2, |item| {
            if item.relative_path() == Path::new("boom.wav") {
                panic!("unexpected task failure");
            }
            Ok(())
        })
        .expect("valid jobs");

        assert_eq!(diagnostics.ok(), 1);
        assert_eq!(diagnostics.failed(), 1);
        assert_eq!(
            diagnostics.render(),
            "FAIL INTERNAL boom.wav\n\
             summary total=2 ok=1 skipped=0 failed=1\n"
        );
    }

    #[test]
    fn known_failure_code_is_not_replaced_with_internal() {
        let (_directory, outcome) = batch_outcome(&["known.wav"]);

        let diagnostics = run_local_tasks(outcome, 1, |_| {
            Err(ReasonCode::PageRange)
        })
        .expect("valid jobs");

        assert_eq!(
            diagnostics.render(),
            "FAIL PAGE_RANGE known.wav\n\
             summary total=1 ok=0 skipped=0 failed=1\n"
        );
    }

    #[test]
    fn invalid_job_count_is_a_startup_args_error() {
        let (_directory, outcome) = batch_outcome(&["song.wav"]);

        let error = run_local_tasks(outcome, 0, |_| Ok(()))
            .expect_err("zero jobs must fail startup");

        assert_eq!(error.code(), StartupCode::Args);
    }
}

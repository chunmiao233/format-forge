//! Fixed-size Rayon thread-pool construction for batch jobs.

pub use rayon::ThreadPool;
use rayon::ThreadPoolBuilder;

use crate::error::{StartupCode, StartupError};

/// Default worker count when `--jobs` is omitted.
pub const DEFAULT_JOBS: usize = 2;
/// Minimum accepted worker count.
pub const MIN_JOBS: usize = 1;
/// Maximum accepted worker count.
pub const MAX_JOBS: usize = 8;

/// Validates a job count against the contract range of one through eight.
#[must_use = "the validated job count must be used to build the pool"]
pub fn validate_jobs(jobs: usize) -> Result<usize, StartupError> {
    if (MIN_JOBS..=MAX_JOBS).contains(&jobs) {
        Ok(jobs)
    } else {
        Err(StartupError::new(StartupCode::Args))
    }
}

/// Builds an independent fixed-size Rayon thread pool.
///
/// An out-of-range job count is an invocation error (`ARGS`). Failure reported
/// by Rayon while initializing the pool is mapped to the startup `POOL` error.
pub fn build_pool(jobs: usize) -> Result<ThreadPool, StartupError> {
    let jobs = validate_jobs(jobs)?;

    ThreadPoolBuilder::new()
        .num_threads(jobs)
        .build()
        .map_err(|_| StartupError::new(StartupCode::Pool))
}

/// Explicitly named alias for [`build_pool`].
pub fn build_thread_pool(jobs: usize) -> Result<ThreadPool, StartupError> {
    build_pool(jobs)
}

#[cfg(test)]
mod tests {
    use super::{MAX_JOBS, MIN_JOBS, build_pool};
    use crate::error::StartupCode;

    #[test]
    fn builds_fixed_size_pools_for_all_allowed_counts() {
        for jobs in MIN_JOBS..=MAX_JOBS {
            let pool = build_pool(jobs).expect("valid job count must build");
            let actual = pool.install(|| rayon::current_num_threads());
            assert_eq!(actual, jobs);
        }
    }

    #[test]
    fn rejects_job_counts_outside_the_allowed_range() {
        for jobs in [0, MAX_JOBS + 1, usize::MAX] {
            match build_pool(jobs) {
                Ok(_) => panic!("out-of-range job count must be rejected"),
                Err(error) => assert_eq!(error.code(), StartupCode::Args),
            }
        }
    }
}

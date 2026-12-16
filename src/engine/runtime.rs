//! Lazy, process-local lifecycle for the embedded FFmpeg executable.
//!
//! One [`EngineRuntime`] is created per invocation and is only initialized when
//! a task actually needs to transcode. The private temporary directory remains
//! alive while any [`EngineProgram`] handle exists and is removed after all
//! associated subprocesses have completed.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};

use super::embedded::{FFMPEG_BYTES, FFMPEG_FILENAME, FFMPEG_VERSION};
use crate::platform::{create_private_temp_dir, write_new_private_executable};

const ENGINE_TEMP_DIR_PREFIX: &str = "format-forge-ffmpeg-";
const VERSION_LINE_PREFIX: &[u8] = b"ffmpeg version ";

/// Failure stages while preparing the embedded FFmpeg executable.
///
/// Every variant maps to the batch-level `ENGINE` reason code. Details are
/// intentionally not printed to the terminal by this module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EngineInitError {
    TempDirectory,
    WriteExecutable,
    VersionCommand,
    VersionStatus,
    VersionMismatch,
}

impl fmt::Display for EngineInitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TempDirectory => "failed to create the private engine directory",
            Self::WriteExecutable => "failed to write the private embedded engine executable",
            Self::VersionCommand => "failed to execute the embedded engine version check",
            Self::VersionStatus => "the embedded engine version check exited unsuccessfully",
            Self::VersionMismatch => "the embedded engine reported an unexpected version",
        })
    }
}

impl std::error::Error for EngineInitError {}

/// Keeps the extracted executable and its private temporary directory alive.
///
/// Cloning this handle is cheap. The directory is removed when the last clone
/// and the owning [`EngineRuntime`] have been dropped.
#[derive(Clone)]
pub struct EngineProgram {
    inner: Arc<EngineProgramInner>,
}

struct EngineProgramInner {
    directory: tempfile::TempDir,
    executable: PathBuf,
}

impl EngineProgram {
    /// Returns the absolute path to the extracted FFmpeg executable.
    #[must_use]
    pub fn executable(&self) -> &Path {
        &self.inner.executable
    }

    /// Alias for [`EngineProgram::executable`].
    #[must_use]
    pub fn executable_path(&self) -> &Path {
        self.executable()
    }

    /// Returns the private temporary directory holding the executable.
    #[must_use]
    pub fn directory(&self) -> &Path {
        self.inner.directory.path()
    }
}

/// Lazy initializer shared by every transcode task in one invocation.
///
/// Construction performs no filesystem or subprocess work. The first call to
/// [`EngineRuntime::program`], [`EngineRuntime::executable_path`], or
/// [`EngineRuntime::executable`] performs initialization exactly once, caching
/// either the ready program or a failure for all pending tasks.
pub struct EngineRuntime {
    state: OnceLock<Result<EngineProgram, EngineInitError>>,
}

impl EngineRuntime {
    /// Creates an uninitialized runtime without touching the filesystem.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: OnceLock::new(),
        }
    }

    /// Returns a cloneable handle to the initialized embedded engine.
    pub fn program(&self) -> Result<EngineProgram, EngineInitError> {
        Ok(self.ensure_initialized()?.clone())
    }

    /// Returns the absolute executable path, initializing the engine lazily.
    pub fn executable_path(&self) -> Result<&Path, EngineInitError> {
        Ok(self.ensure_initialized()?.executable())
    }

    /// Alias for [`EngineRuntime::executable_path`].
    pub fn executable(&self) -> Result<&Path, EngineInitError> {
        self.executable_path()
    }

    fn ensure_initialized(&self) -> Result<&EngineProgram, EngineInitError> {
        match self.state.get_or_init(Self::initialize) {
            Ok(program) => Ok(program),
            Err(error) => Err(*error),
        }
    }

    fn initialize() -> Result<EngineProgram, EngineInitError> {
        if FFMPEG_BYTES.is_empty() {
            return Err(EngineInitError::WriteExecutable);
        }

        let directory =
            create_private_temp_dir(ENGINE_TEMP_DIR_PREFIX).map_err(|_| EngineInitError::TempDirectory)?;

        if !directory.path().is_absolute() {
            return Err(EngineInitError::TempDirectory);
        }

        let executable = directory.path().join(FFMPEG_FILENAME);
        if !executable.is_absolute() {
            return Err(EngineInitError::TempDirectory);
        }

        // Exclusively creates the file, writes all bytes, flushes, closes it,
        // and applies mode 0700 on Unix before any subprocess is started.
        write_new_private_executable(&executable, FFMPEG_BYTES)
            .map_err(|_| EngineInitError::WriteExecutable)?;

        verify_embedded_version(&executable)?;

        Ok(EngineProgram {
            inner: Arc::new(EngineProgramInner {
                directory,
                executable,
            }),
        })
    }
}

impl Default for EngineRuntime {
    fn default() -> Self {
        Self::new()
    }
}

fn verify_embedded_version(executable: &Path) -> Result<(), EngineInitError> {
    let output = Command::new(executable)
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| EngineInitError::VersionCommand)?;

    if !output.status.success() {
        return Err(EngineInitError::VersionStatus);
    }

    let first_line = output
        .stdout
        .split(|byte| *byte == b'\n')
        .next()
        .unwrap_or(&[]);

    if version_first_line_matches(first_line) {
        Ok(())
    } else {
        Err(EngineInitError::VersionMismatch)
    }
}

fn version_first_line_matches(first_line: &[u8]) -> bool {
    let version = FFMPEG_VERSION.as_bytes();
    if version.is_empty() {
        return false;
    }

    let Some(rest) = first_line.strip_prefix(VERSION_LINE_PREFIX) else {
        return false;
    };
    let Some(after_version) = rest.strip_prefix(version) else {
        return false;
    };

    match after_version.first() {
        None => true,
        Some(byte) => byte.is_ascii_whitespace(),
    }
}

//! Shared helpers for integration tests.
//!
//! Provides isolated temporary workspaces, command construction and execution
//! for the built `format-forge` binary, and common assertions for the CLI
//! output protocol.

#![allow(dead_code)]

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use tempfile::TempDir;

pub const BINARY_NAME: &str = if cfg!(windows) {
    "format-forge.exe"
} else {
    "format-forge"
};

/// Path to the binary built by Cargo for the current integration-test target.
pub fn binary_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_format-forge"))
}

/// Build a `format-forge` command rooted at `cwd` without executing it.
pub fn format_forge_command<I, S>(cwd: &Path, args: I) -> Command
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut command = Command::new(binary_path());
    command.current_dir(cwd);
    command.args(args);
    command.stdin(Stdio::null());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    command
}

/// Execute a command and capture its status, stdout and stderr.
pub fn execute(mut command: Command) -> CommandResult {
    let program = command.get_program().to_os_string();
    let output = command
        .output()
        .unwrap_or_else(|error| panic!("failed to execute {program:?}: {error}"));
    CommandResult::from_output(output)
}

/// Execute `format-forge` in a specific working directory.
pub fn run_in_dir<I, S>(cwd: &Path, args: I) -> CommandResult
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    execute(format_forge_command(cwd, args))
}

/// Execute `format-forge` from the current working directory.
pub fn run_binary<I, S>(args: I) -> CommandResult
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let cwd = std::env::current_dir().expect("failed to read current working directory");
    run_in_dir(&cwd, args)
}

/// Captured result of a `format-forge` invocation.
#[derive(Debug)]
pub struct CommandResult {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl CommandResult {
    pub fn from_output(output: std::process::Output) -> Self {
        Self {
            status: output.status,
            stdout: output.stdout,
            stderr: output.stderr,
        }
    }

    pub fn code(&self) -> Option<i32> {
        self.status.code()
    }

    pub fn success(&self) -> bool {
        self.status.success()
    }

    pub fn stdout_bytes(&self) -> &[u8] {
        &self.stdout
    }

    pub fn stderr_bytes(&self) -> &[u8] {
        &self.stderr
    }

    pub fn stdout_utf8(&self) -> Result<&str, std::str::Utf8Error> {
        std::str::from_utf8(&self.stdout)
    }

    pub fn stderr_utf8(&self) -> Result<&str, std::str::Utf8Error> {
        std::str::from_utf8(&self.stderr)
    }

    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }

    pub fn stdout_lines(&self) -> Vec<&str> {
        self.stdout_utf8()
            .unwrap_or_else(|_| {
                panic!(
                    "stdout is not valid UTF-8: {:?}",
                    self.stdout_lossy()
                )
            })
            .lines()
            .collect()
    }

    pub fn stderr_lines(&self) -> Vec<&str> {
        self.stderr_utf8()
            .unwrap_or_else(|_| {
                panic!(
                    "stderr is not valid UTF-8: {:?}",
                    self.stderr_lossy()
                )
            })
            .lines()
            .collect()
    }

    pub fn summary_line(&self) -> Option<&str> {
        let text = self.stderr_utf8().ok()?;
        let last = text.lines().last()?;
        last.strip_prefix("summary ")?;
        Some(last)
    }

    #[track_caller]
    pub fn assert_exit_code(&self, expected: i32) -> &Self {
        let actual = self.status.code();
        assert_eq!(
            actual,
            Some(expected),
            "unexpected exit code for {BINARY_NAME}: expected {expected}, got {actual:?}\nstdout:\n{}\nstderr:\n{}",
            self.stdout_lossy(),
            self.stderr_lossy()
        );
        self
    }

    #[track_caller]
    pub fn assert_success(&self) -> &Self {
        self.assert_exit_code(0)
    }

    #[track_caller]
    pub fn assert_stdout_empty(&self) -> &Self {
        assert!(
            self.stdout.is_empty(),
            "expected empty stdout, got {:?}",
            self.stdout_lossy()
        );
        self
    }

    #[track_caller]
    pub fn assert_stderr_empty(&self) -> &Self {
        assert!(
            self.stderr.is_empty(),
            "expected empty stderr, got {:?}",
            self.stderr_lossy()
        );
        self
    }

    #[track_caller]
    pub fn assert_startup_error(&self, code: &str) -> &Self {
        self.assert_exit_code(2);

        let stderr = self.stderr_utf8().unwrap_or_else(|_| {
            panic!(
                "stderr is not valid UTF-8: {:?}",
                self.stderr_lossy()
            )
        });
        let first = stderr.lines().next().unwrap_or("");
        let prefix = format!("ERROR {code} ");

        assert!(
            first.starts_with(&prefix),
            "expected stderr first line to start with {prefix:?}, got {first:?}"
        );
        assert!(
            !first[prefix.len()..].trim().is_empty(),
            "expected an English remedy after {prefix:?}, got {first:?}"
        );
        assert!(
            !stderr.lines().any(|line| line.starts_with("summary ")),
            "startup errors must not print a summary, got:\n{stderr}"
        );

        self
    }

    #[track_caller]
    pub fn assert_summary(
        &self,
        total: usize,
        ok: usize,
        skipped: usize,
        failed: usize,
    ) -> &Self {
        assert_eq!(
            total,
            ok + skipped + failed,
            "summary counts must satisfy total = ok + skipped + failed"
        );

        let stderr = self.stderr_utf8().unwrap_or_else(|_| {
            panic!(
                "stderr is not valid UTF-8: {:?}",
                self.stderr_lossy()
            )
        });
        let actual = stderr.lines().last().unwrap_or("");
        let expected = format!(
            "summary total={total} ok={ok} skipped={skipped} failed={failed}"
        );

        assert_eq!(
            actual,
            expected.as_str(),
            "unexpected final stderr line\nfull stderr:\n{stderr}"
        );
        self
    }

    #[track_caller]
    pub fn assert_no_summary(&self) -> &Self {
        let stderr = self.stderr_utf8().unwrap_or_else(|_| {
            panic!(
                "stderr is not valid UTF-8: {:?}",
                self.stderr_lossy()
            )
        });
        assert!(
            !stderr.lines().any(|line| line.starts_with("summary ")),
            "unexpected summary line in stderr:\n{stderr}"
        );
        self
    }
}

/// Isolated temporary directory used as a test workspace.
pub struct Workspace {
    temp: TempDir,
}

impl Workspace {
    pub fn new() -> Self {
        Self::with_prefix("format-forge-test-")
    }

    pub fn with_prefix(prefix: &str) -> Self {
        let temp = tempfile::Builder::new()
            .prefix(prefix)
            .tempdir()
            .expect("failed to create temporary workspace");
        Self { temp }
    }

    pub fn root(&self) -> &Path {
        self.temp.path()
    }

    /// Construct a path relative to the workspace root.
    pub fn path<P: AsRef<Path>>(&self, relative: P) -> PathBuf {
        self.root().join(relative)
    }

    /// Construct a path from possibly non-UTF-8 components.
    pub fn path_os<I, S>(&self, parts: I) -> PathBuf
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut path = self.root().to_path_buf();
        for part in parts {
            path.push(part.as_ref());
        }
        path
    }

    pub fn create_dir<P: AsRef<Path>>(&self, relative: P) -> io::Result<PathBuf> {
        let path = self.path(relative);
        fs::create_dir(&path)?;
        Ok(path)
    }

    pub fn create_dir_all<P: AsRef<Path>>(&self, relative: P) -> io::Result<PathBuf> {
        let path = self.path(relative);
        fs::create_dir_all(&path)?;
        Ok(path)
    }

    pub fn create_file<P: AsRef<Path>>(&self, relative: P) -> io::Result<File> {
        let path = self.path(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        File::create(path)
    }

    pub fn write<P, C>(&self, relative: P, contents: C) -> io::Result<PathBuf>
    where
        P: AsRef<Path>,
        C: AsRef<[u8]>,
    {
        let path = self.path(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, contents.as_ref())?;
        Ok(path)
    }

    pub fn write_file<P, C>(&self, relative: P, contents: C) -> io::Result<PathBuf>
    where
        P: AsRef<Path>,
        C: AsRef<[u8]>,
    {
        self.write(relative, contents)
    }

    pub fn write_bytes<P, C>(&self, relative: P, contents: C) -> io::Result<PathBuf>
    where
        P: AsRef<Path>,
        C: AsRef<[u8]>,
    {
        self.write(relative, contents)
    }

    pub fn write_text<P, S>(&self, relative: P, contents: S) -> io::Result<PathBuf>
    where
        P: AsRef<Path>,
        S: AsRef<str>,
    {
        self.write(relative, contents.as_ref().as_bytes())
    }

    pub fn read_bytes<P: AsRef<Path>>(&self, relative: P) -> io::Result<Vec<u8>> {
        fs::read(self.path(relative))
    }

    pub fn read_text<P: AsRef<Path>>(&self, relative: P) -> io::Result<String> {
        fs::read_to_string(self.path(relative))
    }

    pub fn exists<P: AsRef<Path>>(&self, relative: P) -> bool {
        self.path(relative).exists()
    }

    pub fn command<I, S>(&self, args: I) -> Command
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        format_forge_command(self.root(), args)
    }

    /// Execute `format-forge` from the workspace root.
    pub fn run<I, S>(&self, args: I) -> CommandResult
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        run_in_dir(self.root(), args)
    }

    /// Execute `format-forge` from a workspace-relative or absolute directory.
    pub fn run_in<P, I, S>(&self, cwd: P, args: I) -> CommandResult
    where
        P: AsRef<Path>,
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let cwd = cwd.as_ref();
        let resolved = if cwd.is_absolute() {
            cwd.to_path_buf()
        } else {
            self.path(cwd)
        };
        run_in_dir(&resolved, args)
    }
}

impl Default for Workspace {
    fn default() -> Self {
        Self::new()
    }
}

impl AsRef<Path> for Workspace {
    fn as_ref(&self) -> &Path {
        self.root()
    }
}

#[track_caller]
pub fn assert_file_exists(path: &Path) {
    let metadata = fs::metadata(path)
        .unwrap_or_else(|error| panic!("expected file {}: {error}", path.display()));
    assert!(
        metadata.is_file(),
        "expected regular file, got {}",
        path.display()
    );
}

#[track_caller]
pub fn assert_nonempty_file(path: &Path) -> u64 {
    let metadata = fs::metadata(path)
        .unwrap_or_else(|error| panic!("expected file {}: {error}", path.display()));
    assert!(
        metadata.is_file(),
        "expected regular file, got {}",
        path.display()
    );
    let length = metadata.len();
    assert!(
        length > 0,
        "expected non-empty file, got {} bytes at {}",
        length,
        path.display()
    );
    length
}

#[track_caller]
pub fn assert_dir_exists(path: &Path) {
    let metadata = fs::metadata(path)
        .unwrap_or_else(|error| panic!("expected directory {}: {error}", path.display()));
    assert!(
        metadata.is_dir(),
        "expected directory, got {}",
        path.display()
    );
}

pub fn hard_link<P: AsRef<Path>, Q: AsRef<Path>>(
    original: P,
    link: Q,
) -> io::Result<()> {
    fs::hard_link(original, link)
}

#[cfg(unix)]
pub fn symlink_file<P: AsRef<Path>, Q: AsRef<Path>>(
    original: P,
    link: Q,
) -> io::Result<()> {
    std::os::unix::fs::symlink(original, link)
}

#[cfg(unix)]
pub fn symlink_dir<P: AsRef<Path>, Q: AsRef<Path>>(
    original: P,
    link: Q,
) -> io::Result<()> {
    std::os::unix::fs::symlink(original, link)
}

#[cfg(windows)]
pub fn symlink_file<P: AsRef<Path>, Q: AsRef<Path>>(
    original: P,
    link: Q,
) -> io::Result<()> {
    std::os::windows::fs::symlink_file(original, link)
}

#[cfg(windows)]
pub fn symlink_dir<P: AsRef<Path>, Q: AsRef<Path>>(
    original: P,
    link: Q,
) -> io::Result<()> {
    std::os::windows::fs::symlink_dir(original, link)
}

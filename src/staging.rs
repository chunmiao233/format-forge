//! Staged output helpers for files and split directories.
//!
//! Normal outputs are written to a unique temporary file in the target's
//! directory and published with `persist_noclobber`. Split outputs are built
//! and verified in a temporary directory in the final directory's parent,
//! then published by exclusively creating the final directory and moving each
//! page without overwrite.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::error::ReasonCode;
use crate::platform::{self, FileIdentity, PathEntryKind};

fn invalid_input(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn already_exists_error(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, message)
}

fn path_identity_no_follow(path: &Path) -> Option<FileIdentity> {
    let metadata = fs::symlink_metadata(path).ok()?;
    platform::file_identity_from_metadata(&metadata).ok()
}

/// Failure while publishing a normal staged file.
#[derive(Debug)]
pub enum PublishError {
    /// The final target was occupied before publishing, including by a
    /// concurrent writer.
    Exists,
    /// Any filesystem operation other than target preemption failed.
    Io(io::Error),
}

impl PublishError {
    #[must_use]
    pub fn reason_code(&self) -> ReasonCode {
        match self {
            Self::Exists => ReasonCode::Exists,
            Self::Io(_) => ReasonCode::Io,
        }
    }
}

impl fmt::Display for PublishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exists => f.write_str("output target already exists"),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for PublishError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Exists => None,
        }
    }
}

impl From<io::Error> for PublishError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// A unique temporary file located in the final target's parent directory.
///
/// Dropping an uncommitted value removes the temporary file. The final target
/// is never modified until [`StagedFile::commit`] succeeds.
pub struct StagedFile {
    target: PathBuf,
    temp: tempfile::NamedTempFile,
}

impl StagedFile {
    /// Creates a unique temporary file next to `target`, creating missing
    /// target parent directories first.
    pub fn new<P: AsRef<Path>>(target: P) -> io::Result<Self> {
        let raw_target = target.as_ref();

        if raw_target.as_os_str().is_empty() || raw_target.file_name().is_none() {
            return Err(invalid_input("output file path must name a file"));
        }

        // Root/path checks belong to the caller; at this point missing output
        // parents may be created safely.
        platform::create_parent_dirs_safe(raw_target)?;

        let target = platform::absolute_normalized(raw_target)?;
        let parent = platform::target_parent(&target);

        let temp = tempfile::Builder::new()
            .prefix(".format-forge-")
            .suffix(".tmp")
            .tempfile_in(parent)?;

        Ok(Self { target, temp })
    }

    /// Returns the final target path.
    #[must_use]
    pub fn target_path(&self) -> &Path {
        &self.target
    }

    /// Returns the unique temporary path that encoders and writers must fill.
    #[must_use]
    pub fn temp_path(&self) -> &Path {
        self.temp.path()
    }

    /// Returns the open temporary file handle.
    #[must_use]
    pub fn file(&self) -> &File {
        self.temp.as_file()
    }

    /// Returns the mutable open temporary file handle.
    #[must_use]
    pub fn file_mut(&mut self) -> &mut File {
        self.temp.as_file_mut()
    }

    /// Writes all bytes to the temporary file.
    pub fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.temp.as_file_mut().write_all(bytes)
    }

    /// Flushes, synchronizes, closes the encoder-side view, and publishes the
    /// temporary file without overwriting any existing target entry.
    ///
    /// A concurrent or pre-existing target is reported as
    /// [`PublishError::Exists`]. Every other failure is reported as
    /// [`PublishError::Io`]. On failure the temporary file is removed.
    pub fn commit(self) -> Result<(), PublishError> {
        let StagedFile { target, mut temp } = self;

        // Recheck the parent chain immediately before publication so a newly
        // introduced link or junction is not traversed.
        platform::ensure_target_parent_safe(&target).map_err(PublishError::Io)?;

        temp.as_file_mut().flush().map_err(PublishError::Io)?;
        temp.as_file().sync_all().map_err(PublishError::Io)?;

        match temp.persist_noclobber(&target) {
            Ok(file) => {
                drop(file);
                Ok(())
            }
            Err(error) => {
                let tempfile::PersistError { error, file } = error;
                // Dropping the retained NamedTempFile removes the unpublished
                // temporary artifact.
                drop(file);

                if error.kind() == io::ErrorKind::AlreadyExists {
                    Err(PublishError::Exists)
                } else {
                    Err(PublishError::Io(error))
                }
            }
        }
    }
}

/// Failure while publishing a staged split operation.
#[derive(Debug)]
pub enum SplitCommitError {
    /// The final directory or one of its page paths was occupied.
    Exists,
    /// A filesystem operation other than target preemption failed.
    Io(io::Error),
    /// Re-read verification rejected the completed temporary pages.
    Rejected(ReasonCode),
}

impl SplitCommitError {
    #[must_use]
    pub fn reason_code(&self) -> ReasonCode {
        match self {
            Self::Exists => ReasonCode::Exists,
            Self::Io(_) => ReasonCode::Io,
            Self::Rejected(code) => *code,
        }
    }
}

impl fmt::Display for SplitCommitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exists => f.write_str("split output target already exists"),
            Self::Io(error) => error.fmt(f),
            Self::Rejected(code) => write!(f, "split verification failed: {code}"),
        }
    }
}

impl std::error::Error for SplitCommitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Exists | Self::Rejected(_) => None,
        }
    }
}

impl From<io::Error> for SplitCommitError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Returns the fixed page filename used by split output.
#[must_use]
pub fn split_page_file_name(page_number: usize) -> String {
    format!("page-{page_number:04}.pdf")
}

/// Returns the temporary path for one split page.
#[must_use]
pub fn split_page_path(temp_dir: &Path, page_number: usize) -> PathBuf {
    temp_dir.join(split_page_file_name(page_number))
}

/// Builds a split result in a temporary sibling directory, verifies the whole
/// temporary result, and then publishes it without overwriting.
///
/// Uncommitted values clean only page paths owned by this staging operation
/// and remove the temporary directory only when it is empty.
pub struct SplitStaging {
    final_dir: PathBuf,
    temp_dir: PathBuf,
    pages: Vec<PathBuf>,
}

impl SplitStaging {
    /// Creates a temporary directory in the same parent as `final_dir`.
    pub fn new<P: AsRef<Path>>(final_dir: P) -> io::Result<Self> {
        let raw_final_dir = final_dir.as_ref();

        if raw_final_dir.as_os_str().is_empty() || raw_final_dir.file_name().is_none() {
            return Err(invalid_input(
                "split output directory path must name a directory",
            ));
        }

        platform::create_parent_dirs_safe(raw_final_dir)?;

        let final_dir = platform::absolute_normalized(raw_final_dir)?;
        let parent = platform::target_parent(&final_dir);

        let temporary = tempfile::Builder::new()
            .prefix(".format-forge-split-")
            .tempdir_in(parent)?;

        // Take ownership of the path so Drop can remove only known page paths
        // and remove the directory only if it is empty.
        let temp_dir = temporary.keep();

        Ok(Self {
            final_dir,
            temp_dir,
            pages: Vec::new(),
        })
    }

    /// Returns the final split directory path.
    #[must_use]
    pub fn final_dir(&self) -> &Path {
        &self.final_dir
    }

    /// Returns the temporary staging directory path.
    #[must_use]
    pub fn temp_dir(&self) -> &Path {
        &self.temp_dir
    }

    /// Returns the number of pages reserved so far.
    #[must_use]
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Iterates over the staged page paths in page order.
    pub fn page_paths(&self) -> impl ExactSizeIterator<Item = &Path> + '_ {
        self.pages.iter().map(PathBuf::as_path)
    }

    fn next_page_path(&self, page_number: usize) -> io::Result<PathBuf> {
        let expected = self.pages.len() + 1;
        if page_number == 0 || page_number != expected {
            return Err(invalid_input(
                "split pages must be reserved sequentially starting at page 1",
            ));
        }

        Ok(split_page_path(&self.temp_dir, page_number))
    }

    /// Reserves the next page path without creating it.
    ///
    /// This is intended for serializers that accept a path and create/truncate
    /// the file themselves. The caller must close its file before committing.
    pub fn reserve_page_path(&mut self, page_number: usize) -> io::Result<PathBuf> {
        let path = self.next_page_path(page_number)?;

        if platform::path_occupied(&path)? {
            return Err(already_exists_error(
                "temporary split page path is already occupied",
            ));
        }

        self.pages.push(path.clone());
        Ok(path)
    }

    /// Exclusively creates the next temporary page file and returns its path
    /// and open handle.
    ///
    /// The caller must flush and close the handle before committing.
    pub fn create_page_file(&mut self, page_number: usize) -> io::Result<(PathBuf, File)> {
        let path = self.next_page_path(page_number)?;
        let file = platform::open_new_file(&path)?;
        self.pages.push(path.clone());
        Ok((path, file))
    }

    /// Creates and fills the next page through a closure.
    ///
    /// The file is flushed and synchronized before the closure's handle is
    /// dropped. On a write failure, only this newly created page is removed.
    pub fn write_page_with<F>(&mut self, page_number: usize, write: F) -> io::Result<()>
    where
        F: FnOnce(&Path, &mut File) -> io::Result<()>,
    {
        let (path, mut file) = self.create_page_file(page_number)?;

        let result = (|| -> io::Result<()> {
            write(&path, &mut file)?;
            file.flush()?;
            file.sync_all()?;
            Ok(())
        })();

        drop(file);

        if let Err(error) = result {
            self.discard_last_page();
            return Err(error);
        }

        Ok(())
    }

    /// Creates and fills the next page from a byte slice.
    pub fn write_page_bytes(&mut self, page_number: usize, bytes: &[u8]) -> io::Result<()> {
        self.write_page_with(page_number, |_path, file| file.write_all(bytes))
    }

    fn discard_last_page(&mut self) {
        let Some(path) = self.pages.last().cloned() else {
            return;
        };

        match fs::remove_file(&path) {
            Ok(()) => {
                self.pages.pop();
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.pages.pop();
            }
            Err(_) => {
                // Preserve the record so Drop retries cleanup later.
            }
        }
    }

    fn validate_staged_pages(&self) -> Result<(), SplitCommitError> {
        for path in &self.pages {
            let metadata = match fs::symlink_metadata(path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Err(SplitCommitError::Rejected(ReasonCode::InvalidPdf));
                }
                Err(error) => return Err(SplitCommitError::Io(error)),
            };

            if platform::classify_metadata(&metadata) != PathEntryKind::RegularFile
                || metadata.len() == 0
            {
                return Err(SplitCommitError::Rejected(ReasonCode::InvalidPdf));
            }
        }

        Ok(())
    }

    /// Verifies the completed temporary pages and publishes the split result.
    ///
    /// `verify` is mandatory and runs after all generic page checks but before
    /// the final directory is created. It receives the temporary directory and
    /// the number of staged pages, and must re-open/validate every page.
    ///
    /// After verification succeeds, the final directory is created
    /// exclusively. Each page is then moved without overwrite. If publication
    /// fails, only pages moved by this operation are removed and the newly
    /// created directory is removed only when it is empty.
    pub fn commit_verified<F>(self, verify: F) -> Result<(), SplitCommitError>
    where
        F: FnOnce(&Path, usize) -> Result<(), ReasonCode>,
    {
        if self.pages.is_empty() {
            return Err(SplitCommitError::Rejected(ReasonCode::InvalidPdf));
        }

        self.validate_staged_pages()?;
        verify(&self.temp_dir, self.pages.len()).map_err(SplitCommitError::Rejected)?;

        platform::ensure_target_parent_safe(&self.final_dir).map_err(SplitCommitError::Io)?;

        match platform::create_dir_exclusive(&self.final_dir) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(SplitCommitError::Exists);
            }
            Err(error) => return Err(SplitCommitError::Io(error)),
        }

        // From this point on the final directory exists because this operation
        // created it. The guard rolls back only this operation's moved pages,
        // then removes the directory only if it has become empty.
        let mut guard = FinalDirGuard::new(self.final_dir.clone());

        for source in &self.pages {
            let Some(file_name) = source.file_name() else {
                return Err(SplitCommitError::Io(invalid_input(
                    "staged split page path has no file name",
                )));
            };

            let destination = self.final_dir.join(file_name);

            match platform::move_file_no_clobber(source, &destination) {
                Ok(()) => {
                    let identity = path_identity_no_follow(&destination);
                    guard.record_moved(destination, identity);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(SplitCommitError::Exists);
                }
                Err(error) => {
                    return Err(SplitCommitError::Io(error));
                }
            }
        }

        guard.mark_committed();
        Ok(())
    }
}

impl Drop for SplitStaging {
    fn drop(&mut self) {
        // These are exactly the page paths owned by this staging operation.
        // Foreign entries under other names are left untouched.
        for path in &self.pages {
            let _ = fs::remove_file(path);
        }

        // Refuses to remove a non-empty directory, so foreign entries are
        // never deleted recursively.
        let _ = fs::remove_dir(&self.temp_dir);
    }
}

struct FinalDirGuard {
    final_dir: PathBuf,
    moved: Vec<(PathBuf, Option<FileIdentity>)>,
    committed: bool,
}

impl FinalDirGuard {
    fn new(final_dir: PathBuf) -> Self {
        Self {
            final_dir,
            moved: Vec::new(),
            committed: false,
        }
    }

    fn record_moved(&mut self, path: PathBuf, identity: Option<FileIdentity>) {
        self.moved.push((path, identity));
    }

    fn mark_committed(&mut self) {
        self.committed = true;
    }
}

impl Drop for FinalDirGuard {
    fn drop(&mut self) {
        if self.committed {
            return;
        }

        for (path, expected_identity) in self.moved.iter().rev() {
            let Some(expected_identity) = expected_identity else {
                // Without a stable identity, refuse to delete the path because
                // it may have been replaced by a foreign entry.
                continue;
            };

            if path_identity_no_follow(path) == Some(*expected_identity) {
                let _ = fs::remove_file(path);
            }
        }

        // Remove only if this operation created the directory and no foreign
        // or not-yet-removed entry remains.
        let _ = fs::remove_dir(&self.final_dir);
    }
}

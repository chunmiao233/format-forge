use std::fmt;
use std::process::ExitCode as ProcessExitCode;

/// Fixed guidance appended to every `ENGINE` diagnostic line.
pub const ENGINE_FIXED_GUIDANCE: &str =
    "Check temporary folder permissions and free space, then reinstall the matching release package.";

/// Process exit codes defined by the v1 command contract.
pub const EXIT_CODE_SUCCESS: u8 = 0;
pub const EXIT_CODE_BATCH_ISSUES: u8 = 1;
pub const EXIT_CODE_STARTUP_ERROR: u8 = 2;

/// Pre-conversion startup error codes that produce exit code 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StartupCode {
    Args,
    Input,
    Output,
    Pool,
}

impl StartupCode {
    /// Returns the protocol spelling of this startup error code.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Args => "ARGS",
            Self::Input => "INPUT",
            Self::Output => "OUTPUT",
            Self::Pool => "POOL",
        }
    }

    /// Returns the fixed English remedy printed after the startup error code.
    #[must_use]
    pub const fn remedy(self) -> &'static str {
        match self {
            Self::Args => {
                "Check the command syntax, option values, and output file extension, then retry."
            }
            Self::Input => {
                "Provide an existing readable local input path; for merge, pass only regular PDF files."
            }
            Self::Output => {
                "Choose a writable local output path that does not overlap the input, and use a directory only where required."
            }
            Self::Pool => {
                "Free process resources and retry; use --jobs 1 to limit parallelism."
            }
        }
    }
}

/// A startup failure rendered as `ERROR <CODE> <English remedy>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StartupError {
    code: StartupCode,
}

impl StartupError {
    #[must_use]
    pub const fn new(code: StartupCode) -> Self {
        Self { code }
    }

    #[must_use]
    pub const fn code(self) -> StartupCode {
        self.code
    }

    #[must_use]
    pub const fn exit_code(self) -> AppExitCode {
        AppExitCode::StartupError
    }

    /// Formats the single required startup-error line without a trailing newline.
    #[must_use]
    pub fn line(self) -> String {
        self.to_string()
    }
}

impl From<StartupCode> for StartupError {
    fn from(code: StartupCode) -> Self {
        Self::new(code)
    }
}

impl fmt::Display for StartupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ERROR {} {}", self.code.as_str(), self.code.remedy())
    }
}

impl std::error::Error for StartupError {}

/// Severity level of a per-item diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IssueLevel {
    Skip,
    Fail,
}

impl IssueLevel {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Skip => "SKIP",
            Self::Fail => "FAIL",
        }
    }
}

impl fmt::Display for IssueLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The single final reason code assigned to a skipped or failed item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReasonCode {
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
}

impl ReasonCode {
    /// Returns the protocol spelling of this reason code.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Special => "SPECIAL",
            Self::Unsupported => "UNSUPPORTED",
            Self::Exists => "EXISTS",
            Self::Path => "PATH",
            Self::Collision => "COLLISION",
            Self::Io => "IO",
            Self::Limit => "LIMIT",
            Self::Engine => "ENGINE",
            Self::Transcode => "TRANSCODE",
            Self::InvalidImage => "INVALID_IMAGE",
            Self::Encode => "ENCODE",
            Self::InvalidPdf => "INVALID_PDF",
            Self::Encrypted => "ENCRYPTED",
            Self::PageRange => "PAGE_RANGE",
            Self::PdfWrite => "PDF_WRITE",
            Self::Internal => "INTERNAL",
        }
    }

    /// Returns the fixed severity level for this reason code.
    #[must_use]
    pub const fn level(self) -> IssueLevel {
        match self {
            Self::Special | Self::Unsupported | Self::Exists => IssueLevel::Skip,
            Self::Path
            | Self::Collision
            | Self::Io
            | Self::Limit
            | Self::Engine
            | Self::Transcode
            | Self::InvalidImage
            | Self::Encode
            | Self::InvalidPdf
            | Self::Encrypted
            | Self::PageRange
            | Self::PdfWrite
            | Self::Internal => IssueLevel::Fail,
        }
    }

    /// Whether the fixed `ENGINE` guidance must be appended to this item's line.
    #[must_use]
    pub const fn needs_engine_guidance(self) -> bool {
        matches!(self, Self::Engine)
    }
}

impl fmt::Display for ReasonCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One per-item skipped or failed conclusion.
///
/// `display_path` must already use the protocol-rendered path required by the
/// diagnostic output rules: `/` separators and protocol escaping applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemDiagnostic {
    reason: ReasonCode,
    display_path: String,
}

impl ItemDiagnostic {
    #[must_use]
    pub fn new(reason: ReasonCode, display_path: impl Into<String>) -> Self {
        Self {
            reason,
            display_path: display_path.into(),
        }
    }

    #[must_use]
    pub const fn reason(&self) -> ReasonCode {
        self.reason
    }

    #[must_use]
    pub const fn level(&self) -> IssueLevel {
        self.reason.level()
    }

    #[must_use]
    pub fn display_path(&self) -> &str {
        &self.display_path
    }

    /// Formats the diagnostic line without a trailing newline.
    #[must_use]
    pub fn line(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for ItemDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} {}",
            self.reason.level().as_str(),
            self.reason.as_str(),
            self.display_path
        )?;

        if self.reason.needs_engine_guidance() {
            write!(f, " {ENGINE_FIXED_GUIDANCE}")?;
        }

        Ok(())
    }
}

/// Exit-code semantics for normal execution and startup rejection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum AppExitCode {
    Success = EXIT_CODE_SUCCESS,
    BatchIssues = EXIT_CODE_BATCH_ISSUES,
    StartupError = EXIT_CODE_STARTUP_ERROR,
}

impl AppExitCode {
    /// Selects the exit code after a batch, including empty directories and all-skipped batches.
    #[must_use]
    pub const fn for_batch_counts(skipped: u64, failed: u64) -> Self {
        if skipped == 0 && failed == 0 {
            Self::Success
        } else {
            Self::BatchIssues
        }
    }

    #[must_use]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Success => EXIT_CODE_SUCCESS,
            Self::BatchIssues => EXIT_CODE_BATCH_ISSUES,
            Self::StartupError => EXIT_CODE_STARTUP_ERROR,
        }
    }

    #[must_use]
    pub fn process_code(self) -> ProcessExitCode {
        ProcessExitCode::from(self.as_u8())
    }
}

impl From<AppExitCode> for ProcessExitCode {
    fn from(code: AppExitCode) -> Self {
        code.process_code()
    }
}

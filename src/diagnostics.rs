//! Per-item diagnostic collection, protocol path rendering, stable ordering,
//! and fixed UTF-8/LF output formatting.

use std::cmp::Ordering;
use std::io::{self, Write};
use std::path::{Component, Path};

use crate::error::{
    AppExitCode, IssueLevel, ItemDiagnostic, ReasonCode, StartupError,
};

/// A diagnostic path whose unescaped form has been normalized to `/`
/// separators and whose non-UTF-8 content has been replaced lossily.
///
/// Escaping is deliberately deferred until rendering so sorting uses the
/// unescaped UTF-8 bytes required by the output protocol.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DiagnosticPath {
    unescaped: String,
}

impl DiagnosticPath {
    /// Builds a batch diagnostic path from a source-relative path.
    ///
    /// Path separators are normalized to `/`. Any non-UTF-8 content is
    /// converted with lossy replacement for display only.
    #[must_use]
    pub fn from_relative_path(path: &Path) -> Self {
        Self {
            unescaped: normalize_path_lossy(path),
        }
    }

    /// Builds a single-file or merge diagnostic path from the final file name.
    ///
    /// Returns `None` when the supplied path has no final file name component.
    #[must_use]
    pub fn from_file_name(path: &Path) -> Option<Self> {
        path.file_name().map(|name| Self {
            unescaped: name.to_string_lossy().into_owned(),
        })
    }

    /// Returns the normalized, unescaped display path.
    #[must_use]
    pub fn unescaped(&self) -> &str {
        &self.unescaped
    }

    /// Returns the protocol-rendered path with required `%HH` escapes applied.
    #[must_use]
    pub fn escaped(&self) -> String {
        escape_unescaped_path(&self.unescaped)
    }
}

fn push_component(output: &mut String, component: &str) {
    if !output.is_empty() && !output.ends_with('/') {
        output.push('/');
    }
    output.push_str(component);
}

fn normalize_path_lossy(path: &Path) -> String {
    let mut output = String::new();

    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                if !output.is_empty() && !output.ends_with('/') {
                    output.push('/');
                }
                output.push_str(&prefix.as_os_str().to_string_lossy());
            }
            Component::RootDir => {
                if !output.ends_with('/') {
                    output.push('/');
                }
            }
            Component::CurDir => {}
            Component::ParentDir => push_component(&mut output, ".."),
            Component::Normal(segment) => {
                let segment = segment.to_string_lossy();
                push_component(&mut output, &segment);
            }
        }
    }

    output
}

fn push_hex_escape(output: &mut String, byte: u8) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";

    output.push('%');
    output.push(char::from(HEX[usize::from(byte >> 4)]));
    output.push(char::from(HEX[usize::from(byte & 0x0F)]));
}

/// Applies the protocol escaping rules to an already normalized, unescaped
/// path string.
///
/// Percent signs, ASCII space, ASCII control bytes (`U+0000` through
/// `U+001F` and `U+007F`), and literal backslashes are converted to uppercase
/// `%HH` escapes. Slashes remain path separators, and other UTF-8 characters
/// are preserved.
#[must_use]
pub fn escape_unescaped_path(path: &str) -> String {
    let mut output = String::with_capacity(path.len());

    for character in path.chars() {
        if character == '%'
            || character == ' '
            || character == '\\'
            || character.is_ascii_control()
        {
            push_hex_escape(&mut output, character as u8);
        } else {
            output.push(character);
        }
    }

    output
}

/// Counts for one completed batch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BatchCounts {
    ok: u64,
    skipped: u64,
    failed: u64,
}

impl BatchCounts {
    /// Creates a count set in `total = ok + skipped + failed` terms.
    #[must_use]
    pub const fn new(ok: u64, skipped: u64, failed: u64) -> Self {
        Self {
            ok,
            skipped,
            failed,
        }
    }

    #[must_use]
    pub const fn ok(self) -> u64 {
        self.ok
    }

    #[must_use]
    pub const fn skipped(self) -> u64 {
        self.skipped
    }

    #[must_use]
    pub const fn failed(self) -> u64 {
        self.failed
    }

    #[must_use]
    pub const fn total(self) -> u64 {
        self.ok + self.skipped + self.failed
    }

    #[must_use]
    pub const fn has_issues(self) -> bool {
        self.skipped != 0 || self.failed != 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordedIssue {
    reason: ReasonCode,
    path: DiagnosticPath,
}

fn compare_issues(left: &RecordedIssue, right: &RecordedIssue) -> Ordering {
    left.path
        .unescaped
        .as_bytes()
        .cmp(right.path.unescaped.as_bytes())
        .then_with(|| {
            left.reason
                .as_str()
                .as_bytes()
                .cmp(right.reason.as_str().as_bytes())
        })
}

/// Collects one conclusion per processed item and renders the batch protocol.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchDiagnostics {
    counts: BatchCounts,
    issues: Vec<RecordedIssue>,
}

impl BatchDiagnostics {
    /// Creates an empty collector.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the current batch counts.
    #[must_use]
    pub const fn counts(&self) -> BatchCounts {
        self.counts
    }

    #[must_use]
    pub const fn total(&self) -> u64 {
        self.counts.total()
    }

    #[must_use]
    pub const fn ok(&self) -> u64 {
        self.counts.ok
    }

    #[must_use]
    pub const fn skipped(&self) -> u64 {
        self.counts.skipped
    }

    #[must_use]
    pub const fn failed(&self) -> u64 {
        self.counts.failed
    }

    /// Records a successful item. Successful items produce no diagnostic line.
    pub fn record_ok(&mut self) {
        self.counts.ok += 1;
    }

    /// Records one skipped or failed item.
    ///
    /// The severity is derived from the fixed reason-code table.
    pub fn record_issue(&mut self, reason: ReasonCode, path: DiagnosticPath) {
        match reason.level() {
            IssueLevel::Skip => self.counts.skipped += 1,
            IssueLevel::Fail => self.counts.failed += 1,
        }

        self.issues.push(RecordedIssue { reason, path });
    }

    /// Appends another collector's counts and conclusions.
    ///
    /// Issue order is not significant until [`Self::render`] performs the
    /// protocol-defined stable sort.
    pub fn merge(&mut self, other: Self) {
        self.counts.ok += other.counts.ok;
        self.counts.skipped += other.counts.skipped;
        self.counts.failed += other.counts.failed;
        self.issues.extend(other.issues);
    }

    /// Returns the exit code required after rendering this batch.
    #[must_use]
    pub fn exit_code(&self) -> AppExitCode {
        AppExitCode::for_batch_counts(self.counts.skipped, self.counts.failed)
    }

    /// Renders all issue lines followed by the summary line.
    ///
    /// Every line is terminated by LF, including the final summary line. The
    /// returned string is valid UTF-8 and uses no platform-specific newline.
    #[must_use]
    pub fn render(&self) -> String {
        let mut ordered: Vec<&RecordedIssue> = self.issues.iter().collect();
        ordered.sort_by(|left, right| compare_issues(left, right));

        let mut output = String::new();

        for issue in ordered {
            let escaped_path = issue.path.escaped();
            let line = ItemDiagnostic::new(issue.reason, escaped_path).line();
            output.push_str(&line);
            output.push('\n');
        }

        let counts = self.counts;
        output.push_str(&format!(
            "summary total={} ok={} skipped={} failed={}\n",
            counts.total(),
            counts.ok(),
            counts.skipped(),
            counts.failed()
        ));

        output
    }

    /// Writes the complete batch output as fixed UTF-8/LF bytes and flushes.
    pub fn write_to<W: Write + ?Sized>(&self, writer: &mut W) -> io::Result<()> {
        let output = self.render();
        writer.write_all(output.as_bytes())?;
        writer.flush()
    }
}

/// Renders the single startup-error line required before any batch starts.
///
/// The result contains `ERROR <CODE> <English remedy>` followed by one LF and
/// never includes a summary line.
#[must_use]
pub fn render_startup_error(error: StartupError) -> String {
    let mut output = error.line();
    output.push('\n');
    output
}

/// Writes the startup-error line as fixed UTF-8/LF bytes and flushes.
pub fn write_startup_error<W: Write + ?Sized>(
    error: StartupError,
    writer: &mut W,
) -> io::Result<()> {
    let output = render_startup_error(error);
    writer.write_all(output.as_bytes())?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{StartupCode, ENGINE_FIXED_GUIDANCE};
    use std::path::Path;

    fn relative(path: &str) -> DiagnosticPath {
        DiagnosticPath::from_relative_path(Path::new(path))
    }

    #[test]
    fn renders_spec_example_in_required_order_and_summary_form() {
        let mut diagnostics = BatchDiagnostics::new();

        diagnostics.record_ok();
        diagnostics.record_issue(ReasonCode::Unsupported, relative("readme.txt"));
        diagnostics.record_issue(ReasonCode::InvalidImage, relative("bad.png"));
        diagnostics.record_ok();

        assert_eq!(diagnostics.counts(), BatchCounts::new(2, 1, 1));
        assert_eq!(diagnostics.total(), 4);
        assert_eq!(diagnostics.exit_code(), AppExitCode::BatchIssues);
        assert_eq!(
            diagnostics.render(),
            "FAIL INVALID_IMAGE bad.png\n\
             SKIP UNSUPPORTED readme.txt\n\
             summary total=4 ok=2 skipped=1 failed=1\n"
        );
    }

    #[test]
    fn engine_guidance_is_appended_after_the_escaped_path() {
        let mut diagnostics = BatchDiagnostics::new();
        diagnostics.record_issue(ReasonCode::Engine, relative("bad file.mp3"));

        let expected = format!(
            "FAIL ENGINE bad%20file.mp3 {ENGINE_FIXED_GUIDANCE}\n\
             summary total=1 ok=0 skipped=0 failed=1\n"
        );

        assert_eq!(diagnostics.render(), expected);
    }

    #[test]
    fn escaping_uses_uppercase_percent_hex_and_preserves_utf8() {
        assert_eq!(
            escape_unescaped_path("a b%c\\d\u{0001}\u{007F}/é"),
            "a%20b%25c%5Cd%01%7F/é"
        );
    }

    #[test]
    fn relative_paths_use_slashes_spaces_and_percent_are_escaped() {
        let path = DiagnosticPath::from_relative_path(Path::new(
            "dir with space/100%name",
        ));

        assert_eq!(path.unescaped(), "dir with space/100%name");
        assert_eq!(path.escaped(), "dir%20with%20space/100%25name");
    }

    #[test]
    fn file_name_construction_discards_parent_directories() {
        let path = DiagnosticPath::from_file_name(Path::new(
            "parent/dir/file name.txt",
        ))
        .unwrap();

        assert_eq!(path.unescaped(), "file name.txt");
        assert_eq!(path.escaped(), "file%20name.txt");
    }

    #[test]
    fn sorting_uses_unescaped_bytes_not_escaped_output() {
        let mut diagnostics = BatchDiagnostics::new();

        // ASCII '!' (0x21) sorts after space (0x20) before escaping, while
        // the escaped space form starts with '%' (0x25), which would reverse
        // the order if sorting were done after escaping.
        diagnostics.record_issue(ReasonCode::Unsupported, relative("a!b"));
        diagnostics.record_issue(ReasonCode::Unsupported, relative("a b"));

        assert_eq!(
            diagnostics.render(),
            "SKIP UNSUPPORTED a%20b\n\
             SKIP UNSUPPORTED a!b\n\
             summary total=2 ok=0 skipped=2 failed=0\n"
        );
    }

    #[test]
    fn empty_batch_still_renders_zero_summary_and_exits_successfully() {
        let diagnostics = BatchDiagnostics::new();

        assert_eq!(
            diagnostics.render(),
            "summary total=0 ok=0 skipped=0 failed=0\n"
        );
        assert_eq!(diagnostics.exit_code(), AppExitCode::Success);

        let mut bytes = Vec::new();
        diagnostics.write_to(&mut bytes).unwrap();
        assert_eq!(
            bytes,
            b"summary total=0 ok=0 skipped=0 failed=0\n".to_vec()
        );
    }

    #[test]
    fn merge_combines_counts_and_issues_before_sorting() {
        let mut first = BatchDiagnostics::new();
        first.record_ok();
        first.record_issue(ReasonCode::Unsupported, relative("z.txt"));

        let mut second = BatchDiagnostics::new();
        second.record_issue(ReasonCode::InvalidImage, relative("a.png"));

        first.merge(second);

        assert_eq!(first.counts(), BatchCounts::new(1, 1, 1));
        assert_eq!(
            first.render(),
            "FAIL INVALID_IMAGE a.png\n\
             SKIP UNSUPPORTED z.txt\n\
             summary total=3 ok=1 skipped=1 failed=1\n"
        );
    }

    #[test]
    fn startup_error_rendering_has_one_line_and_no_summary() {
        let error = StartupError::new(StartupCode::Output);
        let rendered = render_startup_error(error);

        assert_eq!(
            rendered,
            format!("ERROR OUTPUT {}\n", StartupCode::Output.remedy())
        );
        assert!(!rendered.contains("summary"));
        assert!(!rendered.contains('\r'));
    }

    #[cfg(unix)]
    #[test]
    fn unix_literal_backslash_is_escaped_as_a_filename_byte() {
        let path = DiagnosticPath::from_relative_path(Path::new(r"dir/na\me.bin"));

        assert_eq!(path.unescaped(), r"dir/na\me.bin");
        assert_eq!(path.escaped(), "dir/na%5Cme.bin");
    }

    #[cfg(windows)]
    #[test]
    fn windows_separators_are_normalized_to_slashes() {
        let path = DiagnosticPath::from_relative_path(Path::new(r"dir\name.bin"));

        assert_eq!(path.unescaped(), "dir/name.bin");
        assert_eq!(path.escaped(), "dir/name.bin");
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_components_are_lossy_only_for_display() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        use std::path::PathBuf;

        let raw = OsString::from_vec(vec![b'x', 0xFF, b'y']);
        let path = DiagnosticPath::from_relative_path(&PathBuf::from(raw));

        assert_eq!(path.unescaped(), "x\u{FFFD}y");
        assert_eq!(path.escaped(), "x\u{FFFD}y");
    }
}

//! English help text for the root command and every command level.

/// Root command help text.
pub const ROOT_HELP: &str = concat!(
    "format-forge ",
    env!("CARGO_PKG_VERSION"),
    r#"

Convert audio, video, and images and edit PDFs offline with one portable CLI.

USAGE:
    format-forge <COMMAND> [OPTIONS]

COMMANDS:
    audio    Convert audio formats or extract audio from video files
    video    Convert video containers
    image    Convert still images
    pdf      Merge, split, rotate, extract, or compress PDF files

OPTIONS:
    -h, --help       Print help and exit
    -V, --version    Print the version in one line and exit

INPUT AND OUTPUT RULES:
    - INPUT must be a local regular file or directory. `-`, URLs, UNC and
      device paths, pipes, and stdout binary output are not accepted.
    - Formats and final extensions are ASCII case-insensitive. Format names are
      never inferred from the output path.
    - Long options cannot be abbreviated. Shell wildcards are not expanded by
      format-forge. Use `--` to end option parsing.
    - In-place writes are rejected and existing targets are skipped; an
      existing output is never overwritten.
    - Directory inputs are processed recursively. Links are not followed.
    - Audio and video are transcoded using the embedded offline FFmpeg engine.
      Images and PDFs are processed entirely in-process.

EXIT STATUS:
    0    All items succeeded. Help and version also exit 0 and print no summary.
    1    At least one item was skipped or failed. Other items were processed and
         a summary line was printed.
    2    Startup error before processing. The first stderr line is
         `ERROR <CODE> <English remedy>` and no summary is printed.

    Startup error codes: ARGS, INPUT, OUTPUT, POOL.

DIAGNOSTICS:
    stdout is empty during conversion. Per-item skip/failure lines and the final
    `summary total=<n> ok=<n> skipped=<n> failed=<n>` line are written to stderr.

EXAMPLES:
    format-forge audio song.wav --to mp3 -o song.mp3
    format-forge video clip.mov --to webm -o clip.webm
    format-forge image photo.png --to jpg --resize 1920x1080 -o photo.jpg
    format-forge pdf merge cover.pdf body.pdf -o combined.pdf
    format-forge pdf rotate document.pdf --angle 90 -o rotated.pdf
    format-forge pdf compress large.pdf -o compressed.pdf

    Use `format-forge <COMMAND> --help` for command help, or
    `format-forge pdf <PDF-COMMAND> --help` for PDF operations.
"#,
);

/// `audio` command help text.
pub const AUDIO_HELP: &str = r#"format-forge audio
Convert between supported audio formats or extract the first audio stream from
video files.

USAGE:
    format-forge audio <INPUT> --to <FMT> -o <PATH> [--bitrate <K>] [-j <N>]
    format-forge audio -h | --help

ARGUMENTS:
    <INPUT>
        A regular audio/video file or a directory tree.
        Audio inputs: mp3, wav, flac, ogg, m4a, aac, opus.
        Video inputs accepted for audio extraction: mp4, mkv, webm, mov, avi.

OPTIONS:
    --to <FMT>
        Required target format, without a leading dot. One of:
        mp3, wav, flac, ogg, m4a, aac, opus.
        The target is chosen only by this option and is ASCII case-insensitive.

    -o, --output <PATH>
        Required. For a file input, the complete output file name; for a
        directory input, the output directory root. The final suffix must match
        the target format. Missing parent directories are created.

    --bitrate <K>
        Audio bitrate in kbit/s for lossy targets only: mp3, ogg, m4a, aac, opus.
        Accepted values: 64, 96, 128, 160, 192, 256, 320. Default: 128.
        Rejected for the lossless targets wav and flac. The resulting bitrate
        may not exactly equal the requested value.

    -j, --jobs <N>
        Number of source files processed in parallel. Integer 1 through 8.
        Default: 2. One source file is one task.

    -h, --help
        Print this help and exit.

BEHAVIOR:
    - The first audio stream is selected and video is discarded. Album art and
      all other streams are not copied. A video without an audio stream fails
      audio extraction.
    - Output audio is always 48 kHz stereo. Lossy targets use the selected
      bitrate; wav and flac do not accept a bitrate.
    - Resampling and channel changes do not restore information lost by an
      earlier lossy encode.
    - Same-format re-encoding is allowed, but writing back to the source file is
      forbidden.
    - For a directory input, each supported source maps to:
      <output-root>/<source-relative-parent>/<original-full-name>.<suffix>
      The original name and extension are kept, for example:
      a/song.WAV -> a/song.WAV.mp3.
    - Existing targets are skipped, not overwritten. Unsupported files and
      links/special items do not stop other items.

EXIT STATUS:
    0    All items succeeded. Help exits 0 without a summary.
    1    At least one item was skipped or failed; remaining items were processed
         and a summary was printed.
    2    Startup error before processing (`ERROR <CODE> <remedy>` on stderr):
         ARGS, INPUT, OUTPUT, or POOL. No summary is printed.

DIAGNOSTICS:
    stdout is empty. Skip/failure lines and the final
    `summary total=<n> ok=<n> skipped=<n> failed=<n>` line go to stderr.

EXAMPLES:
    format-forge audio recording.wav --to mp3 -o recording.mp3
    format-forge audio recording.flac --to opus --bitrate 192 -o recording.opus
    format-forge audio movie.mp4 --to m4a -o extracted.m4a
    format-forge audio music/ --to wav -o converted/ -j 4
"#;

/// `video` command help text.
pub const VIDEO_HELP: &str = r#"format-forge video
Convert video containers with offline transcoding.

USAGE:
    format-forge video <INPUT> --to <FMT> -o <PATH> [--mute] [-j <N>]
    format-forge video -h | --help

ARGUMENTS:
    <INPUT>
        A regular video file or a directory tree.
        Accepted input extensions: mp4, mkv, webm, mov, avi.

OPTIONS:
    --to <FMT>
        Required target format, without a leading dot. One of:
        mp4, mkv, webm, mov, avi.
        The target is chosen only by this option and is ASCII case-insensitive.

    -o, --output <PATH>
        Required. For a file input, the complete output file name; for a
        directory input, the output directory root. The final suffix must match
        the target format. Missing parent directories are created.

    --mute
        Remove all audio tracks. Default: off. This option is accepted only by
        the video command. A video without an audio stream can still convert
        successfully when audio is retained or removed.

    -j, --jobs <N>
        Number of source files processed in parallel. Integer 1 through 8.
        Default: 2. One source file is one task.

    -h, --help
        Print this help and exit.

BEHAVIOR:
    - The first non-cover video stream is selected. Unless --mute is given, the
      first available audio stream is also selected.
    - Subtitles, attachments, chapters, cover art, and original metadata/tags
      are not copied. Streams are always transcoded; stream copy is never used.
    - Target video encodings:
        mp4, mkv, mov -> H.264 (preset medium, CRF 23)
        webm         -> VP9 (CRF 32, bitrate 0)
        avi          -> MPEG-4 (q:v 4)
    - Frames are orientation-corrected, frame rate is preserved, and the image
      is padded with black at the right/bottom to even width and height. Output
      pixel format is yuv420p; frames are not cropped.
    - Retained audio is always 48 kHz stereo and encoded at a fixed 128 kbit/s.
    - Same-format re-encoding is allowed, but writing back to the source file is
      forbidden.
    - For a directory input, each supported source maps to:
      <output-root>/<source-relative-parent>/<original-full-name>.<suffix>
      The original name and extension are kept, for example:
      a/clip.MOV -> a/clip.MOV.mp4.
    - Existing targets are skipped, not overwritten. Unsupported files and
      links/special items do not stop other items.

EXIT STATUS:
    0    All items succeeded. Help exits 0 without a summary.
    1    At least one item was skipped or failed; remaining items were processed
         and a summary was printed.
    2    Startup error before processing (`ERROR <CODE> <remedy>` on stderr):
         ARGS, INPUT, OUTPUT, or POOL. No summary is printed.

DIAGNOSTICS:
    stdout is empty. Skip/failure lines and the final
    `summary total=<n> ok=<n> skipped=<n> failed=<n>` line go to stderr.

EXAMPLES:
    format-forge video clip.mov --to mp4 -o clip.mp4
    format-forge video recording.mkv --to webm --mute -o recording.webm
    format-forge video videos/ --to avi -o converted/ -j 3
"#;

/// `image` command help text.
pub const IMAGE_HELP: &str = r#"format-forge image
Convert still images in-process and optionally resize them.

USAGE:
    format-forge image <INPUT> --to <FMT> -o <PATH> [--resize <WxH>]
                         [--quality <Q>] [-j <N>]
    format-forge image -h | --help

ARGUMENTS:
    <INPUT>
        A regular image file or a directory tree.
        Accepted input extensions: png, jpg, jpeg, webp, gif, bmp, tiff, tif,
        avif. The extension selects the decoder; a mismatched container is not
        decoded by silently switching to another decoder.

OPTIONS:
    --to <FMT>
        Required target format, without a leading dot. Canonical targets:
        png, jpg, webp, gif, bmp, tiff, avif.
        `jpeg` is accepted as an alias for jpg and `tif` as an alias for tiff.
        ASCII case-insensitive. The format is never inferred from the output
        path.

    -o, --output <PATH>
        Required. For a file input, the complete output file name; for a
        directory input, the output directory root. The final suffix must match
        the target format. Missing parent directories are created. Single-file
        outputs also accept .jpeg for jpg and .tif for tiff.

    --resize <WxH>
        Optional maximum bounding box. <W> and <H> are ASCII integers from 1
        through 16384 joined by a lowercase `x`. Default: original dimensions.
        Aspect ratio is preserved, the image is never upscaled, and both output
        edges are rounded and at least 1. Lanczos3 resampling is used only when
        the dimensions change.

    --quality <Q>
        Optional lossy quality, integer 1 through 100. Accepted only for targets
        jpg (including jpeg) and avif. Defaults: 85 for JPEG, 70 for AVIF.
        Supplying this option for any other target is an ARGS error.

    -j, --jobs <N>
        Number of source files processed in parallel. Integer 1 through 8.
        Default: 2. One source file is one task.

    -h, --help
        Print this help and exit.

BEHAVIOR:
    - Only one still image is written. GIF, WebP, and APNG use the first
      displayed frame; TIFF uses the first page; AVIF uses the static primary
      image. Animation, EXIF, ICC, thumbnails, and location data are discarded.
    - EXIF orientation is not applied; the stored pixel orientation is used.
    - PNG, lossless WebP, TIFF, and AVIF preserve alpha. JPEG, BMP, and GIF
      composite alpha onto a white RGB background. GIF is quantized to at most
      256 colors.
    - Limits per image: input file at most 64 MiB; input and output width and
      height each at most 16384; total pixels at most 40,000,000. These are
      format limits, not a hard process-memory cap.
    - For a directory input, each supported source maps to:
      <output-root>/<source-relative-parent>/<original-full-name>.<canonical-suffix>
      Canonical suffixes are .jpg and .tiff for the accepted aliases.
    - Existing targets are skipped, not overwritten. Unsupported files and
      links/special items do not stop other items.

EXIT STATUS:
    0    All items succeeded. Help exits 0 without a summary.
    1    At least one item was skipped or failed; remaining items were processed
         and a summary was printed.
    2    Startup error before processing (`ERROR <CODE> <remedy>` on stderr):
         ARGS, INPUT, OUTPUT, or POOL. No summary is printed.

DIAGNOSTICS:
    stdout is empty. Skip/failure lines and the final
    `summary total=<n> ok=<n> skipped=<n> failed=<n>` line go to stderr.

EXAMPLES:
    format-forge image photo.png --to jpg --quality 85 -o photo.jpg
    format-forge image photo.png --to avif --resize 1600x1200 -o photo.avif
    format-forge image scan.tif --to png -o scan.png
    format-forge image pictures/ --to webp --resize 800x800 -o converted/ -j 4
"#;

/// `pdf` command help text.
pub const PDF_HELP: &str = r#"format-forge pdf
Edit PDF files while keeping pages as static page content.

USAGE:
    format-forge pdf <PDF-COMMAND> [OPTIONS]

PDF COMMANDS:
    merge       Merge 2 to 64 PDF files in the given order
    split       Split a PDF into one PDF per page
    rotate      Rotate selected pages clockwise
    extract     Extract selected pages in list order
    compress    Rewrite a PDF with Flate compression where applicable

OPTIONS:
    -h, --help    Print this help and exit

COMMON RULES:
    - PDF input files and file outputs use the `.pdf` suffix (ASCII
      case-insensitive). `split` writes a directory of `.pdf` page files.
    - Only unencrypted, ordinary static-page PDFs are accepted. Encryption,
      including empty-password encryption, is rejected.
    - Limits: each input PDF at most 128 MiB; total merge input at most 256 MiB;
      source pages per operation item at most 1000; split at most 200 pages.
    - Page lists are 1-based. Example: `3,1-2,5`. Items are comma-separated
      positive integers or increasing closed ranges. Empty fields, whitespace,
      zero, descending ranges, duplicates, and overlaps are invalid. A
      syntactically invalid list is ARGS; a page beyond the file's page count
      is a per-file PAGE_RANGE failure.
    - Outputs are rewritten static pages. Bookmarks, annotations, form
      interaction, attachments, scripts, and signatures are dropped. Document
      actions are not executed, external links are not loaded, and pages are
      not rasterized.
    - Outputs must be different from inputs and existing outputs are never
      overwritten. In-place writes are rejected.

EXIT STATUS:
    0    All items succeeded. Help exits 0 without a summary.
    1    At least one item was skipped or failed; remaining items were processed
         and a summary was printed.
    2    Startup error before processing (`ERROR <CODE> <remedy>` on stderr):
         ARGS, INPUT, OUTPUT, or POOL. No summary is printed.

DIAGNOSTICS:
    stdout is empty. Skip/failure lines and the final
    `summary total=<n> ok=<n> skipped=<n> failed=<n>` line go to stderr.

EXAMPLES:
    format-forge pdf merge cover.pdf body.pdf -o combined.pdf
    format-forge pdf split book.pdf -o pages -j 4
    format-forge pdf rotate scan.pdf --angle 90 --pages 1-2 -o rotated.pdf
    format-forge pdf extract report.pdf --pages 3,1-2 -o excerpt.pdf
    format-forge pdf compress large.pdf -o compressed.pdf

    Use `format-forge pdf <PDF-COMMAND> --help` for subcommand help.
"#;

/// `pdf merge` command help text.
pub const PDF_MERGE_HELP: &str = r#"format-forge pdf merge
Merge two to 64 PDF files in the supplied order.

USAGE:
    format-forge pdf merge <PDF1> <PDF2> [PDF...] -o <FILE>
    format-forge pdf merge -h | --help

ARGUMENTS:
    <PDF1> <PDF2> [PDF...]
        Two to 64 local regular PDF files, in merge order. The same input may
        be repeated. Directories are not accepted. Each input is at most
        128 MiB, total input is at most 256 MiB, and total source pages are at
        most 1000.

OPTIONS:
    -o, --output <FILE>
        Required complete output PDF file name. The suffix must be `.pdf`.
        Missing parent directories are created.

    -h, --help
        Print this help and exit.

    `-j` and `--jobs` are not accepted by merge.

BEHAVIOR:
    - All pages are concatenated in argument order. Object numbers and
      references are renumbered so inputs cannot overwrite each other.
    - Inherited Resources, MediaBox, CropBox, and Rotate are resolved onto
      pages; Catalog, Pages, Kids, Count, and Parent are rebuilt. Page content
      streams, fonts, images, page boxes, and effective rotation are preserved.
    - The result contains only static pages; obsolete unreachable objects and
      interactive/document-level data are removed.
    - Any input failure aborts the whole merge with no output. An existing
      target is skipped and never overwritten. The merge is one item and does
      not use a parallel job pool.
    - Inputs and the output are checked for same-file and hard-link overlap
      before any write.

EXIT STATUS:
    0    Success; command help also exits 0 without a summary.
    1    The merge was skipped or failed, and a summary was printed.
    2    Startup error before processing (`ERROR <CODE> <remedy>` on stderr):
         ARGS, INPUT, or OUTPUT. No summary is printed.

DIAGNOSTICS:
    stdout is empty. A skip/failure line and the final
    `summary total=<n> ok=<n> skipped=<n> failed=<n>` line go to stderr.

EXAMPLES:
    format-forge pdf merge cover.pdf body.pdf appendix.pdf -o combined.pdf
    format-forge pdf merge same.pdf same.pdf -o duplicated.pdf
"#;

/// `pdf split` command help text.
pub const PDF_SPLIT_HELP: &str = r#"format-forge pdf split
Split each page of a PDF into its own file.

USAGE:
    format-forge pdf split <INPUT> -o <DIR> [-j <N>]
    format-forge pdf split -h | --help

ARGUMENTS:
    <INPUT>
        One regular PDF file or a directory tree of PDF files.
        Each source PDF may have at most 200 pages.

OPTIONS:
    -o, --output <DIR>
        Required output directory. For a single file this is the new page
        directory. For a directory input this is the output root.

    -j, --jobs <N>
        Number of source PDFs processed in parallel. Integer 1 through 8.
        Default: 2. One source PDF is one task.

    -h, --help
        Print this help and exit.

BEHAVIOR:
    - Each page is written as page-0001.pdf, page-0002.pdf, and so on in source
      page order. No index file is created.
    - For a single file, pages go directly in `-o`. For directory input, each
      source maps to:
      <output-root>/<relative-parent>/<original-full-name>.pages/
    - All pages are staged in a temporary sibling directory and reread for
      validation. The final directory is created exclusively and pages are
      moved in without overwriting. If any page fails, the whole source item
      fails and only artifacts created by this run are cleaned up; foreign files
      are not deleted.
    - An existing target directory is skipped even when empty. Sources, old
      targets, and successful results from the same batch are never modified.
    - Pages follow the common static-page rewrite rules; obsolete or
      interactive document data is removed.

EXIT STATUS:
    0    All items succeeded. Help exits 0 without a summary.
    1    At least one item was skipped or failed; remaining items were processed
         and a summary was printed.
    2    Startup error before processing (`ERROR <CODE> <remedy>` on stderr):
         ARGS, INPUT, OUTPUT, or POOL. No summary is printed.

DIAGNOSTICS:
    stdout is empty. Skip/failure lines and the final
    `summary total=<n> ok=<n> skipped=<n> failed=<n>` line go to stderr.

EXAMPLES:
    format-forge pdf split manual.pdf -o manual-pages
    format-forge pdf split books/ -o split-books/ -j 4
"#;

/// `pdf rotate` command help text.
pub const PDF_ROTATE_HELP: &str = r#"format-forge pdf rotate
Apply clockwise rotation to selected pages without changing page order.

USAGE:
    format-forge pdf rotate <INPUT> --angle <DEG> [--pages <LIST>] -o <PATH>
                              [-j <N>]
    format-forge pdf rotate -h | --help

ARGUMENTS:
    <INPUT>
        One regular PDF file or a directory tree of PDF files.

OPTIONS:
    --angle <DEG>
        Required clockwise rotation. Accepted values: 90, 180, 270.

    --pages <LIST>
        Optional 1-based page list, such as `3,1-2,5`. Items are comma-separated
        positive integers or increasing closed ranges; empty fields, whitespace,
        zero, descending ranges, duplicates, and overlaps are invalid. If
        omitted, all pages are selected. Page order in the output is preserved.
        A page exceeding the file's page count is a PAGE_RANGE failure.

    -o, --output <PATH>
        Required. For a file input, the complete output PDF file name; for a
        directory input, the output directory root. File output must use the
        `.pdf` suffix. Missing parent directories are created.

    -j, --jobs <N>
        Number of source PDFs processed in parallel. Integer 1 through 8.
        Default: 2. One source PDF is one task.

    -h, --help
        Print this help and exit.

BEHAVIOR:
    - Only selected pages are changed. The selected clockwise angle is added to
      each page's effective `/Rotate` value and reduced modulo 360.
    - Rotation is written on the page object; shared parent objects are not
      modified.
    - The output is a static-page rewrite. Inherited page attributes are
      resolved, obsolete objects are removed, and interactive or document-level
      data is dropped.
    - For directory input, each source maps to:
      <output-root>/<relative-parent>/<original-full-name>.pdf
      For example, a/doc.pdf becomes a/doc.pdf.pdf.
    - Existing targets are skipped, not overwritten. In-place writes are
      rejected.

EXIT STATUS:
    0    All items succeeded. Help exits 0 without a summary.
    1    At least one item was skipped or failed; remaining items were processed
         and a summary was printed.
    2    Startup error before processing (`ERROR <CODE> <remedy>` on stderr):
         ARGS, INPUT, OUTPUT, or POOL. No summary is printed.

DIAGNOSTICS:
    stdout is empty. Skip/failure lines and the final
    `summary total=<n> ok=<n> skipped=<n> failed=<n>` line go to stderr.

EXAMPLES:
    format-forge pdf rotate scan.pdf --angle 90 -o rotated.pdf
    format-forge pdf rotate document.pdf --angle 270 --pages 1-2,5 -o changed.pdf
    format-forge pdf rotate scans/ --angle 180 -o rotated/ -j 4
"#;

/// `pdf extract` command help text.
pub const PDF_EXTRACT_HELP: &str = r#"format-forge pdf extract
Extract selected pages into a new PDF in the listed order.

USAGE:
    format-forge pdf extract <INPUT> --pages <LIST> -o <PATH> [-j <N>]
    format-forge pdf extract -h | --help

ARGUMENTS:
    <INPUT>
        One regular PDF file or a directory tree of PDF files.

OPTIONS:
    --pages <LIST>
        Required 1-based page list, such as `3,1-2,5`. Items are comma-separated
        positive integers or increasing closed ranges; empty fields, whitespace,
        zero, descending ranges, duplicates, and overlaps are invalid. Output
        pages follow list order, so `3,1-2` produces pages 3, 1, 2. A page
        exceeding the file's page count is a PAGE_RANGE failure.

    -o, --output <PATH>
        Required. For a file input, the complete output PDF file name; for a
        directory input, the output directory root. File output must use the
        `.pdf` suffix. Missing parent directories are created.

    -j, --jobs <N>
        Number of source PDFs processed in parallel. Integer 1 through 8.
        Default: 2. One source PDF is one task.

    -h, --help
        Print this help and exit.

BEHAVIOR:
    - Only the selected pages are included, in the exact order listed. Other
      source pages are omitted and not left as unreachable objects.
    - The output is a static-page rewrite. Inherited Resources, MediaBox,
      CropBox, and Rotate are resolved; Catalog, Pages, Kids, Count, and Parent
      are rebuilt; fonts, images, content streams, page boxes, and effective
      rotation are preserved.
    - Bookmarks, annotations, form interaction, attachments, scripts,
      signatures, and other interactive/document-level data are dropped.
    - For directory input, each source maps to:
      <output-root>/<relative-parent>/<original-full-name>.pdf
      For example, a/doc.pdf becomes a/doc.pdf.pdf.
    - Existing targets are skipped, not overwritten. In-place writes are
      rejected.

EXIT STATUS:
    0    All items succeeded. Help exits 0 without a summary.
    1    At least one item was skipped or failed; remaining items were processed
         and a summary was printed.
    2    Startup error before processing (`ERROR <CODE> <remedy>` on stderr):
         ARGS, INPUT, OUTPUT, or POOL. No summary is printed.

DIAGNOSTICS:
    stdout is empty. Skip/failure lines and the final
    `summary total=<n> ok=<n> skipped=<n> failed=<n>` line go to stderr.

EXAMPLES:
    format-forge pdf extract report.pdf --pages 3,1-2 -o excerpt.pdf
    format-forge pdf extract reports/ --pages 5 --pages-not-supported 2>/dev/null
"#;

/// `pdf compress` command help text.
pub const PDF_COMPRESS_HELP: &str = r#"format-forge pdf compress
Rewrite a PDF with Flate compression for eligible streams.

USAGE:
    format-forge pdf compress <INPUT> -o <PATH> [-j <N>]
    format-forge pdf compress -h | --help

ARGUMENTS:
    <INPUT>
        One regular PDF file or a directory tree of PDF files.

OPTIONS:
    -o, --output <PATH>
        Required. For a file input, the complete output PDF file name; for a
        directory input, the output directory root. File output must use the
        `.pdf` suffix. Missing parent directories are created.

    -j, --jobs <N>
        Number of source PDFs processed in parallel. Integer 1 through 8.
        Default: 2. One source PDF is one task.

    -h, --help
        Print this help and exit.

BEHAVIOR:
    - Eligible unfiltered streams are compressed with Flate. Already encoded
      images are preserved without downsampling; pages are not rasterized.
    - The output is a valid static-page rewrite. It may be the same size as or
      larger than the input, but is still written when processing succeeds.
    - The output is checked before and after writing for page order, page count,
      and effective rotation. The temporary file is reopened and validated.
    - Inherited page attributes are resolved, obsolete objects are removed, and
      interactive or document-level data is dropped.
    - For directory input, each source maps to:
      <output-root>/<relative-parent>/<original-full-name>.pdf
      For example, a/doc.pdf becomes a/doc.pdf.pdf.
    - Existing targets are skipped, not overwritten. In-place writes are
      rejected. This command does not accept `--pages` or `--angle`.

EXIT STATUS:
    0    All items succeeded. Help exits 0 without a summary.
    1    At least one item was skipped or failed; remaining items were processed
         and a summary was printed.
    2    Startup error before processing (`ERROR <CODE> <remedy>` on stderr):
         ARGS, INPUT, OUTPUT, or POOL. No summary is printed.

DIAGNOSTICS:
    stdout is empty. Skip/failure lines and the final
    `summary total=<n> ok=<n> skipped=<n> failed=<n>` line go to stderr.

EXAMPLES:
    format-forge pdf compress large.pdf -o compressed.pdf
    format-forge pdf compress documents/ -o compressed/ -j 4
"#;

/// Every command level that has a dedicated help page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HelpPage {
    Root,
    Audio,
    Video,
    Image,
    Pdf,
    PdfMerge,
    PdfSplit,
    PdfRotate,
    PdfExtract,
    PdfCompress,
}

impl HelpPage {
    /// Returns the complete English help text for this page.
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::Root => ROOT_HELP,
            Self::Audio => AUDIO_HELP,
            Self::Video => VIDEO_HELP,
            Self::Image => IMAGE_HELP,
            Self::Pdf => PDF_HELP,
            Self::PdfMerge => PDF_MERGE_HELP,
            Self::PdfSplit => PDF_SPLIT_HELP,
            Self::PdfRotate => PDF_ROTATE_HELP,
            Self::PdfExtract => PDF_EXTRACT_HELP,
            Self::PdfCompress => PDF_COMPRESS_HELP,
        }
    }
}

/// Returns help text for a selected command level.
#[must_use]
pub const fn for_page(page: HelpPage) -> &'static str {
    page.text()
}

/// Returns root command help text.
#[must_use]
pub const fn root() -> &'static str {
    ROOT_HELP
}

/// Returns `audio` command help text.
#[must_use]
pub const fn audio() -> &'static str {
    AUDIO_HELP
}

/// Returns `video` command help text.
#[must_use]
pub const fn video() -> &'static str {
    VIDEO_HELP
}

/// Returns `image` command help text.
#[must_use]
pub const fn image() -> &'static str {
    IMAGE_HELP
}

/// Returns `pdf` command help text.
#[must_use]
pub const fn pdf() -> &'static str {
    PDF_HELP
}

/// Returns `pdf merge` command help text.
#[must_use]
pub const fn pdf_merge() -> &'static str {
    PDF_MERGE_HELP
}

/// Returns `pdf split` command help text.
#[must_use]
pub const fn pdf_split() -> &'static str {
    PDF_SPLIT_HELP
}

/// Returns `pdf rotate` command help text.
#[must_use]
pub const fn pdf_rotate() -> &'static str {
    PDF_ROTATE_HELP
}

/// Returns `pdf extract` command help text.
#[must_use]
pub const fn pdf_extract() -> &'static str {
    PDF_EXTRACT_HELP
}

/// Returns `pdf compress` command help text.
#[must_use]
pub const fn pdf_compress() -> &'static str {
    PDF_COMPRESS_HELP
}

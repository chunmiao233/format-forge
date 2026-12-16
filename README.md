# format-forge

**Convert audio, video, and images and edit PDFs offline with one portable CLI.**

format-forge is a single executable for Windows x64, macOS Apple Silicon, and Linux x64. It never uploads files, never needs the network at runtime, and never looks for a system FFmpeg installation or codec pack.

## Features and comparison

- `audio` — convert among `mp3`, `wav`, `flac`, `ogg`, `m4a`, `aac`, and `opus`, including audio extraction from video files.
- `video` — convert among `mp4`, `mkv`, `webm`, `mov`, and `avi`, keeping the first audio track by default or removing it with `--mute`.
- `image` — convert among `png`, `jpg`, `webp`, `gif`, `bmp`, `tiff`, and `avif`, with aspect-preserving resize and JPEG/AVIF quality control.
- `pdf` — merge, split, rotate, extract pages, and losslessly compress static PDFs.

| | format-forge | Typical online converter | Typical local toolchain |
| --- | --- | --- | --- |
| Runtime network | None | Upload and download required | Depends on the installed tools |
| Installation | One portable executable | Account/site dependent | Multiple programs and codec packages |
| Batch processing | Recursive directories, deterministic diagnostics, `1–8` jobs | Usually one file at a time | Shell scripting required |
| Audio/video | Embedded FFmpeg 8.1.2, no system lookup | Site dependent | Matching system codecs required |
| Images and PDF | Processed in-process by Rust libraries | Uploaded | Usually several separate utilities |

## 中文介绍

format-forge 是一个便携的单文件命令行工具，离线完成格式转换和 PDF 编辑：音频在 mp3、wav、flac、ogg、m4a、aac、opus 之间互转（也能从视频里提取音频），视频在 mp4、mkv、webm、mov、avi 之间互转，图片在 png、jpg、webp、gif、bmp、tiff、avif 之间互转并可等比缩放、调质量，PDF 支持合并、拆分、旋转、抽页和无损压缩。音视频转换靠内嵌的 FFmpeg 8.1.2 引擎，不查系统 FFmpeg、不装解码包；图片和 PDF 由 Rust 库在进程内处理。运行时完全不联网、不上传文件，支持递归批量处理整个目录，诊断结果确定可复现。它适合替代「在线转换网站 + 一堆本地工具」的组合：一个文件，三个平台（Windows x64、macOS Apple Silicon、Linux x64）通用。

## Install

Download the archive for your platform from the Releases page. Each archive contains only `format-forge` (or `format-forge.exe`) and a `.sha256` sidecar. After downloading, a one-line portable install/check is:

```sh
# Linux x64
tar -xzf format-forge-0.1.0-x86_64-unknown-linux-gnu.tar.gz && ./format-forge --version

# macOS Apple Silicon
tar -xzf format-forge-0.1.0-aarch64-apple-darwin.tar.gz && ./format-forge --version
```

```powershell
# Windows x64 (PowerShell)
Expand-Archive .\format-forge-0.1.0-x86_64-pc-windows-msvc.zip -DestinationPath .; .\format-forge.exe --version
```

No installer is needed and nothing is placed on `PATH` automatically. The executable can be moved and run from any local directory.

## Quick start

```sh
format-forge audio recording.wav --to mp3 -o recording.mp3 --bitrate 192
format-forge video clip.mov --to webm -o clip.webm --mute -j 4
format-forge image photo.png --to jpg -o photo.jpg --resize 1920x1080 --quality 85
format-forge pdf merge cover.pdf body.pdf -o report.pdf
format-forge pdf extract report.pdf --pages 1,3-4 -o excerpt.pdf
format-forge pdf compress book.pdf -o book-small.pdf
```

## Command-line contract

```text
format-forge audio <INPUT> --to <FMT> -o <PATH> [--bitrate <K>] [-j <N>]
format-forge video <INPUT> --to <FMT> -o <PATH> [--mute] [-j <N>]
format-forge image <INPUT> --to <FMT> -o <PATH> [--resize <WxH>] [--quality <Q>] [-j <N>]
format-forge pdf merge <PDF1> <PDF2> [PDF...] -o <FILE>
format-forge pdf split <INPUT> -o <DIR> [-j <N>]
format-forge pdf rotate <INPUT> --angle <DEG> [--pages <LIST>] -o <PATH> [-j <N>]
format-forge pdf extract <INPUT> --pages <LIST> -o <PATH> [-j <N>]
format-forge pdf compress <INPUT> -o <PATH> [-j <N>]
```

`-h`/`--help` is available at every level. Root `-V`/`--version` prints one line, currently `format-forge 0.1.0`.

| Option | Value and default | Rules |
| --- | --- | --- |
| `INPUT`, `PDF1…` | Required local file or directory | `merge` takes 2–64 ordinary PDF files in the given order and may repeat a file. Every other entry takes exactly one positional argument. |
| `-o`, `--output` | Required target file or directory root | Directory input and `split` require a directory; other entries require a file. The file suffix must match the target format. Missing parent directories are created after preflight checks. Binary output to stdout is never supported. |
| `--to` | Required for `audio`, `video`, and `image`; format name without a dot | The output path is never used to infer the format. Re-encoding to the same format is allowed; in-place writing is forbidden. |
| `-j`, `--jobs` | Decimal `1–8`, default `2` | Fixed-size worker pool, one task per source file. Not accepted by `merge`. |
| `--bitrate` | `64`, `96`, `128`, `160`, `192`, `256`, or `320` kbit/s; default `128` | Only lossy `audio` targets accept it. It sets the requested encoder bitrate, not an exact output file size. |
| `--mute` | Default off | Only `video`. Removes the audio track completely. |
| `--resize` | `WxH`, each integer `1–16384` | Only `image`. The box is a maximum; images are never enlarged. |
| `--quality` | Integer `1–100`; JPEG default `85`, AVIF default `70` | Only JPEG and AVIF image targets accept it. Passing it to another image target is an error. |
| `--angle` | Required by `rotate`: `90`, `180`, or `270` | Clockwise rotation added to each selected page's effective rotation. |
| `--pages` | Comma-separated pages/ranges such as `3,1-2,5` | Required by `extract`; optional for `rotate` (omitted means all pages); forbidden elsewhere. Ranges must be ascending; empty fields, whitespace, zero, descending ranges, duplicates, and overlaps are rejected. |
| `-h`, `--help` | All levels | Prints usage, options, defaults, exit codes, and examples to stdout. |
| `-V`, `--version` | Root only | Prints `format-forge <package-version>` to stdout. |

Format names and final filename extensions are ASCII case-insensitive. `--` ends option parsing. The CLI has no implicit configuration, wildcard expansion, or option abbreviation. Numeric arguments accept ASCII digits only. `-`, URLs, UNC paths, device paths, and piped input are rejected.

## Formats

| Entry | Accepted inputs | Targets |
| --- | --- | --- |
| `audio` | `mp3 wav flac ogg m4a aac opus mp4 mkv webm mov avi` | `mp3 wav flac ogg m4a aac opus` |
| `video` | `mp4 mkv webm mov avi` | `mp4 mkv webm mov avi` |
| `image` | `png jpg webp gif bmp tiff avif`; `jpeg` maps to `jpg`, `tif` maps to `tiff` | `png jpg webp gif bmp tiff avif`; the same aliases are accepted when unambiguous for a single output file |
| `pdf` | Static, unencrypted `.pdf` | `.pdf` |

## Audio and video behavior

- All output audio is converted to 48 kHz, two channels. Lossy audio targets use `--bitrate`; video audio uses a fixed 128 kbit/s rate. WAV and FLAC do not accept `--bitrate`.
- Resampling and channel conversion are intentional. Converting to a lossless container does not restore information already lost in an earlier lossy conversion.
- `audio` maps the first audio stream, discards video and cover art, and fails if the input has no usable audio stream.
- `video` re-encodes the first real video stream and, unless `--mute` is used, the first available audio stream. Subtitles, attachments, chapters, metadata, and cover art are not retained.
- Video preserves the source frame rate, applies FFmpeg's normal display-orientation handling, does not crop, and pads the right and bottom with black to even dimensions. Output is `yuv420p`; stream copying is never used.
- Video without an audio track can still be converted; extracting audio from such a video fails with `TRANSCODE`.
- MP4/MOV inputs with HEVC + AAC, WebM inputs with VP8 + Vorbis, and silent video inputs are supported. Other codecs inside a recognized container are used only if the embedded engine can decode them; otherwise the item fails with `TRANSCODE`.

## Image behavior

- Decoding is selected by the input format; a mismatched or corrupt image header fails with `INVALID_IMAGE`.
- GIF, animated WebP, and APNG use their first displayed frame. TIFF uses its first page. AVIF uses the static primary image. Only one still image is written.
- Animation, EXIF, ICC profiles, thumbnails, and positioning metadata are discarded. Pixels are processed in their stored orientation; EXIF orientation is not applied automatically.
- `--resize` computes `s = min(1, W/w, H/h)`, keeps the aspect ratio, rounds each output side to at least 1 pixel, and uses Lanczos3 only when the size changes. It never crops, pads, or enlarges.
- PNG, lossless WebP, TIFF, and AVIF preserve transparency. JPEG, BMP, and GIF are composited onto white first. GIF is quantized to at most 256 colors.
- JPEG uses `--quality`; AVIF uses speed 6 with `--quality`. Other encoders use their defaults.
- Limits: one input image may be at most 64 MiB; input and output sides may be at most 16,384 pixels; total pixels may be at most 40,000,000. These are format and resource limits, not a claim of a hard cap on process memory.

## PDF behavior

- Inputs must be ordinary, static, unencrypted PDFs. Encryption is rejected even when an empty password would open it. Empty documents, cyclic page trees, page-count mismatches, and missing required objects are rejected.
- Limits: a single input file is at most 128 MiB; `merge` input totals are at most 256 MiB; one operation item may contain at most 1,000 source pages; `split` is limited to 200 pages.
- `merge` concatenates inputs in argument order, allows repeated files, renumbers pages, and rewrites references so equal object numbers from different PDFs cannot collide. If any input fails, no merged output is published.
- `split` writes one file per page, named `page-0001.pdf`, `page-0002.pdf`, and so on. There is no index file. Failure on any page fails that source item as a whole.
- `extract` writes selected pages in the order listed. `rotate` keeps page order and adds the clockwise angle to the effective `/Rotate` value modulo 360. Omitted `--pages` in `rotate` selects every page.
- Page output is rewritten as static pages. Resources, media boxes, crop boxes, and effective rotation are resolved before page trees are rebuilt. Unselected pages and unreachable objects are not carried over.
- Interactive bookmarks, annotations, forms, attachments, scripts, actions, external references, and signatures are not retained. Pages are never rasterized, and no action or external resource is executed.
- `compress` additionally applies lossless Flate compression to eligible unfiltered streams. Already encoded images are retained and never downsampled. The output can be unchanged or larger than the input, but it is always a valid rewritten PDF.

## Directories, batch mapping, and overwrites

- A single input uses the exact `-o` path. A directory input requires `-o` to be an output root. The output root and input root may not be the same, equal by an existing ancestor, or contain one another.
- Recursive enumeration includes hidden files and does not follow links. Unsupported extensions and link/special entries are skipped; non-UTF-8 subpaths fail with `PATH`; an unreadable subtree is one `IO` failure and traversal continues.
- Batch output keeps each source's relative parent directory and complete original filename, then appends the canonical target suffix:
  - `a/song.WAV` converted to MP3 becomes `<output>/a/song.WAV.mp3`.
  - `a/doc.pdf` compressed becomes `<output>/a/doc.pdf.pdf`.
  - `a/doc.pdf` split becomes `<output>/a/doc.pdf.pages/`.
- Case-insensitive path or file-versus-parent conflicts are reported together as `COLLISION` before conversion. Existing files, dangling links, and existing split directories are skipped as `EXISTS` and are never overwritten or merged into.
- Input and output referring to the same file, including through a hard link, is rejected before processing. A real directory cannot be used where a file output is required. Target parents may not traverse links or Windows directory junctions.
- Normal files are written to unique temporary files in the destination directory, flushed and closed, then published without clobbering. Split pages are completed in a temporary directory and re-opened for verification before the final directory is claimed exclusively. Source files and prior results are never modified.

## Diagnostics and exit codes

Conversion leaves stdout empty. On stderr, failures and skips appear one per item, followed by a summary on every processing run:

```text
FAIL INVALID_IMAGE bad.png
SKIP UNSUPPORTED readme.txt
summary total=4 ok=2 skipped=1 failed=1
```

`total = ok + skipped + failed`. Successful items are not listed individually. Diagnostics are ordered deterministically by unescaped path bytes and then by reason code. Batch paths are relative to the input root; single-file diagnostics use the source filename; `merge` uses the target filename. Display paths use `/`, and percent signs, control bytes, spaces, and embedded backslashes are rendered as uppercase `%HH`.

Skip codes are `SPECIAL`, `UNSUPPORTED`, and `EXISTS`. Failure codes are `PATH`, `COLLISION`, `IO`, `LIMIT`, `ENGINE`, `TRANSCODE`, `INVALID_IMAGE`, `ENCODE`, `INVALID_PDF`, `ENCRYPTED`, `PAGE_RANGE`, `PDF_WRITE`, and `INTERNAL`. Each item receives only its first applicable outcome, and a bad file does not abort the rest of the batch.

| Exit code | Meaning |
| --- | --- |
| `0` | Every item succeeded, including an empty-directory run (which still creates the output root and reports zero totals). Help and version are separate successful runs with no summary. |
| `1` | At least one item was skipped or failed. Remaining items are processed, then the summary is printed. |
| `2` | Pre-start error: `ERROR <CODE> <English remedy>` on stderr, with no summary and no conversion started. Codes are `ARGS`, `INPUT`, `OUTPUT`, and `POOL`. |

An `ENGINE` diagnostic appends: `Check temporary folder permissions and free space, then reinstall the matching release package.`

## Embedded FFmpeg and temporary storage

Audio and video conversion uses FFmpeg 8.1.2 embedded byte-for-byte in the main program. There is no environment-variable override, optional backend, online update, or fallback to a system FFmpeg.

Only when an item actually needs transcoding, format-forge creates a private per-process temporary directory, writes the engine executable exclusively, verifies its version, and shares that absolute path among the process's transcoding tasks. Unix directories and files are restricted to mode `0700`. Child processes accept only explicit local files and the `file` protocol. No subprocess log is forwarded to the terminal. The temporary directory is removed after all children exit and on catchable failures.

The system temporary area must therefore be writable, permit execution, and have enough free space for one extracted FFmpeg engine. Image conversion, PDF operations, help, version, and batches with no transcode work never extract or execute the engine. If engine initialization fails, each item needing transcoding receives `ENGINE`, while items already skipped remain skipped.

## Release sources, notices, and licensing

Release builds enable FFmpeg's GPL mode and x264. In addition to the three portable archives and their `.sha256` sidecars, every GitHub Release attaches:

- `THIRD_PARTY_NOTICES.txt`;
- `format-forge-<version>-legal-and-sources.tar.gz`, containing the tagged repository source and build scripts, the exact FFmpeg/library source archives verified against `ffmpeg.lock`, the GPL license text, and the third-party notices.

The portable archives themselves still contain exactly one executable each.

## License

The original format-forge source code is licensed under the
GNU General Public License, version 2 or later (GPL-2.0-or-later).
See [LICENSE](LICENSE) for the full license text.

Binary releases bundle a separate FFmpeg executable built with
GPL-enabled components, including x264. These releases are
distributed under the terms of GPLv2, with third-party components
retaining their respective licenses. See the third-party notices
and the legal-and-sources archive attached to each release for
third-party license information and corresponding source code.

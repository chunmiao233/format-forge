//! Per-item static image conversion tasks and the `image` command entry
//! point.
//!
//! An image item is decoded and encoded through the in-process image pipeline
//! into a uniquely named temporary file beside its final target. After a
//! non-empty output is confirmed, the temporary file is flushed, synchronized,
//! and published without overwriting any existing target.

use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use crate::cli::types::ImageCommand;
use crate::error::{ReasonCode, StartupCode, StartupError};
use crate::image_ops::{convert_image_to_writer, ImageConversionOptions};
use crate::platform;
use crate::staging::StagedFile;
use crate::tasks::audio::{
    run_batch, scan_raw_cli_options, MediaBatchReport,
};

/// One validated image conversion item.
///
/// Source-to-target mapping, suffix checks, collision detection, and existing
/// target checks normally happen during preflight. This task rechecks target
/// occupancy before doing any decoding and relies on no-clobber publication for
/// concurrent target creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageTask {
    source: PathBuf,
    target: PathBuf,
    options: ImageConversionOptions,
}

impl ImageTask {
    /// Creates one image task for an already validated source and target path.
    #[must_use]
    pub fn new(
        source: impl Into<PathBuf>,
        target: impl Into<PathBuf>,
        options: ImageConversionOptions,
    ) -> Self {
        Self {
            source: source.into(),
            target: target.into(),
            options,
        }
    }

    /// Returns the source image path.
    #[must_use]
    pub fn source(&self) -> &Path {
        &self.source
    }

    /// Returns the final target path.
    #[must_use]
    pub fn target(&self) -> &Path {
        &self.target
    }

    /// Returns the requested target format, resize bounds, and quality.
    #[must_use]
    pub const fn options(&self) -> ImageConversionOptions {
        self.options
    }

    /// Executes this image task and returns its single protocol conclusion.
    ///
    /// Ordinary decode, limit, encode, publication, and filesystem failures
    /// retain their specific reason codes. An unexpected unwind is converted
    /// to `INTERNAL`; the staged temporary file is removed during unwinding.
    pub fn run(&self) -> Result<(), ReasonCode> {
        match panic::catch_unwind(AssertUnwindSafe(|| self.run_inner())) {
            Ok(result) => result,
            Err(_) => Err(ReasonCode::Internal),
        }
    }

    fn run_inner(&self) -> Result<(), ReasonCode> {
        // Check occupancy before decoding so a concurrently created or
        // already-present target is skipped without unnecessary work.
        match platform::path_occupied(&self.target) {
            Ok(true) => return Err(ReasonCode::Exists),
            Ok(false) => {}
            Err(_) => return Err(ReasonCode::Io),
        }

        let mut staged =
            StagedFile::new(&self.target).map_err(|_| ReasonCode::Io)?;

        // The pipeline decodes with the strict extension-selected decoder,
        // checks image limits, resizes with Lanczos3 when required, applies the
        // target alpha policy, and writes encoded bytes to the temporary file.
        convert_image_to_writer(
            &self.source,
            self.options,
            staged.file_mut(),
        )
        .map_err(|error| error.reason_code())?;

        // The encoder has completed and the pipeline has flushed its writer.
        // Confirm that the staged file is non-empty before publication.
        let staged_len = staged
            .file()
            .metadata()
            .map_err(|_| ReasonCode::Io)?
            .len();

        if staged_len == 0 {
            return Err(ReasonCode::Encode);
        }

        // `commit` flushes and synchronizes the file, then publishes it with
        // no-clobber semantics. A target created by another process is
        // reported as EXISTS; every other publication failure is IO.
        staged.commit().map_err(|error| error.reason_code())?;

        Ok(())
    }
}

/// Converts one image from `source` to `target` using `options`.
///
/// This convenience entry point has the same error and publication semantics
/// as [`ImageTask::run`].
pub fn convert_image_item(
    source: &Path,
    target: &Path,
    options: ImageConversionOptions,
) -> Result<(), ReasonCode> {
    ImageTask::new(source.to_path_buf(), target.to_path_buf(), options).run()
}

/// Executes the complete `image` command.
pub fn run_image(
    command: &ImageCommand,
) -> Result<MediaBatchReport, StartupError> {
    let target = command.target();
    let target_debug = format!("{target:?}").to_ascii_lowercase();

    let Some(canonical_target) = (match target_debug.as_str() {
        "png" => Some("png"),
        "jpg" | "jpeg" => Some("jpg"),
        "webp" => Some("webp"),
        "gif" => Some("gif"),
        "bmp" => Some("bmp"),
        "tiff" | "tif" => Some("tiff"),
        "avif" => Some("avif"),
        _ => None,
    }) else {
        return Err(StartupError::new(StartupCode::Args));
    };

    let input = PathBuf::from(command.input().to_os_string());
    let output = PathBuf::from(command.output().to_os_string());
    let raw_options = scan_raw_cli_options();

    let quality = match canonical_target {
        "jpg" => Some(raw_options.quality.unwrap_or(85)),
        "avif" => Some(raw_options.quality.unwrap_or(70)),
        _ => None,
    };

    let options = ImageConversionOptions::new(
        target,
        raw_options.resize,
        quality,
    );

    let mut allowed_single_extensions = vec![canonical_target];
    if canonical_target == "jpg" {
        allowed_single_extensions.push("jpeg");
    } else if canonical_target == "tiff" {
        allowed_single_extensions.push("tif");
    }

    let runner = move |
        source: &Path,
        target_path: &Path,
        _source_format: (),
        _engine_program: Option<&Path>,
    | -> Result<(), ReasonCode> {
        convert_image_item(
            source,
            target_path,
            options.clone(),
        )
    };

    run_batch(
        input,
        output,
        canonical_target,
        &allowed_single_extensions,
        false,
        raw_options.jobs,
        detect_image_source_extension,
        runner,
    )
}

fn detect_image_source_extension(extension: &str) -> Option<()> {
    match extension {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp"
        | "tiff" | "tif" | "avif" => Some(()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image_formats::ImageFormat as TargetImageFormat;
    use ::image::{
        GenericImageView as _, ImageFormat as CrateImageFormat, Rgba,
        RgbaImage,
    };
    use std::fs;

    fn write_valid_png(path: &Path) {
        let image = RgbaImage::from_pixel(2, 2, Rgba([10, 20, 30, 255]));
        image
            .save_with_format(path, CrateImageFormat::Png)
            .expect("test PNG should be written");
    }

    #[test]
    fn converts_resizes_and_publishes_non_empty_output() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let source = directory.path().join("input.png");
        let target = directory.path().join("nested/output.png");

        write_valid_png(&source);

        let options = ImageConversionOptions::new(
            TargetImageFormat::Png,
            Some((1, 1)),
            None,
        );

        convert_image_item(&source, &target, options)
            .expect("image conversion should succeed");

        let output = fs::read(&target).expect("published output");
        assert!(!output.is_empty());

        let decoded = ::image::load_from_memory_with_format(
            &output,
            CrateImageFormat::Png,
        )
        .expect("published output should be a valid PNG");

        assert_eq!((decoded.width(), decoded.height()), (1, 1));
    }

    #[test]
    fn occupied_target_wins_before_decoding_and_is_not_modified() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let source = directory.path().join("bad.png");
        let target = directory.path().join("output.png");

        fs::write(&source, b"not an image").expect("invalid source");
        fs::write(&target, b"existing output").expect("existing target");

        let options = ImageConversionOptions::new(
            TargetImageFormat::Png,
            None,
            None,
        );

        let reason = convert_image_item(&source, &target, options)
            .expect_err("occupied target must be skipped");

        assert_eq!(reason, ReasonCode::Exists);
        assert_eq!(
            fs::read(&target).expect("existing target remains readable"),
            b"existing output"
        );
    }

    #[test]
    fn invalid_image_cleans_temporary_file_and_publishes_nothing() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let source = directory.path().join("bad.png");
        let target = directory.path().join("output.png");

        fs::write(&source, b"not an image").expect("invalid source");

        let options = ImageConversionOptions::new(
            TargetImageFormat::Png,
            None,
            None,
        );

        let reason = convert_image_item(&source, &target, options)
            .expect_err("invalid image must fail");

        assert_eq!(reason, ReasonCode::InvalidImage);
        assert!(!target.exists());

        let remaining = fs::read_dir(directory.path())
            .expect("temporary directory remains readable")
            .count();

        assert_eq!(remaining, 1, "only the source file should remain");
    }
}

//! Static-image conversion pipeline.
//!
//! This module composes the image submodules into one per-file pipeline:
//! bounded reading and strict decoding, dimension calculation and Lanczos3
//! resampling, alpha policy application, target encoding, and writing to a
//! caller-owned temporary writer. Final-path publication and no-clobber
//! checks remain the responsibility of the staging layer.

use std::error::Error;
use std::fmt;
use std::io::Write;
use std::path::Path;

use image::RgbaImage;

use crate::error::ReasonCode;
use crate::image_formats::ImageFormat;

pub mod decode;
pub mod encode;
pub mod limits;
pub mod transform;

pub use decode::{decode_bytes, decode_path, DecodeError};
pub use encode::{encode_image, EncodeError};
pub use limits::{
    check_dimensions, check_file_size, checked_pixel_count, ImageLimitError,
    MAX_IMAGE_FILE_BYTES, MAX_IMAGE_PIXELS, MAX_IMAGE_SIDE,
};
pub use transform::{
    calculate_target_dimensions, flatten_rgba_on_white, transform_image, AlphaMode,
};

/// Options for converting one decoded image to the requested target format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ImageConversionOptions {
    /// Canonical target image format.
    pub target: ImageFormat,
    /// Optional resize outer bounds `(width, height)`.
    pub resize: Option<(u32, u32)>,
    /// Optional lossy quality for JPEG or AVIF.
    pub quality: Option<u8>,
}

impl ImageConversionOptions {
    /// Creates conversion options without performing CLI-level validation.
    #[must_use]
    pub const fn new(
        target: ImageFormat,
        resize: Option<(u32, u32)>,
        quality: Option<u8>,
    ) -> Self {
        Self {
            target,
            resize,
            quality,
        }
    }
}

/// Failure while processing one image item.
///
/// Every variant maps to exactly one protocol reason code. The variants retain
/// the underlying decode, limit, or encode error for diagnostics in tests and
/// development builds; the user-facing protocol prints only the reason code.
#[derive(Debug)]
pub enum ImageOpsError {
    /// The source could not be read or the selected decoder rejected it.
    Decode(DecodeError),
    /// An input size, source dimension, or output dimension limit was violated.
    Limit(ImageLimitError),
    /// The target encoder rejected or failed to encode the image.
    Encode(EncodeError),
    /// An encoder reported success but produced no bytes.
    EmptyOutput,
    /// The caller-owned temporary output could not be written or flushed.
    Io,
}

/// Compatibility name for the pipeline error type.
pub type ImagePipelineError = ImageOpsError;

/// Compatibility name for the conversion options type.
pub type ImageOptions = ImageConversionOptions;

impl ImageOpsError {
    /// Returns the fixed protocol reason code for this failure.
    #[must_use]
    pub const fn reason_code(&self) -> ReasonCode {
        match self {
            Self::Decode(error) => error.reason_code(),
            Self::Limit(_) => ReasonCode::Limit,
            Self::Encode(_) | Self::EmptyOutput => ReasonCode::Encode,
            Self::Io => ReasonCode::Io,
        }
    }
}

impl fmt::Display for ImageOpsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decode(error) => write!(f, "{error}"),
            Self::Limit(error) => write!(f, "{error}"),
            Self::Encode(error) => write!(f, "{error}"),
            Self::EmptyOutput => f.write_str("image encoder produced empty output"),
            Self::Io => f.write_str("image output could not be written"),
        }
    }
}

impl Error for ImageOpsError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Decode(error) => Some(error),
            Self::Limit(error) => Some(error),
            Self::Encode(error) => Some(error),
            Self::EmptyOutput | Self::Io => None,
        }
    }
}

impl From<DecodeError> for ImageOpsError {
    fn from(error: DecodeError) -> Self {
        Self::Decode(error)
    }
}

impl From<ImageLimitError> for ImageOpsError {
    fn from(error: ImageLimitError) -> Self {
        Self::Limit(error)
    }
}

impl From<EncodeError> for ImageOpsError {
    fn from(error: EncodeError) -> Self {
        Self::Encode(error)
    }
}

impl From<std::io::Error> for ImageOpsError {
    fn from(_error: std::io::Error) -> Self {
        Self::Io
    }
}

impl From<ImageOpsError> for ReasonCode {
    fn from(error: ImageOpsError) -> Self {
        error.reason_code()
    }
}

/// Returns whether the target format retains an alpha channel.
///
/// PNG, lossless WebP, TIFF, and AVIF preserve transparency. JPEG, BMP, and GIF
/// are composited onto an opaque white background.
#[must_use]
pub const fn target_preserves_alpha(target: ImageFormat) -> bool {
    match target {
        ImageFormat::Png
        | ImageFormat::Webp
        | ImageFormat::Tiff
        | ImageFormat::Avif => true,
        ImageFormat::Jpeg | ImageFormat::Bmp | ImageFormat::Gif => false,
    }
}

/// Selects the alpha policy required for the requested target format.
#[must_use]
pub const fn alpha_mode_for_target(target: ImageFormat) -> AlphaMode {
    AlphaMode::from_preserves_alpha(target_preserves_alpha(target))
}

/// Resizes, applies the target alpha policy, and encodes an already decoded
/// RGBA8 image.
///
/// The input is checked against image dimension and pixel limits by
/// [`transform_image`] before any resampling. Output dimensions are checked in
/// the same operation. For opaque targets, alpha is composited onto white
/// before resampling so transparent source colors cannot bleed into the final
/// image.
pub fn convert_decoded_image(
    decoded: &RgbaImage,
    options: ImageConversionOptions,
) -> Result<Vec<u8>, ImageOpsError> {
    let transformed = transform_image(
        decoded,
        options.resize,
        alpha_mode_for_target(options.target),
    )?;

    // `transform_image` returns RGBA8 for preserving targets and RGB8 with
    // alpha already composited onto white for opaque targets. Expanding RGB8
    // back to opaque RGBA8 makes the existing encoder API applicable without
    // changing any pixel values; the encoder's later white composite is then a
    // no-op because alpha is 255.
    let rgba = transformed.into_rgba8();
    let encoded = encode_image(&rgba, options.target, options.quality)?;

    if encoded.is_empty() {
        Err(ImageOpsError::EmptyOutput)
    } else {
        Ok(encoded)
    }
}

/// Decodes one source file with the strict extension-selected decoder and
/// returns the encoded target bytes.
///
/// [`decode_path`] enforces the input byte limit before reading, verifies
/// regular-format dimensions before pixel allocation, and verifies AVIF
/// dimensions after decoder output and before RGBA8 conversion. Decoding never
/// guesses another format when the header does not match the extension.
pub fn convert_image_to_bytes(
    source_path: &Path,
    options: ImageConversionOptions,
) -> Result<Vec<u8>, ImageOpsError> {
    let decoded = decode_path(source_path)?;
    convert_decoded_image(&decoded, options)
}

/// Writes already encoded image bytes to a caller-owned temporary writer and
/// flushes it.
///
/// Publishing the temporary file with a no-clobber operation, closing the
/// file, and cleanup on failure are handled by the staging layer.
pub fn write_encoded_image<W: Write + ?Sized>(
    writer: &mut W,
    encoded: &[u8],
) -> Result<(), ImageOpsError> {
    if encoded.is_empty() {
        return Err(ImageOpsError::EmptyOutput);
    }

    writer.write_all(encoded)?;
    writer.flush()?;
    Ok(())
}

/// Runs the complete image conversion pipeline and writes the encoded result
/// to a caller-owned temporary writer.
pub fn convert_image_to_writer<W: Write + ?Sized>(
    source_path: &Path,
    options: ImageConversionOptions,
    writer: &mut W,
) -> Result<(), ImageOpsError> {
    let encoded = convert_image_to_bytes(source_path, options)?;
    write_encoded_image(writer, &encoded)
}

/// Convenience alias for [`convert_image_to_bytes`].
pub fn convert_image(
    source_path: &Path,
    options: ImageConversionOptions,
) -> Result<Vec<u8>, ImageOpsError> {
    convert_image_to_bytes(source_path, options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn alpha_policy_matches_each_target() {
        assert!(target_preserves_alpha(ImageFormat::Png));
        assert!(target_preserves_alpha(ImageFormat::Webp));
        assert!(target_preserves_alpha(ImageFormat::Tiff));
        assert!(target_preserves_alpha(ImageFormat::Avif));

        assert!(!target_preserves_alpha(ImageFormat::Jpeg));
        assert!(!target_preserves_alpha(ImageFormat::Bmp));
        assert!(!target_preserves_alpha(ImageFormat::Gif));

        assert_eq!(
            alpha_mode_for_target(ImageFormat::Png),
            AlphaMode::Preserve
        );
        assert_eq!(
            alpha_mode_for_target(ImageFormat::Jpeg),
            AlphaMode::CompositeOnWhite
        );
    }

    #[test]
    fn decoded_image_is_resized_and_encoded() {
        let source = RgbaImage::from_pixel(4, 2, Rgba([10, 20, 30, 128]));
        let options = ImageConversionOptions::new(
            ImageFormat::Png,
            Some((2, 100)),
            None,
        );

        let encoded = convert_decoded_image(&source, options)
            .expect("PNG conversion should succeed");
        let decoded =
            image::load_from_memory_with_format(&encoded, image::ImageFormat::Png)
                .expect("output should be a valid PNG")
                .to_rgba8();

        assert_eq!((decoded.width(), decoded.height()), (2, 1));
        assert_eq!(decoded.get_pixel(0, 0).0[3], 128);
    }

    #[test]
    fn encoded_bytes_can_be_written_to_a_temporary_writer() {
        let source = RgbaImage::from_pixel(1, 1, Rgba([1, 2, 3, 255]));
        let options = ImageConversionOptions::new(ImageFormat::Bmp, None, None);
        let encoded = convert_decoded_image(&source, options)
            .expect("BMP conversion should succeed");

        let mut temporary = Vec::new();
        write_encoded_image(&mut temporary, &encoded)
            .expect("writing to the temporary writer should succeed");

        assert_eq!(temporary, encoded);
    }

    #[test]
    fn empty_encoded_output_maps_to_encode() {
        let error = write_encoded_image(&mut Vec::new(), &[])
            .expect_err("empty output must be rejected");

        assert!(matches!(error, ImageOpsError::EmptyOutput));
        assert_eq!(error.reason_code(), ReasonCode::Encode);
    }

    #[test]
    fn errors_map_to_protocol_reason_codes() {
        assert_eq!(
            ImageOpsError::Decode(DecodeError::InvalidImage).reason_code(),
            ReasonCode::InvalidImage
        );
        assert_eq!(
            ImageOpsError::Decode(DecodeError::Io).reason_code(),
            ReasonCode::Io
        );
        assert_eq!(
            ImageOpsError::Limit(ImageLimitError::ArithmeticOverflow).reason_code(),
            ReasonCode::Limit
        );
        assert_eq!(ImageOpsError::Io.reason_code(), ReasonCode::Io);
    }
}

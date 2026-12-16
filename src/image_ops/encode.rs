use std::error::Error;
use std::fmt;
use std::io::Cursor;

use image::codecs::avif::AvifEncoder;
use image::codecs::bmp::BmpEncoder;
use image::codecs::gif::GifEncoder;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::codecs::tiff::TiffEncoder;
use image::codecs::webp::WebPEncoder;
use image::{ExtendedColorType, ImageEncoder, Rgb, RgbImage, RgbaImage};

use crate::error::ReasonCode;
use crate::image_formats::{ImageFormat, IMAGE_QUALITY_MAX, IMAGE_QUALITY_MIN};

/// Fixed AVIF encoding speed required by the specification.
const AVIF_ENCODER_SPEED: u8 = 6;

/// A failure while producing an encoded image.
///
/// Every runtime failure in this module maps to the `ENCODE` reason code.
#[derive(Debug)]
pub enum EncodeError {
    /// The requested quality is outside the permitted `1..=100` range.
    InvalidQuality(u8),
    /// A quality value was supplied for a format that does not accept one.
    QualityNotSupported(ImageFormat),
    /// The image has a zero width or height and cannot be encoded.
    InvalidDimensions { width: u32, height: u32 },
    /// The selected image encoder failed.
    Encoder(image::ImageError),
}

impl EncodeError {
    /// Returns the protocol reason code for this failure.
    #[must_use]
    pub const fn reason_code(&self) -> ReasonCode {
        ReasonCode::Encode
    }
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidQuality(quality) => {
                write!(
                    f,
                    "image quality must be between 1 and 100, got {quality}"
                )
            }
            Self::QualityNotSupported(format) => {
                write!(f, "quality is not supported for the {format} target")
            }
            Self::InvalidDimensions { width, height } => {
                write!(f, "image dimensions must be non-zero, got {width}x{height}")
            }
            Self::Encoder(error) => write!(f, "image encoding failed: {error}"),
        }
    }
}

impl Error for EncodeError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Encoder(error) => Some(error),
            Self::InvalidQuality(_)
            | Self::QualityNotSupported(_)
            | Self::InvalidDimensions { .. } => None,
        }
    }
}

impl From<image::ImageError> for EncodeError {
    fn from(error: image::ImageError) -> Self {
        Self::Encoder(error)
    }
}

impl From<EncodeError> for ReasonCode {
    fn from(_: EncodeError) -> Self {
        Self::Encode
    }
}

/// Encodes one static RGBA8 image using the fixed rules for `target`.
///
/// Formats that support transparency receive RGBA8 pixels directly. JPEG, BMP
/// and GIF are first composited onto an opaque white background. GIF output is
/// quantized by the selected encoder to at most 256 palette colors.
///
/// `requested_quality` is accepted only for JPEG and AVIF. When it is `None`,
/// those targets use the specification defaults (JPEG 85, AVIF 70). Other
/// targets require `None`.
pub fn encode_image(
    image: &RgbaImage,
    target: ImageFormat,
    requested_quality: Option<u8>,
) -> Result<Vec<u8>, EncodeError> {
    if requested_quality.is_some() && !target.accepts_quality() {
        return Err(EncodeError::QualityNotSupported(target));
    }

    let width = image.width();
    let height = image.height();
    if width == 0 || height == 0 {
        return Err(EncodeError::InvalidDimensions { width, height });
    }

    match target {
        ImageFormat::Png => encode_with(|writer| {
            PngEncoder::new(writer).write_image(
                image.as_raw(),
                width,
                height,
                ExtendedColorType::Rgba8,
            )
        }),
        ImageFormat::Webp => encode_with(|writer| {
            WebPEncoder::new_lossless(writer).write_image(
                image.as_raw(),
                width,
                height,
                ExtendedColorType::Rgba8,
            )
        }),
        ImageFormat::Tiff => encode_with(|writer| {
            TiffEncoder::new(writer).write_image(
                image.as_raw(),
                width,
                height,
                ExtendedColorType::Rgba8,
            )
        }),
        ImageFormat::Jpeg => {
            let quality = resolve_lossy_quality(target, requested_quality)?;
            let rgb = composite_on_white(image);
            encode_with(|writer| {
                JpegEncoder::new_with_quality(writer, quality).write_image(
                    rgb.as_raw(),
                    width,
                    height,
                    ExtendedColorType::Rgb8,
                )
            })
        }
        ImageFormat::Bmp => {
            let rgb = composite_on_white(image);
            encode_with(|writer| {
                BmpEncoder::new(writer).write_image(
                    rgb.as_raw(),
                    width,
                    height,
                    ExtendedColorType::Rgb8,
                )
            })
        }
        ImageFormat::Gif => {
            let rgb = composite_on_white(image);
            encode_with(|writer| {
                GifEncoder::new(writer).write_image(
                    rgb.as_raw(),
                    width,
                    height,
                    ExtendedColorType::Rgb8,
                )
            })
        }
        ImageFormat::Avif => {
            let quality = resolve_lossy_quality(target, requested_quality)?;
            encode_with(|writer| {
                AvifEncoder::new_with_speed_quality(writer, AVIF_ENCODER_SPEED, quality)
                    .write_image(
                        image.as_raw(),
                        width,
                        height,
                        ExtendedColorType::Rgba8,
                    )
            })
        }
    }
}

/// Runs an encoder against a fresh in-memory output buffer.
///
/// A cursor supplies both `Write` and `Seek`, which TIFF encoding requires.
/// Memory-backed writers cannot raise application I/O errors, so every error
/// returned here is an encoder failure and maps to `ENCODE`.
fn encode_with(
    write: impl FnOnce(&mut Cursor<Vec<u8>>) -> Result<(), image::ImageError>,
) -> Result<Vec<u8>, EncodeError> {
    let mut output = Cursor::new(Vec::new());
    write(&mut output)?;
    Ok(output.into_inner())
}

/// Resolves and validates the quality for JPEG or AVIF.
fn resolve_lossy_quality(
    target: ImageFormat,
    requested: Option<u8>,
) -> Result<u8, EncodeError> {
    let quality = match requested {
        Some(value) => value,
        None => target
            .default_quality()
            .ok_or(EncodeError::QualityNotSupported(target))?,
    };

    if (IMAGE_QUALITY_MIN..=IMAGE_QUALITY_MAX).contains(&quality) {
        Ok(quality)
    } else {
        Err(EncodeError::InvalidQuality(quality))
    }
}

/// Composites an RGBA image onto an opaque white RGB background.
fn composite_on_white(image: &RgbaImage) -> RgbImage {
    let width = image.width();
    let height = image.height();
    let mut output = RgbImage::new(width, height);

    for (source, destination) in image.pixels().zip(output.pixels_mut()) {
        let [red, green, blue, alpha] = source.0;
        *destination = Rgb([
            composite_channel(red, alpha),
            composite_channel(green, alpha),
            composite_channel(blue, alpha),
        ]);
    }

    output
}

/// Composites one straight-alpha channel over white with nearest rounding.
fn composite_channel(channel: u8, alpha: u8) -> u8 {
    match alpha {
        0 => 255,
        255 => channel,
        _ => {
            let channel = u16::from(channel);
            let alpha = u16::from(alpha);
            let blended = channel * alpha + 255 * (255 - alpha);
            ((blended + 127) / 255) as u8
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat as CrateImageFormat, Rgba};
    use std::collections::HashSet;

    fn sample_image() -> RgbaImage {
        let mut image = RgbaImage::new(2, 1);
        image.put_pixel(0, 0, Rgba([10, 20, 30, 0]));
        image.put_pixel(1, 0, Rgba([40, 50, 60, 255]));
        image
    }

    #[test]
    fn png_preserves_alpha() {
        let image = sample_image();
        let encoded = encode_image(&image, ImageFormat::Png, None).expect("PNG encoding failed");
        let decoded = image::load_from_memory_with_format(&encoded, CrateImageFormat::Png)
            .expect("PNG decoding failed")
            .to_rgba8();

        assert_eq!(decoded.get_pixel(0, 0).0, [10, 20, 30, 0]);
        assert_eq!(decoded.get_pixel(1, 0).0, [40, 50, 60, 255]);
    }

    #[test]
    fn jpeg_defaults_to_quality_85() {
        let image = sample_image();
        let default_encoded =
            encode_image(&image, ImageFormat::Jpeg, None).expect("JPEG default encoding failed");
        let explicit_encoded = encode_image(&image, ImageFormat::Jpeg, Some(85))
            .expect("JPEG explicit encoding failed");

        assert!(!default_encoded.is_empty());
        assert_eq!(default_encoded, explicit_encoded);
    }

    #[test]
    fn quality_is_rejected_for_other_formats() {
        let image = sample_image();

        assert!(matches!(
            encode_image(&image, ImageFormat::Png, Some(85)),
            Err(EncodeError::QualityNotSupported(ImageFormat::Png))
        ));
        assert!(matches!(
            encode_image(&image, ImageFormat::Jpeg, Some(0)),
            Err(EncodeError::InvalidQuality(0))
        ));
        assert!(matches!(
            encode_image(&image, ImageFormat::Avif, Some(101)),
            Err(EncodeError::InvalidQuality(101))
        ));
    }

    #[test]
    fn gif_is_quantized_to_at_most_256_colors() {
        let image = RgbaImage::from_fn(40, 40, |x, y| {
            Rgba([
                (x * 6) as u8,
                (y * 6) as u8,
                ((x * 13 + y * 7) % 256) as u8,
                128,
            ])
        });

        let encoded = encode_image(&image, ImageFormat::Gif, None).expect("GIF encoding failed");
        let decoded = image::load_from_memory_with_format(&encoded, CrateImageFormat::Gif)
            .expect("GIF decoding failed")
            .to_rgb8();
        let colors: HashSet<[u8; 3]> = decoded.pixels().map(|pixel| pixel.0).collect();

        assert!(colors.len() <= 256);
    }

    #[test]
    fn alpha_compositing_uses_white_background() {
        assert_eq!(composite_channel(0, 0), 255);
        assert_eq!(composite_channel(128, 0), 255);
        assert_eq!(composite_channel(0, 255), 0);
        assert_eq!(composite_channel(123, 255), 123);
        assert_eq!(composite_channel(0, 128), 127);
        assert_eq!(composite_channel(0, 127), 128);
    }
}

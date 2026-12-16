use image::imageops::{resize, FilterType};
use image::{DynamicImage, RgbImage, RgbaImage};

use super::limits::{check_dimensions, ImageLimitError, MAX_IMAGE_SIDE};

/// Determines how alpha is handled for the selected output format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AlphaMode {
    /// Retain the alpha channel, as required for PNG, lossless WebP, TIFF, and AVIF.
    Preserve,
    /// Composite transparent pixels onto an opaque white background, as required
    /// for JPEG, BMP, and GIF.
    CompositeOnWhite,
}

impl AlphaMode {
    /// Returns whether this mode retains an alpha channel.
    #[must_use]
    pub const fn preserves_alpha(self) -> bool {
        matches!(self, Self::Preserve)
    }

    /// Selects the mode from whether the target format preserves alpha.
    #[must_use]
    pub const fn from_preserves_alpha(preserves_alpha: bool) -> Self {
        if preserves_alpha {
            Self::Preserve
        } else {
            Self::CompositeOnWhite
        }
    }
}

/// Calculates the output dimensions for a resize box.
///
/// The scale factor is `min(1, W / w, H / h)`. Images are never enlarged.
/// Each output side is the original side multiplied by that scale factor,
/// rounded to the nearest integer (half up) and clamped to at least one pixel.
///
/// `resize_bounds` is `(W, H)`. Passing `None` keeps the original dimensions.
/// Source and resulting dimensions are checked against the image limits.
pub fn calculate_target_dimensions(
    source_width: u32,
    source_height: u32,
    resize_bounds: Option<(u32, u32)>,
) -> Result<(u32, u32), ImageLimitError> {
    check_dimensions(u64::from(source_width), u64::from(source_height))?;

    let Some((max_width, max_height)) = resize_bounds else {
        return Ok((source_width, source_height));
    };

    if u64::from(max_width) > MAX_IMAGE_SIDE || u64::from(max_height) > MAX_IMAGE_SIDE {
        return Err(ImageLimitError::SideTooLarge {
            width: u64::from(max_width),
            height: u64::from(max_height),
            limit: MAX_IMAGE_SIDE,
        });
    }

    // Zero-sized buffers are invalid decoded images. Leave them untouched here;
    // the decoder and encoder reject them as appropriate.
    if source_width == 0 || source_height == 0 {
        return Ok((source_width, source_height));
    }

    if source_width <= max_width && source_height <= max_height {
        return Ok((source_width, source_height));
    }

    // Choose min(W / source_width, H / source_height) with exact integer
    // comparison. The other ratio cannot be smaller when this comparison holds.
    let width_is_limiting = u128::from(max_width) * u128::from(source_height)
        <= u128::from(max_height) * u128::from(source_width);

    let (ratio_numerator, ratio_denominator) = if width_is_limiting {
        (max_width, source_width)
    } else {
        (max_height, source_height)
    };

    let target_width =
        rounded_scaled_side(source_width, ratio_numerator, ratio_denominator);
    let target_height =
        rounded_scaled_side(source_height, ratio_numerator, ratio_denominator);

    check_dimensions(u64::from(target_width), u64::from(target_height))?;

    Ok((target_width, target_height))
}

/// Composites an RGBA image onto an opaque white background and returns RGB8.
///
/// This uses the straight-alpha source channels and rounds each composited
/// channel to the nearest 8-bit value.
#[must_use]
pub fn flatten_rgba_on_white(source: &RgbaImage) -> RgbImage {
    let mut output = RgbImage::new(source.width(), source.height());

    for (destination, source_pixel) in output.pixels_mut().zip(source.pixels()) {
        let alpha = u32::from(source_pixel[3]);
        let inverse_alpha = 255 - alpha;

        destination[0] = composite_channel_on_white(source_pixel[0], alpha, inverse_alpha);
        destination[1] = composite_channel_on_white(source_pixel[1], alpha, inverse_alpha);
        destination[2] = composite_channel_on_white(source_pixel[2], alpha, inverse_alpha);
    }

    output
}

/// Resizes when needed and applies the requested alpha policy.
///
/// Resampling uses `Lanczos3` only when the calculated dimensions differ from
/// the source dimensions. Alpha-preserving targets return an RGBA8 image.
/// Opaque targets are composited onto white and return an RGB8 image; this is
/// done before resampling so transparent source colors cannot bleed into the
/// opaque result.
pub fn transform_image(
    source: &RgbaImage,
    resize_bounds: Option<(u32, u32)>,
    alpha_mode: AlphaMode,
) -> Result<DynamicImage, ImageLimitError> {
    let (target_width, target_height) =
        calculate_target_dimensions(source.width(), source.height(), resize_bounds)?;

    let dimensions_changed =
        target_width != source.width() || target_height != source.height();

    let transformed = match alpha_mode {
        AlphaMode::Preserve => {
            if dimensions_changed {
                DynamicImage::ImageRgba8(resize(
                    source,
                    target_width,
                    target_height,
                    FilterType::Lanczos3,
                ))
            } else {
                DynamicImage::ImageRgba8(source.clone())
            }
        }
        AlphaMode::CompositeOnWhite => {
            let flattened = flatten_rgba_on_white(source);

            if dimensions_changed {
                DynamicImage::ImageRgb8(resize(
                    &flattened,
                    target_width,
                    target_height,
                    FilterType::Lanczos3,
                ))
            } else {
                DynamicImage::ImageRgb8(flattened)
            }
        }
    };

    Ok(transformed)
}

/// Multiplies one side by `numerator / denominator`, rounds half up, and clamps
/// to at least one pixel.
fn rounded_scaled_side(side: u32, numerator: u32, denominator: u32) -> u32 {
    debug_assert!(denominator > 0);

    let side = u128::from(side);
    let numerator = u128::from(numerator);
    let denominator = u128::from(denominator);

    // floor(side * numerator / denominator + 1/2)
    let rounded = (2 * side * numerator + denominator) / (2 * denominator);
    let rounded = rounded.max(1);

    u32::try_from(rounded).unwrap_or(u32::MAX)
}

/// Composites one straight-alpha channel onto opaque white.
fn composite_channel_on_white(channel: u8, alpha: u32, inverse_alpha: u32) -> u8 {
    let value = (u32::from(channel) * alpha + 255 * inverse_alpha + 127) / 255;
    u8::try_from(value).unwrap_or(u8::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn no_bounds_keeps_original_dimensions() {
        assert_eq!(
            calculate_target_dimensions(4000, 3000, None).unwrap(),
            (4000, 3000)
        );
    }

    #[test]
    fn does_not_enlarge_images() {
        assert_eq!(
            calculate_target_dimensions(100, 80, Some((1000, 1000))).unwrap(),
            (100, 80)
        );
    }

    #[test]
    fn width_limit_scales_proportionally() {
        assert_eq!(
            calculate_target_dimensions(4000, 3000, Some((2000, 2000))).unwrap(),
            (2000, 1500)
        );
    }

    #[test]
    fn height_limit_scales_proportionally() {
        assert_eq!(
            calculate_target_dimensions(4000, 3000, Some((3000, 1500))).unwrap(),
            (2000, 1500)
        );
    }

    #[test]
    fn rounds_each_side_half_up() {
        // Scale is 2 / 4 = 0.5; height 3 * 0.5 = 1.5 rounds to 2.
        assert_eq!(
            calculate_target_dimensions(4, 3, Some((2, 100))).unwrap(),
            (2, 2)
        );
    }

    #[test]
    fn rounded_sides_are_at_least_one_pixel() {
        assert_eq!(
            calculate_target_dimensions(10, 1, Some((1, 100))).unwrap(),
            (1, 1)
        );
    }

    #[test]
    fn large_bounding_box_is_not_itself_pixel_limited_when_unchanged() {
        assert_eq!(
            calculate_target_dimensions(100, 100, Some((16_384, 16_384))).unwrap(),
            (100, 100)
        );
    }

    #[test]
    fn oversized_resize_bound_is_rejected() {
        assert!(matches!(
            calculate_target_dimensions(100, 100, Some((16_385, 100))),
            Err(ImageLimitError::SideTooLarge { .. })
        ));
    }

    #[test]
    fn oversized_source_is_rejected_before_scaling() {
        assert!(matches!(
            calculate_target_dimensions(8_000, 5_001, None),
            Err(ImageLimitError::PixelCountTooLarge { .. })
        ));
    }

    #[test]
    fn alpha_mode_maps_from_target_alpha_support() {
        assert_eq!(
            AlphaMode::from_preserves_alpha(true),
            AlphaMode::Preserve
        );
        assert_eq!(
            AlphaMode::from_preserves_alpha(false),
            AlphaMode::CompositeOnWhite
        );
        assert!(AlphaMode::Preserve.preserves_alpha());
        assert!(!AlphaMode::CompositeOnWhite.preserves_alpha());
    }

    #[test]
    fn unchanged_preserve_mode_copies_pixels_without_resampling() {
        let source = RgbaImage::from_pixel(3, 2, Rgba([10, 20, 30, 40]));
        let transformed =
            transform_image(&source, Some((10, 10)), AlphaMode::Preserve).unwrap();
        let rgba = transformed
            .as_rgba8()
            .expect("preserve mode must return RGBA8");

        assert_eq!((rgba.width(), rgba.height()), (3, 2));
        assert_eq!(rgba.as_raw(), source.as_raw());
    }

    #[test]
    fn opaque_target_composites_alpha_onto_white() {
        let mut source = RgbaImage::new(3, 1);
        source.put_pixel(0, 0, Rgba([10, 20, 30, 0]));
        source.put_pixel(1, 0, Rgba([10, 20, 30, 255]));
        source.put_pixel(2, 0, Rgba([100, 200, 50, 128]));

        let transformed =
            transform_image(&source, None, AlphaMode::CompositeOnWhite).unwrap();
        let rgb = transformed
            .as_rgb8()
            .expect("opaque mode must return RGB8");

        assert_eq!(rgb.get_pixel(0, 0).0, [255, 255, 255]);
        assert_eq!(rgb.get_pixel(1, 0).0, [10, 20, 30]);
        assert_eq!(rgb.get_pixel(2, 0).0, [177, 227, 152]);
    }

    #[test]
    fn preserve_mode_resizes_to_rounded_dimensions() {
        let source = RgbaImage::from_pixel(4, 3, Rgba([1, 2, 3, 4]));
        let transformed =
            transform_image(&source, Some((2, 100)), AlphaMode::Preserve).unwrap();
        let rgba = transformed
            .as_rgba8()
            .expect("preserve mode must return RGBA8");

        assert_eq!((rgba.width(), rgba.height()), (2, 2));
    }

    #[test]
    fn opaque_mode_resizes_and_returns_rgb8() {
        let source = RgbaImage::from_pixel(4, 2, Rgba([255, 0, 0, 128]));
        let transformed =
            transform_image(&source, Some((2, 10)), AlphaMode::CompositeOnWhite).unwrap();
        let rgb = transformed
            .as_rgb8()
            .expect("opaque mode must return RGB8");

        assert_eq!((rgb.width(), rgb.height()), (2, 1));
    }
}

use std::fmt;

use crate::error::ReasonCode;

/// Maximum accepted image file size: 64 MiB, inclusive.
pub const MAX_IMAGE_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Maximum accepted width or height for input and output images, inclusive.
pub const MAX_IMAGE_SIDE: u64 = 16_384;

/// Maximum accepted total pixel count for input and output images, inclusive.
pub const MAX_IMAGE_PIXELS: u64 = 40_000_000;

/// A violated image size or dimension limit.
///
/// Every variant maps to the protocol reason code `LIMIT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageLimitError {
    FileTooLarge { actual: u64, limit: u64 },
    SideTooLarge {
        width: u64,
        height: u64,
        limit: u64,
    },
    PixelCountTooLarge { pixels: u64, limit: u64 },
    ArithmeticOverflow,
}

impl ImageLimitError {
    /// Returns the diagnostic reason code for every image limit failure.
    #[must_use]
    pub const fn reason_code(self) -> ReasonCode {
        ReasonCode::Limit
    }
}

impl fmt::Display for ImageLimitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::FileTooLarge { actual, limit } => {
                write!(f, "image file size {actual} exceeds limit {limit}")
            }
            Self::SideTooLarge {
                width,
                height,
                limit,
            } => {
                write!(
                    f,
                    "image dimensions {width}x{height} exceed maximum side {limit}"
                )
            }
            Self::PixelCountTooLarge { pixels, limit } => {
                write!(f, "image pixel count {pixels} exceeds limit {limit}")
            }
            Self::ArithmeticOverflow => f.write_str("image dimension arithmetic overflowed"),
        }
    }
}

impl std::error::Error for ImageLimitError {}

impl From<ImageLimitError> for ReasonCode {
    fn from(_error: ImageLimitError) -> Self {
        ReasonCode::Limit
    }
}

/// Checks an image file's byte length before reading or decoding it.
///
/// The limit is inclusive: exactly [`MAX_IMAGE_FILE_BYTES`] bytes is accepted.
pub fn check_file_size(byte_len: u64) -> Result<(), ImageLimitError> {
    if byte_len > MAX_IMAGE_FILE_BYTES {
        Err(ImageLimitError::FileTooLarge {
            actual: byte_len,
            limit: MAX_IMAGE_FILE_BYTES,
        })
    } else {
        Ok(())
    }
}

/// Multiplies image dimensions using checked arithmetic and enforces the
/// 40,000,000-pixel limit.
///
/// The pixel limit is inclusive. Overflow is reported as
/// [`ImageLimitError::ArithmeticOverflow`] rather than wrapping.
pub fn checked_pixel_count(width: u64, height: u64) -> Result<u64, ImageLimitError> {
    let pixels = width
        .checked_mul(height)
        .ok_or(ImageLimitError::ArithmeticOverflow)?;

    if pixels > MAX_IMAGE_PIXELS {
        Err(ImageLimitError::PixelCountTooLarge {
            pixels,
            limit: MAX_IMAGE_PIXELS,
        })
    } else {
        Ok(pixels)
    }
}

/// Checks that both image sides and the total pixel count are within limits.
///
/// Regular formats must call this with dimensions obtained from the container
/// or codec header before allocating decoded pixels. AVIF must call this after
/// `avi f-decode`'s decoder returns the primary image dimensions and before
/// allocating or converting the RGBA8 output buffer. The same check applies to
/// final output dimensions.
pub fn check_dimensions(width: u64, height: u64) -> Result<(), ImageLimitError> {
    if width > MAX_IMAGE_SIDE || height > MAX_IMAGE_SIDE {
        return Err(ImageLimitError::SideTooLarge {
            width,
            height,
            limit: MAX_IMAGE_SIDE,
        });
    }

    checked_pixel_count(width, height)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_size_limit_is_inclusive() {
        assert_eq!(check_file_size(MAX_IMAGE_FILE_BYTES), Ok(()));
        assert_eq!(
            check_file_size(MAX_IMAGE_FILE_BYTES + 1),
            Err(ImageLimitError::FileTooLarge {
                actual: MAX_IMAGE_FILE_BYTES + 1,
                limit: MAX_IMAGE_FILE_BYTES,
            })
        );
    }

    #[test]
    fn side_limit_is_inclusive() {
        assert_eq!(check_dimensions(MAX_IMAGE_SIDE, 1), Ok(()));
        assert_eq!(
            check_dimensions(MAX_IMAGE_SIDE + 1, 1),
            Err(ImageLimitError::SideTooLarge {
                width: MAX_IMAGE_SIDE + 1,
                height: 1,
                limit: MAX_IMAGE_SIDE,
            })
        );
        assert_eq!(
            check_dimensions(1, MAX_IMAGE_SIDE + 1),
            Err(ImageLimitError::SideTooLarge {
                width: 1,
                height: MAX_IMAGE_SIDE + 1,
                limit: MAX_IMAGE_SIDE,
            })
        );
    }

    #[test]
    fn pixel_limit_is_inclusive() {
        assert_eq!(checked_pixel_count(8_000, 5_000), Ok(MAX_IMAGE_PIXELS));
        assert_eq!(check_dimensions(8_000, 5_000), Ok(()));

        let over = MAX_IMAGE_PIXELS + 8_000;
        assert_eq!(
            checked_pixel_count(8_000, 5_001),
            Err(ImageLimitError::PixelCountTooLarge {
                pixels: MAX_IMAGE_PIXELS + 8_000,
                limit: MAX_IMAGE_PIXELS,
            })
        );
        assert_eq!(
            check_dimensions(8_000, 5_001),
            Err(ImageLimitError::PixelCountTooLarge {
                pixels: MAX_IMAGE_PIXELS + 8_000,
                limit: MAX_IMAGE_PIXELS,
            })
        );
        assert!(over > MAX_IMAGE_PIXELS);
    }

    #[test]
    fn pixel_count_overflow_is_checked() {
        assert_eq!(
            checked_pixel_count(u64::MAX, 2),
            Err(ImageLimitError::ArithmeticOverflow)
        );
        assert_eq!(
            checked_pixel_count(2, u64::MAX),
            Err(ImageLimitError::ArithmeticOverflow)
        );
    }

    #[test]
    fn oversized_side_is_reported_before_pixel_multiplication() {
        assert_eq!(
            check_dimensions(u64::MAX, u64::MAX),
            Err(ImageLimitError::SideTooLarge {
                width: u64::MAX,
                height: u64::MAX,
                limit: MAX_IMAGE_SIDE,
            })
        );
    }

    #[test]
    fn every_limit_error_maps_to_limit_reason_code() {
        let errors = [
            ImageLimitError::FileTooLarge {
                actual: MAX_IMAGE_FILE_BYTES + 1,
                limit: MAX_IMAGE_FILE_BYTES,
            },
            ImageLimitError::SideTooLarge {
                width: MAX_IMAGE_SIDE + 1,
                height: 1,
                limit: MAX_IMAGE_SIDE,
            },
            ImageLimitError::PixelCountTooLarge {
                pixels: MAX_IMAGE_PIXELS + 1,
                limit: MAX_IMAGE_PIXELS,
            },
            ImageLimitError::ArithmeticOverflow,
        ];

        for error in errors {
            assert_eq!(error.reason_code(), ReasonCode::Limit);
            assert_eq!(ReasonCode::from(error), ReasonCode::Limit);
        }
    }
}

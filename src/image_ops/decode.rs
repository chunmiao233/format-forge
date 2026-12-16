use std::fmt;
use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;

use image::{DynamicImage, ImageFormat as ImageCrateFormat, ImageReader, RgbaImage};

use crate::error::ReasonCode;
use crate::image_formats::{DecodeRoute, ImageFormat};
use crate::image_ops::limits::{
    check_dimensions, check_file_size, ImageLimitError, MAX_IMAGE_FILE_BYTES,
};

/// Failure while reading or decoding one image source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    /// The application could not read the source file.
    Io,
    /// A file-size, dimension, or pixel-count limit was exceeded.
    Limit(ImageLimitError),
    /// The selected decoder rejected the source or decoding failed.
    InvalidImage,
    /// The source extension is not an accepted image input extension.
    Unsupported,
    /// A source path component needed for extension selection was non-UTF-8.
    Path,
}

impl DecodeError {
    /// Maps the decode failure to the fixed per-item diagnostic reason code.
    #[must_use]
    pub const fn reason_code(self) -> ReasonCode {
        match self {
            Self::Io => ReasonCode::Io,
            Self::Limit(_) => ReasonCode::Limit,
            Self::InvalidImage => ReasonCode::InvalidImage,
            Self::Unsupported => ReasonCode::Unsupported,
            Self::Path => ReasonCode::Path,
        }
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io => f.write_str("image source could not be read"),
            Self::Limit(error) => error.fmt(f),
            Self::InvalidImage => f.write_str("image header or pixel data is invalid"),
            Self::Unsupported => f.write_str("unsupported image input extension"),
            Self::Path => f.write_str("image path is not valid UTF-8"),
        }
    }
}

impl std::error::Error for DecodeError {}

impl From<ImageLimitError> for DecodeError {
    fn from(error: ImageLimitError) -> Self {
        Self::Limit(error)
    }
}

impl From<std::io::Error> for DecodeError {
    fn from(_error: std::io::Error) -> Self {
        Self::Io
    }
}

/// Decodes an image file using only the decoder selected from its final
/// extension.
///
/// Supported input extensions are matched ASCII case-insensitively. The file
/// size is checked before reading; dimensions are checked before constructing
/// the RGBA8 output buffer.
pub fn decode_path(path: &Path) -> Result<RgbaImage, DecodeError> {
    let format = input_format_from_path(path)?;
    let bytes = read_bounded_file(path)?;
    decode_checked_bytes(&bytes, format)
}

/// Decodes an in-memory image using the explicitly selected source format.
///
/// The caller must select `format` from the source filename's final extension;
/// this function never guesses a format from file contents.
pub fn decode_bytes(bytes: &[u8], format: ImageFormat) -> Result<RgbaImage, DecodeError> {
    check_file_size(bytes.len() as u64).map_err(DecodeError::Limit)?;
    decode_checked_bytes(bytes, format)
}

fn input_format_from_path(path: &Path) -> Result<ImageFormat, DecodeError> {
    let extension = path.extension().ok_or(DecodeError::Unsupported)?;
    let extension = extension.to_str().ok_or(DecodeError::Path)?;
    ImageFormat::from_input_extension(extension).ok_or(DecodeError::Unsupported)
}

fn read_bounded_file(path: &Path) -> Result<Vec<u8>, DecodeError> {
    let file = File::open(path).map_err(|_| DecodeError::Io)?;
    let metadata = file.metadata().map_err(|_| DecodeError::Io)?;

    check_file_size(metadata.len()).map_err(DecodeError::Limit)?;

    let capacity = usize::try_from(metadata.len()).map_err(|_| DecodeError::Io)?;
    let mut bytes = Vec::with_capacity(capacity);
    let mut limited = file.take(MAX_IMAGE_FILE_BYTES + 1);
    limited
        .read_to_end(&mut bytes)
        .map_err(|_| DecodeError::Io)?;

    let actual_len = bytes.len() as u64;
    if actual_len > MAX_IMAGE_FILE_BYTES {
        return Err(DecodeError::Limit(ImageLimitError::FileTooLarge {
            actual: actual_len,
            limit: MAX_IMAGE_FILE_BYTES,
        }));
    }

    Ok(bytes)
}

fn decode_checked_bytes(
    bytes: &[u8],
    format: ImageFormat,
) -> Result<RgbaImage, DecodeError> {
    match format.decode_route() {
        DecodeRoute::ImageCrate(crate_format) => match crate_format {
            ImageCrateFormat::Png => decode_png(bytes),
            ImageCrateFormat::Avif => Err(DecodeError::InvalidImage),
            _ => decode_with_image_crate(bytes, crate_format),
        },
        DecodeRoute::AvifDecode => decode_avif(bytes),
    }
}

fn decode_with_image_crate(
    bytes: &[u8],
    format: ImageCrateFormat,
) -> Result<RgbaImage, DecodeError> {
    let (width, height) = ImageReader::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .map_err(|_| DecodeError::InvalidImage)?;

    validate_dimensions(u64::from(width), u64::from(height))?;

    let decoded = ImageReader::with_format(Cursor::new(bytes), format)
        .decode()
        .map_err(|_| DecodeError::InvalidImage)?;

    dynamic_image_to_rgba8(decoded)
}

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

#[derive(Clone, Copy)]
struct ApngFrameControl {
    width: u32,
    height: u32,
    x_offset: u32,
    y_offset: u32,
}

struct ApngFirstFrame<'a> {
    ihdr: &'a [u8],
    canvas_width: u32,
    canvas_height: u32,
    ancillary: Vec<([u8; 4], &'a [u8])>,
    control: ApngFrameControl,
    frame_data: Vec<u8>,
}

fn decode_png(bytes: &[u8]) -> Result<RgbaImage, DecodeError> {
    match first_apng_frame(bytes)? {
        Some(frame) => decode_apng_first_frame(frame),
        None => decode_with_image_crate(bytes, ImageCrateFormat::Png),
    }
}

fn first_apng_frame(
    bytes: &[u8],
) -> Result<Option<ApngFirstFrame<'_>>, DecodeError> {
    if !bytes.starts_with(&PNG_SIGNATURE) {
        return Ok(None);
    }

    let mut offset = PNG_SIGNATURE.len();
    let mut ihdr: Option<&[u8]> = None;
    let mut saw_idat = false;
    let mut saw_actl_before_idat = false;
    let mut ancillary: Vec<([u8; 4], &[u8])> = Vec::new();
    let mut control: Option<ApngFrameControl> = None;
    let mut frame_data = Vec::new();
    let mut frame_complete = false;

    while offset < bytes.len() {
        if bytes.len() - offset < 12 {
            return Err(DecodeError::InvalidImage);
        }

        let length = usize::try_from(read_be_u32(&bytes[offset..offset + 4])?)
            .map_err(|_| DecodeError::InvalidImage)?;
        let mut kind = [0u8; 4];
        kind.copy_from_slice(&bytes[offset + 4..offset + 8]);

        let data_start = offset.checked_add(8).ok_or(DecodeError::InvalidImage)?;
        let data_end = data_start
            .checked_add(length)
            .ok_or(DecodeError::InvalidImage)?;
        let chunk_end = data_end
            .checked_add(4)
            .ok_or(DecodeError::InvalidImage)?;
        if chunk_end > bytes.len() {
            return Err(DecodeError::InvalidImage);
        }
        let data = &bytes[data_start..data_end];

        if kind == *b"IHDR" {
            if ihdr.is_some() || offset != PNG_SIGNATURE.len() {
                return Err(DecodeError::InvalidImage);
            }
            if data.len() != 13 {
                return Err(DecodeError::InvalidImage);
            }
            ihdr = Some(data);
        } else if kind == *b"acTL" {
            if data.len() != 8 {
                return Err(DecodeError::InvalidImage);
            }
            let frame_count = read_be_u32(&data[0..4])?;
            if frame_count == 0 {
                return Err(DecodeError::InvalidImage);
            }
            if !saw_idat {
                saw_actl_before_idat = true;
            }
        } else if kind == *b"IDAT" {
            if control.is_some() {
                return Err(DecodeError::InvalidImage);
            }
            if !saw_idat && !saw_actl_before_idat {
                return Ok(None);
            }
            saw_idat = true;
        } else if kind == *b"fcTL" {
            if control.is_some() {
                frame_complete = true;
                break;
            }
            if !saw_idat {
                return Ok(None);
            }
            if !saw_actl_before_idat {
                return Ok(None);
            }
            control = Some(parse_fc_control(data)?);
        } else if kind == *b"fdAT" {
            if control.is_some() {
                if data.len() < 4 {
                    return Err(DecodeError::InvalidImage);
                }
                frame_data.extend_from_slice(&data[4..]);
            }
        } else if kind == *b"IEND" {
            frame_complete = true;
            break;
        } else if !saw_idat {
            ancillary.push((kind, data));
        }

        offset = chunk_end;
    }

    let Some(control) = control else {
        return Ok(None);
    };
    if !frame_complete {
        return Err(DecodeError::InvalidImage);
    }
    let Some(ihdr) = ihdr else {
        return Err(DecodeError::InvalidImage);
    };
    if frame_data.is_empty() {
        return Err(DecodeError::InvalidImage);
    }

    let canvas_width = read_be_u32(&ihdr[0..4])?;
    let canvas_height = read_be_u32(&ihdr[4..8])?;
    validate_dimensions(u64::from(canvas_width), u64::from(canvas_height))?;
    validate_dimensions(u64::from(control.width), u64::from(control.height))?;

    let right = u64::from(control.x_offset) + u64::from(control.width);
    let bottom = u64::from(control.y_offset) + u64::from(control.height);
    if right > u64::from(canvas_width) || bottom > u64::from(canvas_height) {
        return Err(DecodeError::InvalidImage);
    }

    Ok(Some(ApngFirstFrame {
        ihdr,
        canvas_width,
        canvas_height,
        ancillary,
        control,
        frame_data,
    }))
}

fn parse_fc_control(data: &[u8]) -> Result<ApngFrameControl, DecodeError> {
    if data.len() != 26 {
        return Err(DecodeError::InvalidImage);
    }

    let control = ApngFrameControl {
        width: read_be_u32(&data[4..8])?,
        height: read_be_u32(&data[8..12])?,
        x_offset: read_be_u32(&data[12..16])?,
        y_offset: read_be_u32(&data[16..20])?,
    };

    let dispose_op = data[24];
    let blend_op = data[25];
    if dispose_op > 2 || blend_op > 1 {
        return Err(DecodeError::InvalidImage);
    }

    Ok(control)
}

fn decode_apng_first_frame(frame: ApngFirstFrame<'_>) -> Result<RgbaImage, DecodeError> {
    let png = build_apng_frame_png(&frame)?;
    let decoded = decode_with_image_crate(&png, ImageCrateFormat::Png)?;

    if decoded.width() != frame.control.width || decoded.height() != frame.control.height {
        return Err(DecodeError::InvalidImage);
    }

    composite_first_apng_frame(
        frame.canvas_width,
        frame.canvas_height,
        frame.control,
        decoded,
    )
}

fn build_apng_frame_png(frame: &ApngFirstFrame<'_>) -> Result<Vec<u8>, DecodeError> {
    if frame.ihdr.len() != 13 {
        return Err(DecodeError::InvalidImage);
    }

    let mut ihdr = [0u8; 13];
    ihdr.copy_from_slice(frame.ihdr);
    ihdr[0..4].copy_from_slice(&frame.control.width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&frame.control.height.to_be_bytes());

    let mut png = Vec::new();
    png.extend_from_slice(&PNG_SIGNATURE);
    write_png_chunk(&mut png, b"IHDR", &ihdr)?;

    for (kind, data) in &frame.ancillary {
        write_png_chunk(&mut png, kind, *data)?;
    }

    write_png_chunk(&mut png, b"IDAT", frame.frame_data.as_slice())?;
    write_png_chunk(&mut png, b"IEND", &[])?;

    Ok(png)
}

fn composite_first_apng_frame(
    canvas_width: u32,
    canvas_height: u32,
    control: ApngFrameControl,
    frame: RgbaImage,
) -> Result<RgbaImage, DecodeError> {
    if frame.width() != control.width || frame.height() != control.height {
        return Err(DecodeError::InvalidImage);
    }

    let canvas_pixels = checked_pixel_count(canvas_width, canvas_height)?;
    let canvas_len = canvas_pixels
        .checked_mul(4)
        .ok_or(DecodeError::InvalidImage)?;
    let mut output = vec![0u8; canvas_len];

    let frame_width = usize::try_from(frame.width()).map_err(|_| DecodeError::InvalidImage)?;
    let frame_height = usize::try_from(frame.height()).map_err(|_| DecodeError::InvalidImage)?;
    let canvas_width_usize =
        usize::try_from(canvas_width).map_err(|_| DecodeError::InvalidImage)?;
    let x_offset = usize::try_from(control.x_offset).map_err(|_| DecodeError::InvalidImage)?;
    let y_offset = usize::try_from(control.y_offset).map_err(|_| DecodeError::InvalidImage)?;

    let source_stride = frame_width
        .checked_mul(4)
        .ok_or(DecodeError::InvalidImage)?;
    let destination_stride = canvas_width_usize
        .checked_mul(4)
        .ok_or(DecodeError::InvalidImage)?;
    let source_len = source_stride
        .checked_mul(frame_height)
        .ok_or(DecodeError::InvalidImage)?;
    let source = frame.as_raw();
    if source.len() != source_len {
        return Err(DecodeError::InvalidImage);
    }

    let x_offset_bytes = x_offset
        .checked_mul(4)
        .ok_or(DecodeError::InvalidImage)?;

    for row in 0..frame_height {
        let source_start = row
            .checked_mul(source_stride)
            .ok_or(DecodeError::InvalidImage)?;
        let source_end = source_start
            .checked_add(source_stride)
            .ok_or(DecodeError::InvalidImage)?;
        let destination_row = y_offset
            .checked_add(row)
            .ok_or(DecodeError::InvalidImage)?;
        let destination_start = destination_row
            .checked_mul(destination_stride)
            .and_then(|value| value.checked_add(x_offset_bytes))
            .ok_or(DecodeError::InvalidImage)?;
        let destination_end = destination_start
            .checked_add(source_stride)
            .ok_or(DecodeError::InvalidImage)?;

        if destination_end > output.len() {
            return Err(DecodeError::InvalidImage);
        }
        output[destination_start..destination_end]
            .copy_from_slice(&source[source_start..source_end]);
    }

    RgbaImage::from_raw(canvas_width, canvas_height, output).ok_or(DecodeError::InvalidImage)
}

fn write_png_chunk(
    output: &mut Vec<u8>,
    kind: &[u8; 4],
    data: &[u8],
) -> Result<(), DecodeError> {
    let length = u32::try_from(data.len()).map_err(|_| DecodeError::InvalidImage)?;
    output.extend_from_slice(&length.to_be_bytes());
    output.extend_from_slice(kind);
    output.extend_from_slice(data);
    output.extend_from_slice(&png_chunk_crc(kind, data).to_be_bytes());
    Ok(())
}

fn png_chunk_crc(kind: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in kind.iter().chain(data.iter()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = 0xedb8_8320 ^ (crc >> 1);
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn read_be_u32(bytes: &[u8]) -> Result<u32, DecodeError> {
    let bytes: [u8; 4] = bytes.try_into().map_err(|_| DecodeError::InvalidImage)?;
    Ok(u32::from_be_bytes(bytes))
}

fn validate_dimensions(width: u64, height: u64) -> Result<(), DecodeError> {
    if width == 0 || height == 0 {
        return Err(DecodeError::InvalidImage);
    }
    check_dimensions(width, height).map_err(DecodeError::Limit)
}

fn dynamic_image_to_rgba8(image: DynamicImage) -> Result<RgbaImage, DecodeError> {
    let width = image.width();
    let height = image.height();
    validate_dimensions(u64::from(width), u64::from(height))?;

    match image {
        DynamicImage::ImageLuma8(buffer) => {
            convert_channels_u8(width, height, &buffer.into_raw(), 1)
        }
        DynamicImage::ImageLumaA8(buffer) => {
            convert_channels_u8(width, height, &buffer.into_raw(), 2)
        }
        DynamicImage::ImageRgb8(buffer) => {
            convert_channels_u8(width, height, &buffer.into_raw(), 3)
        }
        DynamicImage::ImageRgba8(buffer) => {
            RgbaImage::from_raw(width, height, buffer.into_raw())
                .ok_or(DecodeError::InvalidImage)
        }
        DynamicImage::ImageLuma16(buffer) => {
            convert_channels_u16(width, height, &buffer.into_raw(), 1)
        }
        DynamicImage::ImageLumaA16(buffer) => {
            convert_channels_u16(width, height, &buffer.into_raw(), 2)
        }
        DynamicImage::ImageRgb16(buffer) => {
            convert_channels_u16(width, height, &buffer.into_raw(), 3)
        }
        DynamicImage::ImageRgba16(buffer) => {
            convert_channels_u16(width, height, &buffer.into_raw(), 4)
        }
        other => {
            // Floating-point variants, if produced by a decoder, are outside
            // the specified 16-bit mapping path and use the image crate's
            // bounded conversion after the explicit dimension checks above.
            Ok(other.to_rgba8())
        }
    }
}

fn checked_pixel_count(width: u32, height: u32) -> Result<usize, DecodeError> {
    (width as usize)
        .checked_mul(height as usize)
        .ok_or(DecodeError::InvalidImage)
}

fn convert_channels_u8(
    width: u32,
    height: u32,
    raw: &[u8],
    channels: usize,
) -> Result<RgbaImage, DecodeError> {
    if !(1..=4).contains(&channels) {
        return Err(DecodeError::InvalidImage);
    }

    let pixels = checked_pixel_count(width, height)?;
    let expected = pixels
        .checked_mul(channels)
        .ok_or(DecodeError::InvalidImage)?;
    if raw.len() != expected {
        return Err(DecodeError::InvalidImage);
    }

    let output_len = pixels
        .checked_mul(4)
        .ok_or(DecodeError::InvalidImage)?;
    let mut output = Vec::with_capacity(output_len);

    match channels {
        1 => {
            for &value in raw {
                output.extend_from_slice(&[value, value, value, 255]);
            }
        }
        2 => {
            for pixel in raw.chunks_exact(2) {
                let value = pixel[0];
                let alpha = pixel[1];
                output.extend_from_slice(&[value, value, value, alpha]);
            }
        }
        3 => {
            for pixel in raw.chunks_exact(3) {
                output.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
            }
        }
        4 => {
            for pixel in raw.chunks_exact(4) {
                output.extend_from_slice(&[pixel[0], pixel[1], pixel[2], pixel[3]]);
            }
        }
        _ => return Err(DecodeError::InvalidImage),
    }

    RgbaImage::from_raw(width, height, output).ok_or(DecodeError::InvalidImage)
}

fn convert_channels_u16(
    width: u32,
    height: u32,
    raw: &[u16],
    channels: usize,
) -> Result<RgbaImage, DecodeError> {
    if !(1..=4).contains(&channels) {
        return Err(DecodeError::InvalidImage);
    }

    let pixels = checked_pixel_count(width, height)?;
    let expected = pixels
        .checked_mul(channels)
        .ok_or(DecodeError::InvalidImage)?;
    if raw.len() != expected {
        return Err(DecodeError::InvalidImage);
    }

    let output_len = pixels
        .checked_mul(4)
        .ok_or(DecodeError::InvalidImage)?;
    let mut output = Vec::with_capacity(output_len);

    match channels {
        1 => {
            for &value in raw {
                let value = map_sample_to_u8(u32::from(value), 16);
                output.extend_from_slice(&[value, value, value, 255]);
            }
        }
        2 => {
            for pixel in raw.chunks_exact(2) {
                let value = map_sample_to_u8(u32::from(pixel[0]), 16);
                let alpha = map_sample_to_u8(u32::from(pixel[1]), 16);
                output.extend_from_slice(&[value, value, value, alpha]);
            }
        }
        3 => {
            for pixel in raw.chunks_exact(3) {
                let red = map_sample_to_u8(u32::from(pixel[0]), 16);
                let green = map_sample_to_u8(u32::from(pixel[1]), 16);
                let blue = map_sample_to_u8(u32::from(pixel[2]), 16);
                output.extend_from_slice(&[red, green, blue, 255]);
            }
        }
        4 => {
            for pixel in raw.chunks_exact(4) {
                let red = map_sample_to_u8(u32::from(pixel[0]), 16);
                let green = map_sample_to_u8(u32::from(pixel[1]), 16);
                let blue = map_sample_to_u8(u32::from(pixel[2]), 16);
                let alpha = map_sample_to_u8(u32::from(pixel[3]), 16);
                output.extend_from_slice(&[red, green, blue, alpha]);
            }
        }
        _ => return Err(DecodeError::InvalidImage),
    }

    RgbaImage::from_raw(width, height, output).ok_or(DecodeError::InvalidImage)
}

/// Maps an unsigned sample in `1..=16` bits to the nearest representable
/// 8-bit value, scaling from the sample's actual bit-depth maximum.
fn map_sample_to_u8(value: u32, bit_depth: u32) -> u8 {
    let max = if bit_depth >= 16 {
        65_535u32
    } else {
        (1u32 << bit_depth) - 1
    };
    let clamped = value.min(max);
    let mapped = (u64::from(clamped) * 255 + u64::from(max) / 2) / u64::from(max);
    mapped as u8
}

fn decode_avif(bytes: &[u8]) -> Result<RgbaImage, DecodeError> {
    #[allow(unused_mut)]
    let mut decoder = avif_decode::Decoder::from_avif(bytes)
        .map_err(|_| DecodeError::InvalidImage)?;

    let image = decoder
        .to_image()
        .map_err(|_| DecodeError::InvalidImage)?;

    match image {
        avif_decode::Image::Rgb8(img) => avif_pixels_to_rgba(
            img.width(),
            img.height(),
            img.stride(),
            img.buf(),
            |pixel| [pixel.r, pixel.g, pixel.b, 255],
        ),
        avif_decode::Image::Rgba8(img) => avif_pixels_to_rgba(
            img.width(),
            img.height(),
            img.stride(),
            img.buf(),
            |pixel| [pixel.r, pixel.g, pixel.b, pixel.a],
        ),
        avif_decode::Image::Rgb16(img) => avif_pixels_to_rgba(
            img.width(),
            img.height(),
            img.stride(),
            img.buf(),
            |pixel| {
                [
                    map_sample_to_u8(u32::from(pixel.r), 16),
                    map_sample_to_u8(u32::from(pixel.g), 16),
                    map_sample_to_u8(u32::from(pixel.b), 16),
                    255,
                ]
            },
        ),
        avif_decode::Image::Rgba16(img) => avif_pixels_to_rgba(
            img.width(),
            img.height(),
            img.stride(),
            img.buf(),
            |pixel| {
                [
                    map_sample_to_u8(u32::from(pixel.r), 16),
                    map_sample_to_u8(u32::from(pixel.g), 16),
                    map_sample_to_u8(u32::from(pixel.b), 16),
                    map_sample_to_u8(u32::from(pixel.a), 16),
                ]
            },
        ),
        #[allow(unreachable_patterns)]
        _ => Err(DecodeError::InvalidImage),
    }
}

fn avif_pixels_to_rgba<T, F>(
    width: usize,
    height: usize,
    stride: usize,
    pixels: &[T],
    to_rgba: F,
) -> Result<RgbaImage, DecodeError>
where
    F: Fn(&T) -> [u8; 4],
{
    if width == 0 || height == 0 || stride < width {
        return Err(DecodeError::InvalidImage);
    }

    let width_u32 = u32::try_from(width).map_err(|_| DecodeError::InvalidImage)?;
    let height_u32 = u32::try_from(height).map_err(|_| DecodeError::InvalidImage)?;
    validate_dimensions(u64::from(width_u32), u64::from(height_u32))?;

    let previous_rows = height - 1;
    let required_len = previous_rows
        .checked_mul(stride)
        .and_then(|value| value.checked_add(width))
        .ok_or(DecodeError::InvalidImage)?;
    if pixels.len() < required_len {
        return Err(DecodeError::InvalidImage);
    }

    let pixel_count = checked_pixel_count(width_u32, height_u32)?;
    let output_len = pixel_count
        .checked_mul(4)
        .ok_or(DecodeError::InvalidImage)?;
    let mut output = Vec::with_capacity(output_len);

    for row in 0..height {
        let row_start = row
            .checked_mul(stride)
            .ok_or(DecodeError::InvalidImage)?;
        for column in 0..width {
            let index = row_start
                .checked_add(column)
                .ok_or(DecodeError::InvalidImage)?;
            let pixel = pixels.get(index).ok_or(DecodeError::InvalidImage)?;
            output.extend_from_slice(&to_rgba(pixel));
        }
    }

    RgbaImage::from_raw(width_u32, height_u32, output).ok_or(DecodeError::InvalidImage)
}

#[cfg(test)]
trait AvifSampleStorage: Copy {
    fn sample_count(data: &[Self], wide: bool) -> Result<usize, DecodeError>;
    fn read_sample(data: &[Self], index: usize, wide: bool) -> u32;
    fn sample_bytes(wide: bool) -> usize;
}

#[cfg(test)]
impl AvifSampleStorage for u8 {
    fn sample_count(data: &[Self], wide: bool) -> Result<usize, DecodeError> {
        if wide {
            if data.len() % 2 != 0 {
                return Err(DecodeError::InvalidImage);
            }
            Ok(data.len() / 2)
        } else {
            Ok(data.len())
        }
    }

    fn read_sample(data: &[Self], index: usize, wide: bool) -> u32 {
        if wide {
            let low = data[index * 2];
            let high = data[index * 2 + 1];
            u32::from(u16::from_ne_bytes([low, high]))
        } else {
            u32::from(data[index])
        }
    }

    fn sample_bytes(wide: bool) -> usize {
        if wide { 2 } else { 1 }
    }
}

#[cfg(test)]
impl AvifSampleStorage for u16 {
    fn sample_count(data: &[Self], _wide: bool) -> Result<usize, DecodeError> {
        Ok(data.len())
    }

    fn read_sample(data: &[Self], index: usize, _wide: bool) -> u32 {
        u32::from(data[index])
    }

    fn sample_bytes(_wide: bool) -> usize {
        2
    }
}

#[cfg(test)]
fn choose_avif_stride<T: AvifSampleStorage>(
    reported_stride: usize,
    row_samples: usize,
    height: usize,
    data_count: usize,
    wide: bool,
) -> Result<usize, DecodeError> {
    if reported_stride == 0 || row_samples == 0 || height == 0 {
        return Err(DecodeError::InvalidImage);
    }

    let bytes_per_sample = T::sample_bytes(wide);
    let mut candidates = [0usize; 2];
    let mut candidate_count = 0usize;

    if reported_stride % bytes_per_sample == 0 {
        candidates[candidate_count] = reported_stride / bytes_per_sample;
        candidate_count += 1;
    }

    let direct = reported_stride;
    if candidate_count == 0 || candidates[0] != direct {
        candidates[candidate_count] = direct;
        candidate_count += 1;
    }

    let previous_rows = height - 1;
    let mut best: Option<(usize, usize)> = None;

    for &candidate in &candidates[..candidate_count] {
        if candidate < row_samples {
            continue;
        }

        let Some(required) = previous_rows
            .checked_mul(candidate)
            .and_then(|value| value.checked_add(row_samples))
        else {
            continue;
        };

        if required > data_count {
            continue;
        }

        let unused = data_count - required;
        let replace = match best {
            None => true,
            Some((best_unused, _)) => unused < best_unused,
        };

        if replace {
            best = Some((unused, candidate));
        }
    }

    best.map(|(_, stride)| stride)
        .ok_or(DecodeError::InvalidImage)
}

#[cfg(test)]
fn avif_buffer_to_rgba<T: AvifSampleStorage>(
    width: u32,
    height: u32,
    reported_stride: usize,
    data: &[T],
    bit_depth: u32,
    monochrome: bool,
    has_alpha: bool,
) -> Result<RgbaImage, DecodeError> {
    validate_dimensions(u64::from(width), u64::from(height))?;

    if !(1..=16).contains(&bit_depth) {
        return Err(DecodeError::InvalidImage);
    }

    let channels = match (monochrome, has_alpha) {
        (true, false) => 1usize,
        (true, true) => 2usize,
        (false, false) => 3usize,
        (false, true) => 4usize,
    };

    let width_usize = width as usize;
    let height_usize = height as usize;
    let row_samples = width_usize
        .checked_mul(channels)
        .ok_or(DecodeError::InvalidImage)?;
    let wide = bit_depth > 8;
    let data_count = T::sample_count(data, wide)?;
    let stride = choose_avif_stride::<T>(
        reported_stride,
        row_samples,
        height_usize,
        data_count,
        wide,
    )?;

    let pixels = checked_pixel_count(width, height)?;
    let output_len = pixels
        .checked_mul(4)
        .ok_or(DecodeError::InvalidImage)?;
    let mut output = Vec::with_capacity(output_len);

    for y in 0..height_usize {
        let row_start = y * stride;

        for x in 0..width_usize {
            let sample_start = row_start + x * channels;
            let mut mapped = [0u8; 4];

            for (channel, mapped_value) in mapped.iter_mut().enumerate().take(channels) {
                let sample = T::read_sample(data, sample_start + channel, wide);
                *mapped_value = map_sample_to_u8(sample, bit_depth);
            }

            match channels {
                1 => {
                    let value = mapped[0];
                    output.extend_from_slice(&[value, value, value, 255]);
                }
                2 => {
                    let value = mapped[0];
                    output.extend_from_slice(&[value, value, value, mapped[1]]);
                }
                3 => {
                    output.extend_from_slice(&[mapped[0], mapped[1], mapped[2], 255]);
                }
                4 => {
                    output.extend_from_slice(&[
                        mapped[0], mapped[1], mapped[2], mapped[3],
                    ]);
                }
                _ => return Err(DecodeError::InvalidImage),
            }
        }
    }

    RgbaImage::from_raw(width, height, output).ok_or(DecodeError::InvalidImage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;

    fn encode_test_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let pixel_count = usize::try_from(width * height).unwrap();
        let mut pixels = Vec::with_capacity(pixel_count * 4);
        for _ in 0..pixel_count {
            pixels.extend_from_slice(&rgba);
        }

        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(
                &pixels,
                width,
                height,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        bytes
    }

    fn png_chunks(bytes: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
        assert!(bytes.starts_with(&PNG_SIGNATURE));

        let mut chunks = Vec::new();
        let mut offset = PNG_SIGNATURE.len();
        while offset + 12 <= bytes.len() {
            let length = read_be_u32(&bytes[offset..offset + 4]).unwrap() as usize;
            let mut kind = [0u8; 4];
            kind.copy_from_slice(&bytes[offset + 4..offset + 8]);

            let data_start = offset + 8;
            let data_end = data_start + length;
            chunks.push((kind, bytes[data_start..data_end].to_vec()));

            offset = data_end + 4;
            if kind == *b"IEND" {
                break;
            }
        }
        chunks
    }

    fn build_apng_with_separate_cover(cover: &[u8], first_frame: &[u8]) -> Vec<u8> {
        let cover_chunks = png_chunks(cover);
        let frame_chunks = png_chunks(first_frame);

        let ihdr = cover_chunks
            .iter()
            .find(|(kind, _)| kind == b"IHDR")
            .map(|(_, data)| data.to_vec())
            .expect("cover IHDR");

        let mut cover_idat = Vec::new();
        for (_, data) in cover_chunks.iter().filter(|(kind, _)| kind == b"IDAT") {
            cover_idat.extend_from_slice(data);
        }

        let mut frame_idat = Vec::new();
        for (_, data) in frame_chunks.iter().filter(|(kind, _)| kind == b"IDAT") {
            frame_idat.extend_from_slice(data);
        }

        let mut apng = Vec::new();
        apng.extend_from_slice(&PNG_SIGNATURE);
        write_png_chunk(&mut apng, b"IHDR", &ihdr).unwrap();

        let mut animation_control = Vec::new();
        animation_control.extend_from_slice(&1u32.to_be_bytes());
        animation_control.extend_from_slice(&0u32.to_be_bytes());
        write_png_chunk(&mut apng, b"acTL", &animation_control).unwrap();

        write_png_chunk(&mut apng, b"IDAT", &cover_idat).unwrap();

        let mut frame_control = Vec::new();
        frame_control.extend_from_slice(&0u32.to_be_bytes());
        frame_control.extend_from_slice(&2u32.to_be_bytes());
        frame_control.extend_from_slice(&2u32.to_be_bytes());
        frame_control.extend_from_slice(&0u32.to_be_bytes());
        frame_control.extend_from_slice(&0u32.to_be_bytes());
        frame_control.extend_from_slice(&1u16.to_be_bytes());
        frame_control.extend_from_slice(&10u16.to_be_bytes());
        frame_control.push(0);
        frame_control.push(0);
        write_png_chunk(&mut apng, b"fcTL", &frame_control).unwrap();

        let mut frame_data = Vec::new();
        frame_data.extend_from_slice(&1u32.to_be_bytes());
        frame_data.extend_from_slice(&frame_idat);
        write_png_chunk(&mut apng, b"fdAT", &frame_data).unwrap();

        write_png_chunk(&mut apng, b"IEND", &[]).unwrap();
        apng
    }

    #[test]
    fn sixteen_bit_samples_map_to_nearest_eight_bit_values() {
        assert_eq!(map_sample_to_u8(0, 16), 0);
        assert_eq!(map_sample_to_u8(32_767, 16), 127);
        assert_eq!(map_sample_to_u8(32_768, 16), 128);
        assert_eq!(map_sample_to_u8(65_535, 16), 255);
    }

    #[test]
    fn bit_depth_scaling_uses_the_actual_maximum() {
        assert_eq!(map_sample_to_u8(0, 10), 0);
        assert_eq!(map_sample_to_u8(512, 10), 128);
        assert_eq!(map_sample_to_u8(1023, 10), 255);
        assert_eq!(map_sample_to_u8(0, 8), 0);
        assert_eq!(map_sample_to_u8(255, 8), 255);
    }

    #[test]
    fn grayscale_alpha_expands_and_preserves_alpha() {
        let image = convert_channels_u8(2, 1, &[10, 20, 30, 40], 2).unwrap();
        assert_eq!(image.as_raw(), &[10, 10, 10, 20, 30, 30, 30, 40]);
    }

    #[test]
    fn rgb_without_alpha_receives_opaque_alpha() {
        let image = convert_channels_u8(1, 1, &[1, 2, 3], 3).unwrap();
        assert_eq!(image.as_raw(), &[1, 2, 3, 255]);
    }

    #[test]
    fn sixteen_bit_rgb_is_rounded_and_gets_opaque_alpha() {
        let image = convert_channels_u16(1, 1, &[0, 32_768, 65_535], 3).unwrap();
        assert_eq!(image.as_raw(), &[0, 128, 255, 255]);
    }

    #[test]
    fn avif_row_stride_is_honored() {
        let rows = [10u8, 20, 99, 99, 30, 40, 88, 88];
        let image = avif_buffer_to_rgba::<u8>(
            2,
            2,
            4,
            &rows,
            8,
            true,
            false,
        )
        .unwrap();

        assert_eq!(
            image.as_raw(),
            &[10, 10, 10, 255, 20, 20, 20, 255, 30, 30, 30, 255, 40, 40, 40, 255]
        );
    }

    #[test]
    fn packed_sixteen_bit_samples_use_actual_stride_and_rounding() {
        let samples = [0u16, 32_768, 65_535, 65_535, 0, 32_768];
        let packed: Vec<u8> = samples
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect();

        let image = avif_buffer_to_rgba::<u8>(
            1,
            2,
            6,
            &packed,
            16,
            false,
            false,
        )
        .unwrap();

        assert_eq!(
            image.as_raw(),
            &[0, 128, 255, 255, 255, 0, 128, 255]
        );
    }

    #[test]
    fn mismatched_header_is_invalid_image_not_another_decoder() {
        let error = decode_bytes(b"not a png", ImageFormat::Png).unwrap_err();
        assert_eq!(error, DecodeError::InvalidImage);
        assert_eq!(error.reason_code(), ReasonCode::InvalidImage);
    }

    #[test]
    fn unsupported_source_extension_is_not_guessed_from_content() {
        let error = decode_path(Path::new("photo.xyz")).unwrap_err();
        assert_eq!(error, DecodeError::Unsupported);
        assert_eq!(error.reason_code(), ReasonCode::Unsupported);
    }

    #[test]
    fn apng_with_separate_cover_decodes_first_animation_frame() {
        let cover = encode_test_png(2, 2, [255, 0, 0, 255]);
        let first_frame = encode_test_png(2, 2, [0, 255, 0, 255]);
        let apng = build_apng_with_separate_cover(&cover, &first_frame);

        let decoded = decode_bytes(&apng, ImageFormat::Png).unwrap();

        assert_eq!(decoded.width(), 2);
        assert_eq!(decoded.height(), 2);
        for pixel in decoded.pixels() {
            assert_eq!(pixel.0, [0, 255, 0, 255]);
        }
    }
}

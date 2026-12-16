//! Test-asset generators for image and PDF edge cases.
//!
//! All generators return owned byte vectors and perform no filesystem access
//! unless explicitly named `write_*`. The helpers are intentionally
//! self-contained so they can be included from integration-test support
//! modules without depending on binary fixture files in the repository.

#![allow(dead_code)]

use std::fs;
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use image::{DynamicImage, GrayImage, ImageFormat, RgbImage, RgbaImage};

pub const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

// ---------------------------------------------------------------------------
// Small byte-order and checksum helpers
// ---------------------------------------------------------------------------

fn push_u16_le(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u16_be(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn push_u24_le(out: &mut Vec<u8>, value: u32) {
    debug_assert!(value <= 0x00FF_FFFF);
    out.push(value as u8);
    out.push((value >> 8) as u8);
    out.push((value >> 16) as u8);
}

fn push_u32_le(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u32_be(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const MODULUS: u32 = 65_521;
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a = (a + byte as u32) % MODULUS;
        b = (b + a) % MODULUS;
    }
    (b << 16) | a
}

/// Wraps `data` in a valid zlib stream using uncompressed DEFLATE blocks.
fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 16);
    // CMF=0x78, FLG=0x01; (0x7801 % 31) == 0, no preset dictionary.
    out.push(0x78);
    out.push(0x01);

    if data.is_empty() {
        // One final stored block containing zero bytes.
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
    } else {
        let chunks: Vec<&[u8]> = data.chunks(65_535).collect();
        for (index, chunk) in chunks.iter().enumerate() {
            let is_final = index + 1 == chunks.len();
            out.push(if is_final { 0x01 } else { 0x00 });
            let length = chunk.len() as u16;
            out.extend_from_slice(&length.to_le_bytes());
            out.extend_from_slice(&(!length).to_le_bytes());
            out.extend_from_slice(chunk);
        }
    }

    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

// ---------------------------------------------------------------------------
// PNG / APNG
// ---------------------------------------------------------------------------

fn push_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);

    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

fn push_png_ihdr(
    out: &mut Vec<u8>,
    width: u32,
    height: u32,
    bit_depth: u8,
    color_type: u8,
) {
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = bit_depth;
    ihdr[9] = color_type;
    ihdr[10] = 0; // compression method
    ihdr[11] = 0; // filter method
    ihdr[12] = 0; // no interlace
    push_png_chunk(out, b"IHDR", &ihdr);
}

fn scanlines(rows: &[&[u8]]) -> Vec<u8> {
    let mut raw = Vec::new();
    for row in rows {
        raw.push(0); // filter type: None
        raw.extend_from_slice(row);
    }
    raw
}

fn png_single(
    width: u32,
    height: u32,
    bit_depth: u8,
    color_type: u8,
    chunks_before_idat: &[([u8; 4], Vec<u8>)],
    raw_scanlines: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(PNG_SIGNATURE);
    push_png_ihdr(&mut out, width, height, bit_depth, color_type);

    for (kind, data) in chunks_before_idat {
        push_png_chunk(&mut out, kind, data);
    }

    let compressed = zlib_stored(raw_scanlines);
    push_png_chunk(&mut out, b"IDAT", &compressed);
    push_png_chunk(&mut out, b"IEND", &[]);
    out
}

/// 2x2 RGBA8 PNG containing opaque, translucent, and fully transparent pixels.
pub fn png_rgba8_bytes() -> Vec<u8> {
    let row0 = [255u8, 0, 0, 255, 0, 255, 0, 128];
    let row1 = [0u8, 0, 255, 0, 255, 255, 255, 64];
    let raw = scanlines(&[&row0, &row1]);
    png_single(2, 2, 8, 6, &[], &raw)
}

pub fn png_transparent_bytes() -> Vec<u8> {
    png_rgba8_bytes()
}

/// 2x2 RGB8 PNG without an alpha channel.
pub fn png_rgb8_bytes() -> Vec<u8> {
    let row0 = [255u8, 0, 0, 0, 255, 0];
    let row1 = [0u8, 0, 255, 255, 255, 255];
    let raw = scanlines(&[&row0, &row1]);
    png_single(2, 2, 8, 2, &[], &raw)
}

/// 8x2 grayscale PNG with bit depth 1.
pub fn png_gray1_bytes() -> Vec<u8> {
    let row0 = [0b1010_1010u8];
    let row1 = [0b0101_0101u8];
    let raw = scanlines(&[&row0, &row1]);
    png_single(8, 2, 1, 0, &[], &raw)
}

/// 4x2 grayscale PNG with bit depth 2.
pub fn png_gray2_bytes() -> Vec<u8> {
    let row0 = [0x1Bu8]; // 00 01 10 11
    let row1 = [0xE4u8]; // 11 10 01 00
    let raw = scanlines(&[&row0, &row1]);
    png_single(4, 2, 2, 0, &[], &raw)
}

/// 2x2 grayscale PNG with bit depth 4.
pub fn png_gray4_bytes() -> Vec<u8> {
    let row0 = [0x0Fu8];
    let row1 = [0x81u8];
    let raw = scanlines(&[&row0, &row1]);
    png_single(2, 2, 4, 0, &[], &raw)
}

/// 2x2 grayscale PNG with bit depth 8.
pub fn png_gray8_bytes() -> Vec<u8> {
    let row0 = [0u8, 127];
    let row1 = [200u8, 255];
    let raw = scanlines(&[&row0, &row1]);
    png_single(2, 2, 8, 0, &[], &raw)
}

/// 2x1 grayscale PNG with bit depth 16.
pub fn png_gray16_bytes() -> Vec<u8> {
    let row0 = [0x00u8, 0x00, 0xFF, 0xFF];
    let raw = scanlines(&[&row0]);
    png_single(2, 1, 16, 0, &[], &raw)
}

/// 2x1 grayscale+alpha PNG (8-bit samples).
pub fn png_gray_alpha8_bytes() -> Vec<u8> {
    let row0 = [10u8, 255, 200, 0];
    let raw = scanlines(&[&row0]);
    png_single(2, 1, 8, 4, &[], &raw)
}

/// 1x1 grayscale+alpha PNG (16-bit samples).
pub fn png_gray_alpha16_bytes() -> Vec<u8> {
    let row0 = [0x12u8, 0x34, 0xAB, 0xCD];
    let raw = scanlines(&[&row0]);
    png_single(1, 1, 16, 4, &[], &raw)
}

/// 1x1 RGB PNG with 16-bit channels.
pub fn png_rgb16_bytes() -> Vec<u8> {
    let row0 = [0xFFu8, 0xFF, 0x80, 0x00, 0x00, 0x00];
    let raw = scanlines(&[&row0]);
    png_single(1, 1, 16, 2, &[], &raw)
}

/// 1x1 RGBA PNG with 16-bit channels.
pub fn png_rgba16_bytes() -> Vec<u8> {
    let row0 = [0xFFu8, 0xFF, 0x80, 0x00, 0x00, 0x00, 0x40, 0x00];
    let raw = scanlines(&[&row0]);
    png_single(1, 1, 16, 6, &[], &raw)
}

/// 4x1 indexed PNG with a tRNS chunk for per-entry transparency.
pub fn png_palette_transparent_bytes() -> Vec<u8> {
    let palette = vec![
        255, 0, 0, // red
        0, 255, 0, // green
        0, 0, 255, // blue, transparent below
        255, 255, 255, // white
    ];
    let transparency = vec![255, 128, 0, 255];
    let row0 = [0x1Bu8]; // indices 0, 1, 2, 3 packed at 2 bpp
    let raw = scanlines(&[&row0]);
    png_single(
        4,
        1,
        2,
        3,
        &[(*b"PLTE", palette), (*b"tRNS", transparency)],
        &raw,
    )
}

pub fn png_indexed_transparent_bytes() -> Vec<u8> {
    png_palette_transparent_bytes()
}

fn apng_fctl(
    sequence: u32,
    width: u32,
    height: u32,
    delay_num: u16,
    delay_den: u16,
) -> Vec<u8> {
    let mut data = Vec::with_capacity(26);
    push_u32_be(&mut data, sequence);
    push_u32_be(&mut data, width);
    push_u32_be(&mut data, height);
    push_u32_be(&mut data, 0); // x offset
    push_u32_be(&mut data, 0); // y offset
    push_u16_be(&mut data, delay_num);
    push_u16_be(&mut data, delay_den);
    data.push(0); // dispose: none
    data.push(0); // blend: source
    data
}

/// Two-frame APNG (2x2 RGBA8) with alpha in both frames.
pub fn apng_animated_bytes() -> Vec<u8> {
    let row_a0 = [255u8, 0, 0, 255, 0, 255, 0, 128];
    let row_a1 = [0u8, 0, 255, 0, 255, 255, 255, 64];
    let frame1 = scanlines(&[&row_a0, &row_a1]);

    let row_b0 = [255u8, 255, 0, 255, 0, 128, 255, 192];
    let row_b1 = [255u8, 0, 255, 32, 128, 128, 128, 255];
    let frame2 = scanlines(&[&row_b0, &row_b1]);

    let mut out = Vec::new();
    out.extend_from_slice(PNG_SIGNATURE);
    push_png_ihdr(&mut out, 2, 2, 8, 6);

    let mut actl = Vec::new();
    push_u32_be(&mut actl, 2); // number of frames
    push_u32_be(&mut actl, 0); // infinite plays
    push_png_chunk(&mut out, b"acTL", &actl);

    let fctl1 = apng_fctl(0, 2, 2, 1, 10);
    push_png_chunk(&mut out, b"fcTL", &fctl1);
    let compressed1 = zlib_stored(&frame1);
    push_png_chunk(&mut out, b"IDAT", &compressed1);

    let fctl2 = apng_fctl(1, 2, 2, 2, 10);
    push_png_chunk(&mut out, b"fcTL", &fctl2);

    let mut fdat = Vec::new();
    push_u32_be(&mut fdat, 2); // sequence number for first fdAT
    fdat.extend_from_slice(&zlib_stored(&frame2));
    push_png_chunk(&mut out, b"fdAT", &fdat);

    push_png_chunk(&mut out, b"IEND", &[]);
    out
}

pub fn png_animated_bytes() -> Vec<u8> {
    apng_animated_bytes()
}

pub fn apng_bytes() -> Vec<u8> {
    apng_animated_bytes()
}

/// Solid RGBA8 PNG for resize and batch tests.
pub fn png_solid_rgba_bytes(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    assert!(width >= 1 && height >= 1, "PNG dimensions must be positive");
    assert!(
        width <= 16_384 && height <= 16_384,
        "PNG dimensions exceed the configured bound"
    );
    assert!(
        width as u64 * height as u64 <= 40_000_000,
        "PNG pixel count exceeds the configured bound"
    );

    let row_len = width as usize * 4;
    let mut raw = Vec::with_capacity((row_len + 1) * height as usize);
    for _ in 0..height {
        raw.push(0);
        for _ in 0..width {
            raw.extend_from_slice(&rgba);
        }
    }
    png_single(width, height, 8, 6, &[], &raw)
}

/// PNG whose IHDR declares arbitrary dimensions but whose IDAT is incomplete.
///
/// Useful for exercising pre-allocation dimension checks. Decoding this file
/// as a normal image must fail after the dimension checks have been applied.
pub fn png_declared_dimensions_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(PNG_SIGNATURE);
    push_png_ihdr(&mut out, width, height, 8, 6);
    let idat = zlib_stored(&[]);
    push_png_chunk(&mut out, b"IDAT", &idat);
    push_png_chunk(&mut out, b"IEND", &[]);
    out
}

// ---------------------------------------------------------------------------
// GIF
// ---------------------------------------------------------------------------

fn gif_write_lzw(out: &mut Vec<u8>, indices: &[u8]) {
    // Emit CLEAR before every literal pixel so the code width never grows.
    // With a 2-bit minimum code size, CLEAR=4, EOI=5 and every code is 3 bits.
    let mut codes = Vec::with_capacity(indices.len() * 2 + 1);
    codes.push(4u8);
    for &index in indices {
        codes.push(index);
        codes.push(4u8);
    }
    codes.push(5u8);

    let mut packed = Vec::new();
    let mut accumulator = 0u32;
    let mut bit_count = 0u32;

    for code in codes {
        accumulator |= (code as u32) << bit_count;
        bit_count += 3;
        while bit_count >= 8 {
            packed.push((accumulator & 0xFF) as u8);
            accumulator >>= 8;
            bit_count -= 8;
        }
    }
    if bit_count > 0 {
        packed.push((accumulator & 0xFF) as u8);
    }

    out.push(2); // LZW minimum code size
    for block in packed.chunks(255) {
        out.push(block.len() as u8);
        out.extend_from_slice(block);
    }
    out.push(0); // block terminator
}

fn gif_push_header(out: &mut Vec<u8>, width: u16, height: u16) {
    out.extend_from_slice(b"GIF89a");
    push_u16_le(out, width);
    push_u16_le(out, height);
    // Global color table present, color resolution 7, 4 entries (size field 1).
    out.push(0xF1);
    out.push(0); // background color index
    out.push(0); // pixel aspect ratio
    out.extend_from_slice(&[
        255, 0, 0, // index 0: red
        0, 255, 0, // index 1: green
        0, 0, 255, // index 2: blue (used as transparent index)
        255, 255, 255, // index 3: white
    ]);
}

fn gif_push_netscape_loop(out: &mut Vec<u8>, loop_count: u16) {
    out.extend_from_slice(&[0x21, 0xFF, 0x0B]);
    out.extend_from_slice(b"NETSCAPE2.0");
    out.extend_from_slice(&[0x03, 0x01]);
    push_u16_le(out, loop_count);
    out.push(0);
}

fn gif_push_gce(
    out: &mut Vec<u8>,
    delay_centiseconds: u16,
    transparent_index: Option<u8>,
    disposal: u8,
) {
    out.extend_from_slice(&[0x21, 0xF9, 0x04]);
    let mut packed = (disposal & 0x07) << 2;
    let transparent = if let Some(index) = transparent_index {
        packed |= 0x01;
        index
    } else {
        0
    };
    out.push(packed);
    push_u16_le(out, delay_centiseconds);
    out.push(transparent);
    out.push(0);
}

fn gif_push_frame(out: &mut Vec<u8>, width: u16, height: u16, indices: &[u8]) {
    out.push(0x2C);
    push_u16_le(out, 0); // left
    push_u16_le(out, 0); // top
    push_u16_le(out, width);
    push_u16_le(out, height);
    out.push(0); // no local table, not interlaced
    gif_write_lzw(out, indices);
}

/// Static 2x2 GIF with index 2 marked transparent.
pub fn gif_transparent_bytes() -> Vec<u8> {
    let mut out = Vec::new();
    gif_push_header(&mut out, 2, 2);
    gif_push_gce(&mut out, 0, Some(2), 2);
    gif_push_frame(&mut out, 2, 2, &[0, 1, 2, 3]);
    out.push(0x3B);
    out
}

/// Two-frame animated 2x2 GIF with transparency and different delays.
pub fn gif_animated_bytes() -> Vec<u8> {
    let mut out = Vec::new();
    gif_push_header(&mut out, 2, 2);
    gif_push_netscape_loop(&mut out, 0);

    gif_push_gce(&mut out, 10, Some(2), 2);
    gif_push_frame(&mut out, 2, 2, &[0, 1, 2, 3]);

    gif_push_gce(&mut out, 20, Some(2), 2);
    gif_push_frame(&mut out, 2, 2, &[3, 2, 1, 0]);

    out.push(0x3B);
    out
}

pub fn gif_animation_bytes() -> Vec<u8> {
    gif_animated_bytes()
}

// ---------------------------------------------------------------------------
// image-crate backed fixtures: JPEG, WebP, AVIF
// ---------------------------------------------------------------------------

fn cached_bytes(
    cell: &'static OnceLock<Vec<u8>>,
    produce: impl FnOnce() -> Vec<u8>,
) -> Vec<u8> {
    cell.get_or_init(produce).clone()
}

fn encode_dynamic(image: DynamicImage, format: ImageFormat) -> Vec<u8> {
    let label = format!("{format:?}");
    let mut cursor = Cursor::new(Vec::new());
    image
        .write_to(&mut cursor, format)
        .unwrap_or_else(|error| panic!("failed to encode {label} fixture: {error}"));
    cursor.into_inner()
}

fn rgba_sample_image() -> RgbaImage {
    RgbaImage::from_raw(
        2,
        2,
        vec![
            255, 0, 0, 255, //
            0, 255, 0, 128, //
            0, 0, 255, 0, //
            255, 255, 255, 64,
        ],
    )
    .expect("RGBA sample pixel count must match dimensions")
}

fn rgb_sample_image() -> RgbImage {
    RgbImage::from_raw(
        2,
        2,
        vec![
            255, 0, 0, //
            0, 255, 0, //
            0, 0, 255, //
            255, 255, 255,
        ],
    )
    .expect("RGB sample pixel count must match dimensions")
}

fn gray_sample_image() -> GrayImage {
    GrayImage::from_raw(2, 2, vec![0, 64, 128, 255])
        .expect("gray sample pixel count must match dimensions")
}

pub fn jpeg_rgb8_bytes() -> Vec<u8> {
    static CACHE: OnceLock<Vec<u8>> = OnceLock::new();
    cached_bytes(&CACHE, || {
        encode_dynamic(
            DynamicImage::ImageRgb8(rgb_sample_image()),
            ImageFormat::Jpeg,
        )
    })
}

pub fn jpeg_gray8_bytes() -> Vec<u8> {
    static CACHE: OnceLock<Vec<u8>> = OnceLock::new();
    cached_bytes(&CACHE, || {
        encode_dynamic(
            DynamicImage::ImageLuma8(gray_sample_image()),
            ImageFormat::Jpeg,
        )
    })
}

pub fn jpeg_bytes() -> Vec<u8> {
    jpeg_rgb8_bytes()
}

/// Static lossless WebP with alpha.
pub fn webp_rgba8_bytes() -> Vec<u8> {
    static CACHE: OnceLock<Vec<u8>> = OnceLock::new();
    cached_bytes(&CACHE, || {
        encode_dynamic(
            DynamicImage::ImageRgba8(rgba_sample_image()),
            ImageFormat::WebP,
        )
    })
}

pub fn webp_alpha_bytes() -> Vec<u8> {
    webp_rgba8_bytes()
}

pub fn webp_rgb8_bytes() -> Vec<u8> {
    static CACHE: OnceLock<Vec<u8>> = OnceLock::new();
    cached_bytes(&CACHE, || {
        encode_dynamic(
            DynamicImage::ImageRgb8(rgb_sample_image()),
            ImageFormat::WebP,
        )
    })
}

fn riff_push_chunk(out: &mut Vec<u8>, fourcc: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(fourcc);
    push_u32_le(out, payload.len() as u32);
    out.extend_from_slice(payload);
    if payload.len() % 2 != 0 {
        out.push(0);
    }
}

fn extract_webp_frame_chunks(webp: &[u8]) -> Vec<u8> {
    assert!(
        webp.len() >= 12
            && &webp[0..4] == &b"RIFF"[..]
            && &webp[8..12] == &b"WEBP"[..],
        "encoded WebP fixture has an unexpected RIFF header"
    );

    let mut result = Vec::new();
    let mut position = 12usize;
    while position + 8 <= webp.len() {
        let fourcc = &webp[position..position + 4];
        let size = u32::from_le_bytes([
            webp[position + 4],
            webp[position + 5],
            webp[position + 6],
            webp[position + 7],
        ]) as usize;
        let padded_size = size + (size & 1);
        let end = position + 8 + padded_size;
        assert!(end <= webp.len(), "truncated WebP chunk in generated fixture");

        if fourcc == &b"ALPH"[..] || fourcc == &b"VP8 "[..] || fourcc == &b"VP8L"[..] {
            result.extend_from_slice(&webp[position..end]);
        }
        position = end;
    }

    assert!(
        !result.is_empty(),
        "WebP encoder produced no VP8/VP8L payload"
    );
    result
}

fn build_animated_webp() -> Vec<u8> {
    let frame1_source = webp_rgba8_bytes();
    let frame1 = extract_webp_frame_chunks(&frame1_source);

    let alt_image = RgbaImage::from_raw(
        2,
        2,
        vec![
            255, 255, 0, 255, //
            0, 128, 255, 128, //
            255, 0, 255, 64, //
            128, 128, 128, 255,
        ],
    )
    .expect("alternate RGBA frame pixel count must match dimensions");
    let frame2_source = encode_dynamic(
        DynamicImage::ImageRgba8(alt_image),
        ImageFormat::WebP,
    );
    let frame2 = extract_webp_frame_chunks(&frame2_source);

    let width = 2u32;
    let height = 2u32;

    let mut body = Vec::new();
    body.extend_from_slice(b"WEBP");

    // VP8X: animation flag (0x02) + alpha flag (0x10).
    let mut vp8x = Vec::with_capacity(10);
    vp8x.push(0x02 | 0x10);
    vp8x.extend_from_slice(&[0, 0, 0]);
    push_u24_le(&mut vp8x, width - 1);
    push_u24_le(&mut vp8x, height - 1);
    riff_push_chunk(&mut body, b"VP8X", &vp8x);

    // ANIM: transparent/black background and infinite loop.
    let anim = [0u8, 0, 0, 0, 0, 0];
    riff_push_chunk(&mut body, b"ANIM", &anim);

    for (frame_chunks, duration_ms) in [(&frame1, 100u32), (&frame2, 200u32)] {
        let mut anmf = Vec::new();
        push_u24_le(&mut anmf, 0); // frame x / 2
        push_u24_le(&mut anmf, 0); // frame y / 2
        push_u24_le(&mut anmf, width - 1);
        push_u24_le(&mut anmf, height - 1);
        push_u24_le(&mut anmf, duration_ms);
        anmf.push(0); // flags: no special dispose/blend bits
        anmf.extend_from_slice(frame_chunks);
        riff_push_chunk(&mut body, b"ANMF", &anmf);
    }

    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    push_u32_le(&mut out, body.len() as u32);
    out.extend_from_slice(&body);
    out
}

/// Two-frame animated WebP with alpha.
pub fn webp_animated_bytes() -> Vec<u8> {
    static CACHE: OnceLock<Vec<u8>> = OnceLock::new();
    cached_bytes(&CACHE, build_animated_webp)
}

pub fn webp_animation_bytes() -> Vec<u8> {
    webp_animated_bytes()
}

pub fn avif_rgba8_bytes() -> Vec<u8> {
    static CACHE: OnceLock<Vec<u8>> = OnceLock::new();
    cached_bytes(&CACHE, || {
        encode_dynamic(
            DynamicImage::ImageRgba8(rgba_sample_image()),
            ImageFormat::Avif,
        )
    })
}

pub fn avif_rgb8_bytes() -> Vec<u8> {
    static CACHE: OnceLock<Vec<u8>> = OnceLock::new();
    cached_bytes(&CACHE, || {
        encode_dynamic(
            DynamicImage::ImageRgb8(rgb_sample_image()),
            ImageFormat::Avif,
        )
    })
}

// ---------------------------------------------------------------------------
// BMP
// ---------------------------------------------------------------------------

/// 2x2 24-bit uncompressed BMP.
pub fn bmp_rgb8_bytes() -> Vec<u8> {
    let width = 2u32;
    let height = 2u32;
    let row_stride = ((width * 3 + 3) / 4 * 4) as usize;

    // Stored bottom-up. Pixel order is BGR with row padding.
    let bottom_row = [
        255u8, 0, 0, // blue
        255, 255, 255, // white
        0, 0, // padding
    ];
    let top_row = [
        0u8, 0, 255, // red
        0, 255, 0, // green
        0, 0, // padding
    ];

    let pixel_data_len = row_stride * height as usize;
    let file_size = 14u32 + 40u32 + pixel_data_len as u32;

    let mut out = Vec::new();
    out.extend_from_slice(b"BM");
    push_u32_le(&mut out, file_size);
    out.extend_from_slice(&[0, 0, 0, 0]);
    push_u32_le(&mut out, 54); // pixel data offset

    // BITMAPINFOHEADER
    push_u32_le(&mut out, 40);
    push_u32_le(&mut out, width);
    push_u32_le(&mut out, height);
    push_u16_le(&mut out, 1); // planes
    push_u16_le(&mut out, 24); // bits per pixel
    push_u32_le(&mut out, 0); // BI_RGB
    push_u32_le(&mut out, pixel_data_len as u32);
    push_u32_le(&mut out, 2835); // x pixels per metre
    push_u32_le(&mut out, 2835); // y pixels per metre
    push_u32_le(&mut out, 0); // colors used
    push_u32_le(&mut out, 0); // important colors

    out.extend_from_slice(&bottom_row);
    out.extend_from_slice(&top_row);
    out
}

pub fn bmp_bytes() -> Vec<u8> {
    bmp_rgb8_bytes()
}

// ---------------------------------------------------------------------------
// TIFF (single-page and multi-page, several sample layouts)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct TiffPageSpec {
    width: u32,
    height: u32,
    samples_per_pixel: u16,
    bits_per_sample: Vec<u16>,
    photometric: u16,
    extra_samples: Option<u16>,
    pixels: Vec<u8>,
}

#[derive(Clone, Debug)]
struct TiffEntry {
    tag: u16,
    field_type: u16,
    count: u32,
    value: [u8; 4],
}

fn tiff_short(tag: u16, value: u16) -> TiffEntry {
    TiffEntry {
        tag,
        field_type: 3,
        count: 1,
        value: [value as u8, (value >> 8) as u8, 0, 0],
    }
}

fn tiff_long(tag: u16, value: u32) -> TiffEntry {
    TiffEntry {
        tag,
        field_type: 4,
        count: 1,
        value: value.to_le_bytes(),
    }
}

fn build_tiff(pages: &[TiffPageSpec]) -> Vec<u8> {
    assert!(!pages.is_empty(), "TIFF fixture requires at least one page");

    let mut out = Vec::new();
    out.extend_from_slice(b"II");
    push_u16_le(&mut out, 42);
    // The classic TIFF header is eight bytes; the first IFD begins right after it.
    let first_ifd_offset = 8u32;
    push_u32_le(&mut out, first_ifd_offset);

    let mut previous_next_pointer: Option<usize> = None;

    for page in pages {
        let mut entries = Vec::new();
        entries.push(tiff_long(256, page.width));
        entries.push(tiff_long(257, page.height));

        if page.bits_per_sample.len() <= 2 {
            let mut value = [0u8; 4];
            for (index, bits) in page.bits_per_sample.iter().enumerate() {
                value[index * 2] = *bits as u8;
                value[index * 2 + 1] = (*bits >> 8) as u8;
            }
            entries.push(TiffEntry {
                tag: 258,
                field_type: 3,
                count: page.bits_per_sample.len() as u32,
                value,
            });
        } else {
            entries.push(TiffEntry {
                tag: 258,
                field_type: 3,
                count: page.bits_per_sample.len() as u32,
                value: [0; 4],
            });
        }

        entries.push(tiff_short(259, 1)); // no compression
        entries.push(tiff_short(262, page.photometric));
        entries.push(tiff_long(273, 0)); // StripOffsets, patched below
        entries.push(tiff_short(277, page.samples_per_pixel));
        entries.push(tiff_long(278, page.height)); // RowsPerStrip
        entries.push(tiff_long(279, page.pixels.len() as u32));
        entries.push(tiff_short(284, 1)); // chunky planar configuration

        if let Some(extra) = page.extra_samples {
            entries.push(tiff_short(338, extra));
        }

        entries.sort_by_key(|entry| entry.tag);

        let entry_count = entries.len();
        let ifd_start = out.len();
        let after_ifd = ifd_start + 2 + entry_count * 12 + 4;

        let mut external_cursor = after_ifd;
        let bits_offset = if page.bits_per_sample.len() > 2 {
            let offset = external_cursor;
            external_cursor += page.bits_per_sample.len() * 2;
            Some(offset)
        } else {
            None
        };

        if external_cursor % 2 != 0 {
            external_cursor += 1;
        }
        let pixel_offset = external_cursor;

        if let Some(offset) = bits_offset {
            for entry in &mut entries {
                if entry.tag == 258 {
                    entry.value = (offset as u32).to_le_bytes();
                }
            }
        }
        for entry in &mut entries {
            if entry.tag == 273 {
                entry.value = (pixel_offset as u32).to_le_bytes();
            }
        }

        if let Some(pointer_position) = previous_next_pointer {
            out[pointer_position..pointer_position + 4]
                .copy_from_slice(&(ifd_start as u32).to_le_bytes());
        }

        push_u16_le(&mut out, entry_count as u16);
        for entry in &entries {
            push_u16_le(&mut out, entry.tag);
            push_u16_le(&mut out, entry.field_type);
            push_u32_le(&mut out, entry.count);
            out.extend_from_slice(&entry.value);
        }

        let next_pointer_position = out.len();
        push_u32_le(&mut out, 0);
        previous_next_pointer = Some(next_pointer_position);

        if let Some(offset) = bits_offset {
            while out.len() < offset {
                out.push(0);
            }
            for bits in &page.bits_per_sample {
                push_u16_le(&mut out, *bits);
            }
        }

        while out.len() < pixel_offset {
            out.push(0);
        }
        out.extend_from_slice(&page.pixels);

        if out.len() % 2 != 0 {
            out.push(0);
        }
    }

    out
}

fn tiff_rgb8_page() -> TiffPageSpec {
    TiffPageSpec {
        width: 2,
        height: 2,
        samples_per_pixel: 3,
        bits_per_sample: vec![8, 8, 8],
        photometric: 2,
        extra_samples: None,
        pixels: vec![
            255, 0, 0, // red
            0, 255, 0, // green
            0, 0, 255, // blue
            255, 255, 255, // white
        ],
    }
}

fn tiff_rgba8_page() -> TiffPageSpec {
    TiffPageSpec {
        width: 2,
        height: 2,
        samples_per_pixel: 4,
        bits_per_sample: vec![8, 8, 8, 8],
        photometric: 2,
        extra_samples: Some(2), // unassociated alpha
        pixels: vec![
            255, 0, 0, 255, //
            0, 255, 0, 128, //
            0, 0, 255, 0, //
            255, 255, 255, 64,
        ],
    }
}

fn tiff_gray8_page(width: u32, height: u32) -> TiffPageSpec {
    let count = (width * height) as usize;
    let mut pixels = Vec::with_capacity(count);
    for index in 0..count {
        pixels.push(((index * 37) % 256) as u8);
    }
    TiffPageSpec {
        width,
        height,
        samples_per_pixel: 1,
        bits_per_sample: vec![8],
        photometric: 1,
        extra_samples: None,
        pixels,
    }
}

fn tiff_gray16_page() -> TiffPageSpec {
    TiffPageSpec {
        width: 2,
        height: 1,
        samples_per_pixel: 1,
        bits_per_sample: vec![16],
        photometric: 1,
        extra_samples: None,
        // Little-endian 16-bit samples: 0x1234, 0xFFFF.
        pixels: vec![0x34, 0x12, 0xFF, 0xFF],
    }
}

pub fn tiff_rgb8_bytes() -> Vec<u8> {
    build_tiff(&[tiff_rgb8_page()])
}

pub fn tiff_rgba8_bytes() -> Vec<u8> {
    build_tiff(&[tiff_rgba8_page()])
}

pub fn tiff_gray16_bytes() -> Vec<u8> {
    build_tiff(&[tiff_gray16_page()])
}

pub fn tiff_gray8_bytes() -> Vec<u8> {
    build_tiff(&[tiff_gray8_page(2, 2)])
}

/// Two-page TIFF; decoders that take the first page must see the RGB page.
pub fn tiff_multipage_bytes() -> Vec<u8> {
    build_tiff(&[tiff_rgb8_page(), tiff_gray8_page(1, 1)])
}

// ---------------------------------------------------------------------------
// Corrupt / truncated image headers
// ---------------------------------------------------------------------------

pub fn truncated_bytes(valid: &[u8], keep: usize) -> Vec<u8> {
    let keep = keep.min(valid.len());
    valid[..keep].to_vec()
}

pub fn corrupt_png_bytes() -> Vec<u8> {
    let mut bytes = png_rgba8_bytes();
    bytes[0] = 0x00; // break the PNG signature in the header
    bytes.truncate(24);
    bytes
}

pub fn corrupt_jpeg_bytes() -> Vec<u8> {
    // SOI followed by an incomplete APP0/JFIF header and no frame data.
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10]);
    bytes.extend_from_slice(b"JFIF\0");
    bytes.extend_from_slice(&[0x01, 0x01, 0x00]);
    bytes.truncate(14);
    bytes
}

pub fn corrupt_gif_bytes() -> Vec<u8> {
    let mut bytes = b"GIF89a".to_vec();
    bytes.extend_from_slice(&[0x02, 0x00, 0x02, 0x00, 0x00]);
    bytes
}

pub fn corrupt_bmp_bytes() -> Vec<u8> {
    let mut bytes = b"BM".to_vec();
    bytes.extend_from_slice(&[0u8; 12]);
    bytes
}

pub fn corrupt_tiff_bytes() -> Vec<u8> {
    let mut bytes = b"II".to_vec();
    bytes.extend_from_slice(&[42, 0]);
    bytes.extend_from_slice(&8u32.to_le_bytes());
    // No IFD follows the header.
    bytes
}

pub fn corrupt_webp_bytes() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    push_u32_le(&mut bytes, 20);
    bytes.extend_from_slice(b"WEBP");
    bytes.extend_from_slice(b"VP8X");
    push_u32_le(&mut bytes, 10);
    bytes.extend_from_slice(&[0x02, 0, 0, 0, 1, 0, 0, 1, 0, 0]);
    bytes.truncate(bytes.len() - 3);
    bytes
}

pub fn corrupt_avif_bytes() -> Vec<u8> {
    let mut bytes = Vec::new();
    // Valid-looking ftyp box for avif, followed by no meta/mdat boxes.
    bytes.extend_from_slice(&28u32.to_be_bytes());
    bytes.extend_from_slice(b"ftyp");
    bytes.extend_from_slice(b"avif");
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(b"avifmif1miaf");
    bytes.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
    bytes
}

pub fn corrupt_image_bytes(extension: &str) -> Vec<u8> {
    let normalized = extension
        .trim_start_matches('.')
        .to_ascii_lowercase();
    match normalized.as_str() {
        "png" => corrupt_png_bytes(),
        "jpg" | "jpeg" => corrupt_jpeg_bytes(),
        "gif" => corrupt_gif_bytes(),
        "bmp" => corrupt_bmp_bytes(),
        "tif" | "tiff" => corrupt_tiff_bytes(),
        "webp" => corrupt_webp_bytes(),
        "avif" => corrupt_avif_bytes(),
        _ => b"not a supported image fixture".to_vec(),
    }
}

// ---------------------------------------------------------------------------
// Minimal PDF writer used by the page-tree and content fixtures
// ---------------------------------------------------------------------------

struct RawPdfBuilder {
    /// Index zero is a dummy; real objects start at 1.
    objects: Vec<Option<Vec<u8>>>,
}

impl RawPdfBuilder {
    fn new() -> Self {
        Self {
            objects: vec![None],
        }
    }

    fn reserve(&mut self) -> u32 {
        self.objects.push(None);
        (self.objects.len() - 1) as u32
    }

    fn set_str(&mut self, id: u32, body: String) {
        self.objects[id as usize] = Some(body.into_bytes());
    }

    fn set_bytes(&mut self, id: u32, body: Vec<u8>) {
        self.objects[id as usize] = Some(body);
    }

    fn add_stream(&mut self, dictionary_entries: &str, data: &[u8]) -> u32 {
        let id = self.reserve();
        let trimmed = dictionary_entries.trim();
        let dictionary = if trimmed.is_empty() {
            format!("<< /Length {} >>", data.len())
        } else {
            format!("<< {} /Length {} >>", trimmed, data.len())
        };

        let mut body = dictionary.into_bytes();
        body.extend_from_slice(b"\nstream\n");
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        self.set_bytes(id, body);
        id
    }

    fn finish(self, root_id: u32, trailer_entries: &[String]) -> Vec<u8> {
        let object_count = self.objects.len() - 1;
        let mut out = Vec::new();
        out.extend_from_slice(b"%PDF-1.7\n");
        out.extend_from_slice(b"%\xE2\xE3\xCF\xD3\n");

        let mut offsets = vec![0usize; self.objects.len()];

        for id in 1..=object_count {
            let body = self.objects[id]
                .as_ref()
                .unwrap_or_else(|| panic!("PDF object {id} was reserved but never set"));
            offsets[id] = out.len();
            out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }

        let xref_offset = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n", object_count + 1).as_bytes());
        out.extend_from_slice(b"0000000000 65535 f \n");
        for offset in offsets.iter().skip(1) {
            out.extend_from_slice(format!("{:010} 00000 n \n", offset).as_bytes());
        }

        let mut trailer = format!(
            "trailer\n<< /Size {} /Root {} 0 R",
            object_count + 1,
            root_id
        );
        for entry in trailer_entries {
            if !entry.is_empty() {
                trailer.push(' ');
                trailer.push_str(entry);
            }
        }
        trailer.push_str(" >>\n");
        out.extend_from_slice(trailer.as_bytes());

        out.extend_from_slice(format!("startxref\n{xref_offset}\n%%EOF\n").as_bytes());
        out
    }
}

fn pdf_reference_list(ids: &[u32]) -> String {
    ids.iter()
        .map(|id| format!("{id} 0 R"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn pdf_literal(input: &str) -> String {
    let mut out = String::new();
    for character in input.chars() {
        match character {
            '(' | ')' | '\\' => {
                out.push('\\');
                out.push(character);
            }
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn pdf_labeled_impl(label: &str, page_count: usize, declared_count: usize) -> Vec<u8> {
    let mut builder = RawPdfBuilder::new();
    let catalog = builder.reserve();
    let pages = builder.reserve();
    let resources = builder.reserve();
    let font = builder.reserve();

    let mut page_ids = Vec::with_capacity(page_count);
    for _ in 0..page_count {
        page_ids.push(builder.reserve());
    }

    let mut content_ids = Vec::with_capacity(page_count);
    for index in 0..page_count {
        let content = format!(
            "BT /F1 18 Tf 20 100 Td ({} page {}) Tj ET",
            pdf_literal(label),
            index + 1
        );
        content_ids.push(builder.add_stream("", content.as_bytes()));
    }

    let kids = pdf_reference_list(&page_ids);
    builder.set_str(
        pages,
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} /MediaBox [0 0 200 200] /Resources {} 0 R >>",
            kids, declared_count, resources
        ),
    );

    for (index, page_id) in page_ids.iter().enumerate() {
        builder.set_str(
            *page_id,
            format!(
                "<< /Type /Page /Parent {} 0 R /Contents {} 0 R >>",
                pages, content_ids[index]
            ),
        );
    }

    builder.set_str(
        font,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    );
    builder.set_str(
        resources,
        format!("<< /Font << /F1 {} 0 R >> >>", font),
    );
    builder.set_str(
        catalog,
        format!("<< /Type /Catalog /Pages {} 0 R >>", pages),
    );

    builder.finish(catalog, &[])
}

/// Basic valid PDF with `page_count` pages and a distinct text marker per page.
pub fn pdf_labeled_bytes(label: &str, page_count: usize) -> Vec<u8> {
    pdf_labeled_impl(label, page_count, page_count)
}

pub fn pdf_basic_bytes(page_count: usize) -> Vec<u8> {
    pdf_labeled_bytes("basic", page_count)
}

/// Valid PDF whose `/Count` intentionally differs from the actual page count.
pub fn pdf_with_declared_page_count(actual_pages: usize, declared_count: usize) -> Vec<u8> {
    pdf_labeled_impl("mismatch", actual_pages, declared_count)
}

pub fn pdf_page_count_mismatch_bytes() -> Vec<u8> {
    pdf_with_declared_page_count(2, 5)
}

/// Valid document with an empty page tree (`/Kids [] /Count 0`).
pub fn pdf_empty_pages_bytes() -> Vec<u8> {
    pdf_labeled_impl("empty", 0, 0)
}

/// Valid PDF with an arbitrary number of simple pages.
///
/// All pages share one content stream to keep large fixtures compact.
pub fn pdf_many_pages_bytes(page_count: usize) -> Vec<u8> {
    let mut builder = RawPdfBuilder::new();
    let catalog = builder.reserve();
    let pages = builder.reserve();
    let resources = builder.reserve();
    let font = builder.reserve();

    let shared_content = if page_count > 0 {
        Some(builder.add_stream(
            "",
            b"BT /F1 12 Tf 10 10 Td (many pages fixture) Tj ET",
        ))
    } else {
        None
    };

    let mut page_ids = Vec::with_capacity(page_count);
    for _ in 0..page_count {
        page_ids.push(builder.reserve());
    }

    let kids = pdf_reference_list(&page_ids);
    builder.set_str(
        pages,
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} /MediaBox [0 0 200 200] /Resources {} 0 R >>",
            kids, page_count, resources
        ),
    );

    if let Some(content) = shared_content {
        for page_id in &page_ids {
            builder.set_str(
                *page_id,
                format!(
                    "<< /Type /Page /Parent {} 0 R /Contents {} 0 R >>",
                    pages, content
                ),
            );
        }
    }

    builder.set_str(
        font,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    );
    builder.set_str(
        resources,
        format!("<< /Font << /F1 {} 0 R >> >>", font),
    );
    builder.set_str(
        catalog,
        format!("<< /Type /Catalog /Pages {} 0 R >>", pages),
    );

    builder.finish(catalog, &[])
}

/// Pages with explicit page-local rotation values, in Kids order.
pub fn pdf_pages_with_rotations_bytes(rotations: &[i64]) -> Vec<u8> {
    let mut builder = RawPdfBuilder::new();
    let catalog = builder.reserve();
    let pages = builder.reserve();
    let resources = builder.reserve();
    let font = builder.reserve();

    let mut page_ids = Vec::with_capacity(rotations.len());
    for _ in 0..rotations.len() {
        page_ids.push(builder.reserve());
    }

    let mut content_ids = Vec::with_capacity(rotations.len());
    for (index, _) in rotations.iter().enumerate() {
        let content = format!(
            "BT /F1 16 Tf 20 80 Td (rotation page {}) Tj ET",
            index + 1
        );
        content_ids.push(builder.add_stream("", content.as_bytes()));
    }

    let kids = pdf_reference_list(&page_ids);
    builder.set_str(
        pages,
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} /MediaBox [0 0 200 200] /Resources {} 0 R >>",
            kids,
            rotations.len(),
            resources
        ),
    );

    for (index, page_id) in page_ids.iter().enumerate() {
        builder.set_str(
            *page_id,
            format!(
                "<< /Type /Page /Parent {} 0 R /Contents {} 0 R /Rotate {} >>",
                pages, content_ids[index], rotations[index]
            ),
        );
    }

    builder.set_str(
        font,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    );
    builder.set_str(
        resources,
        format!("<< /Font << /F1 {} 0 R >> >>", font),
    );
    builder.set_str(
        catalog,
        format!("<< /Type /Catalog /Pages {} 0 R >>", pages),
    );

    builder.finish(catalog, &[])
}

fn shared_page_content(label: &str) -> String {
    format!(
        "BT /F1 18 Tf 20 60 Td ({}) Tj ET\nq 30 0 0 30 40 130 cm /Im1 Do Q\n",
        pdf_literal(label)
    )
}

/// Nested page tree with inherited attributes, shared resources, page-local
/// overrides, and interactive/action objects that static rewriting must drop.
///
/// Page traversal order is intentionally different from object-number order.
pub fn pdf_shared_resources_bytes() -> Vec<u8> {
    let mut builder = RawPdfBuilder::new();
    let catalog = builder.reserve();
    let root_pages = builder.reserve();
    let branch_pages = builder.reserve();
    let page1 = builder.reserve(); // object 4, second in traversal
    let page2 = builder.reserve(); // object 5, first in traversal
    let page3 = builder.reserve(); // object 6, third in traversal
    let resources = builder.reserve();
    let font = builder.reserve();

    let image_pixels = vec![
        255, 0, 0, //
        0, 255, 0, //
        0, 0, 255, //
        255, 255, 255,
    ];
    let image = builder.add_stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8",
        &image_pixels,
    );

    let content_page2 = builder.add_stream(
        "",
        shared_page_content("first-visible page").as_bytes(),
    );
    let content_page1 = builder.add_stream(
        "",
        shared_page_content("second-visible page").as_bytes(),
    );
    let content_page3 = builder.add_stream(
        "",
        shared_page_content("third-visible page").as_bytes(),
    );

    let annotation = builder.reserve();
    let widget = builder.reserve();
    let outline_root = builder.reserve();
    let outline_item = builder.reserve();
    let action = builder.reserve();
    let filespec = builder.reserve();
    let embedded = builder.add_stream(
        "/Type /EmbeddedFile",
        b"fixture attachment content\n",
    );

    builder.set_str(
        font,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_owned(),
    );
    builder.set_str(
        resources,
        format!(
            "<< /Font << /F1 {} 0 R >> /XObject << /Im1 {} 0 R >> >>",
            font, image
        ),
    );

    // Root inherits MediaBox, CropBox, Rotate, and the shared resource object.
    builder.set_str(
        root_pages,
        format!(
            "<< /Type /Pages /Kids [{} 0 R {} 0 R] /Count 3 \
             /MediaBox [0 0 300 400] /CropBox [10 20 290 380] /Rotate 90 \
             /Resources {} 0 R >>",
            branch_pages, page3, resources
        ),
    );

    // Nested branch overrides rotation and crop box; Resources still inherit.
    builder.set_str(
        branch_pages,
        format!(
            "<< /Type /Pages /Parent {} 0 R /Kids [{} 0 R {} 0 R] /Count 2 \
             /Rotate 180 /CropBox [0 0 200 300] >>",
            root_pages, page2, page1
        ),
    );

    builder.set_str(
        page1,
        format!(
            "<< /Type /Page /Parent {} 0 R /Contents {} 0 R \
             /Rotate 0 /CropBox [5 5 195 295] >>",
            branch_pages, content_page1
        ),
    );

    builder.set_str(
        page2,
        format!(
            "<< /Type /Page /Parent {} 0 R /Contents {} 0 R \
             /Annots [{} 0 R {} 0 R] >>",
            branch_pages, content_page2, annotation, widget
        ),
    );

    builder.set_str(
        page3,
        format!(
            "<< /Type /Page /Parent {} 0 R /Contents {} 0 R >>",
            root_pages, content_page3
        ),
    );

    builder.set_str(
        annotation,
        format!(
            "<< /Type /Annot /Subtype /Text /Rect [5 5 40 40] \
             /Contents (sticky note fixture) /P {} 0 R >>",
            page2
        ),
    );

    builder.set_str(
        widget,
        format!(
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (field1) /V (hello) \
             /Rect [40 40 160 60] /P {} 0 R /F 4 >>",
            page2
        ),
    );

    builder.set_str(
        outline_root,
        format!(
            "<< /Type /Outlines /First {} 0 R /Last {} 0 R /Count 1 >>",
            outline_item, outline_item
        ),
    );
    builder.set_str(
        outline_item,
        format!(
            "<< /Title (Bookmark fixture) /Parent {} 0 R /Dest [{} 0 R /Fit] >>",
            outline_root, page1
        ),
    );

    builder.set_str(
        action,
        "<< /Type /Action /S /JavaScript /JS (app.alert\\(1\\);) >>".to_owned(),
    );

    builder.set_str(
        filespec,
        format!(
            "<< /Type /Filespec /F (embedded.txt) /UF (embedded.txt) \
             /EF << /F {} 0 R >> >>",
            embedded
        ),
    );

    builder.set_str(
        catalog,
        format!(
            "<< /Type /Catalog /Pages {} 0 R \
             /Outlines {} 0 R \
             /OpenAction [{} 0 R /Fit] \
             /AcroForm << /Fields [{} 0 R] /NeedAppearances true >> \
             /Names << /JavaScript << /Names [(init) {} 0 R] >> \
                       /EmbeddedFiles << /Names [(embedded.txt) {} 0 R] >> >> \
             /AA << /WC {} 0 R >> >>",
            root_pages,
            outline_root,
            page1,
            widget,
            action,
            filespec,
            action
        ),
    );

    builder.finish(catalog, &[])
}

pub fn pdf_nested_page_tree_bytes() -> Vec<u8> {
    pdf_shared_resources_bytes()
}

/// Valid two-page PDF with large unfiltered streams plus already-filtered
/// image streams that compression must leave untouched.
pub fn pdf_compressible_bytes() -> Vec<u8> {
    let mut builder = RawPdfBuilder::new();
    let catalog = builder.reserve();
    let pages = builder.reserve();
    let resources = builder.reserve();
    let font = builder.reserve();

    let jpeg = jpeg_rgb8_bytes();
    let jpeg_image = builder.add_stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 2 \
         /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode",
        &jpeg,
    );

    let raw_rgb = vec![
        255, 0, 0, //
        0, 255, 0, //
        0, 0, 255, //
        255, 255, 255,
    ];
    let flate_data = zlib_stored(&raw_rgb);
    let flate_image = builder.add_stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 2 \
         /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode",
        &flate_data,
    );

    let mut content = String::new();
    for _ in 0..6000 {
        content.push_str(
            "0 0 1 rg 10 10 40 40 re f 0 1 0 rg 25 25 12 12 re f\n",
        );
    }
    content.push_str(
        "q 20 0 0 20 30 120 cm /Im1 Do Q\n\
         q 20 0 0 20 70 120 cm /Im2 Do Q\n",
    );
    let content_stream = builder.add_stream("", content.as_bytes());

    let page1 = builder.reserve();
    let page2 = builder.reserve();

    builder.set_str(
        font,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    );
    builder.set_str(
        resources,
        format!(
            "<< /Font << /F1 {} 0 R >> \
               /XObject << /Im1 {} 0 R /Im2 {} 0 R >> >>",
            font, jpeg_image, flate_image
        ),
    );
    builder.set_str(
        pages,
        format!(
            "<< /Type /Pages /Kids [{} 0 R {} 0 R] /Count 2 \
             /MediaBox [0 0 200 200] /Resources {} 0 R >>",
            page1, page2, resources
        ),
    );
    builder.set_str(
        page1,
        format!(
            "<< /Type /Page /Parent {} 0 R /Contents {} 0 R >>",
            pages, content_stream
        ),
    );
    builder.set_str(
        page2,
        format!(
            "<< /Type /Page /Parent {} 0 R /Contents {} 0 R >>",
            pages, content_stream
        ),
    );
    builder.set_str(
        catalog,
        format!("<< /Type /Catalog /Pages {} 0 R >>", pages),
    );

    builder.finish(catalog, &[])
}

/// Page tree with a self-referential `/Pages` node.
pub fn pdf_cyclic_page_tree_bytes() -> Vec<u8> {
    let mut builder = RawPdfBuilder::new();
    let catalog = builder.reserve();
    let pages = builder.reserve();

    builder.set_str(
        pages,
        format!(
            "<< /Type /Pages /Kids [{} 0 R] /Count 1 /MediaBox [0 0 200 200] >>",
            pages
        ),
    );
    builder.set_str(
        catalog,
        format!("<< /Type /Catalog /Pages {} 0 R >>", pages),
    );

    builder.finish(catalog, &[])
}

/// Page tree whose second kid references an object absent from the file.
pub fn pdf_missing_page_object_bytes() -> Vec<u8> {
    let mut builder = RawPdfBuilder::new();
    let catalog = builder.reserve();
    let pages = builder.reserve();
    let valid_page = builder.reserve();

    builder.set_str(
        pages,
        format!(
            "<< /Type /Pages /Kids [{} 0 R 99 0 R] /Count 2 \
             /MediaBox [0 0 200 200] >>",
            valid_page
        ),
    );
    builder.set_str(
        valid_page,
        format!(
            "<< /Type /Page /Parent {} 0 R >>",
            pages
        ),
    );
    builder.set_str(
        catalog,
        format!("<< /Type /Catalog /Pages {} 0 R >>", pages),
    );

    builder.finish(catalog, &[])
}

pub fn pdf_missing_page_reference_bytes() -> Vec<u8> {
    pdf_missing_page_object_bytes()
}

/// Syntactically valid PDF with a trailer `/Encrypt` flag (empty-password form).
///
/// The application must reject this document based on the encryption flag
/// without attempting page extraction or decryption.
pub fn pdf_encrypted_bytes() -> Vec<u8> {
    let mut builder = RawPdfBuilder::new();
    let catalog = builder.reserve();
    let pages = builder.reserve();
    let resources = builder.reserve();
    let font = builder.reserve();
    let page = builder.reserve();
    let content = builder.add_stream(
        "",
        b"BT /F1 12 Tf 20 50 Td (encrypted flag fixture) Tj ET",
    );
    let encrypt = builder.reserve();

    builder.set_str(
        font,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    );
    builder.set_str(
        resources,
        format!("<< /Font << /F1 {} 0 R >> >>", font),
    );
    builder.set_str(
        pages,
        format!(
            "<< /Type /Pages /Kids [{} 0 R] /Count 1 \
             /MediaBox [0 0 200 200] /Resources {} 0 R >>",
            page, resources
        ),
    );
    builder.set_str(
        page,
        format!(
            "<< /Type /Page /Parent {} 0 R /Contents {} 0 R >>",
            pages, content
        ),
    );
    builder.set_str(
        catalog,
        format!("<< /Type /Catalog /Pages {} 0 R >>", pages),
    );

    let o_hex = "00".repeat(32);
    let u_hex = "ff".repeat(32);
    builder.set_str(
        encrypt,
        format!(
            "<< /Filter /Standard /V 1 /R 2 /Length 40 \
             /O <{}> /U <{}> /P -4 >>",
            o_hex, u_hex
        ),
    );

    let file_id = "0123456789abcdef0123456789abcdef";
    let trailer_entries = vec![
        format!("/Encrypt {} 0 R", encrypt),
        format!("/ID [<{0}> <{0}>]", file_id),
    ];
    builder.finish(catalog, &trailer_entries)
}

pub fn pdf_encrypted_empty_password_bytes() -> Vec<u8> {
    pdf_encrypted_bytes()
}

pub fn pdf_truncated_bytes() -> Vec<u8> {
    let full = pdf_basic_bytes(2);
    let cut = full.len() / 2;
    full[..cut].to_vec()
}

pub fn pdf_bad_xref_bytes() -> Vec<u8> {
    let mut bytes = pdf_basic_bytes(1);
    let needle = b"startxref\n";
    if let Some(position) = bytes
        .windows(needle.len())
        .position(|window| window == needle)
    {
        let mut cursor = position + needle.len();
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            bytes[cursor] = b'0';
            cursor += 1;
        }
    }
    bytes
}

pub fn pdf_corrupt_header_bytes() -> Vec<u8> {
    b"%PDF-1.7\nthis is not a valid object stream\n".to_vec()
}

// ---------------------------------------------------------------------------
// Convenience filesystem writers
// ---------------------------------------------------------------------------

/// Writes one fixture below `directory`, creating parent directories as needed.
pub fn write_fixture<P: AsRef<Path>>(
    directory: &Path,
    file_name: P,
    bytes: &[u8],
) -> io::Result<PathBuf> {
    let path = directory.join(file_name.as_ref());
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, bytes)?;
    Ok(path)
}

/// Writes a representative set of image fixtures into `directory`.
pub fn write_image_fixtures(directory: &Path) -> io::Result<()> {
    fs::create_dir_all(directory)?;

    let fixtures: Vec<(&str, Vec<u8>)> = vec![
        ("transparent.png", png_rgba8_bytes()),
        ("rgb.png", png_rgb8_bytes()),
        ("gray1.png", png_gray1_bytes()),
        ("gray2.png", png_gray2_bytes()),
        ("gray4.png", png_gray4_bytes()),
        ("gray8.png", png_gray8_bytes()),
        ("gray16.png", png_gray16_bytes()),
        ("gray-alpha8.png", png_gray_alpha8_bytes()),
        ("gray-alpha16.png", png_gray_alpha16_bytes()),
        ("rgb16.png", png_rgb16_bytes()),
        ("rgba16.png", png_rgba16_bytes()),
        ("palette-transparent.png", png_palette_transparent_bytes()),
        ("animated.png", apng_animated_bytes()),
        ("transparent.gif", gif_transparent_bytes()),
        ("animated.gif", gif_animated_bytes()),
        ("rgb.jpg", jpeg_rgb8_bytes()),
        ("gray.jpg", jpeg_gray8_bytes()),
        ("rgba.webp", webp_rgba8_bytes()),
        ("rgb.webp", webp_rgb8_bytes()),
        ("animated.webp", webp_animated_bytes()),
        ("rgb.bmp", bmp_rgb8_bytes()),
        ("rgb.tif", tiff_rgb8_bytes()),
        ("rgba.tif", tiff_rgba8_bytes()),
        ("gray8.tif", tiff_gray8_bytes()),
        ("gray16.tif", tiff_gray16_bytes()),
        ("multipage.tif", tiff_multipage_bytes()),
        ("rgba.avif", avif_rgba8_bytes()),
        ("corrupt.png", corrupt_png_bytes()),
        ("corrupt.jpg", corrupt_jpeg_bytes()),
        ("corrupt.gif", corrupt_gif_bytes()),
        ("corrupt.bmp", corrupt_bmp_bytes()),
        ("corrupt.tif", corrupt_tiff_bytes()),
        ("corrupt.webp", corrupt_webp_bytes()),
        ("corrupt.avif", corrupt_avif_bytes()),
    ];

    for (name, bytes) in fixtures {
        write_fixture(directory, name, &bytes)?;
    }

    Ok(())
}

/// Writes a representative set of PDF fixtures into `directory`.
pub fn write_pdf_fixtures(directory: &Path) -> io::Result<()> {
    fs::create_dir_all(directory)?;

    let fixtures: Vec<(&str, Vec<u8>)> = vec![
        ("basic-3pages.pdf", pdf_basic_bytes(3)),
        ("merge-a.pdf", pdf_labeled_bytes("merge-a", 2)),
        ("merge-b.pdf", pdf_labeled_bytes("merge-b", 1)),
        ("shared-resources.pdf", pdf_shared_resources_bytes()),
        ("nested-page-tree.pdf", pdf_nested_page_tree_bytes()),
        ("compressible.pdf", pdf_compressible_bytes()),
        ("encrypted.pdf", pdf_encrypted_bytes()),
        ("cyclic-page-tree.pdf", pdf_cyclic_page_tree_bytes()),
        ("page-count-mismatch.pdf", pdf_page_count_mismatch_bytes()),
        ("empty.pdf", pdf_empty_pages_bytes()),
        ("missing-page-object.pdf", pdf_missing_page_object_bytes()),
        ("truncated.pdf", pdf_truncated_bytes()),
        ("bad-xref.pdf", pdf_bad_xref_bytes()),
        ("many-1001-pages.pdf", pdf_many_pages_bytes(1001)),
    ];

    for (name, bytes) in fixtures {
        write_fixture(directory, name, &bytes)?;
    }

    Ok(())
}

/// Writes both image and PDF fixture sets below `root`.
pub fn write_all_fixtures(root: &Path) -> io::Result<()> {
    write_image_fixtures(&root.join("images"))?;
    write_pdf_fixtures(&root.join("pdfs"))?;
    Ok(())
}

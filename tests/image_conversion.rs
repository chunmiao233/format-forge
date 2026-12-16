mod support;

#[path = "support/assets.rs"]
mod assets;

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::Cursor;

use image::imageops::{self, FilterType};
use image::{
    DynamicImage, GenericImageView, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage,
};

use support::{CommandResult, Workspace};

fn run_image(
    workspace: &Workspace,
    input: &str,
    target: &str,
    output: &str,
    extra: &[&str],
) -> CommandResult {
    let mut args = Vec::with_capacity(6 + extra.len());
    args.push(OsString::from("image"));
    args.push(OsString::from(input));
    args.push(OsString::from("--to"));
    args.push(OsString::from(target));
    args.push(OsString::from("-o"));
    args.push(OsString::from(output));
    for value in extra {
        args.push(OsString::from(*value));
    }
    workspace.run(args)
}

fn assert_single_success(result: &CommandResult) {
    result.assert_success();
    result.assert_stdout_empty();
    result.assert_summary(1, 1, 0, 0);

    let lines = result.stderr_lines();
    assert_eq!(
        lines.len(),
        1,
        "expected only the summary line on stderr, got:\n{}",
        result.stderr_lossy()
    );
    assert_eq!(lines[0], "summary total=1 ok=1 skipped=0 failed=0");
}

fn assert_single_failure(result: &CommandResult, code: &str, path: &str) {
    result.assert_exit_code(1);
    result.assert_stdout_empty();
    result.assert_summary(1, 0, 0, 1);

    let lines = result.stderr_lines();
    let expected = format!("FAIL {code} {path}");
    assert_eq!(
        lines.len(),
        2,
        "expected one diagnostic line plus summary, got:\n{}",
        result.stderr_lossy()
    );
    assert_eq!(lines[0], expected.as_str());
}

fn assert_args_error(result: &CommandResult) {
    result.assert_startup_error("ARGS");
    result.assert_stdout_empty();
    result.assert_no_summary();
}

fn encode_png(image: DynamicImage) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    image
        .write_to(&mut cursor, ImageFormat::Png)
        .expect("failed to encode PNG fixture");
    cursor.into_inner()
}

fn decode_bytes(bytes: &[u8], format: ImageFormat, context: &str) -> DynamicImage {
    image::load_from_memory_with_format(bytes, format)
        .unwrap_or_else(|error| panic!("failed to decode {context} as {format:?}: {error}"))
}

fn load_with_format(workspace: &Workspace, relative: &str, format: ImageFormat) -> DynamicImage {
    let bytes = workspace
        .read_bytes(relative)
        .unwrap_or_else(|error| panic!("failed to read {relative}: {error}"));
    decode_bytes(&bytes, format, relative)
}

fn load_png_rgba(workspace: &Workspace, relative: &str) -> RgbaImage {
    load_with_format(workspace, relative, ImageFormat::Png).to_rgba8()
}

fn decode_avif_via_cli(
    workspace: &Workspace,
    avif_relative: &str,
    png_relative: &str,
) -> RgbaImage {
    let result = run_image(workspace, avif_relative, "png", png_relative, &[]);
    assert_single_success(&result);
    load_png_rgba(workspace, png_relative)
}

fn assert_format_magic(format: &str, bytes: &[u8]) {
    match format {
        "png" => assert!(bytes.starts_with(assets::PNG_SIGNATURE), "bad PNG signature"),
        "jpg" | "jpeg" => {
            assert!(
                bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xD8,
                "bad JPEG signature"
            );
        }
        "webp" => {
            assert!(
                bytes.len() >= 12
                    && bytes.starts_with(b"RIFF")
                    && &bytes[8..12] == &b"WEBP"[..],
                "bad WebP signature"
            );
        }
        "gif" => assert!(
            bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
            "bad GIF signature"
        ),
        "bmp" => assert!(bytes.starts_with(b"BM"), "bad BMP signature"),
        "tiff" | "tif" => assert!(
            bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*"),
            "bad TIFF signature"
        ),
        "avif" => assert!(
            bytes.len() >= 12 && &bytes[4..8] == &b"ftyp"[..],
            "bad AVIF/ISOBMFF signature"
        ),
        other => panic!("unknown expected format {other}"),
    }
}

fn noisy_rgb(width: u32, height: u32) -> RgbImage {
    let mut image = RgbImage::new(width, height);
    let mut state = 0x1234_5678u32;

    for pixel in image.pixels_mut() {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let red = (state >> 24) as u8;
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let green = (state >> 24) as u8;
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let blue = (state >> 24) as u8;
        *pixel = Rgb([red, green, blue]);
    }

    image
}

#[test]
fn converts_to_all_seven_canonical_targets() {
    let workspace = Workspace::new();
    workspace
        .write("source.png", assets::png_rgb8_bytes())
        .unwrap();

    let cases = [
        ("png", "out.png", Some(ImageFormat::Png)),
        ("jpg", "out.jpg", Some(ImageFormat::Jpeg)),
        ("webp", "out.webp", Some(ImageFormat::WebP)),
        ("gif", "out.gif", Some(ImageFormat::Gif)),
        ("bmp", "out.bmp", Some(ImageFormat::Bmp)),
        ("tiff", "out.tiff", Some(ImageFormat::Tiff)),
        ("avif", "out.avif", None),
    ];

    for (target, output, format) in cases {
        let result = run_image(&workspace, "source.png", target, output, &[]);
        assert_single_success(&result);

        let bytes = workspace.read_bytes(output).unwrap();
        assert!(!bytes.is_empty(), "{target} output must be non-empty");
        assert_format_magic(target, &bytes);

        match format {
            Some(image_format) => {
                let decoded = decode_bytes(&bytes, image_format, output);
                assert_eq!(decoded.dimensions(), (2, 2), "target {target}");
            }
            None => {
                let decoded = decode_avif_via_cli(
                    &workspace,
                    output,
                    "decoded-from-canonical-avif.png",
                );
                assert_eq!(decoded.dimensions(), (2, 2));
            }
        }
    }
}

#[test]
fn accepts_jpeg_and_tif_aliases_and_case_insensitive_names() {
    let workspace = Workspace::new();
    workspace
        .write("base.png", assets::png_rgb8_bytes())
        .unwrap();

    let alias_cases = [
        ("jpeg", "alias-jpeg.jpeg", ImageFormat::Jpeg),
        ("jpg", "alias-jpg.jpeg", ImageFormat::Jpeg),
        ("tif", "alias-tif.tif", ImageFormat::Tiff),
        ("tiff", "alias-tiff.tif", ImageFormat::Tiff),
    ];

    for (target, output, format) in alias_cases {
        let result = run_image(&workspace, "base.png", target, output, &[]);
        assert_single_success(&result);

        let bytes = workspace.read_bytes(output).unwrap();
        assert_format_magic(target, &bytes);
        let decoded = decode_bytes(&bytes, format, output);
        assert_eq!(decoded.dimensions(), (2, 2), "target {target}");
    }

    workspace
        .write("alias-input.jpeg", assets::jpeg_rgb8_bytes())
        .unwrap();
    let result = run_image(
        &workspace,
        "alias-input.jpeg",
        "png",
        "from-jpeg-input.png",
        &[],
    );
    assert_single_success(&result);
    assert_eq!(
        load_png_rgba(&workspace, "from-jpeg-input.png").dimensions(),
        (2, 2)
    );

    workspace
        .write("alias-input.tif", assets::tiff_rgb8_bytes())
        .unwrap();
    let result = run_image(
        &workspace,
        "alias-input.tif",
        "png",
        "from-tif-input.png",
        &[],
    );
    assert_single_success(&result);
    assert_eq!(
        load_png_rgba(&workspace, "from-tif-input.png").dimensions(),
        (2, 2)
    );

    workspace
        .write("Case.PNG", assets::png_rgb8_bytes())
        .unwrap();
    let result = run_image(
        &workspace,
        "Case.PNG",
        "JPG",
        "Case-Out.JPEG",
        &[],
    );
    assert_single_success(&result);
    let case_bytes = workspace.read_bytes("Case-Out.JPEG").unwrap();
    assert_format_magic("jpeg", &case_bytes);
    let decoded = decode_bytes(&case_bytes, ImageFormat::Jpeg, "Case-Out.JPEG");
    assert_eq!(decoded.dimensions(), (2, 2));
}

#[test]
fn decoder_is_selected_by_input_extension_not_content_sniffing() {
    let workspace = Workspace::new();

    workspace
        .write("png-bytes-as.jpg", assets::png_rgb8_bytes())
        .unwrap();
    let result = run_image(
        &workspace,
        "png-bytes-as.jpg",
        "png",
        "wrong-jpg-output.png",
        &[],
    );
    assert_single_failure(&result, "INVALID_IMAGE", "png-bytes-as.jpg");
    assert!(!workspace.exists("wrong-jpg-output.png"));

    workspace
        .write("jpeg-bytes-as.png", assets::jpeg_rgb8_bytes())
        .unwrap();
    let result = run_image(
        &workspace,
        "jpeg-bytes-as.png",
        "jpg",
        "wrong-png-output.jpg",
        &[],
    );
    assert_single_failure(&result, "INVALID_IMAGE", "jpeg-bytes-as.png");
    assert!(!workspace.exists("wrong-png-output.jpg"));

    workspace
        .write("corrupt.avif", assets::corrupt_avif_bytes())
        .unwrap();
    let result = run_image(&workspace, "corrupt.avif", "png", "corrupt-avif-out.png", &[]);
    assert_single_failure(&result, "INVALID_IMAGE", "corrupt.avif");
    assert!(!workspace.exists("corrupt-avif-out.png"));

    workspace
        .write("plain.png", assets::png_rgb8_bytes())
        .unwrap();
    let result = run_image(
        &workspace,
        "plain.png",
        "png",
        "extension-mismatch.jpg",
        &[],
    );
    assert_args_error(&result);
    assert!(!workspace.exists("extension-mismatch.jpg"));
}

#[test]
fn takes_first_frame_and_first_tiff_page() {
    let workspace = Workspace::new();

    workspace
        .write("animated-apng.png", assets::apng_animated_bytes())
        .unwrap();
    let result = run_image(
        &workspace,
        "animated-apng.png",
        "png",
        "apng-first-frame.png",
        &[],
    );
    assert_single_success(&result);
    let apng = load_png_rgba(&workspace, "apng-first-frame.png");
    assert_eq!(apng.dimensions(), (2, 2));
    assert_eq!(apng.get_pixel(0, 0).0, [255, 0, 0, 255]);
    assert_eq!(apng.get_pixel(1, 0).0, [0, 255, 0, 128]);

    workspace
        .write("animated.gif", assets::gif_animated_bytes())
        .unwrap();
    let result = run_image(
        &workspace,
        "animated.gif",
        "png",
        "gif-first-frame.png",
        &[],
    );
    assert_single_success(&result);
    let gif = load_png_rgba(&workspace, "gif-first-frame.png");
    assert_eq!(gif.dimensions(), (2, 2));
    assert_eq!(gif.get_pixel(0, 0).0, [255, 0, 0, 255]);
    assert_eq!(gif.get_pixel(1, 1).0, [255, 255, 255, 255]);

    workspace
        .write("animated.webp", assets::webp_animated_bytes())
        .unwrap();
    let result = run_image(
        &workspace,
        "animated.webp",
        "png",
        "webp-first-frame.png",
        &[],
    );
    assert_single_success(&result);
    let webp = load_png_rgba(&workspace, "webp-first-frame.png");
    assert_eq!(webp.dimensions(), (2, 2));
    let first_pixel = webp.get_pixel(0, 0).0;
    assert!(
        first_pixel[0] >= 200 && first_pixel[1] <= 60 && first_pixel[2] <= 60,
        "expected red first WebP frame pixel, got {first_pixel:?}"
    );
    assert!(
        webp.get_pixel(1, 1).0[3] < 160,
        "expected first WebP frame alpha, got {:?}",
        webp.get_pixel(1, 1).0
    );

    workspace
        .write("multipage.tiff", assets::tiff_multipage_bytes())
        .unwrap();
    let result = run_image(
        &workspace,
        "multipage.tiff",
        "png",
        "tiff-first-page.png",
        &[],
    );
    assert_single_success(&result);
    let tiff = load_png_rgba(&workspace, "tiff-first-page.png");
    assert_eq!(tiff.dimensions(), (2, 2));
    assert_eq!(tiff.get_pixel(0, 0).0, [255, 0, 0, 255]);
    assert_eq!(tiff.get_pixel(1, 0).0, [0, 255, 0, 255]);
    assert_eq!(tiff.get_pixel(0, 1).0, [0, 0, 255, 255]);
    assert_eq!(tiff.get_pixel(1, 1).0, [255, 255, 255, 255]);
}

#[test]
fn resize_uses_lanczos3_and_never_upscales() {
    let workspace = Workspace::new();

    let source = RgbaImage::from_fn(8, 4, |x, y| {
        Rgba([
            (x * 30) as u8,
            (y * 60) as u8,
            ((x + y) * 17) as u8,
            255,
        ])
    });
    workspace
        .write(
            "resize-source.png",
            encode_png(DynamicImage::ImageRgba8(source.clone())),
        )
        .unwrap();

    let result = run_image(
        &workspace,
        "resize-source.png",
        "png",
        "resized-4x4.png",
        &["--resize", "4x4"],
    );
    assert_single_success(&result);
    let actual = load_png_rgba(&workspace, "resized-4x4.png");
    let expected = imageops::resize(&source, 4, 2, FilterType::Lanczos3);
    assert_eq!(actual.dimensions(), (4, 2));
    assert_eq!(actual.as_raw(), expected.as_raw());

    let result = run_image(
        &workspace,
        "resize-source.png",
        "png",
        "resized-100x3.png",
        &["--resize", "100x3"],
    );
    assert_single_success(&result);
    let actual = load_png_rgba(&workspace, "resized-100x3.png");
    let expected = imageops::resize(&source, 6, 3, FilterType::Lanczos3);
    assert_eq!(actual.dimensions(), (6, 3));
    assert_eq!(actual.as_raw(), expected.as_raw());

    let result = run_image(
        &workspace,
        "resize-source.png",
        "png",
        "not-upscaled.png",
        &["--resize", "100x100"],
    );
    assert_single_success(&result);
    let actual = load_png_rgba(&workspace, "not-upscaled.png");
    assert_eq!(actual.dimensions(), (8, 4));
    assert_eq!(actual.as_raw(), source.as_raw());

    let wide = RgbaImage::from_fn(10, 1, |x, _| Rgba([(x * 20) as u8, 0, 0, 255]));
    workspace
        .write(
            "wide-source.png",
            encode_png(DynamicImage::ImageRgba8(wide.clone())),
        )
        .unwrap();
    let result = run_image(
        &workspace,
        "wide-source.png",
        "png",
        "minimum-edge.png",
        &["--resize", "1x1"],
    );
    assert_single_success(&result);
    let actual = load_png_rgba(&workspace, "minimum-edge.png");
    let expected = imageops::resize(&wide, 1, 1, FilterType::Lanczos3);
    assert_eq!(actual.dimensions(), (1, 1));
    assert_eq!(actual.as_raw(), expected.as_raw());
}

#[test]
fn preserves_alpha_where_required_and_flattens_elsewhere() {
    let workspace = Workspace::new();
    workspace
        .write("alpha-source.png", assets::png_rgba8_bytes())
        .unwrap();

    let expected_alpha = [255u8, 128, 0, 64];
    let preserving_lossless = [
        ("png", "alpha-out.png", ImageFormat::Png),
        ("webp", "alpha-out.webp", ImageFormat::WebP),
        ("tiff", "alpha-out.tiff", ImageFormat::Tiff),
    ];

    for (target, output, format) in preserving_lossless {
        let result = run_image(&workspace, "alpha-source.png", target, output, &[]);
        assert_single_success(&result);

        let image = load_with_format(&workspace, output, format).to_rgba8();
        assert_eq!(image.dimensions(), (2, 2), "target {target}");
        let actual_alpha = [
            image.get_pixel(0, 0).0[3],
            image.get_pixel(1, 0).0[3],
            image.get_pixel(0, 1).0[3],
            image.get_pixel(1, 1).0[3],
        ];
        assert_eq!(actual_alpha, expected_alpha, "target {target}");
    }

    let result = run_image(
        &workspace,
        "alpha-source.png",
        "avif",
        "alpha-out.avif",
        &[],
    );
    assert_single_success(&result);
    let avif_png = decode_avif_via_cli(&workspace, "alpha-out.avif", "alpha-out-decoded.png");
    assert_eq!(avif_png.dimensions(), (2, 2));
    assert!(
        avif_png.get_pixel(0, 0).0[3] >= 128,
        "opaque AVIF pixel lost alpha: {:?}",
        avif_png.get_pixel(0, 0).0
    );
    assert!(
        avif_png.get_pixel(0, 1).0[3] < 128,
        "transparent AVIF pixel became opaque: {:?}",
        avif_png.get_pixel(0, 1).0
    );

    workspace
        .write("fixture-alpha.avif", assets::avif_rgba8_bytes())
        .unwrap();
    let result = run_image(
        &workspace,
        "fixture-alpha.avif",
        "png",
        "fixture-alpha-decoded.png",
        &[],
    );
    assert_single_success(&result);
    let fixture_alpha = load_png_rgba(&workspace, "fixture-alpha-decoded.png");
    assert_eq!(fixture_alpha.dimensions(), (2, 2));
    assert!(fixture_alpha.get_pixel(0, 0).0[3] >= 128);
    assert!(fixture_alpha.get_pixel(0, 1).0[3] < 128);

    workspace
        .write("fixture-rgb.avif", assets::avif_rgb8_bytes())
        .unwrap();
    let result = run_image(
        &workspace,
        "fixture-rgb.avif",
        "png",
        "fixture-rgb-decoded.png",
        &[],
    );
    assert_single_success(&result);
    let fixture_rgb = load_png_rgba(&workspace, "fixture-rgb-decoded.png");
    assert_eq!(fixture_rgb.dimensions(), (2, 2));
    assert!(
        fixture_rgb.pixels().all(|pixel| pixel.0[3] == 255),
        "opaque AVIF input must gain alpha 255"
    );

    let flatten_source = RgbaImage::from_fn(16, 8, |x, _| {
        if x < 8 {
            Rgba([0, 0, 255, 0])
        } else {
            Rgba([0, 255, 0, 255])
        }
    });
    workspace
        .write(
            "flatten-source.png",
            encode_png(DynamicImage::ImageRgba8(flatten_source)),
        )
        .unwrap();

    let result = run_image(
        &workspace,
        "flatten-source.png",
        "bmp",
        "flatten-out.bmp",
        &[],
    );
    assert_single_success(&result);
    let bmp = load_with_format(&workspace, "flatten-out.bmp", ImageFormat::Bmp).to_rgba8();
    assert_eq!(bmp.dimensions(), (16, 8));
    assert_eq!(bmp.get_pixel(3, 4).0, [255, 255, 255, 255]);
    assert_eq!(bmp.get_pixel(12, 4).0, [0, 255, 0, 255]);
    assert!(bmp.pixels().all(|pixel| pixel.0[3] == 255));

    let result = run_image(
        &workspace,
        "flatten-source.png",
        "jpg",
        "flatten-out.jpg",
        &[],
    );
    assert_single_success(&result);
    let jpeg = load_with_format(&workspace, "flatten-out.jpg", ImageFormat::Jpeg).to_rgba8();
    assert_eq!(jpeg.dimensions(), (16, 8));
    let jpeg_white = jpeg.get_pixel(3, 4).0;
    let jpeg_green = jpeg.get_pixel(12, 4).0;
    assert!(
        jpeg_white[0] >= 230 && jpeg_white[1] >= 230 && jpeg_white[2] >= 230,
        "transparent JPEG area was not flattened onto white: {jpeg_white:?}"
    );
    assert!(
        jpeg_green[1] >= 200 && jpeg_green[0] <= 80 && jpeg_green[2] <= 80,
        "opaque JPEG green area changed unexpectedly: {jpeg_green:?}"
    );
    assert!(jpeg.pixels().all(|pixel| pixel.0[3] == 255));

    let result = run_image(
        &workspace,
        "flatten-source.png",
        "gif",
        "flatten-out.gif",
        &[],
    );
    assert_single_success(&result);
    let gif = load_with_format(&workspace, "flatten-out.gif", ImageFormat::Gif).to_rgba8();
    assert_eq!(gif.dimensions(), (16, 8));
    let gif_white = gif.get_pixel(3, 4).0;
    let gif_green = gif.get_pixel(12, 4).0;
    assert!(
        gif_white[0] >= 235 && gif_white[1] >= 235 && gif_white[2] >= 235,
        "transparent GIF area was not flattened onto white: {gif_white:?}"
    );
    assert!(
        gif_green[1] >= 200 && gif_green[0] <= 80 && gif_green[2] <= 80,
        "opaque GIF green area changed unexpectedly: {gif_green:?}"
    );
    assert!(gif.pixels().all(|pixel| pixel.0[3] == 255));

    let semi = RgbaImage::from_pixel(2, 2, Rgba([255, 0, 0, 128]));
    workspace
        .write(
            "semi-transparent.png",
            encode_png(DynamicImage::ImageRgba8(semi)),
        )
        .unwrap();
    let result = run_image(
        &workspace,
        "semi-transparent.png",
        "bmp",
        "semi-transparent.bmp",
        &[],
    );
    assert_single_success(&result);
    let semi_bmp = load_with_format(&workspace, "semi-transparent.bmp", ImageFormat::Bmp).to_rgba8();
    let blended = semi_bmp.get_pixel(0, 0).0;
    assert!(blended[0] >= 250, "red channel changed: {blended:?}");
    assert!(
        (120..=135).contains(&blended[1]),
        "green channel was not blended on white: {blended:?}"
    );
    assert!(
        (120..=135).contains(&blended[2]),
        "blue channel was not blended on white: {blended:?}"
    );
    assert_eq!(blended[3], 255);
}

#[test]
fn gif_output_is_quantized_to_at_most_256_colors() {
    let workspace = Workspace::new();

    let mut source = RgbImage::new(32, 32);
    for y in 0..32 {
        for x in 0..32 {
            source.put_pixel(
                x,
                y,
                Rgb([
                    (x * 8) as u8,
                    (y * 8) as u8,
                    ((x * 13 + y * 29) % 256) as u8,
                ]),
            );
        }
    }

    let source_colors: HashSet<(u8, u8, u8)> =
        source.pixels().map(|pixel| (pixel.0[0], pixel.0[1], pixel.0[2])).collect();
    assert!(
        source_colors.len() > 256,
        "fixture must contain more than 256 distinct colors, got {}",
        source_colors.len()
    );

    workspace
        .write(
            "many-colors.png",
            encode_png(DynamicImage::ImageRgb8(source)),
        )
        .unwrap();

    let result = run_image(
        &workspace,
        "many-colors.png",
        "gif",
        "quantized.gif",
        &[],
    );
    assert_single_success(&result);

    let quantized = load_with_format(&workspace, "quantized.gif", ImageFormat::Gif).to_rgba8();
    assert_eq!(quantized.dimensions(), (32, 32));
    assert!(quantized.pixels().all(|pixel| pixel.0[3] == 255));

    let output_colors: HashSet<(u8, u8, u8)> = quantized
        .pixels()
        .map(|pixel| (pixel.0[0], pixel.0[1], pixel.0[2]))
        .collect();
    assert!(
        !output_colors.is_empty() && output_colors.len() <= 256,
        "GIF must use at most 256 colors, got {}",
        output_colors.len()
    );
}

#[test]
fn jpeg_and_avif_quality_and_defaults_are_applied() {
    let workspace = Workspace::new();
    workspace
        .write(
            "noisy.png",
            encode_png(DynamicImage::ImageRgb8(noisy_rgb(64, 64))),
        )
        .unwrap();

    for (output, extra) in [
        ("jpeg-q1.jpg", &["--quality", "1"][..]),
        ("jpeg-q100.jpg", &["--quality", "100"][..]),
        ("jpeg-default.jpg", &[][..]),
        ("jpeg-q85.jpg", &["--quality", "85"][..]),
    ] {
        let result = run_image(&workspace, "noisy.png", "jpg", output, extra);
        assert_single_success(&result);
    }

    let jpeg_q1 = workspace.read_bytes("jpeg-q1.jpg").unwrap();
    let jpeg_q100 = workspace.read_bytes("jpeg-q100.jpg").unwrap();
    let jpeg_default = workspace.read_bytes("jpeg-default.jpg").unwrap();
    let jpeg_q85 = workspace.read_bytes("jpeg-q85.jpg").unwrap();

    assert_format_magic("jpg", &jpeg_q1);
    assert_format_magic("jpg", &jpeg_q100);
    assert!(
        jpeg_q100.len() > jpeg_q1.len(),
        "JPEG quality 100 ({}) must be larger than quality 1 ({})",
        jpeg_q100.len(),
        jpeg_q1.len()
    );
    assert_eq!(
        jpeg_default, jpeg_q85,
        "JPEG default quality must equal explicit --quality 85"
    );

    for (output, extra) in [
        ("avif-q1.avif", &["--quality", "1"][..]),
        ("avif-q100.avif", &["--quality", "100"][..]),
        ("avif-default.avif", &[][..]),
        ("avif-q70.avif", &["--quality", "70"][..]),
    ] {
        let result = run_image(&workspace, "noisy.png", "avif", output, extra);
        assert_single_success(&result);
    }

    let avif_q1 = workspace.read_bytes("avif-q1.avif").unwrap();
    let avif_q100 = workspace.read_bytes("avif-q100.avif").unwrap();
    let avif_default = workspace.read_bytes("avif-default.avif").unwrap();
    let avif_q70 = workspace.read_bytes("avif-q70.avif").unwrap();

    assert_format_magic("avif", &avif_q1);
    assert_format_magic("avif", &avif_q100);
    assert!(
        avif_q100.len() > avif_q1.len(),
        "AVIF quality 100 ({}) must be larger than quality 1 ({})",
        avif_q100.len(),
        avif_q1.len()
    );
    assert_eq!(
        avif_default, avif_q70,
        "AVIF default quality must equal explicit --quality 70"
    );

    let decoded_default =
        decode_avif_via_cli(&workspace, "avif-default.avif", "avif-default-decoded.png");
    assert_eq!(decoded_default.dimensions(), (64, 64));
}

#[test]
fn rejects_quality_outside_supported_targets_and_invalid_quality_values() {
    let workspace = Workspace::new();
    workspace
        .write("source.png", assets::png_rgb8_bytes())
        .unwrap();

    let invalid_values = ["0", "101", "+50", "50.0", "abc"];
    for (index, value) in invalid_values.into_iter().enumerate() {
        let output = format!("bad-quality-{index}.jpg");
        let result = run_image(
            &workspace,
            "source.png",
            "jpg",
            &output,
            &["--quality", value],
        );
        assert_args_error(&result);
        assert!(!workspace.exists(&output));
    }

    let unsupported_targets = [
        ("png", "bad-q.png"),
        ("webp", "bad-q.webp"),
        ("gif", "bad-q.gif"),
        ("bmp", "bad-q.bmp"),
        ("tiff", "bad-q.tiff"),
    ];
    for (target, output) in unsupported_targets {
        let result = run_image(
            &workspace,
            "source.png",
            target,
            output,
            &["--quality", "50"],
        );
        assert_args_error(&result);
        assert!(!workspace.exists(output));
    }
}

#[test]
fn validates_resize_bounds_and_syntax() {
    let workspace = Workspace::new();
    workspace
        .write("source.png", assets::png_rgb8_bytes())
        .unwrap();

    let invalid_values = [
        "0x1",
        "1x0",
        "16385x1",
        "1x16385",
        "10X10",
        "10",
        "10x",
        "x10",
        "+10x10",
        "10.0x10",
    ];

    for value in invalid_values {
        let result = run_image(
            &workspace,
            "source.png",
            "png",
            "bad-resize.png",
            &["--resize", value],
        );
        assert_args_error(&result);
        assert!(!workspace.exists("bad-resize.png"));
    }

    let result = run_image(
        &workspace,
        "source.png",
        "png",
        "maximum-resize.png",
        &["--resize", "16384x16384"],
    );
    assert_single_success(&result);
    let decoded = load_png_rgba(&workspace, "maximum-resize.png");
    assert_eq!(decoded.dimensions(), (2, 2));
}

#[test]
fn enforces_image_file_size_and_dimension_limits() {
    let workspace = Workspace::new();

    let oversized = workspace.create_file("too-large.png").unwrap();
    oversized
        .set_len(64u64 * 1024 * 1024 + 1)
        .expect("failed to set oversized fixture length");
    drop(oversized);

    let result = run_image(
        &workspace,
        "too-large.png",
        "png",
        "too-large-out.png",
        &[],
    );
    assert_single_failure(&result, "LIMIT", "too-large.png");
    assert!(!workspace.exists("too-large-out.png"));

    let dimension_cases: [(&str, &str, u32, u32); 3] = [
        ("too-wide.png", "too-wide-out.png", 16_385, 1),
        ("too-tall.png", "too-tall-out.png", 1, 16_385),
        ("too-many-pixels.png", "too-many-pixels-out.png", 8_000, 5_001),
    ];

    for (input, output, width, height) in dimension_cases {
        workspace
            .write(
                input,
                assets::png_declared_dimensions_bytes(width, height),
            )
            .unwrap();

        let result = run_image(&workspace, input, "png", output, &[]);
        assert_single_failure(&result, "LIMIT", input);
        assert!(!workspace.exists(output));
    }

    workspace
        .write(
            "edge-width.png",
            assets::png_declared_dimensions_bytes(16_384, 1),
        )
        .unwrap();
    let result = run_image(
        &workspace,
        "edge-width.png",
        "png",
        "edge-width-out.png",
        &[],
    );
    assert_single_failure(&result, "INVALID_IMAGE", "edge-width.png");
    assert!(!workspace.exists("edge-width-out.png"));
}

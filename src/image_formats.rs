use std::fmt;

use image::ImageFormat as ImageCrateFormat;

/// Lower and upper bounds for the `--quality` option.
pub const IMAGE_QUALITY_MIN: u8 = 1;
pub const IMAGE_QUALITY_MAX: u8 = 100;

/// Default JPEG quality when `--quality` is omitted.
pub const DEFAULT_JPEG_QUALITY: u8 = 85;

/// Default AVIF quality when `--quality` is omitted.
pub const DEFAULT_AVIF_QUALITY: u8 = 70;

/// The seven canonical static image formats supported by `format-forge`.
///
/// Canonical output suffixes are `png`, `jpg`, `webp`, `gif`, `bmp`, `tiff`,
/// and `avif`. The accepted aliases `jpeg` and `tif` map to `Jpeg` and `Tiff`
/// respectively.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Webp,
    Gif,
    Bmp,
    Tiff,
    Avif,
}

impl ImageFormat {
    /// All supported canonical image formats, in the order used by the
    /// specification.
    pub const ALL: [Self; 7] = [
        Self::Png,
        Self::Jpeg,
        Self::Webp,
        Self::Gif,
        Self::Bmp,
        Self::Tiff,
        Self::Avif,
    ];

    /// Parses a format name without a leading dot, using ASCII
    /// case-insensitive comparison.
    ///
    /// Canonical names and the aliases `jpeg` and `tif` are accepted.
    #[must_use]
    pub fn from_ascii_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("png") {
            Some(Self::Png)
        } else if name.eq_ignore_ascii_case("jpg") || name.eq_ignore_ascii_case("jpeg") {
            Some(Self::Jpeg)
        } else if name.eq_ignore_ascii_case("webp") {
            Some(Self::Webp)
        } else if name.eq_ignore_ascii_case("gif") {
            Some(Self::Gif)
        } else if name.eq_ignore_ascii_case("bmp") {
            Some(Self::Bmp)
        } else if name.eq_ignore_ascii_case("tiff") || name.eq_ignore_ascii_case("tif") {
            Some(Self::Tiff)
        } else if name.eq_ignore_ascii_case("avif") {
            Some(Self::Avif)
        } else {
            None
        }
    }

    /// Parses the final input extension without its leading dot.
    #[must_use]
    pub fn from_input_extension(extension: &str) -> Option<Self> {
        Self::from_ascii_name(extension)
    }

    /// Parses a `--to` value or a single-file output extension without its
    /// leading dot.
    #[must_use]
    pub fn from_target_name(name: &str) -> Option<Self> {
        Self::from_ascii_name(name)
    }

    /// Returns whether an input extension is supported.
    #[must_use]
    pub fn is_supported_input_extension(extension: &str) -> bool {
        Self::from_input_extension(extension).is_some()
    }

    /// Returns whether this format accepts the given input extension,
    /// including its documented alias where applicable.
    #[must_use]
    pub fn accepts_input_extension(self, extension: &str) -> bool {
        Self::from_input_extension(extension) == Some(self)
    }

    /// Returns whether a single-file output extension denotes this target
    /// format. Aliases `jpeg` and `tif` are accepted here.
    #[must_use]
    pub fn matches_output_extension(self, extension: &str) -> bool {
        Self::from_ascii_name(extension) == Some(self)
    }

    /// Returns the canonical suffix used when constructing batch output names.
    ///
    /// The returned value never contains a leading dot.
    #[must_use]
    pub const fn canonical_suffix(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
            Self::Gif => "gif",
            Self::Bmp => "bmp",
            Self::Tiff => "tiff",
            Self::Avif => "avif",
        }
    }

    /// Alias for [`Self::canonical_suffix`].
    #[must_use]
    pub const fn canonical_name(self) -> &'static str {
        self.canonical_suffix()
    }

    /// Returns all accepted input extensions, with the canonical suffix first.
    #[must_use]
    pub const fn accepted_input_extensions(self) -> &'static [&'static str] {
        match self {
            Self::Png => &["png"],
            Self::Jpeg => &["jpg", "jpeg"],
            Self::Webp => &["webp"],
            Self::Gif => &["gif"],
            Self::Bmp => &["bmp"],
            Self::Tiff => &["tiff", "tif"],
            Self::Avif => &["avif"],
        }
    }

    /// Selects the strict decoder route for this input format.
    ///
    /// AVIF input must use `avif-decode`; it must never fall through to an
    /// `image` crate AVIF decoder. All other formats use the matching
    /// `image` crate decoder selected solely from the input extension.
    #[must_use]
    pub const fn decode_route(self) -> DecodeRoute {
        match self {
            Self::Png => DecodeRoute::ImageCrate(ImageCrateFormat::Png),
            Self::Jpeg => DecodeRoute::ImageCrate(ImageCrateFormat::Jpeg),
            Self::Webp => DecodeRoute::ImageCrate(ImageCrateFormat::WebP),
            Self::Gif => DecodeRoute::ImageCrate(ImageCrateFormat::Gif),
            Self::Bmp => DecodeRoute::ImageCrate(ImageCrateFormat::Bmp),
            Self::Tiff => DecodeRoute::ImageCrate(ImageCrateFormat::Tiff),
            Self::Avif => DecodeRoute::AvifDecode,
        }
    }

    /// Selects the `image` crate format used when encoding this target.
    ///
    /// AVIF encoding uses the `image` crate's `avif` feature. This method is
    /// strictly for encoding and is never used to select an AVIF decoder.
    #[must_use]
    pub const fn encoder_image_crate_format(self) -> ImageCrateFormat {
        match self {
            Self::Png => ImageCrateFormat::Png,
            Self::Jpeg => ImageCrateFormat::Jpeg,
            Self::Webp => ImageCrateFormat::WebP,
            Self::Gif => ImageCrateFormat::Gif,
            Self::Bmp => ImageCrateFormat::Bmp,
            Self::Tiff => ImageCrateFormat::Tiff,
            Self::Avif => ImageCrateFormat::Avif,
        }
    }

    /// Returns whether this target accepts `--quality`.
    ///
    /// Only JPEG and AVIF targets accept the option.
    #[must_use]
    pub const fn accepts_quality(self) -> bool {
        matches!(self, Self::Jpeg | Self::Avif)
    }

    /// Returns the default quality for targets that accept `--quality`.
    #[must_use]
    pub const fn default_quality(self) -> Option<u8> {
        match self {
            Self::Jpeg => Some(DEFAULT_JPEG_QUALITY),
            Self::Avif => Some(DEFAULT_AVIF_QUALITY),
            Self::Png | Self::Webp | Self::Gif | Self::Bmp | Self::Tiff => None,
        }
    }
}

/// The decoder route selected from an image input extension.
///
/// This is deliberately a closed enum so callers cannot fall back to content
/// sniffing or to an unsupported decoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecodeRoute {
    /// Decode with `image` using the specified fixed image format.
    ImageCrate(ImageCrateFormat),
    /// Decode the static primary image with `avif-decode`.
    AvifDecode,
}

/// Maps an input extension directly to the required strict decoder route.
///
/// The extension must not contain a leading dot. Invalid or unsupported
/// extensions return `None`; no content sniffing or alternate decoder is
/// attempted.
#[must_use]
pub fn decode_route_for_input_extension(extension: &str) -> Option<DecodeRoute> {
    ImageFormat::from_input_extension(extension).map(ImageFormat::decode_route)
}

impl fmt::Display for ImageFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.canonical_suffix())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_and_alias_names_are_parsed_case_insensitively() {
        assert_eq!(ImageFormat::from_target_name("PNG"), Some(ImageFormat::Png));
        assert_eq!(ImageFormat::from_target_name("JpEg"), Some(ImageFormat::Jpeg));
        assert_eq!(ImageFormat::from_target_name("JPG"), Some(ImageFormat::Jpeg));
        assert_eq!(ImageFormat::from_target_name("WEBP"), Some(ImageFormat::Webp));
        assert_eq!(ImageFormat::from_target_name("gif"), Some(ImageFormat::Gif));
        assert_eq!(ImageFormat::from_target_name("BMP"), Some(ImageFormat::Bmp));
        assert_eq!(ImageFormat::from_target_name("TIF"), Some(ImageFormat::Tiff));
        assert_eq!(ImageFormat::from_target_name("TIFF"), Some(ImageFormat::Tiff));
        assert_eq!(ImageFormat::from_target_name("AVIF"), Some(ImageFormat::Avif));
    }

    #[test]
    fn invalid_names_and_dotted_extensions_are_rejected() {
        assert_eq!(ImageFormat::from_ascii_name(".jpg"), None);
        assert_eq!(ImageFormat::from_ascii_name("jp"), None);
        assert_eq!(ImageFormat::from_ascii_name("jp2"), None);
        assert_eq!(ImageFormat::from_ascii_name(""), None);
        assert_eq!(ImageFormat::from_ascii_name("jpeg "), None);
    }

    #[test]
    fn canonical_suffixes_are_fixed() {
        assert_eq!(ImageFormat::Png.canonical_suffix(), "png");
        assert_eq!(ImageFormat::Jpeg.canonical_suffix(), "jpg");
        assert_eq!(ImageFormat::Webp.canonical_suffix(), "webp");
        assert_eq!(ImageFormat::Gif.canonical_suffix(), "gif");
        assert_eq!(ImageFormat::Bmp.canonical_suffix(), "bmp");
        assert_eq!(ImageFormat::Tiff.canonical_suffix(), "tiff");
        assert_eq!(ImageFormat::Avif.canonical_suffix(), "avif");
    }

    #[test]
    fn output_extension_matching_accepts_documented_aliases() {
        assert!(ImageFormat::Jpeg.matches_output_extension("jpg"));
        assert!(ImageFormat::Jpeg.matches_output_extension("JPEG"));
        assert!(ImageFormat::Tiff.matches_output_extension("tif"));
        assert!(ImageFormat::Tiff.matches_output_extension("TIFF"));
        assert!(!ImageFormat::Png.matches_output_extension("jpg"));
    }

    #[test]
    fn input_decoder_routes_are_strict() {
        assert_eq!(
            decode_route_for_input_extension("JPG"),
            Some(DecodeRoute::ImageCrate(ImageCrateFormat::Jpeg))
        );
        assert_eq!(
            decode_route_for_input_extension("jpeg"),
            Some(DecodeRoute::ImageCrate(ImageCrateFormat::Jpeg))
        );
        assert_eq!(
            decode_route_for_input_extension("tif"),
            Some(DecodeRoute::ImageCrate(ImageCrateFormat::Tiff))
        );
        assert_eq!(
            decode_route_for_input_extension("webp"),
            Some(DecodeRoute::ImageCrate(ImageCrateFormat::WebP))
        );
        assert_eq!(
            decode_route_for_input_extension("avif"),
            Some(DecodeRoute::AvifDecode)
        );
        assert_eq!(decode_route_for_input_extension("unknown"), None);
    }

    #[test]
    fn avif_encoding_uses_image_crate_avif() {
        assert_eq!(
            ImageFormat::Avif.encoder_image_crate_format(),
            ImageCrateFormat::Avif
        );
        assert_eq!(
            ImageFormat::Jpeg.encoder_image_crate_format(),
            ImageCrateFormat::Jpeg
        );
        assert_eq!(
            ImageFormat::Tiff.encoder_image_crate_format(),
            ImageCrateFormat::Tiff
        );
    }

    #[test]
    fn quality_is_only_available_for_jpeg_and_avif() {
        assert!(ImageFormat::Jpeg.accepts_quality());
        assert_eq!(ImageFormat::Jpeg.default_quality(), Some(85));

        assert!(ImageFormat::Avif.accepts_quality());
        assert_eq!(ImageFormat::Avif.default_quality(), Some(70));

        for format in [
            ImageFormat::Png,
            ImageFormat::Webp,
            ImageFormat::Gif,
            ImageFormat::Bmp,
            ImageFormat::Tiff,
        ] {
            assert!(!format.accepts_quality());
            assert_eq!(format.default_quality(), None);
        }
    }
}

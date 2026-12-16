use std::collections::HashSet;
use std::fmt;

use lopdf::{Dictionary, Document, Object, ObjectId, Stream};

use super::input::ValidatedPdf;
use super::rewrite::{keep_pages, PdfRewriteError};
use crate::error::ReasonCode;

/// Failure while rebuilding or Flate-compressing a static PDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PdfCompressError {
    /// The source object graph or rebuilt page tree is invalid.
    InvalidPdf,
    /// A supported page or object limit was exceeded.
    Limit,
    /// Flate compression or PDF stream serialization failed.
    PdfWrite,
}

impl PdfCompressError {
    /// Returns the required per-item protocol reason code.
    #[must_use]
    pub const fn reason_code(self) -> ReasonCode {
        match self {
            Self::InvalidPdf => ReasonCode::InvalidPdf,
            Self::Limit => ReasonCode::Limit,
            Self::PdfWrite => ReasonCode::PdfWrite,
        }
    }
}

impl fmt::Display for PdfCompressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidPdf => "the PDF page tree or object graph is invalid",
            Self::Limit => "the PDF exceeds a supported page or object limit",
            Self::PdfWrite => "failed to Flate-compress or rebuild PDF streams",
        })
    }
}

impl std::error::Error for PdfCompressError {}

impl From<PdfRewriteError> for PdfCompressError {
    fn from(error: PdfRewriteError) -> Self {
        match error {
            PdfRewriteError::InvalidPdf => Self::InvalidPdf,
            PdfRewriteError::Limit => Self::Limit,
        }
    }
}

/// Compresses all selected pages from a validated PDF into a new static PDF.
///
/// The pages are first rebuilt in the supplied order with inherited page
/// attributes resolved. Only streams that have no filter (and no stale decode
/// parameters) are passed to lopdf's Flate compressor. Already filtered
/// streams, including encoded images, are left byte-for-byte intact.
#[must_use = "the compressed PDF document must be written or otherwise used"]
pub fn compress_validated_pdf(
    input: &ValidatedPdf,
) -> Result<Document, PdfCompressError> {
    compress_document(input.document(), input.page_ids())
}

/// Rebuilds the selected source pages as static pages and Flate-compresses
/// eligible unfiltered streams.
///
/// Page order, page count, and effective rotation are captured immediately
/// after the static rewrite and checked again after stream compression.
pub fn compress_document(
    source: &Document,
    ordered_pages: &[ObjectId],
) -> Result<Document, PdfCompressError> {
    let mut output = keep_pages(source, ordered_pages)?;
    let before = PageLayout::inspect(&output)?;

    compress_unfiltered_streams(&mut output)?;

    let after = PageLayout::inspect(&output)?;
    if before != after {
        return Err(PdfCompressError::InvalidPdf);
    }

    Ok(output)
}

fn compress_unfiltered_streams(
    document: &mut Document,
) -> Result<(), PdfCompressError> {
    for object in document.objects.values_mut() {
        let Object::Stream(stream) = object else {
            continue;
        };

        if !is_compressible_unfiltered_stream(stream) {
            continue;
        }

        stream
            .compress()
            .map_err(|_| PdfCompressError::PdfWrite)?;
    }

    Ok(())
}

fn is_compressible_unfiltered_stream(stream: &Stream) -> bool {
    !has_dictionary_key(&stream.dict, b"Filter")
        && !has_dictionary_key(&stream.dict, b"DecodeParms")
        && !has_dictionary_key(&stream.dict, b"FFilter")
        && !has_dictionary_key(&stream.dict, b"FDecodeParms")
}

fn has_dictionary_key(dictionary: &Dictionary, key: &[u8]) -> bool {
    dictionary.get(key).is_ok()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PageLayout {
    catalog_id: ObjectId,
    pages_id: ObjectId,
    pages: Vec<PageLayoutEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PageLayoutEntry {
    page_id: ObjectId,
    rotation: i64,
}

impl PageLayout {
    fn inspect(document: &Document) -> Result<Self, PdfCompressError> {
        let catalog_id = match document.trailer.get(b"Root") {
            Ok(Object::Reference(id)) => *id,
            _ => return Err(PdfCompressError::InvalidPdf),
        };

        let catalog = object_dictionary(document, catalog_id)?;
        if !dictionary_type_is(catalog, b"Catalog") {
            return Err(PdfCompressError::InvalidPdf);
        }

        let pages_id = match catalog.get(b"Pages") {
            Ok(Object::Reference(id)) => *id,
            _ => return Err(PdfCompressError::InvalidPdf),
        };

        let pages = object_dictionary(document, pages_id)?;
        if !dictionary_type_is(pages, b"Pages") {
            return Err(PdfCompressError::InvalidPdf);
        }

        let declared_count = match pages.get(b"Count") {
            Ok(Object::Integer(value)) if *value >= 0 => *value,
            _ => return Err(PdfCompressError::InvalidPdf),
        };

        let kids = match pages.get(b"Kids") {
            Ok(Object::Array(items)) => items,
            _ => return Err(PdfCompressError::InvalidPdf),
        };

        let actual_count =
            i64::try_from(kids.len()).map_err(|_| PdfCompressError::Limit)?;
        if actual_count == 0 || actual_count != declared_count {
            return Err(PdfCompressError::InvalidPdf);
        }

        let mut entries = Vec::with_capacity(kids.len());
        let mut seen_pages = HashSet::with_capacity(kids.len());

        for kid in kids {
            let page_id = match kid {
                Object::Reference(id) => *id,
                _ => return Err(PdfCompressError::InvalidPdf),
            };

            if !seen_pages.insert(page_id) {
                return Err(PdfCompressError::InvalidPdf);
            }

            let page = object_dictionary(document, page_id)?;
            if !dictionary_type_is(page, b"Page") {
                return Err(PdfCompressError::InvalidPdf);
            }

            match page.get(b"Parent") {
                Ok(Object::Reference(parent_id))
                    if *parent_id == pages_id => {}
                _ => return Err(PdfCompressError::InvalidPdf),
            }

            let rotation = match page.get(b"Rotate") {
                Ok(Object::Integer(value)) => *value,
                _ => return Err(PdfCompressError::InvalidPdf),
            };

            if !(0..360).contains(&rotation)
                || rotation.rem_euclid(90) != 0
            {
                return Err(PdfCompressError::InvalidPdf);
            }

            entries.push(PageLayoutEntry {
                page_id,
                rotation,
            });
        }

        Ok(Self {
            catalog_id,
            pages_id,
            pages: entries,
        })
    }
}

fn object_dictionary(
    document: &Document,
    id: ObjectId,
) -> Result<&Dictionary, PdfCompressError> {
    match document
        .get_object(id)
        .map_err(|_| PdfCompressError::InvalidPdf)?
    {
        Object::Dictionary(dictionary) => Ok(dictionary),
        _ => Err(PdfCompressError::InvalidPdf),
    }
}

fn dictionary_type_is(dictionary: &Dictionary, expected: &[u8]) -> bool {
    match dictionary.get(b"Type") {
        Ok(Object::Name(name)) => name.as_slice() == expected,
        _ => false,
    }
}

use std::collections::HashSet;
use std::fmt;
use std::path::Path;

use lopdf::{Dictionary, Document, Object, ObjectId, Stream};

use crate::error::ReasonCode;
use crate::pdf::input::{ValidatedPdf, MAX_PAGES_PER_ITEM};

/// A post-write PDF verification failure.
///
/// The protocol maps every re-open or verification failure to `INVALID_PDF`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PdfVerifyError {
    InvalidPdf,
}

impl PdfVerifyError {
    /// Returns the protocol reason code for this failure.
    #[must_use]
    pub const fn reason_code(self) -> ReasonCode {
        ReasonCode::InvalidPdf
    }
}

impl fmt::Display for PdfVerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the written PDF could not be re-opened or failed verification")
    }
}

impl std::error::Error for PdfVerifyError {}

impl From<lopdf::Error> for PdfVerifyError {
    fn from(_: lopdf::Error) -> Self {
        Self::InvalidPdf
    }
}

impl From<std::io::Error> for PdfVerifyError {
    fn from(_: std::io::Error) -> Self {
        Self::InvalidPdf
    }
}

/// Canonicalized PDF rectangle coordinates.
///
/// Numeric values are stored as canonical `f64` bit patterns so that integer
/// and real PDF numbers with the same numerical value compare identically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct CanonicalBox {
    coordinates: [u64; 4],
}

/// A comparable snapshot of one page in Catalog Kids order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageSnapshot {
    object_id: ObjectId,
    rotation_deg: u16,
    media_box: CanonicalBox,
    crop_box: CanonicalBox,
    resources_present: bool,
    resources_shape: u64,
    content_stream_count: u32,
    content_digest: u64,
}

impl PageSnapshot {
    /// Returns the page object identifier.
    #[must_use]
    pub const fn object_id(&self) -> ObjectId {
        self.object_id
    }

    /// Returns the effective clockwise rotation in degrees, normalized to
    /// `0`, `90`, `180`, or `270`.
    #[must_use]
    pub const fn effective_rotation(&self) -> u16 {
        self.rotation_deg
    }

    /// Returns the number of content streams attached to the page.
    #[must_use]
    pub const fn content_stream_count(&self) -> u32 {
        self.content_stream_count
    }
}

/// Expected page data accepted by [`verify_written_pdf`].
pub trait ExpectedPdfPages {
    /// Returns the expected pages in output order.
    fn expected_pages(&self) -> Result<Vec<PageSnapshot>, PdfVerifyError>;
}

impl ExpectedPdfPages for Document {
    fn expected_pages(&self) -> Result<Vec<PageSnapshot>, PdfVerifyError> {
        snapshot_pages(self)
    }
}

impl ExpectedPdfPages for ValidatedPdf {
    fn expected_pages(&self) -> Result<Vec<PageSnapshot>, PdfVerifyError> {
        snapshot_pages(self.document())
    }
}

impl ExpectedPdfPages for [PageSnapshot] {
    fn expected_pages(&self) -> Result<Vec<PageSnapshot>, PdfVerifyError> {
        Ok(self.to_vec())
    }
}

impl ExpectedPdfPages for Vec<PageSnapshot> {
    fn expected_pages(&self) -> Result<Vec<PageSnapshot>, PdfVerifyError> {
        Ok(self.clone())
    }
}

/// Re-opens a written PDF and verifies its page order, page count, effective
/// rotations, and basic page data against the expected document pages.
///
/// Every read or verification failure is reported as `INVALID_PDF`.
pub fn verify_written_pdf<P, T>(
    path: P,
    expected: &T,
) -> Result<(), PdfVerifyError>
where
    P: AsRef<Path>,
    T: ExpectedPdfPages + ?Sized,
{
    let expected_pages = expected.expected_pages()?;
    let actual_pages = verify_pdf_file(path)?;
    compare_snapshots(&expected_pages, &actual_pages)
}

/// Re-opens a written PDF and verifies it against already captured page
/// snapshots.
pub fn verify_written_pdf_against_snapshots<P: AsRef<Path>>(
    path: P,
    expected_pages: &[PageSnapshot],
) -> Result<(), PdfVerifyError> {
    verify_written_pdf(path, expected_pages)
}

/// Re-opens a PDF file, validates its static page structure, and returns its
/// page snapshots in Catalog Kids order.
pub fn verify_pdf_file<P: AsRef<Path>>(
    path: P,
) -> Result<Vec<PageSnapshot>, PdfVerifyError> {
    let document = Document::load(path.as_ref())?;
    snapshot_pages(&document)
}

/// Validates an in-memory document and captures all page snapshots in Catalog
/// Kids order.
pub fn snapshot_pages(
    document: &Document,
) -> Result<Vec<PageSnapshot>, PdfVerifyError> {
    if document.trailer.get(b"Encrypt").is_ok() {
        return Err(PdfVerifyError::InvalidPdf);
    }

    let ordered_pages = ordered_page_ids(document)?;
    if ordered_pages.is_empty() || ordered_pages.len() > MAX_PAGES_PER_ITEM {
        return Err(PdfVerifyError::InvalidPdf);
    }

    let mut snapshots = Vec::with_capacity(ordered_pages.len());
    for page_id in ordered_pages {
        snapshots.push(snapshot_page(document, page_id)?);
    }

    Ok(snapshots)
}

fn compare_snapshots(
    expected: &[PageSnapshot],
    actual: &[PageSnapshot],
) -> Result<(), PdfVerifyError> {
    if expected.len() != actual.len() {
        return Err(PdfVerifyError::InvalidPdf);
    }

    for (expected_page, actual_page) in expected.iter().zip(actual.iter()) {
        if expected_page != actual_page {
            return Err(PdfVerifyError::InvalidPdf);
        }
    }

    Ok(())
}

fn snapshot_page(
    document: &Document,
    page_id: ObjectId,
) -> Result<PageSnapshot, PdfVerifyError> {
    let page_dictionary = dictionary_by_id(document, page_id)?;

    match page_tree_node_kind(document, page_dictionary)? {
        PageNodeKind::Page => {}
        PageNodeKind::Pages => return Err(PdfVerifyError::InvalidPdf),
    }

    let rotation_deg = effective_rotation(document, page_id)?;

    let media_box_object = inherited_object(document, page_id, b"MediaBox")?
        .ok_or(PdfVerifyError::InvalidPdf)?;
    let media_box = parse_box(document, media_box_object)?;

    let crop_box = match inherited_object(document, page_id, b"CropBox")? {
        Some(crop_box_object) => parse_box(document, crop_box_object)?,
        None => media_box,
    };

    let (resources_present, resources_shape) =
        effective_resources(document, page_id)?;

    let (content_stream_count, content_digest) =
        content_summary(document, page_dictionary)?;

    Ok(PageSnapshot {
        object_id: page_id,
        rotation_deg,
        media_box,
        crop_box,
        resources_present,
        resources_shape,
        content_stream_count,
        content_digest,
    })
}

fn effective_rotation(
    document: &Document,
    page_id: ObjectId,
) -> Result<u16, PdfVerifyError> {
    let Some(rotation_object) =
        inherited_object(document, page_id, b"Rotate")?
    else {
        return Ok(0);
    };

    let value = match resolve_object(document, rotation_object)? {
        Object::Integer(value) => *value,
        _ => return Err(PdfVerifyError::InvalidPdf),
    };

    normalize_rotation(value)
}

fn normalize_rotation(value: i64) -> Result<u16, PdfVerifyError> {
    if value % 90 != 0 {
        return Err(PdfVerifyError::InvalidPdf);
    }

    let normalized = value.rem_euclid(360);
    u16::try_from(normalized).map_err(|_| PdfVerifyError::InvalidPdf)
}

fn effective_resources(
    document: &Document,
    page_id: ObjectId,
) -> Result<(bool, u64), PdfVerifyError> {
    let Some(resources_object) =
        inherited_object(document, page_id, b"Resources")?
    else {
        return Ok((false, 0));
    };

    let resources = match resolve_object(document, resources_object)? {
        Object::Dictionary(dictionary) => dictionary,
        _ => return Err(PdfVerifyError::InvalidPdf),
    };

    let shape = resources_shape(document, resources)?;
    Ok((true, shape))
}

const RESOURCE_CATEGORY_KEYS: [&[u8]; 9] = [
    b"ExtGState",
    b"ColorSpace",
    b"Pattern",
    b"Shading",
    b"XObject",
    b"Font",
    b"Properties",
    b"ProcSet",
    b"Group",
];

fn resources_shape(
    document: &Document,
    resources: &Dictionary,
) -> Result<u64, PdfVerifyError> {
    let mut hasher = Fnv64::new();
    hasher.update_u64(resources.len() as u64);

    for key in RESOURCE_CATEGORY_KEYS {
        match resources.get(key) {
            Ok(value) => {
                hasher.update_byte(1);
                match resolve_object(document, value)? {
                    Object::Dictionary(dictionary) => {
                        hasher.update_byte(2);
                        hasher.update_u64(dictionary.len() as u64);
                    }
                    Object::Array(items) => {
                        hasher.update_byte(3);
                        hasher.update_u64(items.len() as u64);
                    }
                    Object::Name(name) => {
                        hasher.update_byte(4);
                        hasher.update_u64(name.len() as u64);
                        hasher.update(name.as_slice());
                    }
                    Object::Null => {
                        hasher.update_byte(5);
                    }
                    _ => {
                        hasher.update_byte(6);
                    }
                }
            }
            Err(_) => {
                hasher.update_byte(0);
            }
        }
    }

    Ok(hasher.finish())
}

fn content_summary(
    document: &Document,
    page_dictionary: &Dictionary,
) -> Result<(u32, u64), PdfVerifyError> {
    let mut hasher = Fnv64::new();
    let mut count = 0_u32;

    let contents_object = match page_dictionary.get(b"Contents") {
        Ok(object) => Some(object),
        Err(_) => None,
    };

    if let Some(contents_object) = contents_object {
        match resolve_object(document, contents_object)? {
            Object::Null => {}
            Object::Stream(stream) => {
                hash_stream(&mut hasher, stream);
                count = 1;
            }
            Object::Array(items) => {
                for item in items {
                    match resolve_object(document, item)? {
                        Object::Stream(stream) => {
                            hash_stream(&mut hasher, stream);
                            count = count
                                .checked_add(1)
                                .ok_or(PdfVerifyError::InvalidPdf)?;
                        }
                        _ => return Err(PdfVerifyError::InvalidPdf),
                    }
                }
            }
            _ => return Err(PdfVerifyError::InvalidPdf),
        }
    }

    hasher.update_byte(0);
    Ok((count, hasher.finish()))
}

fn hash_stream(hasher: &mut Fnv64, stream: &Stream) {
    hasher.update_byte(1);
    hasher.update_u64(stream.content.len() as u64);
    hasher.update(stream.content.as_slice());
}

fn parse_box(
    document: &Document,
    object: &Object,
) -> Result<CanonicalBox, PdfVerifyError> {
    let items = match resolve_object(document, object)? {
        Object::Array(items) => items,
        _ => return Err(PdfVerifyError::InvalidPdf),
    };

    if items.len() != 4 {
        return Err(PdfVerifyError::InvalidPdf);
    }

    let mut values = [0.0_f64; 4];
    for (index, item) in items.iter().enumerate() {
        values[index] = object_number(document, item)?;
        if !values[index].is_finite() {
            return Err(PdfVerifyError::InvalidPdf);
        }
    }

    let width = (values[2] - values[0]).abs();
    let height = (values[3] - values[1]).abs();
    if !width.is_finite()
        || !height.is_finite()
        || width == 0.0
        || height == 0.0
    {
        return Err(PdfVerifyError::InvalidPdf);
    }

    let coordinates = [
        canonical_f64_bits(values[0]),
        canonical_f64_bits(values[1]),
        canonical_f64_bits(values[2]),
        canonical_f64_bits(values[3]),
    ];

    Ok(CanonicalBox { coordinates })
}

fn object_number(
    document: &Document,
    object: &Object,
) -> Result<f64, PdfVerifyError> {
    match resolve_object(document, object)? {
        Object::Integer(value) => Ok(*value as f64),
        Object::Real(value) => Ok(f64::from(*value)),
        _ => Err(PdfVerifyError::InvalidPdf),
    }
}

fn canonical_f64_bits(value: f64) -> u64 {
    if value == 0.0 {
        0.0_f64.to_bits()
    } else {
        value.to_bits()
    }
}

fn inherited_object<'a>(
    document: &'a Document,
    start_id: ObjectId,
    key: &[u8],
) -> Result<Option<&'a Object>, PdfVerifyError> {
    let mut current_id = Some(start_id);
    let mut visited = HashSet::new();

    while let Some(node_id) = current_id {
        if !visited.insert(node_id) {
            return Err(PdfVerifyError::InvalidPdf);
        }

        let dictionary = dictionary_by_id(document, node_id)?;

        if let Ok(value) = dictionary.get(key) {
            return Ok(Some(value));
        }

        current_id = match dictionary.get(b"Parent") {
            Ok(Object::Reference(parent_id)) => Some(*parent_id),
            Ok(Object::Null) | Err(_) => None,
            Ok(_) => return Err(PdfVerifyError::InvalidPdf),
        };
    }

    Ok(None)
}

fn dictionary_by_id<'a>(
    document: &'a Document,
    id: ObjectId,
) -> Result<&'a Dictionary, PdfVerifyError> {
    match document.get_object(id)? {
        Object::Dictionary(dictionary) => Ok(dictionary),
        _ => Err(PdfVerifyError::InvalidPdf),
    }
}

fn resolve_object<'a>(
    document: &'a Document,
    object: &'a Object,
) -> Result<&'a Object, PdfVerifyError> {
    let mut current = object;
    let mut visited = HashSet::new();

    loop {
        match current {
            Object::Reference(id) => {
                if !visited.insert(*id) {
                    return Err(PdfVerifyError::InvalidPdf);
                }
                current = document.get_object(*id)?;
            }
            _ => return Ok(current),
        }
    }
}

// ---------------------------------------------------------------------------
// Catalog page-tree traversal
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PageNodeKind {
    Pages,
    Page,
}

#[derive(Debug)]
struct PageTreeFrame {
    id: ObjectId,
    kids: Vec<ObjectId>,
    next_child: usize,
    declared_count: usize,
    actual_count: usize,
}

fn ordered_page_ids(
    document: &Document,
) -> Result<Vec<ObjectId>, PdfVerifyError> {
    let root_pages_id = read_catalog_pages_id(document)?;

    let mut visited = HashSet::new();
    let mut ordered_pages = Vec::new();

    let Some(root_frame) = enter_page_tree_node(
        document,
        root_pages_id,
        None,
        &mut visited,
        &mut ordered_pages,
    )?
    else {
        return Err(PdfVerifyError::InvalidPdf);
    };

    let mut stack = vec![root_frame];
    let mut total_pages = None;

    loop {
        let next_child = match stack.last_mut() {
            Some(frame) => {
                if frame.next_child < frame.kids.len() {
                    let index = frame.next_child;
                    frame.next_child += 1;
                    Some((frame.kids[index], frame.id))
                } else {
                    None
                }
            }
            None => break,
        };

        if let Some((child_id, parent_id)) = next_child {
            match enter_page_tree_node(
                document,
                child_id,
                Some(parent_id),
                &mut visited,
                &mut ordered_pages,
            )? {
                None => {
                    let parent =
                        stack.last_mut().ok_or(PdfVerifyError::InvalidPdf)?;
                    parent.actual_count = parent
                        .actual_count
                        .checked_add(1)
                        .ok_or(PdfVerifyError::InvalidPdf)?;
                }
                Some(child_frame) => stack.push(child_frame),
            }
            continue;
        }

        let finished = stack.pop().ok_or(PdfVerifyError::InvalidPdf)?;
        if finished.actual_count != finished.declared_count {
            return Err(PdfVerifyError::InvalidPdf);
        }

        if let Some(parent) = stack.last_mut() {
            parent.actual_count = parent
                .actual_count
                .checked_add(finished.actual_count)
                .ok_or(PdfVerifyError::InvalidPdf)?;
        } else {
            total_pages = Some(finished.actual_count);
        }
    }

    let total_pages = total_pages.ok_or(PdfVerifyError::InvalidPdf)?;
    if total_pages == 0
        || total_pages != ordered_pages.len()
        || total_pages > MAX_PAGES_PER_ITEM
    {
        return Err(PdfVerifyError::InvalidPdf);
    }

    Ok(ordered_pages)
}

fn read_catalog_pages_id(
    document: &Document,
) -> Result<ObjectId, PdfVerifyError> {
    let root_object = document
        .trailer
        .get(b"Root")
        .map_err(|_| PdfVerifyError::InvalidPdf)?;

    let root_id = match root_object {
        Object::Reference(id) => *id,
        _ => return Err(PdfVerifyError::InvalidPdf),
    };

    let root_object = document
        .get_object(root_id)
        .map_err(|_| PdfVerifyError::InvalidPdf)?;

    let catalog = match root_object {
        Object::Dictionary(dictionary) => dictionary,
        _ => return Err(PdfVerifyError::InvalidPdf),
    };

    validate_catalog_type(document, catalog)?;

    let pages_object = catalog
        .get(b"Pages")
        .map_err(|_| PdfVerifyError::InvalidPdf)?;

    match pages_object {
        Object::Reference(id) => Ok(*id),
        _ => Err(PdfVerifyError::InvalidPdf),
    }
}

fn validate_catalog_type(
    document: &Document,
    catalog: &Dictionary,
) -> Result<(), PdfVerifyError> {
    let type_object = catalog
        .get(b"Type")
        .map_err(|_| PdfVerifyError::InvalidPdf)?;

    match resolve_object(document, type_object)? {
        Object::Name(name) if name.as_slice() == b"Catalog" => Ok(()),
        _ => Err(PdfVerifyError::InvalidPdf),
    }
}

fn enter_page_tree_node(
    document: &Document,
    node_id: ObjectId,
    expected_parent: Option<ObjectId>,
    visited: &mut HashSet<ObjectId>,
    ordered_pages: &mut Vec<ObjectId>,
) -> Result<Option<PageTreeFrame>, PdfVerifyError> {
    if !visited.insert(node_id) {
        return Err(PdfVerifyError::InvalidPdf);
    }

    let node_object = document
        .get_object(node_id)
        .map_err(|_| PdfVerifyError::InvalidPdf)?;

    let dictionary = match node_object {
        Object::Dictionary(dictionary) => dictionary,
        _ => return Err(PdfVerifyError::InvalidPdf),
    };

    match page_tree_node_kind(document, dictionary)? {
        PageNodeKind::Page => {
            if let Some(parent_id) = expected_parent {
                validate_parent_reference(dictionary, parent_id)?;
            }

            if ordered_pages.len() >= MAX_PAGES_PER_ITEM {
                return Err(PdfVerifyError::InvalidPdf);
            }

            ordered_pages.push(node_id);
            Ok(None)
        }
        PageNodeKind::Pages => {
            if let Some(parent_id) = expected_parent {
                validate_parent_reference(dictionary, parent_id)?;
            }

            let declared_count = required_count(document, dictionary)?;
            let kids = required_kids(document, dictionary)?;

            Ok(Some(PageTreeFrame {
                id: node_id,
                kids,
                next_child: 0,
                declared_count,
                actual_count: 0,
            }))
        }
    }
}

fn page_tree_node_kind(
    document: &Document,
    dictionary: &Dictionary,
) -> Result<PageNodeKind, PdfVerifyError> {
    let type_object = dictionary
        .get(b"Type")
        .map_err(|_| PdfVerifyError::InvalidPdf)?;

    match resolve_object(document, type_object)? {
        Object::Name(name) if name.as_slice() == b"Pages" => {
            Ok(PageNodeKind::Pages)
        }
        Object::Name(name) if name.as_slice() == b"Page" => {
            Ok(PageNodeKind::Page)
        }
        _ => Err(PdfVerifyError::InvalidPdf),
    }
}

fn validate_parent_reference(
    dictionary: &Dictionary,
    expected_parent: ObjectId,
) -> Result<(), PdfVerifyError> {
    let parent_object = dictionary
        .get(b"Parent")
        .map_err(|_| PdfVerifyError::InvalidPdf)?;

    match parent_object {
        Object::Reference(id) if *id == expected_parent => Ok(()),
        _ => Err(PdfVerifyError::InvalidPdf),
    }
}

fn required_count(
    document: &Document,
    dictionary: &Dictionary,
) -> Result<usize, PdfVerifyError> {
    let count_object = dictionary
        .get(b"Count")
        .map_err(|_| PdfVerifyError::InvalidPdf)?;

    match resolve_object(document, count_object)? {
        Object::Integer(value) => {
            if *value < 0 {
                return Err(PdfVerifyError::InvalidPdf);
            }
            usize::try_from(*value)
                .map_err(|_| PdfVerifyError::InvalidPdf)
        }
        _ => Err(PdfVerifyError::InvalidPdf),
    }
}

fn required_kids(
    document: &Document,
    dictionary: &Dictionary,
) -> Result<Vec<ObjectId>, PdfVerifyError> {
    let kids_object = dictionary
        .get(b"Kids")
        .map_err(|_| PdfVerifyError::InvalidPdf)?;

    match resolve_object(document, kids_object)? {
        Object::Array(items) => {
            let mut kids = Vec::new();
            for item in items {
                match item {
                    Object::Reference(id) => kids.push(*id),
                    _ => return Err(PdfVerifyError::InvalidPdf),
                }
            }
            Ok(kids)
        }
        _ => Err(PdfVerifyError::InvalidPdf),
    }
}

// ---------------------------------------------------------------------------
// Stable 64-bit digest helper
// ---------------------------------------------------------------------------

struct Fnv64(u64);

impl Fnv64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    fn new() -> Self {
        Self(Self::OFFSET_BASIS)
    }

    fn update_byte(&mut self, byte: u8) {
        self.0 ^= u64::from(byte);
        self.0 = self.0.wrapping_mul(Self::PRIME);
    }

    fn update(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.update_byte(byte);
        }
    }

    fn update_u64(&mut self, value: u64) {
        self.update(&value.to_le_bytes());
    }

    fn finish(self) -> u64 {
        self.0
    }
}

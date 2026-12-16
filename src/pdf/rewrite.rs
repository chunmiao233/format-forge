use std::collections::{HashMap, HashSet};
use std::fmt;

use lopdf::{Dictionary, Document, Object, ObjectId, Stream};

use super::input::MAX_PAGES_PER_ITEM;
use crate::error::ReasonCode;

const MAX_OBJECT_CLONE_DEPTH: usize = 256;

const DIRECT_PAGE_KEYS: &[&[u8]] = &[
    b"Contents",
    b"Group",
    b"UserUnit",
    b"BleedBox",
    b"TrimBox",
    b"ArtBox",
];

const FORBIDDEN_DICTIONARY_KEYS: &[&[u8]] = &[
    b"Annots",
    b"A",
    b"AA",
    b"OpenAction",
    b"AcroForm",
    b"Outlines",
    b"Names",
    b"JavaScript",
    b"JS",
    b"Launch",
    b"GoTo",
    b"GoToR",
    b"GoToE",
    b"URI",
    b"SubmitForm",
    b"ResetForm",
    b"ImportData",
    b"EmbeddedFiles",
    b"FileAttachment",
    b"RichMedia",
    b"Movie",
    b"Sound",
    b"Screen",
    b"Widget",
    b"Sig",
    b"Perms",
    b"OCProperties",
    b"StructTreeRoot",
    b"StructParents",
    b"ParentTree",
    b"IDTree",
    b"Trans",
    b"Dur",
    b"PresSteps",
    b"SeparationInfo",
    b"TemplateInstantiated",
];

const FORBIDDEN_OBJECT_TYPES: &[&[u8]] = &[
    b"Page",
    b"Pages",
    b"Catalog",
    b"Action",
    b"Annot",
    b"Sig",
    b"Filespec",
    b"EmbeddedFile",
    b"StructTreeRoot",
    b"StructElem",
];

const FORBIDDEN_ACTION_SUBTYPES: &[&[u8]] = &[
    b"GoTo",
    b"GoToR",
    b"GoToE",
    b"Launch",
    b"Thread",
    b"URI",
    b"Sound",
    b"Movie",
    b"Hide",
    b"Named",
    b"SubmitForm",
    b"ResetForm",
    b"ImportData",
    b"JavaScript",
    b"SetOCGState",
    b"Rendition",
    b"Trans",
    b"GoTo3DView",
];

const STREAM_EXCLUDED_KEYS: &[&[u8]] = &[
    b"Length",
    b"F",
    b"FFilter",
    b"FDecodeParms",
    b"Ref",
];

/// A source page selected for the rebuilt static PDF and its rotation delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PageRewrite {
    /// Object identifier of the page in the source document.
    pub page_id: ObjectId,
    /// Clockwise rotation added to the page's effective rotation.
    pub rotation_delta: i32,
}

impl PageRewrite {
    /// Keeps the page with its effective rotation unchanged.
    #[must_use]
    pub const fn keep(page_id: ObjectId) -> Self {
        Self {
            page_id,
            rotation_delta: 0,
        }
    }

    /// Keeps the page and adds the supplied clockwise rotation.
    #[must_use]
    pub const fn rotated(page_id: ObjectId, rotation_delta: i32) -> Self {
        Self {
            page_id,
            rotation_delta,
        }
    }
}

/// One source document and the ordered pages selected from it.
#[derive(Debug, Clone, Copy)]
pub struct RewriteSource<'a> {
    /// Source document.
    pub document: &'a Document,
    /// Ordered page selections.
    pub pages: &'a [PageRewrite],
}

impl<'a> RewriteSource<'a> {
    /// Creates a source selection.
    #[must_use]
    pub const fn new(document: &'a Document, pages: &'a [PageRewrite]) -> Self {
        Self { document, pages }
    }
}

/// In-memory static-PDF rewrite failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PdfRewriteError {
    /// The source object graph or page tree is invalid.
    InvalidPdf,
    /// A PDF page or object-number limit was exceeded.
    Limit,
}

impl PdfRewriteError {
    /// Returns the protocol reason code for this failure.
    #[must_use]
    pub const fn reason_code(self) -> ReasonCode {
        match self {
            Self::InvalidPdf => ReasonCode::InvalidPdf,
            Self::Limit => ReasonCode::Limit,
        }
    }
}

impl fmt::Display for PdfRewriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidPdf => "the PDF object graph or page tree is invalid",
            Self::Limit => "the PDF exceeds a supported object or page limit",
        })
    }
}

impl std::error::Error for PdfRewriteError {}

#[derive(Debug, Clone, Copy)]
struct PendingPage {
    source_index: usize,
    old_page_id: ObjectId,
    new_page_id: ObjectId,
    rotation_delta: i32,
}

#[derive(Debug)]
struct EffectivePageAttributes {
    resources: Option<Object>,
    media_box: Option<Object>,
    crop_box: Option<Object>,
    rotate: Option<Object>,
}

enum ResolvedValue {
    Name(Vec<u8>),
    Integer(i64),
    Null,
    Other,
}

/// Rewrites one document using the supplied ordered page selections.
pub fn rewrite_single_document(
    document: &Document,
    pages: &[PageRewrite],
) -> Result<Document, PdfRewriteError> {
    let source = RewriteSource::new(document, pages);
    rewrite_static_document(&[source])
}

/// Keeps the supplied source pages in their given order and rewrites them as
/// static pages.
pub fn keep_pages(
    document: &Document,
    page_ids: &[ObjectId],
) -> Result<Document, PdfRewriteError> {
    let pages = page_ids
        .iter()
        .copied()
        .map(PageRewrite::keep)
        .collect::<Vec<_>>();

    rewrite_single_document(document, &pages)
}

/// Rebuilds one static PDF from ordered selections across one or more source
/// documents. Page object identifiers and all reachable references are
/// reassigned into a fresh document.
pub fn rewrite_static_document(
    sources: &[RewriteSource<'_>],
) -> Result<Document, PdfRewriteError> {
    if sources.is_empty() {
        return Err(PdfRewriteError::InvalidPdf);
    }

    let mut total_pages = 0_usize;
    for source in sources {
        if source.pages.is_empty() {
            return Err(PdfRewriteError::InvalidPdf);
        }
        total_pages = total_pages
            .checked_add(source.pages.len())
            .ok_or(PdfRewriteError::Limit)?;
        if total_pages > MAX_PAGES_PER_ITEM {
            return Err(PdfRewriteError::Limit);
        }
    }

    if total_pages == 0 {
        return Err(PdfRewriteError::InvalidPdf);
    }

    let version = selected_pdf_version(sources);
    let mut output = Document::with_version(version.as_str());

    let catalog_id = allocate_object(&mut output, Object::Null)?;
    let pages_id = allocate_object(&mut output, Object::Null)?;

    let mut memos: Vec<HashMap<ObjectId, ObjectId>> =
        Vec::with_capacity(sources.len());
    let mut pending: Vec<PendingPage> = Vec::with_capacity(total_pages);

    for (source_index, source) in sources.iter().enumerate() {
        let mut memo = HashMap::with_capacity(source.pages.len());
        let mut seen = HashSet::with_capacity(source.pages.len());

        for page in source.pages {
            if !seen.insert(page.page_id) {
                return Err(PdfRewriteError::InvalidPdf);
            }

            let new_page_id = allocate_object(&mut output, Object::Null)?;
            memo.insert(page.page_id, new_page_id);

            pending.push(PendingPage {
                source_index,
                old_page_id: page.page_id,
                new_page_id,
                rotation_delta: page.rotation_delta,
            });
        }

        memos.push(memo);
    }

    let mut expected_pages: Vec<(ObjectId, i64)> =
        Vec::with_capacity(total_pages);

    for page in &pending {
        let source = &sources[page.source_index];
        let memo = &mut memos[page.source_index];

        let rotation = build_page_object(
            source.document,
            page.old_page_id,
            page.new_page_id,
            pages_id,
            page.rotation_delta,
            &mut output,
            memo,
        )?;

        expected_pages.push((page.new_page_id, rotation));
    }

    let kids = pending
        .iter()
        .map(|page| Object::Reference(page.new_page_id))
        .collect::<Vec<_>>();

    let count = i64::try_from(total_pages)
        .map_err(|_| PdfRewriteError::Limit)?;

    let mut pages_dictionary = Dictionary::new();
    pages_dictionary.set(
        b"Type".to_vec(),
        Object::Name(b"Pages".to_vec()),
    );
    pages_dictionary.set(
        b"Kids".to_vec(),
        Object::Array(kids),
    );
    pages_dictionary.set(
        b"Count".to_vec(),
        Object::Integer(count),
    );
    output
        .objects
        .insert(pages_id, Object::Dictionary(pages_dictionary));

    let mut catalog_dictionary = Dictionary::new();
    catalog_dictionary.set(
        b"Type".to_vec(),
        Object::Name(b"Catalog".to_vec()),
    );
    catalog_dictionary.set(
        b"Pages".to_vec(),
        Object::Reference(pages_id),
    );
    output
        .objects
        .insert(catalog_id, Object::Dictionary(catalog_dictionary));

    output.trailer.set(
        b"Root".to_vec(),
        Object::Reference(catalog_id),
    );

    verify_rebuilt_tree(
        &output,
        catalog_id,
        pages_id,
        &expected_pages,
    )?;

    Ok(output)
}

fn allocate_object(
    document: &mut Document,
    object: Object,
) -> Result<ObjectId, PdfRewriteError> {
    if document.max_id == u32::MAX {
        return Err(PdfRewriteError::Limit);
    }
    Ok(document.add_object(object))
}

fn build_page_object(
    source: &Document,
    old_page_id: ObjectId,
    new_page_id: ObjectId,
    new_pages_id: ObjectId,
    rotation_delta: i32,
    target: &mut Document,
    memo: &mut HashMap<ObjectId, ObjectId>,
) -> Result<i64, PdfRewriteError> {
    let attributes = collect_effective_page_attributes(source, old_page_id)?;
    let source_page = object_as_dictionary(source, old_page_id)?;

    let media_box = attributes
        .media_box
        .as_ref()
        .ok_or(PdfRewriteError::InvalidPdf)?;

    let rotation = apply_rotation(
        source,
        attributes.rotate.as_ref(),
        rotation_delta,
    )?;

    let mut page = Dictionary::new();
    page.set(
        b"Type".to_vec(),
        Object::Name(b"Page".to_vec()),
    );

    let cloned_media_box = clone_object_inner(
        source,
        media_box,
        target,
        memo,
        0,
    )?;
    page.set(b"MediaBox".to_vec(), cloned_media_box);

    if let Some(resources) = attributes.resources.as_ref() {
        let cloned_resources = clone_object_inner(
            source,
            resources,
            target,
            memo,
            0,
        )?;
        page.set(b"Resources".to_vec(), cloned_resources);
    }

    if let Some(crop_box) = attributes.crop_box.as_ref() {
        let cloned_crop_box = clone_object_inner(
            source,
            crop_box,
            target,
            memo,
            0,
        )?;
        page.set(b"CropBox".to_vec(), cloned_crop_box);
    }

    for &key in DIRECT_PAGE_KEYS {
        if let Some(value) = dictionary_present_value(
            source,
            source_page,
            key,
        )? {
            let cloned = clone_object_inner(
                source,
                &value,
                target,
                memo,
                0,
            )?;
            page.set(key.to_vec(), cloned);
        }
    }

    page.set(
        b"Rotate".to_vec(),
        Object::Integer(rotation),
    );
    page.set(
        b"Parent".to_vec(),
        Object::Reference(new_pages_id),
    );

    target
        .objects
        .insert(new_page_id, Object::Dictionary(page));

    Ok(rotation)
}

fn collect_effective_page_attributes(
    document: &Document,
    page_id: ObjectId,
) -> Result<EffectivePageAttributes, PdfRewriteError> {
    let mut resources = None;
    let mut media_box = None;
    let mut crop_box = None;
    let mut rotate = None;

    let mut current = page_id;
    let mut first = true;
    let mut visited = HashSet::new();

    loop {
        if !visited.insert(current) {
            return Err(PdfRewriteError::InvalidPdf);
        }

        let dictionary = object_as_dictionary(document, current)?;
        let expected_type: &[u8] = if first {
            b"Page"
        } else {
            b"Pages"
        };

        if !dictionary_type_matches(
            document,
            dictionary,
            expected_type,
        )? {
            return Err(PdfRewriteError::InvalidPdf);
        }

        if resources.is_none() {
            resources = dictionary_present_value(
                document,
                dictionary,
                b"Resources",
            )?;
        }
        if media_box.is_none() {
            media_box = dictionary_present_value(
                document,
                dictionary,
                b"MediaBox",
            )?;
        }
        if crop_box.is_none() {
            crop_box = dictionary_present_value(
                document,
                dictionary,
                b"CropBox",
            )?;
        }
        if rotate.is_none() {
            rotate = dictionary_present_value(
                document,
                dictionary,
                b"Rotate",
            )?;
        }

        let parent = match dictionary.get(b"Parent") {
            Ok(Object::Reference(parent_id)) => Some(*parent_id),
            Ok(Object::Null) | Err(_) => None,
            Ok(_) => return Err(PdfRewriteError::InvalidPdf),
        };

        match parent {
            Some(parent_id) => current = parent_id,
            None => {
                if first {
                    return Err(PdfRewriteError::InvalidPdf);
                }
                break;
            }
        }

        first = false;
    }

    Ok(EffectivePageAttributes {
        resources,
        media_box,
        crop_box,
        rotate,
    })
}

fn apply_rotation(
    document: &Document,
    rotate_object: Option<&Object>,
    delta: i32,
) -> Result<i64, PdfRewriteError> {
    let delta = i64::from(delta);
    if delta.rem_euclid(90) != 0 {
        return Err(PdfRewriteError::InvalidPdf);
    }

    let base_value = match rotate_object {
        None => 0_i64,
        Some(object) => match resolve_value(document, object)? {
            ResolvedValue::Integer(value) => value,
            ResolvedValue::Null => 0_i64,
            _ => return Err(PdfRewriteError::InvalidPdf),
        },
    };

    if base_value.rem_euclid(90) != 0 {
        return Err(PdfRewriteError::InvalidPdf);
    }

    let base = base_value.rem_euclid(360);
    let addition = delta.rem_euclid(360);
    Ok((base + addition).rem_euclid(360))
}

fn clone_indirect_object(
    source: &Document,
    old_id: ObjectId,
    target: &mut Document,
    memo: &mut HashMap<ObjectId, ObjectId>,
    depth: usize,
) -> Result<ObjectId, PdfRewriteError> {
    if let Some(new_id) = memo.get(&old_id) {
        return Ok(*new_id);
    }

    if depth > MAX_OBJECT_CLONE_DEPTH {
        return Err(PdfRewriteError::InvalidPdf);
    }

    let source_object = source
        .get_object(old_id)
        .map_err(|_| PdfRewriteError::InvalidPdf)?;

    reject_forbidden_indirect_object(source, source_object)?;

    let new_id = allocate_object(target, Object::Null)?;
    memo.insert(old_id, new_id);

    let cloned = clone_object_inner(
        source,
        source_object,
        target,
        memo,
        depth,
    )?;

    target.objects.insert(new_id, cloned);
    Ok(new_id)
}

fn clone_object_inner(
    source: &Document,
    object: &Object,
    target: &mut Document,
    memo: &mut HashMap<ObjectId, ObjectId>,
    depth: usize,
) -> Result<Object, PdfRewriteError> {
    if depth > MAX_OBJECT_CLONE_DEPTH {
        return Err(PdfRewriteError::InvalidPdf);
    }

    match object {
        Object::Array(items) => {
            let mut cloned_items = Vec::with_capacity(items.len());
            for item in items {
                cloned_items.push(clone_object_inner(
                    source,
                    item,
                    target,
                    memo,
                    depth + 1,
                )?);
            }
            Ok(Object::Array(cloned_items))
        }
        Object::Dictionary(dictionary) => {
            let cloned_dictionary = clone_dictionary_filtered(
                source,
                dictionary,
                target,
                memo,
                depth + 1,
                &[],
            )?;
            Ok(Object::Dictionary(cloned_dictionary))
        }
        Object::Stream(stream) => {
            let content = stream.content.clone();
            let mut cloned_dictionary = clone_dictionary_filtered(
                source,
                &stream.dict,
                target,
                memo,
                depth + 1,
                STREAM_EXCLUDED_KEYS,
            )?;

            let length = i64::try_from(content.len())
                .map_err(|_| PdfRewriteError::Limit)?;
            cloned_dictionary.set(
                b"Length".to_vec(),
                Object::Integer(length),
            );

            Ok(Object::Stream(Stream::new(
                cloned_dictionary,
                content,
            )))
        }
        Object::Reference(old_id) => {
            let new_id = clone_indirect_object(
                source,
                *old_id,
                target,
                memo,
                depth + 1,
            )?;
            Ok(Object::Reference(new_id))
        }
        other => Ok(other.clone()),
    }
}

fn clone_dictionary_filtered(
    source: &Document,
    dictionary: &Dictionary,
    target: &mut Document,
    memo: &mut HashMap<ObjectId, ObjectId>,
    depth: usize,
    extra_skipped_keys: &[&[u8]],
) -> Result<Dictionary, PdfRewriteError> {
    if depth > MAX_OBJECT_CLONE_DEPTH {
        return Err(PdfRewriteError::InvalidPdf);
    }

    reject_forbidden_dictionary(source, dictionary)?;

    let mut result = Dictionary::new();

    for (key, value) in dictionary.iter() {
        let key_slice: &[u8] = key;

        if is_forbidden_dictionary_key(key_slice)
            || extra_skipped_keys
                .iter()
                .any(|entry| *entry == key_slice)
        {
            continue;
        }

        let cloned = clone_object_inner(
            source,
            value,
            target,
            memo,
            depth,
        )?;
        result.set(key_slice.to_vec(), cloned);
    }

    Ok(result)
}

fn reject_forbidden_indirect_object(
    source: &Document,
    object: &Object,
) -> Result<(), PdfRewriteError> {
    match object {
        Object::Dictionary(dictionary) => {
            reject_forbidden_dictionary(source, dictionary)
        }
        Object::Stream(stream) => {
            reject_forbidden_dictionary(source, &stream.dict)
        }
        _ => Ok(()),
    }
}

fn reject_forbidden_dictionary(
    source: &Document,
    dictionary: &Dictionary,
) -> Result<(), PdfRewriteError> {
    if let Ok(type_object) = dictionary.get(b"Type") {
        match resolve_value(source, type_object)? {
            ResolvedValue::Name(name) => {
                if is_forbidden_object_type(&name) {
                    return Err(PdfRewriteError::InvalidPdf);
                }
            }
            ResolvedValue::Null => {}
            _ => return Err(PdfRewriteError::InvalidPdf),
        }
    }

    if let Ok(subtype_object) = dictionary.get(b"S") {
        if let ResolvedValue::Name(name) =
            resolve_value(source, subtype_object)?
        {
            if is_forbidden_action_subtype(&name) {
                return Err(PdfRewriteError::InvalidPdf);
            }
        }
    }

    Ok(())
}

fn is_forbidden_dictionary_key(key: &[u8]) -> bool {
    FORBIDDEN_DICTIONARY_KEYS
        .iter()
        .any(|entry| *entry == key)
}

fn is_forbidden_object_type(name: &[u8]) -> bool {
    FORBIDDEN_OBJECT_TYPES
        .iter()
        .any(|entry| *entry == name)
}

fn is_forbidden_action_subtype(name: &[u8]) -> bool {
    FORBIDDEN_ACTION_SUBTYPES
        .iter()
        .any(|entry| *entry == name)
}

fn object_as_dictionary<'a>(
    document: &'a Document,
    id: ObjectId,
) -> Result<&'a Dictionary, PdfRewriteError> {
    match document
        .get_object(id)
        .map_err(|_| PdfRewriteError::InvalidPdf)?
    {
        Object::Dictionary(dictionary) => Ok(dictionary),
        _ => Err(PdfRewriteError::InvalidPdf),
    }
}

fn dictionary_type_matches(
    document: &Document,
    dictionary: &Dictionary,
    expected: &[u8],
) -> Result<bool, PdfRewriteError> {
    let Ok(type_object) = dictionary.get(b"Type") else {
        return Ok(false);
    };

    match resolve_value(document, type_object)? {
        ResolvedValue::Name(name) => Ok(name.as_slice() == expected),
        _ => Ok(false),
    }
}

fn dictionary_present_value(
    document: &Document,
    dictionary: &Dictionary,
    key: &[u8],
) -> Result<Option<Object>, PdfRewriteError> {
    let Ok(value) = dictionary.get(key) else {
        return Ok(None);
    };

    match resolve_value(document, value)? {
        ResolvedValue::Null => Ok(None),
        _ => Ok(Some(value.clone())),
    }
}

fn resolve_value(
    document: &Document,
    object: &Object,
) -> Result<ResolvedValue, PdfRewriteError> {
    let mut current = object;
    let mut visited = HashSet::new();

    loop {
        match current {
            Object::Reference(id) => {
                if !visited.insert(*id) {
                    return Err(PdfRewriteError::InvalidPdf);
                }
                current = document
                    .get_object(*id)
                    .map_err(|_| PdfRewriteError::InvalidPdf)?;
            }
            Object::Name(name) => {
                return Ok(ResolvedValue::Name(name.clone()));
            }
            Object::Integer(value) => {
                return Ok(ResolvedValue::Integer(*value));
            }
            Object::Null => return Ok(ResolvedValue::Null),
            _ => return Ok(ResolvedValue::Other),
        }
    }
}

fn verify_rebuilt_tree(
    document: &Document,
    catalog_id: ObjectId,
    pages_id: ObjectId,
    expected_pages: &[(ObjectId, i64)],
) -> Result<(), PdfRewriteError> {
    match document.trailer.get(b"Root") {
        Ok(Object::Reference(root_id)) if *root_id == catalog_id => {}
        _ => return Err(PdfRewriteError::InvalidPdf),
    }

    let catalog = object_as_dictionary(document, catalog_id)?;
    if !dictionary_type_matches(document, catalog, b"Catalog")? {
        return Err(PdfRewriteError::InvalidPdf);
    }

    match catalog.get(b"Pages") {
        Ok(Object::Reference(id)) if *id == pages_id => {}
        _ => return Err(PdfRewriteError::InvalidPdf),
    }

    let pages = object_as_dictionary(document, pages_id)?;
    if !dictionary_type_matches(document, pages, b"Pages")? {
        return Err(PdfRewriteError::InvalidPdf);
    }

    let expected_count = i64::try_from(expected_pages.len())
        .map_err(|_| PdfRewriteError::Limit)?;

    match pages.get(b"Count") {
        Ok(Object::Integer(count)) if *count == expected_count => {}
        _ => return Err(PdfRewriteError::InvalidPdf),
    }

    let kids = match pages.get(b"Kids") {
        Ok(Object::Array(items)) => items,
        _ => return Err(PdfRewriteError::InvalidPdf),
    };

    if kids.len() != expected_pages.len() {
        return Err(PdfRewriteError::InvalidPdf);
    }

    for (kid, (expected_page_id, expected_rotation)) in
        kids.iter().zip(expected_pages.iter())
    {
        match kid {
            Object::Reference(page_id)
                if *page_id == *expected_page_id => {}
            _ => return Err(PdfRewriteError::InvalidPdf),
        }

        let page = object_as_dictionary(
            document,
            *expected_page_id,
        )?;

        if !dictionary_type_matches(document, page, b"Page")? {
            return Err(PdfRewriteError::InvalidPdf);
        }

        match page.get(b"Parent") {
            Ok(Object::Reference(parent_id))
                if *parent_id == pages_id => {}
            _ => return Err(PdfRewriteError::InvalidPdf),
        }

        match page.get(b"Rotate") {
            Ok(Object::Integer(rotation))
                if *rotation == *expected_rotation => {}
            _ => return Err(PdfRewriteError::InvalidPdf),
        }
    }

    Ok(())
}

fn selected_pdf_version(sources: &[RewriteSource<'_>]) -> String {
    let mut best: Option<(u32, u32)> = None;

    for source in sources {
        if let Some(parsed) =
            parse_pdf_version(&source.document.version)
        {
            if best.map_or(true, |current| parsed > current) {
                best = Some(parsed);
            }
        }
    }

    match best {
        Some((major, minor)) => format!("{major}.{minor}"),
        None => "1.4".to_owned(),
    }
}

fn parse_pdf_version(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.trim().split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;

    if parts.next().is_some() {
        return None;
    }

    Some((major, minor))
}

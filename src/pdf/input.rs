use std::collections::HashSet;
use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use lopdf::{Dictionary, Document, Object, ObjectId};

use crate::error::ReasonCode;

/// Maximum size of a single PDF input: 128 MiB.
pub const MAX_PDF_INPUT_BYTES: u64 = 128 * 1024 * 1024;

/// Maximum cumulative size of all inputs to one merge: 256 MiB.
pub const MAX_MERGE_INPUT_BYTES: u64 = 256 * 1024 * 1024;

/// Maximum page count for a normal single-item PDF operation and for a merge.
pub const MAX_PAGES_PER_ITEM: usize = 1000;

/// Maximum page count for a split input.
pub const MAX_SPLIT_PAGES: usize = 200;

/// Maximum number of PDFs accepted by merge. The CLI enforces this as ARGS.
pub const MAX_MERGE_FILES: usize = 64;

/// Page-count limit selected by the PDF operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PageLimit {
    /// Rotate, extract, compress, and merge.
    Standard,
    /// Split.
    Split,
}

impl PageLimit {
    /// Returns the numeric page limit for this operation class.
    #[must_use]
    pub const fn max_pages(self) -> usize {
        match self {
            Self::Standard => MAX_PAGES_PER_ITEM,
            Self::Split => MAX_SPLIT_PAGES,
        }
    }
}

/// A PDF input failure mapped directly to the required per-item reason code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PdfInputError {
    Io,
    Limit,
    Encrypted,
    InvalidPdf,
}

impl PdfInputError {
    /// Returns the protocol reason code for this failure.
    #[must_use]
    pub const fn reason_code(self) -> ReasonCode {
        match self {
            Self::Io => ReasonCode::Io,
            Self::Limit => ReasonCode::Limit,
            Self::Encrypted => ReasonCode::Encrypted,
            Self::InvalidPdf => ReasonCode::InvalidPdf,
        }
    }
}

impl fmt::Display for PdfInputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Io => "failed to read the PDF input",
            Self::Limit => "the PDF input exceeds a supported size or page limit",
            Self::Encrypted => "encrypted PDF input is not supported",
            Self::InvalidPdf => "the PDF input is invalid or malformed",
        })
    }
}

impl std::error::Error for PdfInputError {}

impl From<std::io::Error> for PdfInputError {
    fn from(_: std::io::Error) -> Self {
        Self::Io
    }
}

/// A parsed and structurally validated PDF.
pub struct ValidatedPdf {
    document: Document,
    ordered_pages: Vec<ObjectId>,
    input_bytes: u64,
}

impl ValidatedPdf {
    /// Returns the parsed document.
    #[must_use]
    pub const fn document(&self) -> &Document {
        &self.document
    }

    /// Returns page object identifiers in Catalog page-tree Kids order.
    #[must_use]
    pub fn page_ids(&self) -> &[ObjectId] {
        &self.ordered_pages
    }

    /// Returns the validated number of pages.
    #[must_use]
    pub fn page_count(&self) -> usize {
        self.ordered_pages.len()
    }

    /// Returns the number of bytes actually read from the source file.
    #[must_use]
    pub const fn input_bytes(&self) -> u64 {
        self.input_bytes
    }

    /// Consumes the wrapper and returns the parsed document.
    #[must_use]
    pub fn into_document(self) -> Document {
        self.document
    }

    /// Consumes the wrapper and returns the document and ordered page IDs.
    #[must_use]
    pub fn into_parts(self) -> (Document, Vec<ObjectId>) {
        (self.document, self.ordered_pages)
    }
}

/// Loads one PDF, checking its byte limit, encryption flag, page tree, and page limit.
pub fn load_pdf(path: &Path, page_limit: PageLimit) -> Result<ValidatedPdf, PdfInputError> {
    let (bytes, input_bytes) = read_pdf_bytes(path)?;
    let (document, ordered_pages) =
        validate_document_bytes(&bytes, page_limit.max_pages())?;

    Ok(ValidatedPdf {
        document,
        ordered_pages,
        input_bytes,
    })
}

/// Loads all inputs for one merge, enforcing single-file, cumulative-byte, and
/// aggregate-page limits.
///
/// The caller remains responsible for enforcing the 2–64 input count as a
/// startup ARGS error.
pub fn load_merge_pdfs<P: AsRef<Path>>(
    paths: &[P],
) -> Result<Vec<ValidatedPdf>, PdfInputError> {
    precheck_merge_sizes(paths)?;

    let mut result = Vec::with_capacity(paths.len());
    let mut total_bytes = 0_u64;
    let mut total_pages = 0_usize;

    for path in paths {
        let pdf = load_pdf(path.as_ref(), PageLimit::Standard)?;

        total_bytes = total_bytes
            .checked_add(pdf.input_bytes())
            .ok_or(PdfInputError::Limit)?;
        if total_bytes > MAX_MERGE_INPUT_BYTES {
            return Err(PdfInputError::Limit);
        }

        total_pages = total_pages
            .checked_add(pdf.page_count())
            .ok_or(PdfInputError::Limit)?;
        if total_pages > MAX_PAGES_PER_ITEM {
            return Err(PdfInputError::Limit);
        }

        result.push(pdf);
    }

    Ok(result)
}

fn precheck_merge_sizes<P: AsRef<Path>>(paths: &[P]) -> Result<(), PdfInputError> {
    let mut total = 0_u64;

    for path in paths {
        let length = regular_file_len(path.as_ref())?;
        if length > MAX_PDF_INPUT_BYTES {
            return Err(PdfInputError::Limit);
        }

        total = total
            .checked_add(length)
            .ok_or(PdfInputError::Limit)?;
        if total > MAX_MERGE_INPUT_BYTES {
            return Err(PdfInputError::Limit);
        }
    }

    Ok(())
}

fn regular_file_len(path: &Path) -> Result<u64, PdfInputError> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(PdfInputError::Io);
    }
    Ok(metadata.len())
}

fn read_pdf_bytes(path: &Path) -> Result<(Vec<u8>, u64), PdfInputError> {
    let file = File::open(path)?;
    let metadata = file.metadata()?;

    if !metadata.is_file() {
        return Err(PdfInputError::Io);
    }

    let declared_length = metadata.len();
    if declared_length > MAX_PDF_INPUT_BYTES {
        return Err(PdfInputError::Limit);
    }

    let capacity = usize::try_from(declared_length).map_err(|_| PdfInputError::Limit)?;
    let mut bytes = Vec::with_capacity(capacity);
    let mut limited = file.take(MAX_PDF_INPUT_BYTES + 1);
    limited.read_to_end(&mut bytes)?;

    let actual_length = bytes.len() as u64;
    if actual_length > MAX_PDF_INPUT_BYTES {
        return Err(PdfInputError::Limit);
    }

    Ok((bytes, actual_length))
}

fn validate_document_bytes(
    bytes: &[u8],
    max_pages: usize,
) -> Result<(Document, Vec<ObjectId>), PdfInputError> {
    let raw_encryption_flag = raw_encryption_flag_strict(bytes);
    if raw_encryption_flag == Some(true) {
        return Err(PdfInputError::Encrypted);
    }

    let document = match Document::load_mem(bytes) {
        Ok(document) => document,
        Err(error) => {
            let encrypted = raw_encryption_flag != Some(false)
                && (error_mentions_encryption(&error)
                    || raw_indicates_encryption_lenient(bytes));

            return Err(if encrypted {
                PdfInputError::Encrypted
            } else {
                PdfInputError::InvalidPdf
            });
        }
    };

    if document.trailer.get(b"Encrypt").is_ok() {
        return Err(PdfInputError::Encrypted);
    }

    validate_page_tree(document, max_pages)
}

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

fn validate_page_tree(
    document: Document,
    max_pages: usize,
) -> Result<(Document, Vec<ObjectId>), PdfInputError> {
    let root_pages_id = read_catalog_pages_id(&document)?;

    let mut visited = HashSet::new();
    let mut ordered_pages = Vec::new();

    let Some(root_frame) = enter_page_tree_node(
        &document,
        root_pages_id,
        None,
        max_pages,
        &mut visited,
        &mut ordered_pages,
    )?
    else {
        return Err(PdfInputError::InvalidPdf);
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
                &document,
                child_id,
                Some(parent_id),
                max_pages,
                &mut visited,
                &mut ordered_pages,
            )? {
                None => {
                    let parent = stack.last_mut().ok_or(PdfInputError::InvalidPdf)?;
                    parent.actual_count = parent
                        .actual_count
                        .checked_add(1)
                        .ok_or(PdfInputError::Limit)?;
                }
                Some(child_frame) => stack.push(child_frame),
            }
            continue;
        }

        let finished = stack.pop().ok_or(PdfInputError::InvalidPdf)?;
        if finished.actual_count != finished.declared_count {
            return Err(PdfInputError::InvalidPdf);
        }

        if let Some(parent) = stack.last_mut() {
            parent.actual_count = parent
                .actual_count
                .checked_add(finished.actual_count)
                .ok_or(PdfInputError::Limit)?;
        } else {
            total_pages = Some(finished.actual_count);
        }
    }

    let total_pages = total_pages.ok_or(PdfInputError::InvalidPdf)?;
    if total_pages == 0 || total_pages != ordered_pages.len() {
        return Err(PdfInputError::InvalidPdf);
    }

    Ok((document, ordered_pages))
}

fn read_catalog_pages_id(document: &Document) -> Result<ObjectId, PdfInputError> {
    let root_object = document
        .trailer
        .get(b"Root")
        .map_err(|_| PdfInputError::InvalidPdf)?;

    let root_id = match root_object {
        Object::Reference(id) => *id,
        _ => return Err(PdfInputError::InvalidPdf),
    };

    let root_object = document
        .get_object(root_id)
        .map_err(|_| PdfInputError::InvalidPdf)?;

    let catalog = match root_object {
        Object::Dictionary(dictionary) => dictionary,
        _ => return Err(PdfInputError::InvalidPdf),
    };

    validate_catalog_type(document, catalog)?;

    let pages_object = catalog
        .get(b"Pages")
        .map_err(|_| PdfInputError::InvalidPdf)?;

    match pages_object {
        Object::Reference(id) => Ok(*id),
        _ => Err(PdfInputError::InvalidPdf),
    }
}

fn validate_catalog_type(
    document: &Document,
    catalog: &Dictionary,
) -> Result<(), PdfInputError> {
    let type_object = catalog
        .get(b"Type")
        .map_err(|_| PdfInputError::InvalidPdf)?;

    match resolve_object(document, type_object)? {
        Object::Name(name) if name.as_slice() == b"Catalog" => Ok(()),
        _ => Err(PdfInputError::InvalidPdf),
    }
}

fn enter_page_tree_node(
    document: &Document,
    node_id: ObjectId,
    expected_parent: Option<ObjectId>,
    max_pages: usize,
    visited: &mut HashSet<ObjectId>,
    ordered_pages: &mut Vec<ObjectId>,
) -> Result<Option<PageTreeFrame>, PdfInputError> {
    if !visited.insert(node_id) {
        return Err(PdfInputError::InvalidPdf);
    }

    let node_object = document
        .get_object(node_id)
        .map_err(|_| PdfInputError::InvalidPdf)?;

    let dictionary = match node_object {
        Object::Dictionary(dictionary) => dictionary,
        _ => return Err(PdfInputError::InvalidPdf),
    };

    match page_tree_node_kind(document, dictionary)? {
        PageNodeKind::Page => {
            if let Some(parent_id) = expected_parent {
                validate_parent_reference(dictionary, parent_id)?;
            }

            if ordered_pages.len() >= max_pages {
                return Err(PdfInputError::Limit);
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
) -> Result<PageNodeKind, PdfInputError> {
    let type_object = dictionary
        .get(b"Type")
        .map_err(|_| PdfInputError::InvalidPdf)?;

    match resolve_object(document, type_object)? {
        Object::Name(name) if name.as_slice() == b"Pages" => Ok(PageNodeKind::Pages),
        Object::Name(name) if name.as_slice() == b"Page" => Ok(PageNodeKind::Page),
        _ => Err(PdfInputError::InvalidPdf),
    }
}

fn validate_parent_reference(
    dictionary: &Dictionary,
    expected_parent: ObjectId,
) -> Result<(), PdfInputError> {
    let parent_object = dictionary
        .get(b"Parent")
        .map_err(|_| PdfInputError::InvalidPdf)?;

    match parent_object {
        Object::Reference(id) if *id == expected_parent => Ok(()),
        _ => Err(PdfInputError::InvalidPdf),
    }
}

fn required_count(
    document: &Document,
    dictionary: &Dictionary,
) -> Result<usize, PdfInputError> {
    let count_object = dictionary
        .get(b"Count")
        .map_err(|_| PdfInputError::InvalidPdf)?;

    match resolve_object(document, count_object)? {
        Object::Integer(value) => {
            if *value < 0 {
                return Err(PdfInputError::InvalidPdf);
            }
            usize::try_from(*value).map_err(|_| PdfInputError::Limit)
        }
        _ => Err(PdfInputError::InvalidPdf),
    }
}

fn required_kids(
    document: &Document,
    dictionary: &Dictionary,
) -> Result<Vec<ObjectId>, PdfInputError> {
    let kids_object = dictionary
        .get(b"Kids")
        .map_err(|_| PdfInputError::InvalidPdf)?;

    match resolve_object(document, kids_object)? {
        Object::Array(items) => {
            let mut kids = Vec::new();
            for item in items {
                match item {
                    Object::Reference(id) => kids.push(*id),
                    _ => return Err(PdfInputError::InvalidPdf),
                }
            }
            Ok(kids)
        }
        _ => Err(PdfInputError::InvalidPdf),
    }
}

fn resolve_object<'a>(
    document: &'a Document,
    object: &'a Object,
) -> Result<&'a Object, PdfInputError> {
    let mut current = object;
    let mut seen: Vec<ObjectId> = Vec::new();

    loop {
        match current {
            Object::Reference(id) => {
                if seen.contains(id) {
                    return Err(PdfInputError::InvalidPdf);
                }
                seen.push(*id);
                current = document
                    .get_object(*id)
                    .map_err(|_| PdfInputError::InvalidPdf)?;
            }
            _ => return Ok(current),
        }
    }
}

fn error_mentions_encryption(error: &lopdf::Error) -> bool {
    let message = error.to_string().to_ascii_lowercase();
    message.contains("decrypt")
        || message.contains("encrypt")
        || message.contains("password")
}

// ---------------------------------------------------------------------------
// Minimal raw PDF trailer / xref-stream inspection used to reject encrypted
// files before page-tree traversal, including when lopdf cannot fully load an
// encrypted document.
// ---------------------------------------------------------------------------

fn raw_encryption_flag_strict(bytes: &[u8]) -> Option<bool> {
    let offset = final_startxref_offset(bytes)?;
    if offset >= bytes.len() {
        return None;
    }

    let start = skip_pdf_ws(bytes, offset);

    if start + 4 <= bytes.len()
        && &bytes[start..start + 4] == b"xref"
        && is_token_boundary(bytes.get(start + 4).copied())
    {
        let trailer_position = find_keyword_forward(bytes, start + 4, b"trailer")?;
        let dictionary_start =
            skip_pdf_ws(bytes, trailer_position + b"trailer".len());
        return dictionary_has_top_level_encrypt(bytes, dictionary_start);
    }

    // Xref stream object: the dictionary follows the "obj" header and is the
    // first dictionary in the object.
    let end = bytes.len().min(start.saturating_add(4096));
    let mut index = start;
    while index + 1 < end {
        if bytes[index] == b'<' && bytes[index + 1] == b'<' {
            return dictionary_has_top_level_encrypt(bytes, index);
        }
        index += 1;
    }

    None
}

fn raw_indicates_encryption_lenient(bytes: &[u8]) -> bool {
    let mut trailer_search = 0_usize;
    while let Some(position) = find_keyword_forward(bytes, trailer_search, b"trailer") {
        let dictionary_start = skip_pdf_ws(bytes, position + b"trailer".len());
        if dictionary_has_top_level_encrypt(bytes, dictionary_start) == Some(true) {
            return true;
        }
        trailer_search = position + b"trailer".len();
    }

    let needle = b"/Encrypt";
    let mut search_from = 0_usize;
    while search_from + needle.len() <= bytes.len() {
        let Some(relative) = find_subslice_forward(&bytes[search_from..], needle) else {
            break;
        };
        let absolute = search_from + relative;
        let after = absolute + needle.len();

        if is_token_boundary(bytes.get(after).copied()) {
            let next = skip_pdf_ws(bytes, after);
            let indirect_reference = starts_indirect_reference(bytes, next);
            let direct_dictionary = bytes.get(next) == Some(&b'<')
                && bytes.get(next + 1) == Some(&b'<');

            if indirect_reference || direct_dictionary {
                return true;
            }
        }

        search_from = absolute + 1;
    }

    false
}

fn dictionary_has_top_level_encrypt(
    bytes: &[u8],
    dictionary_start: usize,
) -> Option<bool> {
    if bytes.get(dictionary_start) != Some(&b'<')
        || bytes.get(dictionary_start + 1) != Some(&b'<')
    {
        return None;
    }

    let mut index = dictionary_start + 2;

    loop {
        index = skip_pdf_ws(bytes, index);
        if index >= bytes.len() {
            return None;
        }

        if bytes[index] == b'>'
            && index + 1 < bytes.len()
            && bytes[index + 1] == b'>'
        {
            return Some(false);
        }

        if bytes[index] != b'/' {
            return None;
        }

        let (name, next) = parse_pdf_name(bytes, index)?;
        if name.as_slice() == b"Encrypt" {
            return Some(true);
        }

        index = skip_pdf_ws(bytes, next);
        index = skip_pdf_value(bytes, index)?;
    }
}

fn skip_pdf_value(bytes: &[u8], index: usize) -> Option<usize> {
    let index = skip_pdf_ws(bytes, index);
    if index >= bytes.len() {
        return None;
    }

    match bytes[index] {
        b'<' if index + 1 < bytes.len() && bytes[index + 1] == b'<' => {
            skip_pdf_composite(bytes, index + 2, 1)
        }
        b'[' => skip_pdf_composite(bytes, index + 1, 1),
        b'<' => skip_hex_string(bytes, index),
        b'(' => skip_literal_string(bytes, index),
        b'/' => parse_pdf_name(bytes, index).map(|(_, end)| end),
        _ => {
            let start = index;
            let mut cursor = index;

            while cursor < bytes.len()
                && !is_pdf_whitespace(bytes[cursor])
                && !is_pdf_delimiter(bytes[cursor])
            {
                cursor += 1;
            }

            if cursor == start {
                return None;
            }

            if is_unsigned_decimal(&bytes[start..cursor]) {
                let second_start = skip_pdf_ws(bytes, cursor);
                if second_start < bytes.len() && bytes[second_start].is_ascii_digit() {
                    let mut second_end = second_start;
                    while second_end < bytes.len()
                        && bytes[second_end].is_ascii_digit()
                    {
                        second_end += 1;
                    }

                    let r_position = skip_pdf_ws(bytes, second_end);
                    if r_position < bytes.len()
                        && bytes[r_position] == b'R'
                        && is_token_boundary(bytes.get(r_position + 1).copied())
                    {
                        return Some(r_position + 1);
                    }
                }
            }

            Some(cursor)
        }
    }
}

fn skip_pdf_composite(bytes: &[u8], mut index: usize, mut depth: usize) -> Option<usize> {
    if depth == 0 {
        return Some(index);
    }

    while index < bytes.len() && depth > 0 {
        match bytes[index] {
            b'%' => {
                index += 1;
                while index < bytes.len()
                    && bytes[index] != b'\n'
                    && bytes[index] != b'\r'
                {
                    index += 1;
                }
            }
            b'(' => {
                index = skip_literal_string(bytes, index)?;
            }
            b'/' => {
                let (_, next) = parse_pdf_name(bytes, index)?;
                index = next;
            }
            b'<' if index + 1 < bytes.len() && bytes[index + 1] == b'<' => {
                depth += 1;
                index += 2;
            }
            b'<' => {
                index = skip_hex_string(bytes, index)?;
            }
            b'>' if index + 1 < bytes.len() && bytes[index + 1] == b'>' => {
                depth -= 1;
                index += 2;
            }
            b'[' => {
                depth += 1;
                index += 1;
            }
            b']' | b'}' => {
                depth -= 1;
                index += 1;
            }
            _ => {
                index += 1;
            }
        }
    }

    if depth == 0 {
        Some(index)
    } else {
        None
    }
}

fn skip_literal_string(bytes: &[u8], index: usize) -> Option<usize> {
    if bytes.get(index) != Some(&b'(') {
        return None;
    }

    let mut cursor = index + 1;
    let mut depth = 1_usize;

    while cursor < bytes.len() {
        match bytes[cursor] {
            b'\\' => {
                cursor += 1;
                if cursor < bytes.len() {
                    if bytes[cursor] == b'\r'
                        && cursor + 1 < bytes.len()
                        && bytes[cursor + 1] == b'\n'
                    {
                        cursor += 2;
                    } else {
                        cursor += 1;
                    }
                }
            }
            b'(' => {
                depth += 1;
                cursor += 1;
            }
            b')' => {
                depth -= 1;
                cursor += 1;
                if depth == 0 {
                    return Some(cursor);
                }
            }
            _ => {
                cursor += 1;
            }
        }
    }

    None
}

fn skip_hex_string(bytes: &[u8], index: usize) -> Option<usize> {
    if bytes.get(index) != Some(&b'<') {
        return None;
    }

    let mut cursor = index + 1;
    while cursor < bytes.len() {
        if bytes[cursor] == b'>' {
            return Some(cursor + 1);
        }
        cursor += 1;
    }

    None
}

fn parse_pdf_name(bytes: &[u8], index: usize) -> Option<(Vec<u8>, usize)> {
    if bytes.get(index) != Some(&b'/') {
        return None;
    }

    let mut cursor = index + 1;
    let mut name = Vec::new();

    while cursor < bytes.len() {
        let byte = bytes[cursor];

        if is_pdf_whitespace(byte) || is_pdf_delimiter(byte) {
            break;
        }

        if byte == b'#' && cursor + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (
                hex_value(bytes[cursor + 1]),
                hex_value(bytes[cursor + 2]),
            ) {
                name.push((high << 4) | low);
                cursor += 3;
                continue;
            }
        }

        name.push(byte);
        cursor += 1;
    }

    Some((name, cursor))
}

fn starts_indirect_reference(bytes: &[u8], index: usize) -> bool {
    let mut cursor = skip_pdf_ws(bytes, index);

    let first_start = cursor;
    while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
        cursor += 1;
    }
    if cursor == first_start {
        return false;
    }

    cursor = skip_pdf_ws(bytes, cursor);

    let second_start = cursor;
    while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
        cursor += 1;
    }
    if cursor == second_start {
        return false;
    }

    cursor = skip_pdf_ws(bytes, cursor);

    cursor < bytes.len()
        && bytes[cursor] == b'R'
        && is_token_boundary(bytes.get(cursor + 1).copied())
}

fn final_startxref_offset(bytes: &[u8]) -> Option<usize> {
    let position = rfind_subslice(bytes, b"startxref")?;

    if position > 0 {
        let before = bytes[position - 1];
        if !is_pdf_whitespace(before) && !is_pdf_delimiter(before) {
            return None;
        }
    }

    let after_keyword = position + b"startxref".len();
    if !is_token_boundary(bytes.get(after_keyword).copied()) {
        return None;
    }

    let mut cursor = skip_pdf_ws(bytes, after_keyword);
    let digits_start = cursor;

    while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
        cursor += 1;
    }

    if cursor == digits_start || !is_token_boundary(bytes.get(cursor).copied()) {
        return None;
    }

    let text = std::str::from_utf8(&bytes[digits_start..cursor]).ok()?;
    text.parse::<usize>().ok()
}

fn find_keyword_forward(bytes: &[u8], start: usize, keyword: &[u8]) -> Option<usize> {
    if keyword.is_empty() || start >= bytes.len() || keyword.len() > bytes.len() - start {
        return None;
    }

    let mut search_from = start;

    loop {
        let relative = find_subslice_forward(&bytes[search_from..], keyword)?;
        let position = search_from + relative;
        let after = position + keyword.len();

        let before_ok = position == 0
            || is_pdf_whitespace(bytes[position - 1])
            || is_pdf_delimiter(bytes[position - 1]);
        let after_ok = is_token_boundary(bytes.get(after).copied());

        if before_ok && after_ok {
            return Some(position);
        }

        search_from = position + 1;
        if search_from >= bytes.len() || keyword.len() > bytes.len() - search_from {
            return None;
        }
    }
}

fn find_subslice_forward(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > haystack.len() {
        return None;
    }

    let last_start = haystack.len() - needle.len();
    for index in 0..=last_start {
        if &haystack[index..index + needle.len()] == needle {
            return Some(index);
        }
    }

    None
}

fn rfind_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(haystack.len());
    }
    if needle.len() > haystack.len() {
        return None;
    }

    let mut index = haystack.len() - needle.len();
    loop {
        if &haystack[index..index + needle.len()] == needle {
            return Some(index);
        }
        if index == 0 {
            return None;
        }
        index -= 1;
    }
}

fn skip_pdf_ws(bytes: &[u8], index: usize) -> usize {
    let mut cursor = index.min(bytes.len());

    loop {
        while cursor < bytes.len() && is_pdf_whitespace(bytes[cursor]) {
            cursor += 1;
        }

        if cursor < bytes.len() && bytes[cursor] == b'%' {
            cursor += 1;
            while cursor < bytes.len()
                && bytes[cursor] != b'\n'
                && bytes[cursor] != b'\r'
            {
                cursor += 1;
            }
            continue;
        }

        break;
    }

    cursor
}

fn is_pdf_whitespace(byte: u8) -> bool {
    matches!(byte, b'\0' | b'\t' | b'\n' | b'\x0C' | b'\r' | b' ')
}

fn is_pdf_delimiter(byte: u8) -> bool {
    matches!(
        byte,
        b'(' | b')'
            | b'<'
            | b'>'
            | b'['
            | b']'
            | b'{'
            | b'}'
            | b'/'
            | b'%'
    )
}

fn is_token_boundary(byte: Option<u8>) -> bool {
    match byte {
        None => true,
        Some(byte) => is_pdf_whitespace(byte) || is_pdf_delimiter(byte),
    }
}

fn is_unsigned_decimal(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.iter().all(u8::is_ascii_digit)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

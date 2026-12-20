use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use format_forge::image_ops;
use format_forge::pdf;

const PAGE1_MEDIA: [f64; 4] = [0.0, 0.0, 612.0, 792.0];
const PAGE1_CROP: [f64; 4] = [36.0, 36.0, 576.0, 756.0];
const PAGE2_MEDIA: [f64; 4] = [0.0, 0.0, 595.0, 842.0];
const PAGE2_CROP: [f64; 4] = [30.0, 30.0, 565.0, 812.0];

#[test]
#[ignore = "run only from the Windows GUI smoke harness with FORGE_SMOKE_ROOT set"]
fn reopen_smoke_outputs() {
    let root = env::var_os("FORGE_SMOKE_ROOT")
        .map(|value| PathBuf::from(value))
        .unwrap_or_else(|| panic!("FORGE_SMOKE_ROOT must name the smoke run work directory"));

    assert!(
        root.is_dir(),
        "FORGE_SMOKE_ROOT is not a directory: {}",
        root.display()
    );

    verify_photo_jpeg(&root.join("photo.jpg"));
    verify_media_outputs(&root);

    let split_dir = root.join("book.pages");
    verify_single_page_pdf(&split_dir.join("page-0001.pdf"), 1, PAGE1_MEDIA, PAGE1_CROP);
    verify_single_page_pdf(&split_dir.join("page-0002.pdf"), 2, PAGE2_MEDIA, PAGE2_CROP);
    verify_joined_pdf(&split_dir.join("joined.pdf"));
}

fn assert_regular_nonempty(path: &Path) -> u64 {
    let metadata = fs::symlink_metadata(path)
        .unwrap_or_else(|_| panic!("missing smoke output: {}", path.display()));
    assert!(
        metadata.file_type().is_file(),
        "smoke output is not a regular file: {}",
        path.display()
    );
    assert!(
        metadata.len() > 0,
        "smoke output is empty: {}",
        path.display()
    );
    metadata.len()
}

fn verify_photo_jpeg(path: &Path) {
    assert_regular_nonempty(path);

    assert!(
        image_ops::decode_path(path).is_ok(),
        "image_ops::decode_path rejected {}",
        path.display()
    );

    let (width, height) = jpeg_dimensions(path);
    assert_eq!(
        (width, height),
        (64, 48),
        "photo.jpg has the wrong dimensions"
    );
}

fn jpeg_dimensions(path: &Path) -> (u16, u16) {
    let bytes = fs::read(path).unwrap_or_else(|_| panic!("cannot read {}", path.display()));
    assert!(bytes.len() >= 4, "JPEG is too short");
    assert_eq!(&bytes[..2], &[0xFF, 0xD8], "JPEG has no SOI marker");

    let mut index = 2usize;
    while index < bytes.len() {
        if bytes[index] != 0xFF {
            index += 1;
            continue;
        }

        while index < bytes.len() && bytes[index] == 0xFF {
            index += 1;
        }
        assert!(index < bytes.len(), "truncated JPEG marker");

        let marker = bytes[index];
        index += 1;

        if marker == 0xD9 || marker == 0xDA {
            panic!("JPEG reached EOI or SOS before a SOF marker");
        }
        if marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }

        assert!(index + 2 <= bytes.len(), "truncated JPEG segment length");
        let segment_len = u16::from_be_bytes([bytes[index], bytes[index + 1]]) as usize;
        assert!(segment_len >= 2, "invalid JPEG segment length");
        assert!(
            index + segment_len <= bytes.len(),
            "JPEG segment extends beyond EOF"
        );

        if is_sof_marker(marker) {
            assert!(segment_len >= 7, "SOF segment is too short");
            let height = u16::from_be_bytes([bytes[index + 3], bytes[index + 4]]);
            let width = u16::from_be_bytes([bytes[index + 5], bytes[index + 6]]);
            return (width, height);
        }

        index += segment_len;
    }

    panic!("JPEG has no SOF marker");
}

fn is_sof_marker(marker: u8) -> bool {
    matches!(
        marker,
        0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
    )
}

fn verify_media_outputs(root: &Path) {
    assert_regular_nonempty(&root.join("tone.mp3"));

    let webm_path = root.join("clip.webm");
    assert_regular_nonempty(&webm_path);
    let bytes =
        fs::read(&webm_path).unwrap_or_else(|_| panic!("cannot read {}", webm_path.display()));
    assert!(
        bytes.len() >= 4 && bytes[..4] == [0x1A, 0x45, 0xDF, 0xA3],
        "clip.webm does not begin with an EBML header"
    );
}

fn reopen_with_root_pdf(path: &Path) {
    assert!(
        pdf::load_pdf(path, pdf::PageLimit::Standard).is_ok(),
        "pdf::load_pdf rejected {}",
        path.display()
    );
}

fn verify_single_page_pdf(
    path: &Path,
    expected_marker: u8,
    media_box: [f64; 4],
    crop_box: [f64; 4],
) {
    assert_regular_nonempty(path);
    reopen_with_root_pdf(path);

    let bytes = fs::read(path).unwrap_or_else(|_| panic!("cannot read {}", path.display()));
    let document = RawPdf::parse(&bytes);
    let pages = document.page_ids();

    assert_eq!(pages.len(), 1, "{} is not a one-page PDF", path.display());
    verify_page(&document, pages[0], expected_marker, media_box, crop_box);
}

fn verify_joined_pdf(path: &Path) {
    assert_regular_nonempty(path);
    reopen_with_root_pdf(path);

    let bytes = fs::read(path).unwrap_or_else(|_| panic!("cannot read {}", path.display()));
    let document = RawPdf::parse(&bytes);
    let pages = document.page_ids();

    assert_eq!(pages.len(), 2, "joined.pdf is not a two-page PDF");
    verify_page(&document, pages[0], 2, PAGE2_MEDIA, PAGE2_CROP);
    verify_page(&document, pages[1], 1, PAGE1_MEDIA, PAGE1_CROP);
}

fn verify_page(
    document: &RawPdf,
    page_id: u32,
    expected_marker: u8,
    expected_media: [f64; 4],
    expected_crop: [f64; 4],
) {
    let content = document.content_bytes(page_id);
    let has_page_one = find_bytes(&content, b"PAGE 1").is_some();
    let has_page_two = find_bytes(&content, b"PAGE 2").is_some();

    match expected_marker {
        1 => {
            assert!(has_page_one, "page does not contain PAGE 1");
            assert!(!has_page_two, "PAGE 1 page also contains PAGE 2");
        }
        2 => {
            assert!(has_page_two, "page does not contain PAGE 2");
            assert!(!has_page_one, "PAGE 2 page also contains PAGE 1");
        }
        _ => panic!("unsupported expected page marker"),
    }

    let media = document
        .inherited_box(page_id, b"/MediaBox")
        .unwrap_or_else(|| panic!("page has no valid MediaBox"));
    let crop = document
        .inherited_box(page_id, b"/CropBox")
        .unwrap_or_else(|| panic!("page has no valid CropBox"));

    assert_box_eq(media, expected_media, "MediaBox");
    assert_box_eq(crop, expected_crop, "CropBox");
}

fn assert_box_eq(actual: [f64; 4], expected: [f64; 4], label: &str) {
    for index in 0..4 {
        assert!(
            (actual[index] - expected[index]).abs() < 1.0e-6,
            "{label}[{index}] is {}, expected {}",
            actual[index],
            expected[index]
        );
    }
}

#[derive(Debug)]
struct RawPdf {
    objects: BTreeMap<u32, RawObject>,
}

#[derive(Debug)]
struct RawObject {
    dictionary: Vec<u8>,
    stream: Option<Vec<u8>>,
}

impl RawPdf {
    fn parse(data: &[u8]) -> Self {
        let mut objects = BTreeMap::new();
        let mut position = 0usize;

        while position < data.len() {
            let Some((object_id, body_start)) = parse_object_header(data, position) else {
                position += 1;
                continue;
            };

            let direct_end = find_keyword(data, body_start, b"endobj")
                .unwrap_or_else(|| panic!("unterminated PDF object {object_id}"));
            let stream_keyword = find_keyword(data, body_start, b"stream");

            let (dictionary, stream, next_position) =
                if let Some(stream_pos) = stream_keyword.filter(|pos| *pos < direct_end) {
                    let mut content_start = stream_pos + b"stream".len();
                    if content_start < data.len() && data[content_start] == b'\r' {
                        content_start += 1;
                        if content_start < data.len() && data[content_start] == b'\n' {
                            content_start += 1;
                        }
                    } else if content_start < data.len() && data[content_start] == b'\n' {
                        content_start += 1;
                    }

                    let endstream_offset = find_bytes(&data[content_start..], b"endstream")
                        .unwrap_or_else(|| panic!("PDF stream has no endstream"));
                    let endstream_start = content_start + endstream_offset;
                    let after_endstream = endstream_start + b"endstream".len();
                    let endobj = find_keyword(data, after_endstream, b"endobj")
                        .unwrap_or_else(|| panic!("PDF stream object has no endobj"));

                    (
                        data[body_start..stream_pos].to_vec(),
                        Some(data[content_start..endstream_start].to_vec()),
                        endobj + b"endobj".len(),
                    )
                } else {
                    (
                        data[body_start..direct_end].to_vec(),
                        None,
                        direct_end + b"endobj".len(),
                    )
                };

            objects.insert(object_id, RawObject { dictionary, stream });
            position = next_position;
        }

        RawPdf { objects }
    }

    fn object(&self, object_id: u32) -> &RawObject {
        self.objects
            .get(&object_id)
            .unwrap_or_else(|| panic!("PDF references missing object {object_id}"))
    }

    fn object_type(&self, object_id: u32) -> Option<Vec<u8>> {
        find_name_after_key(&self.object(object_id).dictionary, b"/Type")
    }

    fn page_ids(&self) -> Vec<u32> {
        let catalog_id = self
            .objects
            .iter()
            .find_map(|(&object_id, object)| {
                let object_type = find_name_after_key(&object.dictionary, b"/Type")?;
                if bytes_eq(&object_type, b"Catalog") {
                    Some(object_id)
                } else {
                    None
                }
            })
            .unwrap_or_else(|| panic!("PDF has no Catalog"));

        let root_pages = find_ref_after_key(&self.object(catalog_id).dictionary, b"/Pages")
            .unwrap_or_else(|| panic!("PDF Catalog has no Pages reference"));

        let mut pages = Vec::new();
        let mut seen = HashSet::new();
        self.walk_pages(root_pages, &mut pages, &mut seen);
        pages
    }

    fn walk_pages(&self, object_id: u32, pages: &mut Vec<u32>, seen: &mut HashSet<u32>) {
        assert!(
            seen.insert(object_id),
            "PDF page tree contains a cycle or duplicate object reference"
        );

        let object_type = self
            .object_type(object_id)
            .unwrap_or_else(|| panic!("PDF page tree object has no Type"));
        let dictionary = &self.object(object_id).dictionary;

        if bytes_eq(&object_type, b"Pages") {
            let kids = parse_ref_list_after_key(dictionary, b"/Kids")
                .unwrap_or_else(|| panic!("PDF Pages object has no valid Kids array"));
            for kid in kids {
                self.walk_pages(kid, pages, seen);
            }
        } else if bytes_eq(&object_type, b"Page") {
            pages.push(object_id);
        } else {
            panic!("PDF page tree contains an unexpected object type");
        }
    }

    fn inherited_box(&self, start_object_id: u32, key: &[u8]) -> Option<[f64; 4]> {
        let mut object_id = start_object_id;

        for _ in 0..64 {
            let object = self.objects.get(&object_id)?;
            if let Some(values) = find_numbers_after_key(&object.dictionary, key) {
                if values.len() != 4 {
                    return None;
                }
                return Some([values[0], values[1], values[2], values[3]]);
            }

            object_id = find_ref_after_key(&object.dictionary, b"/Parent")?;
        }

        None
    }

    fn content_bytes(&self, page_id: u32) -> Vec<u8> {
        let page_dictionary = &self.object(page_id).dictionary;
        let content_refs =
            parse_ref_or_list_after_key(page_dictionary, b"/Contents").unwrap_or_default();
        let mut content = Vec::new();

        for content_id in content_refs {
            let content_object = self.object(content_id);
            if let Some(stream) = &content_object.stream {
                content.extend_from_slice(stream);
                content.push(b'\n');
            }
        }

        content
    }
}

fn is_pdf_whitespace(byte: u8) -> bool {
    matches!(byte, 0x00 | b'\t' | b'\n' | 0x0C | b'\r' | b' ')
}

fn is_pdf_delimiter(byte: u8) -> bool {
    matches!(
        byte,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

fn is_token_boundary(byte: u8) -> bool {
    is_pdf_whitespace(byte) || is_pdf_delimiter(byte)
}

fn skip_whitespace(data: &[u8], mut position: usize) -> usize {
    loop {
        while position < data.len() && is_pdf_whitespace(data[position]) {
            position += 1;
        }

        if position < data.len() && data[position] == b'%' {
            while position < data.len() && data[position] != b'\n' && data[position] != b'\r' {
                position += 1;
            }
            continue;
        }

        return position;
    }
}

fn parse_unsigned_integer(data: &[u8], mut position: usize) -> Option<(u64, usize)> {
    let start = position;
    let mut value = 0u64;

    while position < data.len() && data[position].is_ascii_digit() {
        value = value
            .checked_mul(10)?
            .checked_add((data[position] - b'0') as u64)?;
        position += 1;
    }

    if position == start {
        None
    } else {
        Some((value, position))
    }
}

fn parse_object_header(data: &[u8], position: usize) -> Option<(u32, usize)> {
    let start = skip_whitespace(data, position);
    let (object_number, after_number) = parse_unsigned_integer(data, start)?;
    if object_number > u32::MAX as u64 {
        return None;
    }

    let generation_start = skip_whitespace(data, after_number);
    if generation_start == after_number {
        return None;
    }
    let (_generation, after_generation) = parse_unsigned_integer(data, generation_start)?;

    let obj_start = skip_whitespace(data, after_generation);
    if obj_start == after_generation {
        return None;
    }
    if obj_start + 3 > data.len() || &data[obj_start..obj_start + 3] != b"obj" {
        return None;
    }

    let after_obj = obj_start + 3;
    if after_obj < data.len() && !is_token_boundary(data[after_obj]) {
        return None;
    }

    Some((object_number as u32, after_obj))
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn find_keyword(data: &[u8], start: usize, word: &[u8]) -> Option<usize> {
    let mut search_from = start;

    while search_from < data.len() {
        let relative = find_bytes(&data[search_from..], word)?;
        let index = search_from + relative;
        let before_ok = index == 0 || is_token_boundary(data[index - 1]);
        let after = index + word.len();
        let after_ok = after == data.len() || is_token_boundary(data[after]);

        if before_ok && after_ok {
            return Some(index);
        }

        search_from = index + 1;
    }

    None
}

fn find_key(dictionary: &[u8], key: &[u8]) -> Option<usize> {
    // All call sites in this test pass PDF name keys beginning with b'/'.
    // A leading '/' is itself a PDF delimiter that starts a new name token,
    // so adjacency to the preceding name (e.g. /Catalog/Pages) is valid.
    // Keep the trailing-boundary check so /Page does not match /Pages.
    let key_starts_with_slash = key.first().copied() == Some(b'/');
    let mut search_from = 0usize;

    while search_from < dictionary.len() {
        let relative = find_bytes(&dictionary[search_from..], key)?;
        let index = search_from + relative;
        let before_ok = key_starts_with_slash
            || index == 0
            || is_token_boundary(dictionary[index - 1]);
        let after = index + key.len();
        let after_ok = after == dictionary.len() || is_token_boundary(dictionary[after]);

        if before_ok && after_ok {
            return Some(after);
        }

        search_from = index + 1;
    }

    None
}

fn find_name_after_key(dictionary: &[u8], key: &[u8]) -> Option<Vec<u8>> {
    let mut position = skip_whitespace(dictionary, find_key(dictionary, key)?);
    if dictionary.get(position) != Some(&b'/') {
        return None;
    }
    position += 1;

    let start = position;
    while position < dictionary.len() && !is_token_boundary(dictionary[position]) {
        position += 1;
    }

    if position == start {
        None
    } else {
        Some(dictionary[start..position].to_vec())
    }
}

fn parse_reference(data: &[u8], position: usize) -> Option<(u32, usize)> {
    let position = skip_whitespace(data, position);
    let (object_number, after_number) = parse_unsigned_integer(data, position)?;
    if object_number > u32::MAX as u64 {
        return None;
    }

    let generation_position = skip_whitespace(data, after_number);
    if generation_position == after_number {
        return None;
    }
    let (_generation, after_generation) = parse_unsigned_integer(data, generation_position)?;

    let marker_position = skip_whitespace(data, after_generation);
    if marker_position == after_generation || data.get(marker_position) != Some(&b'R') {
        return None;
    }

    let after_marker = marker_position + 1;
    if after_marker < data.len() && !is_token_boundary(data[after_marker]) {
        return None;
    }

    Some((object_number as u32, after_marker))
}

fn find_ref_after_key(dictionary: &[u8], key: &[u8]) -> Option<u32> {
    let position = skip_whitespace(dictionary, find_key(dictionary, key)?);
    parse_reference(dictionary, position).map(|(object_id, _)| object_id)
}

fn parse_ref_list_after_key(dictionary: &[u8], key: &[u8]) -> Option<Vec<u32>> {
    let mut position = skip_whitespace(dictionary, find_key(dictionary, key)?);
    if dictionary.get(position) != Some(&b'[') {
        return None;
    }
    position += 1;

    let mut references = Vec::new();

    loop {
        position = skip_whitespace(dictionary, position);
        match dictionary.get(position) {
            Some(b']') => return Some(references),
            Some(_) => {}
            None => return None,
        }

        let (object_id, after_reference) = parse_reference(dictionary, position)?;
        references.push(object_id);
        position = after_reference;
    }
}

fn parse_ref_or_list_after_key(dictionary: &[u8], key: &[u8]) -> Option<Vec<u32>> {
    let position = skip_whitespace(dictionary, find_key(dictionary, key)?);

    if dictionary.get(position) == Some(&b'[') {
        parse_ref_list_after_key(dictionary, key)
    } else {
        parse_reference(dictionary, position).map(|(object_id, _)| vec![object_id])
    }
}

fn parse_pdf_number(data: &[u8], mut position: usize) -> Option<(f64, usize)> {
    let start = position;

    if matches!(data.get(position), Some(b'+') | Some(b'-')) {
        position += 1;
    }

    let mut saw_digit = false;
    while position < data.len() && data[position].is_ascii_digit() {
        saw_digit = true;
        position += 1;
    }

    if position < data.len() && data[position] == b'.' {
        position += 1;
        while position < data.len() && data[position].is_ascii_digit() {
            saw_digit = true;
            position += 1;
        }
    }

    if !saw_digit {
        return None;
    }

    let text = std::str::from_utf8(&data[start..position]).ok()?;
    let value = text.parse::<f64>().ok()?;
    Some((value, position))
}

fn find_numbers_after_key(dictionary: &[u8], key: &[u8]) -> Option<Vec<f64>> {
    let mut position = skip_whitespace(dictionary, find_key(dictionary, key)?);
    if dictionary.get(position) != Some(&b'[') {
        return None;
    }
    position += 1;

    let mut values = Vec::new();

    loop {
        position = skip_whitespace(dictionary, position);
        match dictionary.get(position) {
            Some(b']') => return Some(values),
            Some(_) => {}
            None => return None,
        }

        let (value, after_value) = parse_pdf_number(dictionary, position)?;
        values.push(value);
        position = after_value;
    }
}

fn bytes_eq(left: &[u8], right: &[u8]) -> bool {
    left == right
}

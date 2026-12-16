mod support;

#[path = "support/assets.rs"]
mod assets;

use std::fs;
use std::path::Path;

use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use support::{
    assert_dir_exists, assert_file_exists, assert_nonempty_file, Workspace,
};

fn load_pdf(path: &Path) -> Document {
    Document::load(path).unwrap_or_else(|error| {
        panic!("failed to parse PDF {}: {error}", path.display())
    })
}

fn page_ids(doc: &Document) -> Vec<ObjectId> {
    doc.get_pages().values().copied().collect()
}

fn page_content_bytes(doc: &Document, page_id: ObjectId) -> Vec<u8> {
    doc.get_page_content(page_id).unwrap_or_else(|error| {
        panic!("failed to decode content for page {page_id:?}: {error}")
    })
}

fn page_content_strings(doc: &Document) -> Vec<String> {
    page_ids(doc)
        .into_iter()
        .map(|page_id| {
            let bytes = page_content_bytes(doc, page_id);
            String::from_utf8_lossy(&bytes).into_owned()
        })
        .collect()
}

fn assert_page_markers(doc: &Document, expected: &[&str]) {
    let actual = page_content_strings(doc);
    assert_eq!(
        actual.len(),
        expected.len(),
        "unexpected page count while checking page markers"
    );
    for (index, marker) in expected.iter().enumerate() {
        assert!(
            actual[index].contains(marker),
            "page {} did not contain expected marker {:?}; content was {:?}",
            index + 1,
            marker,
            actual[index]
        );
    }
}

fn resolve_object<'a>(doc: &'a Document, object: &'a Object) -> &'a Object {
    let mut current = object;
    for _ in 0..64 {
        match current {
            Object::Reference(id) => {
                current = doc
                    .objects
                    .get(id)
                    .unwrap_or_else(|| panic!("dangling PDF reference {id:?}"));
            }
            other => return other,
        }
    }
    panic!("PDF reference chain is too deep");
}

fn page_dictionary<'a>(doc: &'a Document, page_id: ObjectId) -> &'a Dictionary {
    let object = doc
        .objects
        .get(&page_id)
        .unwrap_or_else(|| panic!("page object {page_id:?} is missing"));
    match resolve_object(doc, object) {
        Object::Dictionary(dict) => dict,
        other => panic!("page object {page_id:?} is not a dictionary: {other:?}"),
    }
}

fn dict_required<'a>(doc: &'a Document, dict: &'a Dictionary, key: &[u8]) -> &'a Object {
    let object = dict.get(key).unwrap_or_else(|_| {
        panic!(
            "missing required PDF dictionary key /{}",
            String::from_utf8_lossy(key)
        )
    });
    resolve_object(doc, object)
}

fn as_number(doc: &Document, object: &Object) -> f64 {
    match resolve_object(doc, object) {
        Object::Integer(value) => *value as f64,
        Object::Real(value) => *value as f64,
        other => panic!("expected numeric PDF object, got {other:?}"),
    }
}

fn numeric_array(doc: &Document, object: &Object) -> Vec<i64> {
    match resolve_object(doc, object) {
        Object::Array(items) => items
            .iter()
            .map(|item| as_number(doc, item).round() as i64)
            .collect(),
        other => panic!("expected PDF array, got {other:?}"),
    }
}

fn object_name(doc: &Document, object: &Object) -> Option<String> {
    match resolve_object(doc, object) {
        Object::Name(name) => Some(String::from_utf8_lossy(name).into_owned()),
        _ => None,
    }
}

fn filter_names(doc: &Document, dict: &Dictionary) -> Vec<String> {
    let Ok(object) = dict.get(b"Filter") else {
        return Vec::new();
    };

    match resolve_object(doc, object) {
        Object::Name(name) => vec![String::from_utf8_lossy(name).into_owned()],
        Object::Array(items) => items
            .iter()
            .filter_map(|item| match resolve_object(doc, item) {
                Object::Name(name) => Some(String::from_utf8_lossy(name).into_owned()),
                _ => None,
            })
            .collect(),
        other => panic!("unexpected PDF /Filter object: {other:?}"),
    }
}

fn stream_subtype(doc: &Document, stream: &Stream) -> Option<String> {
    stream
        .dict
        .get(b"Subtype")
        .ok()
        .and_then(|object| object_name(doc, object))
}

fn page_rotation(doc: &Document, page: &Dictionary) -> i64 {
    match page.get(b"Rotate") {
        Ok(object) => (as_number(doc, object).round() as i64).rem_euclid(360),
        Err(_) => 0,
    }
}

fn page_rotations(doc: &Document) -> Vec<i64> {
    page_ids(doc)
        .into_iter()
        .map(|page_id| page_rotation(doc, page_dictionary(doc, page_id)))
        .collect()
}

fn assert_resources_preserved(doc: &Document, page: &Dictionary, expect_xobject: bool) {
    let resources_object = dict_required(doc, page, b"Resources");
    let resources = match resources_object {
        Object::Dictionary(dict) => dict,
        other => panic!("page /Resources is not a dictionary: {other:?}"),
    };

    let font_map_object = resources
        .get(b"Font")
        .unwrap_or_else(|_| panic!("page resources are missing /Font"));
    let font_map = match resolve_object(doc, font_map_object) {
        Object::Dictionary(dict) => dict,
        other => panic!("resource /Font is not a dictionary: {other:?}"),
    };

    let font_object = font_map
        .get(b"F1")
        .unwrap_or_else(|_| panic!("resource /Font is missing /F1"));
    match resolve_object(doc, font_object) {
        Object::Dictionary(font) => {
            assert!(
                font.get(b"BaseFont").is_ok(),
                "resolved /F1 font has no /BaseFont entry"
            );
        }
        other => panic!("resource /F1 did not resolve to a font dictionary: {other:?}"),
    }

    if expect_xobject {
        let xobject_map_object = resources
            .get(b"XObject")
            .unwrap_or_else(|_| panic!("page resources are missing /XObject"));
        let xobject_map = match resolve_object(doc, xobject_map_object) {
            Object::Dictionary(dict) => dict,
            other => panic!("resource /XObject is not a dictionary: {other:?}"),
        };

        let image_object = xobject_map
            .get(b"Im1")
            .unwrap_or_else(|_| panic!("resource /XObject is missing /Im1"));
        match resolve_object(doc, image_object) {
            Object::Stream(stream) => {
                assert_eq!(
                    stream_subtype(doc, stream).as_deref(),
                    Some("Image"),
                    "/Im1 did not resolve to an image stream"
                );
            }
            other => panic!("resource /Im1 did not resolve to a stream: {other:?}"),
        }
    }
}

#[test]
fn merge_preserves_order_repeated_inputs_and_renumbers_references() {
    let ws = Workspace::new();
    ws.write("a.pdf", assets::pdf_labeled_bytes("merge-a", 2))
        .unwrap();
    ws.write("shared.pdf", assets::pdf_shared_resources_bytes())
        .unwrap();

    let result = ws.run([
        "pdf",
        "merge",
        "a.pdf",
        "shared.pdf",
        "a.pdf",
        "-o",
        "merged.pdf",
    ]);
    result
        .assert_success()
        .assert_stdout_empty()
        .assert_summary(1, 1, 0, 0);

    let output = ws.path("merged.pdf");
    assert_nonempty_file(&output);

    let doc = load_pdf(&output);
    assert_page_markers(
        &doc,
        &[
            "merge-a page 1",
            "merge-a page 2",
            "first-visible page",
            "second-visible page",
            "third-visible page",
            "merge-a page 1",
            "merge-a page 2",
        ],
    );

    assert_eq!(page_rotations(&doc), vec![0, 0, 180, 0, 90, 0, 0]);

    let ids = page_ids(&doc);
    assert_eq!(ids.len(), 7);
    for (index, page_id) in ids.iter().enumerate() {
        let page = page_dictionary(&doc, *page_id);
        let expect_xobject = (2..=4).contains(&index);
        assert_resources_preserved(&doc, page, expect_xobject);
    }
}

#[test]
fn extract_preserves_requested_order_and_drops_unselected_pages() {
    let ws = Workspace::new();
    ws.write("five.pdf", assets::pdf_labeled_bytes("extract", 5))
        .unwrap();

    let result = ws.run([
        "pdf",
        "extract",
        "five.pdf",
        "--pages",
        "3,1-2",
        "-o",
        "picked.pdf",
    ]);
    result
        .assert_success()
        .assert_stdout_empty()
        .assert_summary(1, 1, 0, 0);

    let output = ws.path("picked.pdf");
    assert_nonempty_file(&output);

    let doc = load_pdf(&output);
    assert_page_markers(
        &doc,
        &["extract page 3", "extract page 1", "extract page 2"],
    );

    let contents = page_content_strings(&doc);
    for content in &contents {
        assert!(!content.contains("extract page 4"));
        assert!(!content.contains("extract page 5"));
    }
}

#[test]
fn split_writes_one_valid_file_per_page_and_skips_existing_directory() {
    let ws = Workspace::new();
    ws.write(
        "deck.pdf",
        assets::pdf_pages_with_rotations_bytes(&[0, 90, 180]),
    )
    .unwrap();

    let result = ws.run(["pdf", "split", "deck.pdf", "-o", "pages-out"]);
    result
        .assert_success()
        .assert_stdout_empty()
        .assert_summary(1, 1, 0, 0);

    let output_dir = ws.path("pages-out");
    assert_dir_exists(&output_dir);

    let mut names: Vec<String> = fs::read_dir(&output_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();

    assert_eq!(
        names,
        vec![
            "page-0001.pdf".to_owned(),
            "page-0002.pdf".to_owned(),
            "page-0003.pdf".to_owned(),
        ]
    );

    for (index, expected_rotation) in [0_i64, 90, 180].into_iter().enumerate() {
        let file_name = format!("page-{:04}.pdf", index + 1);
        let page_path = output_dir.join(&file_name);
        assert_file_exists(&page_path);
        assert_nonempty_file(&page_path);

        let doc = load_pdf(&page_path);
        let ids = page_ids(&doc);
        assert_eq!(ids.len(), 1);
        assert_eq!(page_rotations(&doc), vec![expected_rotation]);

        let marker = format!("rotation page {}", index + 1);
        assert_page_markers(&doc, &[marker.as_str()]);
    }

    let existing = ws.create_dir("existing-out").unwrap();
    let skipped = ws.run(["pdf", "split", "deck.pdf", "-o", "existing-out"]);
    skipped.assert_exit_code(1).assert_stdout_empty();
    assert_eq!(
        skipped.stderr_lines(),
        vec![
            "SKIP EXISTS deck.pdf",
            "summary total=1 ok=0 skipped=1 failed=0",
        ]
    );
    assert_eq!(fs::read_dir(&existing).unwrap().count(), 0);
}

#[test]
fn rotate_accumulates_clockwise_and_normalizes_angles() {
    let ws = Workspace::new();
    ws.write(
        "rot.pdf",
        assets::pdf_pages_with_rotations_bytes(&[0, 90, 180, 270]),
    )
    .unwrap();

    let selected = ws.run([
        "pdf",
        "rotate",
        "rot.pdf",
        "--angle",
        "90",
        "--pages",
        "1,3-4",
        "-o",
        "partial.pdf",
    ]);
    selected
        .assert_success()
        .assert_stdout_empty()
        .assert_summary(1, 1, 0, 0);

    let partial_path = ws.path("partial.pdf");
    assert_nonempty_file(&partial_path);
    let partial = load_pdf(&partial_path);
    assert_page_markers(
        &partial,
        &[
            "rotation page 1",
            "rotation page 2",
            "rotation page 3",
            "rotation page 4",
        ],
    );
    assert_eq!(page_rotations(&partial), vec![90, 90, 270, 0]);

    let all = ws.run([
        "pdf",
        "rotate",
        "rot.pdf",
        "--angle",
        "270",
        "-o",
        "all.pdf",
    ]);
    all.assert_success()
        .assert_stdout_empty()
        .assert_summary(1, 1, 0, 0);

    let all_path = ws.path("all.pdf");
    assert_nonempty_file(&all_path);
    let all_doc = load_pdf(&all_path);
    assert_eq!(page_rotations(&all_doc), vec![270, 0, 90, 180]);
}

#[test]
fn rotate_uses_effective_inherited_rotation_and_leaves_unselected_pages_alone() {
    let ws = Workspace::new();
    ws.write("shared.pdf", assets::pdf_shared_resources_bytes())
        .unwrap();

    let result = ws.run([
        "pdf",
        "rotate",
        "shared.pdf",
        "--angle",
        "90",
        "--pages",
        "2,3",
        "-o",
        "rotated.pdf",
    ]);
    result
        .assert_success()
        .assert_stdout_empty()
        .assert_summary(1, 1, 0, 0);

    let output = ws.path("rotated.pdf");
    assert_nonempty_file(&output);
    let doc = load_pdf(&output);

    assert_page_markers(
        &doc,
        &["first-visible page", "second-visible page", "third-visible page"],
    );
    assert_eq!(page_rotations(&doc), vec![180, 90, 180]);
}

#[test]
fn extract_materializes_inherited_attributes_and_drops_interactive_content() {
    let ws = Workspace::new();
    ws.write("shared.pdf", assets::pdf_shared_resources_bytes())
        .unwrap();

    let result = ws.run([
        "pdf",
        "extract",
        "shared.pdf",
        "--pages",
        "1-3",
        "-o",
        "resolved.pdf",
    ]);
    result
        .assert_success()
        .assert_stdout_empty()
        .assert_summary(1, 1, 0, 0);

    let output = ws.path("resolved.pdf");
    assert_nonempty_file(&output);
    let doc = load_pdf(&output);

    assert_page_markers(
        &doc,
        &["first-visible page", "second-visible page", "third-visible page"],
    );

    let ids = page_ids(&doc);
    assert_eq!(ids.len(), 3);

    let expected_crops = [
        vec![0, 0, 200, 300],
        vec![5, 5, 195, 295],
        vec![10, 20, 290, 380],
    ];
    let expected_rotations = [180_i64, 0, 90];

    for (index, page_id) in ids.iter().enumerate() {
        let page = page_dictionary(&doc, *page_id);

        for key in [
            &b"Resources"[..],
            &b"MediaBox"[..],
            &b"CropBox"[..],
        ] {
            assert!(
                page.get(key).is_ok(),
                "page {} is missing direct /{}",
                index + 1,
                String::from_utf8_lossy(key)
            );
        }

        if expected_rotations[index] != 0 {
            assert!(
                page.get(b"Rotate").is_ok(),
                "page {} should carry its resolved /Rotate",
                index + 1
            );
        }

        assert_eq!(
            numeric_array(&doc, dict_required(&doc, page, b"MediaBox")),
            vec![0, 0, 300, 400]
        );
        assert_eq!(
            numeric_array(&doc, dict_required(&doc, page, b"CropBox")),
            expected_crops[index]
        );
        assert_eq!(page_rotation(&doc, page), expected_rotations[index]);
        assert_resources_preserved(&doc, page, true);
    }

    assert!(
        doc.objects.values().any(|object| match object {
            Object::Stream(stream) => {
                stream_subtype(&doc, stream).as_deref() == Some("Image")
            }
            _ => false,
        }),
        "the reachable image XObject was not preserved"
    );

    let raw_bytes = fs::read(&output).unwrap();
    let raw_text = String::from_utf8_lossy(&raw_bytes);
    for forbidden in [
        "sticky note fixture",
        "Bookmark fixture",
        "app.alert",
        "embedded.txt",
        "field1",
        "/Annots",
        "/AcroForm",
        "/Outlines",
        "/OpenAction",
        "/JavaScript",
        "/EmbeddedFiles",
    ] {
        assert!(
            !raw_text.contains(forbidden),
            "rewritten static PDF still contains interactive marker {forbidden:?}"
        );
    }
}

#[test]
fn compress_flates_unfiltered_streams_and_preserves_encoded_images() {
    let ws = Workspace::new();
    let input_path = ws
        .write("compressible.pdf", assets::pdf_compressible_bytes())
        .unwrap();

    let result = ws.run([
        "pdf",
        "compress",
        "compressible.pdf",
        "-o",
        "compressed.pdf",
    ]);
    result
        .assert_success()
        .assert_stdout_empty()
        .assert_summary(1, 1, 0, 0);

    let output = ws.path("compressed.pdf");
    let input_len = assert_nonempty_file(&input_path);
    let output_len = assert_nonempty_file(&output);
    assert!(
        output_len < input_len,
        "compressed PDF should be smaller: input={input_len}, output={output_len}"
    );

    let doc = load_pdf(&output);
    let ids = page_ids(&doc);
    assert_eq!(ids.len(), 2);

    for page_id in &ids {
        let content = String::from_utf8_lossy(&page_content_bytes(&doc, *page_id)).into_owned();
        assert!(content.contains("/Im1 Do"));
        assert!(content.contains("/Im2 Do"));
        assert!(content.contains("0 0 1 rg"));
    }

    let jpeg_bytes = assets::jpeg_rgb8_bytes();
    let raw_rgb = vec![
        255, 0, 0, //
        0, 255, 0, //
        0, 0, 255, //
        255, 255, 255,
    ];

    let mut saw_dct_image = false;
    let mut saw_flate_image = false;
    let mut saw_flated_content = false;
    let content_needle = b"0 0 1 rg";

    for object in doc.objects.values() {
        let Object::Stream(stream) = object else {
            continue;
        };

        if stream_subtype(&doc, stream).as_deref() == Some("Image") {
            let filters = filter_names(&doc, &stream.dict);

            if filters == vec!["DCTDecode".to_owned()] {
                assert_eq!(
                    stream.content.as_slice(),
                    jpeg_bytes.as_slice(),
                    "pre-encoded JPEG stream was modified"
                );
                saw_dct_image = true;
            } else if filters == vec!["FlateDecode".to_owned()] {
                let decoded = stream.decompressed_content().unwrap_or_else(|error| {
                    panic!("failed to decompress existing Flate image: {error}")
                });
                assert_eq!(
                    decoded, raw_rgb,
                    "existing Flate image content was not preserved"
                );
                saw_flate_image = true;
            } else {
                panic!("unexpected image stream filters: {filters:?}");
            }
            continue;
        }

        let decoded = stream
            .decompressed_content()
            .unwrap_or_else(|error| panic!("failed to decode non-image stream: {error}"));
        if decoded
            .windows(content_needle.len())
            .any(|window| window == content_needle)
        {
            let filters = filter_names(&doc, &stream.dict);
            assert!(
                filters.iter().any(|name| name == "FlateDecode"),
                "unfiltered page content was not Flate-compressed; filters={filters:?}"
            );
            assert!(
                decoded.len() > 100_000,
                "decoded content stream unexpectedly short: {} bytes",
                decoded.len()
            );
            saw_flated_content = true;
        }
    }

    assert!(saw_dct_image, "DCT image stream was not found");
    assert!(saw_flate_image, "Flate image stream was not found");
    assert!(
        saw_flated_content,
        "compressed page content stream was not found"
    );
}

#[test]
fn damaged_documents_report_expected_codes_and_do_not_abort_batch() {
    let ws = Workspace::new();

    ws.write("bad/01-empty.pdf", assets::pdf_empty_pages_bytes())
        .unwrap();
    ws.write(
        "bad/02-mismatch.pdf",
        assets::pdf_page_count_mismatch_bytes(),
    )
    .unwrap();
    ws.write(
        "bad/03-cyclic.pdf",
        assets::pdf_cyclic_page_tree_bytes(),
    )
    .unwrap();
    ws.write(
        "bad/04-missing.pdf",
        assets::pdf_missing_page_object_bytes(),
    )
    .unwrap();
    ws.write("bad/05-truncated.pdf", assets::pdf_truncated_bytes())
        .unwrap();
    ws.write("bad/06-bad-xref.pdf", assets::pdf_bad_xref_bytes())
        .unwrap();
    ws.write(
        "bad/07-corrupt-header.pdf",
        assets::pdf_corrupt_header_bytes(),
    )
    .unwrap();
    ws.write("bad/08-encrypted.pdf", assets::pdf_encrypted_bytes())
        .unwrap();

    let result = ws.run(["pdf", "compress", "bad", "-o", "bad-out"]);
    result.assert_exit_code(1).assert_stdout_empty();
    assert_eq!(
        result.stderr_lines(),
        vec![
            "FAIL INVALID_PDF 01-empty.pdf",
            "FAIL INVALID_PDF 02-mismatch.pdf",
            "FAIL INVALID_PDF 03-cyclic.pdf",
            "FAIL INVALID_PDF 04-missing.pdf",
            "FAIL INVALID_PDF 05-truncated.pdf",
            "FAIL INVALID_PDF 06-bad-xref.pdf",
            "FAIL INVALID_PDF 07-corrupt-header.pdf",
            "FAIL ENCRYPTED 08-encrypted.pdf",
            "summary total=8 ok=0 skipped=0 failed=8",
        ]
    );
}

#[test]
fn page_range_failures_are_per_file_and_do_not_expand_huge_intervals() {
    let ws = Workspace::new();
    ws.write(
        "range-in/long.pdf",
        assets::pdf_labeled_bytes("long", 3),
    )
    .unwrap();
    ws.write(
        "range-in/short.pdf",
        assets::pdf_labeled_bytes("short", 2),
    )
    .unwrap();

    let batch = ws.run([
        "pdf",
        "extract",
        "range-in",
        "--pages",
        "1-3",
        "-o",
        "range-out",
    ]);
    batch.assert_exit_code(1).assert_stdout_empty();
    assert_eq!(
        batch.stderr_lines(),
        vec![
            "FAIL PAGE_RANGE short.pdf",
            "summary total=2 ok=1 skipped=0 failed=1",
        ]
    );

    let long_output = ws.path("range-out/long.pdf.pdf");
    assert_nonempty_file(&long_output);
    let long_doc = load_pdf(&long_output);
    assert_page_markers(
        &long_doc,
        &["long page 1", "long page 2", "long page 3"],
    );
    assert!(!ws.path("range-out/short.pdf.pdf").exists());

    let huge = ws.run([
        "pdf",
        "extract",
        "range-in/long.pdf",
        "--pages",
        "1-1000000000",
        "-o",
        "huge-range.pdf",
    ]);
    huge.assert_exit_code(1).assert_stdout_empty();
    assert_eq!(
        huge.stderr_lines(),
        vec![
            "FAIL PAGE_RANGE long.pdf",
            "summary total=1 ok=0 skipped=0 failed=1",
        ]
    );
    assert!(!ws.path("huge-range.pdf").exists());
}

#[test]
fn limits_reject_excessive_pdf_page_counts() {
    let ws = Workspace::new();
    ws.write("many.pdf", assets::pdf_many_pages_bytes(1001))
        .unwrap();
    ws.write("split201.pdf", assets::pdf_many_pages_bytes(201))
        .unwrap();

    let oversized = ws.run(["pdf", "compress", "many.pdf", "-o", "many-out.pdf"]);
    oversized.assert_exit_code(1).assert_stdout_empty();
    assert_eq!(
        oversized.stderr_lines(),
        vec![
            "FAIL LIMIT many.pdf",
            "summary total=1 ok=0 skipped=0 failed=1",
        ]
    );
    assert!(!ws.path("many-out.pdf").exists());

    let split_limit = ws.run([
        "pdf",
        "split",
        "split201.pdf",
        "-o",
        "split201-out",
    ]);
    split_limit.assert_exit_code(1).assert_stdout_empty();
    assert_eq!(
        split_limit.stderr_lines(),
        vec![
            "FAIL LIMIT split201.pdf",
            "summary total=1 ok=0 skipped=0 failed=1",
        ]
    );
}

#[test]
fn invalid_page_lists_and_angles_are_startup_errors() {
    let ws = Workspace::new();
    ws.write("doc.pdf", assets::pdf_labeled_bytes("args", 3))
        .unwrap();

    let huge_number = "9999999999999999999999999999999999999999999999999999999999999999999999999999999999";

    for pages in [
        "0",
        "3-2",
        "1,1",
        "1-2,2",
        "1,,2",
        "1-",
        huge_number,
    ] {
        let result = ws.run([
            "pdf",
            "extract",
            "doc.pdf",
            "--pages",
            pages,
            "-o",
            "bad.pdf",
        ]);
        result
            .assert_startup_error("ARGS")
            .assert_stdout_empty();
        assert!(
            !ws.path("bad.pdf").exists(),
            "startup argument error for pages={pages:?} must not create output"
        );
    }

    let invalid_angle = ws.run([
        "pdf",
        "rotate",
        "doc.pdf",
        "--angle",
        "45",
        "-o",
        "bad.pdf",
    ]);
    invalid_angle
        .assert_startup_error("ARGS")
        .assert_stdout_empty();
    assert!(!ws.path("bad.pdf").exists());
}

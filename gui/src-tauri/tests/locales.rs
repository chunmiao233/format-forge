use std::collections::{BTreeMap, BTreeSet};

const ZH_CN_JSON: &str = include_str!("../../locales/zh-CN.json");
const EN_US_JSON: &str = include_str!("../../locales/en-US.json");

type Catalog = BTreeMap<String, String>;

fn load_catalog(raw: &str) -> Catalog {
    serde_json::from_str(raw).expect("locale must be a flat JSON object of strings")
}

fn assert_non_empty(catalog: &Catalog, language: &str) {
    for (key, value) in catalog {
        assert!(!key.is_empty(), "{language}: locale key is empty");
        assert!(
            !value.trim().is_empty(),
            "{language}: value for `{key}` is empty"
        );
    }
}

fn placeholders(value: &str) -> BTreeSet<String> {
    let mut result = BTreeSet::new();
    let mut cursor = 0usize;

    while let Some(relative_start) = value[cursor..].find('{') {
        let start = cursor + relative_start;
        let body_start = start + 1;

        let Some(relative_end) = value[body_start..].find('}') else {
            break;
        };

        let end = body_start + relative_end;
        let name = &value[body_start..end];

        if !name.is_empty() {
            result.insert(name.to_owned());
        }

        cursor = end + 1;
    }

    result
}

fn assert_exact_placeholders(value: &str, expected: &[&str]) {
    let actual = placeholders(value);
    let expected = expected
        .iter()
        .map(|name| (*name).to_owned())
        .collect::<BTreeSet<String>>();

    assert_eq!(actual, expected);
}

fn assert_contains_value(catalog: &Catalog, expected: &str) {
    assert!(
        catalog.values().any(|value| value == expected),
        "missing locale value: {expected}"
    );
}

#[test]
fn catalogs_are_flat_non_empty_and_have_identical_keys() {
    let zh = load_catalog(ZH_CN_JSON);
    let en = load_catalog(EN_US_JSON);

    assert_non_empty(&zh, "zh-CN");
    assert_non_empty(&en, "en-US");

    let missing_in_en = zh
        .keys()
        .filter(|key| !en.contains_key(*key))
        .map(String::as_str)
        .collect::<Vec<_>>();
    assert!(
        missing_in_en.is_empty(),
        "keys missing from en-US: {missing_in_en:?}"
    );

    let missing_in_zh = en
        .keys()
        .filter(|key| !zh.contains_key(*key))
        .map(String::as_str)
        .collect::<Vec<_>>();
    assert!(
        missing_in_zh.is_empty(),
        "keys missing from zh-CN: {missing_in_zh:?}"
    );
}

#[test]
fn required_ui_keys_exist_in_both_languages() {
    let zh = load_catalog(ZH_CN_JSON);
    let en = load_catalog(EN_US_JSON);

    let required_keys = [
        "home.image",
        "home.audio",
        "home.video",
        "home.pdf",
        "pdf.action.merge",
        "pdf.action.split",
        "pdf.action.rotate",
        "pdf.action.extract",
        "pdf.action.compress",
        "file.add",
        "file.remove",
        "file.clear",
        "file.empty",
        "file.wrongType",
        "batch.start",
        "batch.cancel",
        "batch.open",
        "progress.unknown",
        "status.cancelled",
        "status.cleanupFailed",
        "settings.title",
        "settings.language",
        "settings.unsaved",
        "settings.missingDir",
        "app.webview",
    ];

    for key in required_keys {
        assert!(
            zh.contains_key(key),
            "zh-CN is missing required key `{key}`"
        );
        assert!(
            en.contains_key(key),
            "en-US is missing required key `{key}`"
        );
    }
}

#[test]
fn placeholders_match_and_required_placeholders_are_present() {
    let zh = load_catalog(ZH_CN_JSON);
    let en = load_catalog(EN_US_JSON);

    for key in zh.keys() {
        let zh_value = zh.get(key).expect("zh-CN key exists");
        let en_value = en
            .get(key)
            .unwrap_or_else(|| panic!("en-US is missing key `{key}`"));

        assert_eq!(
            placeholders(zh_value),
            placeholders(en_value),
            "placeholder mismatch for `{key}`"
        );
    }

    assert_exact_placeholders(
        zh.get("file.wrongType").expect("file.wrongType exists"),
        &["name", "section"],
    );
    assert_exact_placeholders(
        en.get("file.wrongType").expect("file.wrongType exists"),
        &["name", "section"],
    );

    assert_exact_placeholders(
        zh.get("progress.unknown").expect("progress.unknown exists"),
        &["time"],
    );
    assert_exact_placeholders(
        en.get("progress.unknown").expect("progress.unknown exists"),
        &["time"],
    );

    assert_exact_placeholders(
        zh.get("status.cleanupFailed")
            .expect("status.cleanupFailed exists"),
        &["path"],
    );
    assert_exact_placeholders(
        en.get("status.cleanupFailed")
            .expect("status.cleanupFailed exists"),
        &["path"],
    );
}

#[test]
fn all_diagnostic_codes_have_reason_and_action_in_both_languages() {
    let zh = load_catalog(ZH_CN_JSON);
    let en = load_catalog(EN_US_JSON);

    let diagnostic_codes: [&str; 20] = [
        "ARGS",
        "INPUT",
        "OUTPUT",
        "POOL",
        "SPECIAL",
        "UNSUPPORTED",
        "EXISTS",
        "PATH",
        "COLLISION",
        "IO",
        "LIMIT",
        "ENGINE",
        "TRANSCODE",
        "INVALID_IMAGE",
        "ENCODE",
        "INVALID_PDF",
        "ENCRYPTED",
        "PAGE_RANGE",
        "PDF_WRITE",
        "INTERNAL",
    ];

    for code in diagnostic_codes {
        let reason_key = format!("error.{code}.reason");
        let action_key = format!("error.{code}.action");

        for (language, catalog) in [("zh-CN", &zh), ("en-US", &en)] {
            for (kind, key) in [("reason", &reason_key), ("action", &action_key)] {
                let value = catalog
                    .get(key)
                    .unwrap_or_else(|| panic!("{language}: missing {kind} key `{key}` for {code}"));

                assert!(
                    !value.trim().is_empty(),
                    "{language}: empty {kind} text for {code}"
                );
            }
        }
    }

    let zh_limit_reason = zh
        .get("error.LIMIT.reason")
        .expect("error.LIMIT.reason exists");
    let en_limit_reason = en
        .get("error.LIMIT.reason")
        .expect("error.LIMIT.reason exists");

    assert_exact_placeholders(zh_limit_reason, &["limits"]);
    assert_exact_placeholders(en_limit_reason, &["limits"]);
}

#[test]
fn complete_limit_descriptions_exist_in_both_languages() {
    let zh = load_catalog(ZH_CN_JSON);
    let en = load_catalog(EN_US_JSON);

    assert_contains_value(
        &zh,
        "每张最多 64 MiB，输入和输出每边最多 16384 像素，总像素各不超过 40000000。",
    );
    assert_contains_value(
        &zh,
        "合并限 2–64 份，每份最多 128 MiB，合计最多 256 MiB 和 1000 页。",
    );
    assert_contains_value(&zh, "拆分每份最多 128 MiB、200 页。");
    assert_contains_value(&zh, "每份最多 128 MiB、1000 页。");

    assert_contains_value(
        &en,
        "Each input is limited to 64 MiB. Input and output are each limited to 16384 pixels per side and 40000000 pixels overall.",
    );
    assert_contains_value(
        &en,
        "Merge 2–64 files of up to 128 MiB each, with at most 256 MiB and 1000 pages in total.",
    );
    assert_contains_value(
        &en,
        "Each PDF to split is limited to 128 MiB and 200 pages.",
    );
    assert_contains_value(&en, "Each PDF is limited to 128 MiB and 1000 pages.");
}

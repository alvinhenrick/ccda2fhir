//! Robustness tests: corrupt the synthetic fixtures in many deterministic ways and check that
//! conversion never panics, never overflows the stack, finishes quickly, and never puts document
//! text in its report.
//!
//! These are not a replacement for fuzzing with a coverage-guided fuzzer (see `fuzz/`), but they
//! run on every CI build and every failure is reproducible from the printed case id.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ccda2fhir::{convert, Options};

/// Text that appears in the fixtures and must never reach a report.
const PHI_MARKERS: &[&str] = &[
    "Lee",
    "Example",
    "Doe",
    "MRN-",
    "1234567893",
    "Walk daily",
    "Penicillin",
    "Midstream",
    "Urine",
];

fn fixtures() -> Vec<(String, String)> {
    let dir: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut out: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "xml"))
        .map(|e| {
            (
                e.path().file_stem().unwrap().to_string_lossy().into_owned(),
                std::fs::read_to_string(e.path()).unwrap(),
            )
        })
        .collect();
    out.sort();
    out
}

/// A tiny deterministic generator (xorshift), so cases are reproducible without a dependency.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % (n.max(1) as u64)).unwrap()
    }
}

/// Convert and check the invariants. `case` identifies the input without printing it.
fn check(case: &str, input: &[u8]) {
    let start = Instant::now();
    let result = convert(input, &Options::default());
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "{case}: conversion was too slow"
    );
    if let Ok(conversion) = result {
        // Output must serialize and every report entry must be free of document text.
        let json = serde_json::to_string(&conversion.bundle.to_json());
        assert!(json.is_ok(), "{case}: bundle did not serialize");
        for issue in &conversion.report.issues {
            let text = format!("{} {}", issue.code, issue.message);
            for marker in PHI_MARKERS {
                assert!(
                    !text.contains(marker),
                    "{case}: report entry {} contains document text",
                    issue.code
                );
            }
        }
    } else if let Err(e) = result {
        let text = e.to_string();
        for marker in PHI_MARKERS {
            assert!(
                !text.contains(marker),
                "{case}: error contains document text"
            );
        }
    }
}

#[test]
fn truncated_documents_do_not_panic() {
    for (name, xml) in fixtures() {
        let bytes = xml.as_bytes();
        for i in 0..=128 {
            let cut = bytes.len() * i / 128;
            check(&format!("{name}/truncate-{i}"), &bytes[..cut]);
        }
    }
}

#[test]
fn random_byte_damage_does_not_panic() {
    for (name, xml) in fixtures() {
        for seed in 1..=150u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let mut b = xml.clone().into_bytes();
            for _ in 0..=rng.below(6) {
                if b.is_empty() {
                    break;
                }
                let at = rng.below(b.len());
                match rng.below(3) {
                    0 => b[at] = b"<>&\"' =/"[rng.below(8)],
                    1 => {
                        let end = (at + 1 + rng.below(30)).min(b.len());
                        b.drain(at..end);
                    }
                    _ => {
                        let end = (at + 1 + rng.below(60)).min(b.len());
                        let chunk = b[at..end].to_vec();
                        let to = rng.below(b.len());
                        b.splice(to..to, chunk);
                    }
                }
            }
            check(&format!("{name}/damage-{seed}"), &b);
        }
    }
}

/// Replace attribute values with hostile ones while keeping the XML well formed.
#[test]
fn hostile_attribute_values_do_not_panic() {
    let values = [
        "",
        " ",
        "-",
        "0",
        "99999999999999999999999999999999999999",
        "-1e999",
        "NaN",
        "1.2.3.4.5.6.7.8.9.10.11.12.13.14.15.16.17.18",
        "２０２４０１０１",
        "20241301",
        "20240230",
        "2024",
        "20240101250000",
        "20240101120000+9999",
        "\u{202e}rtl",
        "a\u{0}b",
        "ÿ",
    ];
    for (name, xml) in fixtures() {
        for attr in [
            "code",
            "value",
            "codeSystem",
            "root",
            "extension",
            "unit",
            "nullFlavor",
        ] {
            for (i, v) in values.iter().enumerate() {
                let needle = format!(" {attr}=\"");
                let mut out = String::new();
                let mut rest = xml.as_str();
                while let Some(pos) = rest.find(&needle) {
                    let after = pos + needle.len();
                    out.push_str(&rest[..after]);
                    out.push_str(
                        &v.replace('&', "&amp;")
                            .replace('<', "&lt;")
                            .replace('"', "&quot;"),
                    );
                    let tail = &rest[after..];
                    let end = tail.find('"').unwrap_or(tail.len());
                    rest = &tail[end..];
                }
                out.push_str(rest);
                check(&format!("{name}/{attr}-{i}"), out.as_bytes());
            }
        }
    }
}

/// Elements whose content is an `IVL_TS`.
const INTERVALS: &[&str] = &["effectiveTime", "time", "validTime", "useablePeriod"];

/// Each interval whose first child is a `low`: that `low` element's byte range, and where the
/// interval closes.
fn intervals(xml: &str) -> Vec<(std::ops::Range<usize>, usize)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(pos) = xml[from..].find("<low ") {
        let low = from + pos;
        from = low + 1;
        let Some(len) = xml[low..].find("/>") else {
            break;
        };
        let open = xml[..low].trim_end();
        let name = open
            .rfind('<')
            .map(|i| &open[i + 1..])
            .and_then(|tag| tag.split([' ', '>']).next())
            .unwrap_or_default();
        if !open.ends_with('>') || open.ends_with("/>") || !INTERVALS.contains(&name) {
            continue;
        }
        let low_end = low + len + 2;
        if let Some(close) = xml[low_end..].find(&format!("</{name}>")) {
            out.push((low..low_end, low_end + close));
        }
    }
    out
}

/// The byte range of the `value` attribute of the element that starts at `element`.
fn value_attribute(xml: &str, element: usize) -> Option<std::ops::Range<usize>> {
    let tag = &xml[element..element + xml[element..].find('>')?];
    let start = element + tag.find(" value=\"")? + " value=\"".len();
    Some(start..start + xml[start..].find('"')?)
}

/// The path to every object whose `start` and `end` break FHIR per-1: the end is before the start
/// (dates, and times in one offset, compare as text; others are not checked), or they are written
/// to different precisions and agree as far as both go, which FHIRPath compares as empty.
fn unordered(value: &serde_json::Value, path: &str, out: &mut BTreeSet<String>) {
    match value {
        serde_json::Value::Array(items) => {
            for v in items {
                unordered(v, &format!("{path}[]"), out);
            }
        }
        serde_json::Value::Object(map) => {
            if let (Some(s), Some(e)) = (
                map.get("start").and_then(|v| v.as_str()),
                map.get("end").and_then(|v| v.as_str()),
            ) {
                let precision = |v: &str| if v.contains('T') { usize::MAX } else { v.len() };
                let n = precision(s).min(precision(e)).min(10);
                let after = if s.contains('T') && e.contains('T') {
                    s.len() == e.len() && s[s.len() - 6..] == e[e.len() - 6..] && s > e
                } else {
                    s[..n] > e[..n]
                };
                if after || (precision(s) != precision(e) && s[..n] == e[..n]) {
                    out.insert(path.to_owned());
                }
            }
            for (k, v) in map {
                unordered(v, &format!("{path}.{k}"), out);
            }
        }
        _ => {}
    }
}

/// True if the converter reads the interval whose `low` was removed to give `without_low`: the
/// output changes, and not only by losing the report that the whole time was omitted.
fn reads(
    original: Option<&(serde_json::Value, Vec<&'static str>)>,
    without_low: Option<&(serde_json::Value, Vec<&'static str>)>,
) -> bool {
    let omitted = |c: Option<&(serde_json::Value, Vec<&'static str>)>| {
        c.map_or(0, |(_, codes)| {
            codes
                .iter()
                .filter(|&&code| code == "participant.time.unsupported")
                .count()
        })
    };
    without_low != original && omitted(without_low) == omitted(original)
}

fn convert_json(input: &str) -> Option<(serde_json::Value, Vec<&'static str>)> {
    convert(input.as_bytes(), &Options::default())
        .ok()
        .map(|c| {
            let codes = c.report.issues.iter().map(|i| i.code).collect();
            (c.bundle.to_json(), codes)
        })
}

/// Swap the `low` and `high` of each interval in turn. Nothing in the output may end before it
/// starts (FHIR per-1).
#[test]
fn reversed_intervals_never_end_before_they_start() {
    let mut failures = BTreeSet::new();
    let (mut swaps, mut reported) = (0, 0);
    for (name, xml) in fixtures() {
        for (low, close) in intervals(&xml) {
            let Some(high) = xml[low.end..close].find("<high ").map(|h| low.end + h) else {
                continue;
            };
            let (Some(a), Some(b)) = (
                value_attribute(&xml, low.start),
                value_attribute(&xml, high),
            ) else {
                continue;
            };
            if xml[a.clone()] == xml[b.clone()] {
                continue;
            }
            let input = format!(
                "{}{}{}{}{}",
                &xml[..a.start],
                &xml[b.clone()],
                &xml[a.end..b.start],
                &xml[a.clone()],
                &xml[b.end..]
            );
            let Some((bundle, codes)) = convert_json(&input) else {
                continue;
            };
            swaps += 1;
            let mut paths = BTreeSet::new();
            unordered(&bundle, "", &mut paths);
            failures.extend(
                paths
                    .into_iter()
                    .map(|p| format!("{name}: the interval at byte {} gives {p}", low.start)),
            );
            reported += usize::from(codes.contains(&"interval.reversed"));
        }
    }
    assert!(swaps > 0 && reported > 0);
    assert!(
        failures.is_empty(),
        "reversed intervals:\n{}",
        failures.into_iter().collect::<Vec<_>>().join("\n")
    );
}

/// Give each interval's `high` its `low` cut to a coarser precision (a time to its date, a date
/// to its month, a month to its year). FHIRPath compares such ends as empty, so nothing in the
/// output may keep them (FHIR per-1).
#[test]
fn interval_ends_of_mixed_precision_share_one() {
    let mut failures = BTreeSet::new();
    let (mut cuts, mut reported) = (0, 0);
    for (name, xml) in fixtures() {
        for (low, close) in intervals(&xml) {
            let Some(high) = xml[low.end..close].find("<high ").map(|h| low.end + h) else {
                continue;
            };
            let (Some(a), Some(b)) = (
                value_attribute(&xml, low.start),
                value_attribute(&xml, high),
            ) else {
                continue;
            };
            let digits = xml[a.clone()]
                .bytes()
                .take_while(u8::is_ascii_digit)
                .count();
            let Some(coarser) = [8, 6, 4].into_iter().find(|&n| n < digits) else {
                continue;
            };
            let input = format!(
                "{}{}{}",
                &xml[..b.start],
                &xml[a.start..a.start + coarser],
                &xml[b.end..]
            );
            let Some((bundle, codes)) = convert_json(&input) else {
                continue;
            };
            cuts += 1;
            let mut paths = BTreeSet::new();
            unordered(&bundle, "", &mut paths);
            failures.extend(
                paths
                    .into_iter()
                    .map(|p| format!("{name}: the interval at byte {} gives {p}", low.start)),
            );
            reported += usize::from(codes.contains(&"interval.precision.reduced"));
        }
    }
    assert!(
        failures.is_empty(),
        "ends of mixed precision:\n{}",
        failures.into_iter().collect::<Vec<_>>().join("\n")
    );
    assert!(cuts > 0 && reported > 0);
}

/// Give each interval that has only a `low` a `width`, then turn the `low` into a `center`.
/// Where the converter reads the interval, neither may vanish without changing the output or the
/// report.
#[test]
fn interval_width_and_center_are_never_dropped_silently() {
    let mut failures = BTreeSet::new();
    let mut checked = 0;
    for (name, xml) in fixtures() {
        let original = convert_json(&xml);
        for (low, close) in intervals(&xml) {
            if ["<high", "<width", "<center"]
                .iter()
                .any(|t| xml[low.end..close].contains(t))
            {
                continue;
            }
            let Some(value) = value_attribute(&xml, low.start).map(|v| &xml[v]) else {
                continue;
            };
            let without_low = convert_json(&format!("{}{}", &xml[..low.start], &xml[low.end..]));
            if !reads(original.as_ref(), without_low.as_ref()) {
                continue;
            }
            checked += 1;
            let width = convert_json(&format!(
                "{}<width value=\"2\" unit=\"d\"/>{}",
                &xml[..low.end],
                &xml[low.end..]
            ));
            if width == original {
                failures.insert(format!("{name}: a width at byte {} is dropped", low.start));
            }
            let center = convert_json(&format!(
                "{}<center value=\"{value}\"/>{}",
                &xml[..low.start],
                &xml[low.end..]
            ));
            if center == without_low {
                failures.insert(format!("{name}: a center at byte {} is dropped", low.start));
            }
        }
    }
    assert!(checked > 0);
    assert!(
        failures.is_empty(),
        "silently dropped:\n{}",
        failures.into_iter().collect::<Vec<_>>().join("\n")
    );
}

/// The element named `name` that opens at `open`, through its close tag. `None` if it closes
/// itself.
fn element(xml: &str, open: usize, name: &str) -> Option<std::ops::Range<usize>> {
    let tag = open + xml[open..].find('>')?;
    if xml[..tag].ends_with('/') {
        return None;
    }
    let close = format!("</{name}>");
    Some(open..tag + xml[tag..].find(&close)? + close.len())
}

/// Give each performer and participant with no `time` one, in turn. Where the converter maps the
/// party, the time must change the output or the report.
#[test]
fn participation_times_are_never_dropped_silently() {
    let mut failures = BTreeSet::new();
    let mut checked = 0;
    for (name, xml) in fixtures() {
        let original = convert_json(&xml);
        for tag in ["performer", "participant", "encounterParticipant"] {
            let open = format!("<{tag}");
            let mut from = 0;
            while let Some(pos) = xml[from..].find(&open) {
                let start = from + pos;
                from = start + 1;
                if !xml[start + open.len()..].starts_with([' ', '>']) {
                    continue;
                }
                let Some(range) = element(&xml, start, tag) else {
                    continue;
                };
                if xml[range.clone()].contains("<time") {
                    continue;
                }
                let without =
                    convert_json(&format!("{}{}", &xml[..range.start], &xml[range.end..]));
                // A party the converter does not map.
                if without == original {
                    continue;
                }
                checked += 1;
                let body = start + xml[start..].find('>').unwrap() + 1;
                let timed = convert_json(&format!(
                    "{}<time><low value=\"19990101\"/></time>{}",
                    &xml[..body],
                    &xml[body..]
                ));
                if timed == original {
                    failures.insert(format!("{name}: the time of the {tag} at byte {start}"));
                }
            }
        }
    }
    assert!(checked > 0);
    assert!(
        failures.is_empty(),
        "silently dropped:\n{}",
        failures.into_iter().collect::<Vec<_>>().join("\n")
    );
}

/// Give each interval that starts with a `low` a `value` as well, in turn. Where the converter
/// reads the interval, neither the value nor the low may vanish without a report.
#[test]
fn an_interval_value_beside_its_parts_is_never_dropped_silently() {
    let mut failures = BTreeSet::new();
    let mut checked = 0;
    for (name, xml) in fixtures() {
        let Some(original) = convert_json(&xml) else {
            continue;
        };
        let count =
            |bundle: &serde_json::Value, text: &str| bundle.to_string().matches(text).count();
        for (low, _) in intervals(&xml) {
            let Some(value) = value_attribute(&xml, low.start).map(|v| &xml[v]) else {
                continue;
            };
            let open = xml[..low.start].rfind('<').unwrap();
            if xml[open..low.start].contains(" value=") {
                continue;
            }
            let without_low = convert_json(&format!("{}{}", &xml[..low.start], &xml[low.end..]));
            if !reads(Some(&original), without_low.as_ref()) {
                continue;
            }
            let tag_end = open + xml[open..].find('>').unwrap();
            let Some((bundle, codes)) = convert_json(&format!(
                "{} value=\"19990101\"{}",
                &xml[..tag_end],
                &xml[tag_end..]
            )) else {
                continue;
            };
            checked += 1;
            let reported = codes.len() > original.1.len();
            let digits: String = value.chars().take_while(char::is_ascii_digit).collect();
            let date = match digits.len() {
                0..=5 => digits.get(..4).unwrap_or_default().to_owned(),
                6 | 7 => format!("{}-{}", &digits[..4], &digits[4..6]),
                _ => format!("{}-{}-{}", &digits[..4], &digits[4..6], &digits[6..8]),
            };
            if count(&bundle, &date) < count(&original.0, &date) && !reported {
                failures.insert(format!("{name}: the low at byte {} is dropped", low.start));
            }
            if count(&bundle, "1999-01-01") == 0 && !reported {
                failures.insert(format!(
                    "{name}: the value beside byte {} is dropped",
                    low.start
                ));
            }
        }
    }
    assert!(checked > 0);
    assert!(
        failures.is_empty(),
        "silently dropped:\n{}",
        failures.into_iter().collect::<Vec<_>>().join("\n")
    );
}

/// Write each signer's or author's `time` as an interval from it to a later end. The time it
/// gives is the start, so the bundle is unchanged, and the end is reported.
#[test]
fn a_time_of_signing_written_as_an_interval_keeps_its_start() {
    let mut failures = BTreeSet::new();
    let mut checked = 0;
    for (name, xml) in fixtures() {
        let Some(original) = convert_json(&xml) else {
            continue;
        };
        for (tag, entity) in [
            ("<author>", "<assignedAuthor"),
            ("<legalAuthenticator>", "<assignedEntity"),
            ("<authenticator>", "<assignedEntity"),
        ] {
            let mut from = 0;
            while let Some(pos) = xml[from..].find(tag) {
                let start = from + pos;
                from = start + 1;
                let Some(head) = xml[start..].find(entity).map(|e| start..start + e) else {
                    continue;
                };
                let Some(time) = xml[head.clone()]
                    .find("<time value=\"")
                    .map(|t| head.start + t)
                else {
                    continue;
                };
                let Some(value) = value_attribute(&xml, time).map(|v| &xml[v]) else {
                    continue;
                };
                let end = time + xml[time..].find("/>").unwrap() + 2;
                let Some((bundle, codes)) = convert_json(&format!(
                    "{}<time><low value=\"{value}\"/><high value=\"20991231\"/></time>{}",
                    &xml[..time],
                    &xml[end..]
                )) else {
                    continue;
                };
                checked += 1;
                if bundle != original.0 {
                    failures.insert(format!("{name}: the {tag} time at byte {time} changes"));
                }
                if codes.len() <= original.1.len() {
                    failures.insert(format!("{name}: the {tag} time's end at byte {time}"));
                }
            }
        }
    }
    assert!(checked > 0);
    assert!(
        failures.is_empty(),
        "intervals as signing times:\n{}",
        failures.into_iter().collect::<Vec<_>>().join("\n")
    );
}

#[test]
fn repeated_sections_do_not_blow_up() {
    for (name, xml) in fixtures() {
        let (Some(start), Some(end)) =
            (xml.find("<structuredBody>"), xml.find("</structuredBody>"))
        else {
            continue;
        };
        let inner = &xml[start + "<structuredBody>".len()..end];
        let big = format!(
            "{}<structuredBody>{}</structuredBody>{}",
            &xml[..start],
            inner.repeat(200),
            &xml[end + "</structuredBody>".len()..]
        );
        check(&format!("{name}/repeat-200"), big.as_bytes());
    }
}

fn wrap(open: &str, close: &str, depth: usize) -> String {
    format!(
        r#"<ClinicalDocument xmlns="urn:hl7-org:v3"><component><structuredBody><component><section><entry>{}{}</entry></section></component></structuredBody></component></ClinicalDocument>"#,
        open.repeat(depth),
        close.repeat(depth)
    )
}

#[test]
fn deep_nesting_is_an_error_not_a_stack_overflow() {
    for depth in [10, 100, 1_000, 10_000, 100_000] {
        let nested = wrap(
            r#"<observation classCode="OBS" moodCode="EVN"><entryRelationship typeCode="COMP">"#,
            "</entryRelationship></observation>",
            depth,
        );
        check(&format!("nest-statements-{depth}"), nested.as_bytes());
        let sections = format!(
            r#"<ClinicalDocument xmlns="urn:hl7-org:v3"><component><structuredBody>{}{}</structuredBody></component></ClinicalDocument>"#,
            "<component><section>".repeat(depth),
            "</section></component>".repeat(depth)
        );
        check(&format!("nest-sections-{depth}"), sections.as_bytes());
        let plain = format!("{}{}", "<a>".repeat(depth), "</a>".repeat(depth));
        check(&format!("nest-plain-{depth}"), plain.as_bytes());
    }
}

#[test]
fn huge_values_are_handled() {
    let big = "x".repeat(8 * 1024 * 1024);
    let xml = format!(
        r#"<ClinicalDocument xmlns="urn:hl7-org:v3"><id root="{big}" extension="{big}"/><title>{big}</title></ClinicalDocument>"#
    );
    check("huge-attribute", xml.as_bytes());
    let many = format!(
        r#"<ClinicalDocument xmlns="urn:hl7-org:v3"><component><structuredBody>{}</structuredBody></component></ClinicalDocument>"#,
        "<component><section/></component>".repeat(100_000)
    );
    check("many-empty-sections", many.as_bytes());
}

#[test]
fn hostile_markup_is_rejected_or_ignored() {
    let cases = [
        "",
        "\u{feff}",
        "not xml",
        "<?xml version=\"1.0\"?>",
        "<!DOCTYPE x [<!ENTITY a \"aaaaaaaaaa\"><!ENTITY b \"&a;&a;&a;&a;&a;&a;&a;&a;\">]><ClinicalDocument xmlns=\"urn:hl7-org:v3\">&b;</ClinicalDocument>",
        "<ClinicalDocument xmlns=\"urn:hl7-org:v3\"><![CDATA[x]]></ClinicalDocument>",
        "<ClinicalDocument xmlns=\"urn:other\"/>",
        "<ClinicalDocument/>",
        "<ClinicalDocument xmlns=\"urn:hl7-org:v3\"><?pi x?><!-- c --></ClinicalDocument>",
    ];
    for (i, c) in cases.iter().enumerate() {
        check(&format!("hostile-{i}"), c.as_bytes());
    }
    check("invalid-utf8", &[0xff, 0xfe, 0x3c, 0x61, 0x3e]);
}

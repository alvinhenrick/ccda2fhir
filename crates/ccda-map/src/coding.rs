//! C-CDA coded values (`CD`/`CE`) to FHIR `CodeableConcept`, following the IG's "CDA Coding to
//! FHIR CodeableConcept" table.

use std::borrow::Cow;

use ccda_model::Code;
use ccda_terminology::{icd_10_cm_code, SystemSource, Terminology};
use serde_json::{json, Map, Value};

use crate::Report;

const ICD_10_CM: &str = "http://hl7.org/fhir/sid/icd-10-cm";

/// One `Coding` for a code, or `None` if it has no code value. The second value is the document's
/// own display when it was replaced by the official one.
fn coding(
    code: &Code,
    terminology: &dyn Terminology,
    report: &mut Report,
) -> Option<(Value, Option<String>)> {
    // A code with stray whitespace around it is not a valid code (LOINC rejects '46008-9 ').
    let written = code.code.as_deref()?.trim();
    if written.is_empty() {
        return None;
    }
    let mut value = Cow::Borrowed(written);
    let mut coding = Map::new();
    match terminology.system_for_code(
        code.code_system.as_deref(),
        code.code_system_name.as_deref(),
        written,
    ) {
        Some((system, source)) => {
            match source {
                SystemSource::Oid => {}
                SystemSource::UrnOid => report.info(
                    "coding.system.from-urn-oid",
                    "a codeSystem is an OID written as a urn:oid: URI; the OID was mapped as usual",
                ),
                SystemSource::Uri => report.info(
                    "coding.system.from-uri",
                    "a codeSystem is a FHIR system URI instead of an OID; it was used as the coding system",
                ),
                SystemSource::Name => report.info(
                    "coding.system.from-name",
                    "a code system was named instead of given as an OID; the coding system was taken from the name",
                ),
                SystemSource::AmbiguousName => report.warn(
                    "coding.system.from-ambiguous-name",
                    "a code system name can mean more than one code system; the one US documents mean by it was assumed from the code's form",
                ),
            }
            // FHIR writes an ICD-10-CM code in upper case with its period. Under a bare ICD-10
            // name, the warning already says the code's form was read.
            if system == ICD_10_CM {
                if let Some(Cow::Owned(normalized)) = icd_10_cm_code(written) {
                    if source != SystemSource::AmbiguousName {
                        report.info(
                            "coding.code.normalized",
                            "an ICD-10-CM code was not written as FHIR writes it; it was written in upper case with its period",
                        );
                    }
                    value = Cow::Owned(normalized);
                }
            }
            coding.insert("system".into(), json!(system));
        }
        None if code.code_system.is_some() => report.warn(
            "coding.system.invalid",
            "a codeSystem is not an OID; the coding system was omitted",
        ),
        None => report.warn(
            "coding.system.missing",
            "a code has no codeSystem; the coding system was omitted",
        ),
    }
    coding.insert("code".into(), json!(value));
    let mut replaced = None;
    if let Some(display) = code
        .display_name
        .as_ref()
        .map(|d| d.trim().to_owned())
        .filter(|d| !d.is_empty())
        .as_ref()
    {
        let official = coding
            .get("system")
            .and_then(Value::as_str)
            .and_then(|system| terminology.official_display(system, &value));
        match official.as_deref() {
            Some(o) if o != display => {
                report.info(
                    "coding.display.replaced",
                    "a display name differed from the official one; the official display was used and the original kept as text",
                );
                coding.insert("display".into(), json!(o));
                replaced = Some(display.clone());
            }
            _ => {
                coding.insert("display".into(), json!(display));
            }
        }
    }
    Some((Value::Object(coding), replaced))
}

fn is_nucc_grouping(code: &Code, terminology: &dyn Terminology) -> bool {
    let Some(value) = code.code.as_deref().map(str::trim) else {
        return false;
    };
    let v = value.as_bytes();
    v.len() == 10
        && v[..9].iter().all(u8::is_ascii_digit)
        && v[9] == b'X'
        && terminology
            .system_for_code(
                code.code_system.as_deref(),
                code.code_system_name.as_deref(),
                value,
            )
            .is_some_and(|(system, _)| system == "http://nucc.org/provider-taxonomy")
}

/// Display names that name no value, lower-cased: the v3 NullFlavor codes and displays of the
/// flavors that say there is no value, or none that can be named, and common forms of them. NA and
/// NI are left out, since they're also sodium and nickel, and so are the flavors of a quantity,
/// since TRC's display, "trace", is also a result.
const PLACEHOLDERS: &[&str] = &[
    "asked but unknown",
    "asku",
    "inv",
    "invalid",
    "masked",
    "msk",
    "n/a",
    "nask",
    "nav",
    "navu",
    "no information",
    "noinformation",
    "none",
    "not applicable",
    "not asked",
    "not available",
    "oth",
    "other",
    "temporarily unavailable",
    "un-encoded",
    "unc",
    "unencoded",
    "unk",
    "unknown",
];

/// Whether a display name only says the value is missing: it has no letter or digit, or it is a
/// placeholder, ignoring case, spacing and the punctuation around it.
fn is_placeholder(display: &str) -> bool {
    let name = display
        .trim_matches(|c: char| !c.is_alphanumeric())
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    name.is_empty() || PLACEHOLDERS.contains(&name.as_str())
}

/// The display name that stands in for text when nothing in a coded value has a code: the first
/// of the value's own and its translations' that isn't a placeholder, whatever its `nullFlavor`.
/// Senders write UNK or NI beside a name to say they have no code for it, so the flavor decides
/// only the report. A name under a flavor that says there is no value (the value's own, or its
/// translation's) is reported apart from one under no flavor or INV, OTH or UNC, which say the
/// value exists but is not in the code system.
fn uncoded_display<'a>(code: &'a Code, report: &mut Report) -> Option<&'a str> {
    let no_value =
        |c: &Code| !matches!(c.null_flavor.as_deref(), None | Some("INV" | "OTH" | "UNC"));
    let displays: Vec<(&str, bool)> = std::iter::once(code)
        .chain(code.translations.iter())
        .filter_map(|c| {
            let display = c.display_name.as_deref()?.trim();
            (!display.is_empty()).then_some((display, no_value(code) || no_value(c)))
        })
        .collect();
    let named = displays
        .iter()
        .find(|(display, _)| !is_placeholder(display));
    match named {
        Some((_, false)) => report.info(
            "coding.display.text-only",
            "a coded value has a display name but no code; the display name was kept as text and the code system left out",
        ),
        Some((_, true)) => report.info(
            "coding.null-flavor.display-kept",
            "a coded value has a display name but no code, and a nullFlavor that says it has no value; the display name names a value, so it was kept as text and the code system left out",
        ),
        None if displays.iter().any(|&(_, no_value)| no_value) => report.info(
            "coding.null-flavor.display-dropped",
            "a coded value has a display name but no code, and a nullFlavor that says it has no value; the display name only says the value is missing and was left out",
        ),
        None if !displays.is_empty() => report.info(
            "coding.display.placeholder-dropped",
            "a coded value has a display name but no code, and the display name only says the value is missing; it was left out",
        ),
        None => {}
    }
    named.map(|&(display, _)| display)
}

/// Map a coded value (and its translations) to a FHIR `CodeableConcept`.
///
/// Returns `None` if there is no code, no translation with a code, no text, and no display name
/// that can stand in for text. A coded value with only a `nullFlavor` is the caller's to handle
/// (a data-absent-reason on the element).
pub fn map_codeable_concept(
    code: &Code,
    terminology: &dyn Terminology,
    report: &mut Report,
) -> Option<Value> {
    // A NUCC grouping code (nine digits and an X, like 200000000X) names a whole family of
    // specialties and is not in the code system the validators carry. The words are kept as text.
    let mut grouping_text: Option<String> = None;
    let mapped: Vec<(Value, Option<String>)> = std::iter::once(code)
        .chain(code.translations.iter())
        .filter_map(|c| {
            if is_nucc_grouping(c, terminology) {
                report.info(
                    "coding.nucc-grouping.text-only",
                    "a NUCC grouping code is not a code the validators know; its wording was kept as text and the code left out",
                );
                grouping_text = grouping_text.take().or_else(|| c.display_name.clone());
                return None;
            }
            coding(c, terminology, report)
        })
        .collect();
    // The first replaced display is the wording the document used for this concept.
    let original_display = mapped.iter().find_map(|(_, r)| r.clone());
    let codings: Vec<Value> = mapped.into_iter().map(|(c, _)| c).collect();

    if code.original_text.is_none() && code.original_text_reference.is_some() {
        report.info(
            "coding.original-text.reference-unresolved",
            "an originalText reference was not found in the section narrative; text was omitted",
        );
    }

    if codings.is_empty() && code.original_text.is_none() && grouping_text.is_none() {
        // A display name with no code is not a valid coded value, but it is the document's name
        // for the value.
        let display = uncoded_display(code, report)?;
        return Some(json!({ "text": display }));
    }
    let mut concept = Map::new();
    if !codings.is_empty() {
        concept.insert("coding".into(), json!(codings));
    }
    if let Some(text) = code
        .original_text
        .as_ref()
        .or(original_display.as_ref())
        .or(grouping_text.as_ref())
    {
        let text = text.trim();
        if !text.is_empty() {
            concept.insert("text".into(), json!(text));
        }
    }
    Some(Value::Object(concept))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccda_terminology::BuiltinTerminology;

    fn code(code: &str, system: &str) -> Code {
        Code {
            code: Some(code.into()),
            code_system: Some(system.into()),
            ..Code::default()
        }
    }

    fn map(c: &Code) -> (Option<Value>, Report) {
        let mut report = Report::default();
        (
            map_codeable_concept(c, &BuiltinTerminology, &mut report),
            report,
        )
    }

    #[test]
    fn unii_and_dicom_codes_are_written_under_their_fhir_systems() {
        for (value, oid, system) in [
            (
                "291P45F896",
                "2.16.840.1.113883.4.9",
                "http://fdasis.nlm.nih.gov",
            ),
            (
                "121109",
                "1.2.840.10008.2.16.4",
                "http://dicom.nema.org/resources/ontology/DCM",
            ),
        ] {
            let mut c = code(value, oid);
            c.display_name = Some("As written".into());
            let (v, r) = map(&c);
            assert_eq!(
                v.unwrap()["coding"][0],
                json!({ "system": system, "code": value, "display": "As written" }),
                "{oid}"
            );
            assert!(r.issues.is_empty(), "{oid}");
        }
    }

    #[test]
    fn nucc_grouping_code_is_kept_as_text_and_codes_are_trimmed() {
        let mut g = code("200000000X", "2.16.840.1.113883.6.101");
        g.display_name = Some("Allopathic & Osteopathic Physicians".into());
        let (v, r) = map(&g);
        assert_eq!(
            v.unwrap(),
            json!({ "text": "Allopathic & Osteopathic Physicians" })
        );
        assert!(r
            .issues
            .iter()
            .any(|i| i.code == "coding.nucc-grouping.text-only"));
        let (v, _) = map(&code("46008-9 ", "2.16.840.1.113883.6.1"));
        assert_eq!(v.unwrap()["coding"][0]["code"], "46008-9");
    }

    #[test]
    fn known_system_uses_the_uri_never_urn_oid() {
        let (v, r) = map(&code("8480-6", "2.16.840.1.113883.6.1"));
        assert_eq!(
            v.unwrap(),
            json!({ "coding": [{ "system": "http://loinc.org", "code": "8480-6" }] })
        );
        assert!(r.issues.is_empty());
    }

    #[test]
    fn unknown_system_falls_back_to_urn_oid() {
        let (v, _) = map(&code("X", "2.16.840.1.113883.4.123456789"));
        assert_eq!(
            v.unwrap()["coding"][0]["system"],
            "urn:oid:2.16.840.1.113883.4.123456789"
        );
    }

    #[test]
    fn display_text_and_translations_are_kept() {
        let mut c = code("8480-6", "2.16.840.1.113883.6.1");
        c.display_name = Some("Systolic blood pressure".into());
        c.original_text = Some("CCD".into());
        c.translations = vec![code("CCD", "1.2.3.4")];
        let (v, _) = map(&c);
        let v = v.unwrap();
        assert_eq!(v["coding"][0]["display"], "Systolic blood pressure");
        assert_eq!(v["coding"][1]["system"], "urn:oid:1.2.3.4");
        assert_eq!(v["text"], "CCD");
    }

    #[test]
    fn a_wrong_display_for_a_known_code_is_replaced_and_kept_as_text() {
        let mut c = code("29762-2", "2.16.840.1.113883.6.1");
        c.display_name = Some("Social history".into());
        let (v, r) = map(&c);
        let v = v.unwrap();
        assert_eq!(v["coding"][0]["display"], "Social history note");
        assert_eq!(v["text"], "Social history");
        assert!(r.issues.iter().any(|i| i.code == "coding.display.replaced"));
        // The report never carries the document's wording.
        assert!(r
            .issues
            .iter()
            .all(|i| !i.message.contains("Social history")));
    }

    #[test]
    fn a_correct_or_unknown_display_is_left_alone() {
        let mut c = code("29762-2", "2.16.840.1.113883.6.1");
        c.display_name = Some("Social history note".into());
        let (v, r) = map(&c);
        assert_eq!(v.unwrap().get("text"), None);
        assert!(r.issues.is_empty());
        let mut c = code("99999-9", "2.16.840.1.113883.6.1");
        c.display_name = Some("Whatever".into());
        let (v, _) = map(&c);
        assert_eq!(v.unwrap()["coding"][0]["display"], "Whatever");
    }

    #[test]
    fn missing_or_invalid_system_warns_and_omits_the_system() {
        let mut c = Code {
            code: Some("A".into()),
            ..Code::default()
        };
        let (v, r) = map(&c);
        assert!(v.unwrap()["coding"][0].get("system").is_none());
        assert_eq!(r.issues[0].code, "coding.system.missing");

        c.code_system = Some("Secret-system".into());
        let (_, r) = map(&c);
        assert_eq!(r.issues[0].code, "coding.system.invalid");
        assert!(!r.issues[0].message.contains("Secret"));
    }

    fn named(system: Option<&str>, name: Option<&str>, value: &str) -> Code {
        Code {
            code: Some(value.into()),
            code_system: system.map(Into::into),
            code_system_name: name.map(Into::into),
            ..Code::default()
        }
    }

    #[test]
    fn a_system_given_as_a_uri_or_a_name_is_recovered_and_reported() {
        use crate::Severity::{Info, Warning};
        const NAME: &str = "coding.system.from-name";
        const AMBIGUOUS: &str = "coding.system.from-ambiguous-name";
        const URI: &str = "coding.system.from-uri";
        const URN_OID: &str = "coding.system.from-urn-oid";
        for (system, name, issue, severity) in [
            (Some("ICD10CM"), None, NAME, Info),
            (Some("ICD-10-CM"), None, NAME, Info),
            (None, Some("ICD-10-CM"), NAME, Info),
            (Some("Secret-system"), Some("ICD-10-CM"), NAME, Info),
            (Some("ICD10"), None, AMBIGUOUS, Warning),
            (None, Some("ICD-10"), AMBIGUOUS, Warning),
            (Some(ICD_10_CM), None, URI, Info),
            (Some("urn:oid:2.16.840.1.113883.6.90"), None, URN_OID, Info),
        ] {
            let case = format!("{system:?} {name:?}");
            let (v, r) = map(&named(system, name, "E11.9"));
            assert_eq!(v.unwrap()["coding"][0]["system"], ICD_10_CM, "{case}");
            assert_eq!(r.issues.len(), 1, "{case}");
            assert_eq!(r.issues[0].code, issue, "{case}");
            assert_eq!(r.issues[0].severity, severity, "{case}");
            // The report never carries what the document wrote.
            for written in [system, name].into_iter().flatten() {
                assert!(!r.issues[0].message.contains(written), "{case}");
            }
        }
    }

    #[test]
    fn a_code_read_under_a_bare_icd_10_name_is_written_as_fhir_writes_it() {
        for (system, name) in [
            (Some("ICD10"), None),
            (None, Some("ICD-10")),
            // codeSystem's bare name is read before codeSystemName.
            (Some("ICD10"), Some("ICD-10-CM")),
        ] {
            for value in ["E119", "e119", "e11.9"] {
                let case = format!("{system:?} {name:?} {value}");
                let (v, r) = map(&named(system, name, value));
                assert_eq!(
                    v.unwrap(),
                    json!({ "coding": [{ "system": ICD_10_CM, "code": "E11.9" }] }),
                    "{case}"
                );
                // The warning is the only report.
                assert_eq!(r.issues.len(), 1, "{case}");
                assert_eq!(r.issues[0].code, "coding.system.from-ambiguous-name");
                assert_eq!(r.issues[0].severity, crate::Severity::Warning);
            }
        }
        // The official display is the one for the code as FHIR writes it.
        let mut c = named(Some("ICD10"), None, "E039");
        c.display_name = Some("Hypothyroidism".into());
        let v = map(&c).0.unwrap();
        assert_eq!(v["coding"][0]["code"], "E03.9");
        assert_eq!(v["coding"][0]["display"], "Hypothyroidism, unspecified");
        // An ICD-9-CM E code under a bare ICD-9 name is left as written.
        let (v, _) = map(&named(None, Some("ICD-9"), "E880"));
        assert_eq!(
            v.unwrap()["coding"][0],
            json!({ "system": "http://hl7.org/fhir/sid/icd-9-cm", "code": "E880" })
        );
    }

    #[test]
    fn an_icd_10_cm_code_found_any_other_way_is_written_as_fhir_writes_it_and_reported() {
        use crate::Severity::Info;
        const NORMALIZED: &str = "coding.code.normalized";
        for (system, found) in [
            ("2.16.840.1.113883.6.90", None),
            (
                "urn:oid:2.16.840.1.113883.6.90",
                Some("coding.system.from-urn-oid"),
            ),
            (ICD_10_CM, Some("coding.system.from-uri")),
            ("ICD10CM", Some("coding.system.from-name")),
        ] {
            for value in ["E119", "e119", "e11.9"] {
                let case = format!("{system} {value}");
                let (v, r) = map(&named(Some(system), None, value));
                assert_eq!(
                    v.unwrap(),
                    json!({ "coding": [{ "system": ICD_10_CM, "code": "E11.9" }] }),
                    "{case}"
                );
                let issues: Vec<_> = r.issues.iter().map(|i| (i.code, i.severity)).collect();
                let expected: Vec<_> = found.into_iter().chain([NORMALIZED]).collect();
                assert_eq!(
                    issues,
                    expected.into_iter().map(|c| (c, Info)).collect::<Vec<_>>(),
                    "{case}"
                );
                assert!(
                    !r.issues.iter().any(|i| i.message.contains(value)),
                    "{case}"
                );
            }
        }
        let oid = |value: &str| code(value, "2.16.840.1.113883.6.90");
        // A code already written as FHIR writes it is not reported.
        let (v, r) = map(&oid("E11.9"));
        assert_eq!(v.unwrap()["coding"][0]["code"], "E11.9");
        assert!(r.issues.is_empty());
        // A code without ICD-10-CM's form is kept as written.
        let (v, r) = map(&oid("V700"));
        assert_eq!(v.unwrap()["coding"][0]["code"], "V700");
        assert!(r.issues.is_empty());
        // The official display is the one for the code as FHIR writes it.
        let mut c = oid("e039");
        c.display_name = Some("Hypothyroidism".into());
        let (v, r) = map(&c);
        let v = v.unwrap();
        assert_eq!(v["coding"][0]["code"], "E03.9");
        assert_eq!(v["coding"][0]["display"], "Hypothyroidism, unspecified");
        assert_eq!(v["text"], "Hypothyroidism");
        let codes: Vec<_> = r.issues.iter().map(|i| i.code).collect();
        assert_eq!(codes, [NORMALIZED, "coding.display.replaced"]);
    }

    #[test]
    fn a_valid_oid_wins_over_the_name_and_an_unusable_name_still_warns() {
        let mut c = code("44054006", "2.16.840.1.113883.6.96");
        c.code_system_name = Some("ICD-10-CM".into());
        let (v, r) = map(&c);
        assert_eq!(v.unwrap()["coding"][0]["system"], "http://snomed.info/sct");
        assert!(r.issues.is_empty());

        const INVALID: &str = "coding.system.invalid";
        const MISSING: &str = "coding.system.missing";
        for (system, name, value, issue) in [
            (Some("ICD10"), None, "250.00", INVALID),
            (None, Some("ICD-10"), "250.00", MISSING),
            (None, Some("HCPCS"), "99213", MISSING),
            (Some("http://example.org/codes"), None, "A", INVALID),
            (None, Some("Local codes"), "A", MISSING),
        ] {
            let case = format!("{system:?} {name:?}");
            let (v, r) = map(&named(system, name, value));
            assert!(v.unwrap()["coding"][0].get("system").is_none(), "{case}");
            assert_eq!(r.issues.len(), 1, "{case}");
            assert_eq!(r.issues[0].code, issue, "{case}");
        }
    }

    #[test]
    fn a_recovered_system_gets_its_official_display_and_the_nucc_grouping_check() {
        let mut c = named(Some("ICD10CM"), None, "I10");
        c.display_name = Some("Hypertension".into());
        let v = map(&c).0.unwrap();
        assert_eq!(
            v["coding"][0]["display"],
            "Essential (primary) hypertension"
        );
        assert_eq!(v["text"], "Hypertension");

        let mut c = named(None, Some("NUCC"), "200000000X");
        c.display_name = Some("Allopathic & Osteopathic Physicians".into());
        let (v, r) = map(&c);
        assert_eq!(
            v.unwrap(),
            json!({ "text": "Allopathic & Osteopathic Physicians" })
        );
        assert_eq!(r.issues.len(), 1);
        assert_eq!(r.issues[0].code, "coding.nucc-grouping.text-only");
    }

    #[test]
    fn unresolved_original_text_reference_is_noted() {
        let mut c = code("A", "1.2.3");
        c.original_text_reference = Some("#a1".into());
        let (v, r) = map(&c);
        assert!(v.unwrap().get("text").is_none());
        assert_eq!(
            r.issues[0].code,
            "coding.original-text.reference-unresolved"
        );
    }

    #[test]
    fn null_flavor_only_code_maps_to_nothing() {
        let c = Code {
            null_flavor: Some("UNK".into()),
            ..Code::default()
        };
        assert_eq!(map(&c).0, None);
    }

    #[test]
    fn translation_alone_still_produces_a_concept() {
        let c = Code {
            null_flavor: Some("OTH".into()),
            translations: vec![code("A", "2.16.840.1.113883.6.96")],
            ..Code::default()
        };
        let v = map(&c).0.unwrap();
        assert_eq!(v["coding"][0]["system"], "http://snomed.info/sct");
    }

    /// A coded value with a display name but no code, as some senders write it.
    fn uncoded(display: &str) -> Code {
        Code {
            code_system: Some("2.16.840.1.113883.6.96".into()),
            display_name: Some(display.into()),
            ..Code::default()
        }
    }

    #[test]
    fn a_display_name_without_a_code_becomes_the_text() {
        let (v, r) = map(&uncoded(" Latex "));
        assert_eq!(v.unwrap(), json!({ "text": "Latex" }));
        assert_eq!(r.issues.len(), 1);
        assert_eq!(r.issues[0].code, "coding.display.text-only");
        assert_eq!(r.issues[0].severity, crate::Severity::Info);
        assert!(!r.issues[0].message.contains("Latex"));

        // A blank code is no code.
        let mut c = uncoded("Latex");
        c.code = Some(" ".into());
        assert_eq!(map(&c).0.unwrap(), json!({ "text": "Latex" }));
    }

    #[test]
    fn an_empty_display_name_is_not_text() {
        let (v, r) = map(&uncoded("  "));
        assert_eq!(v, None);
        assert!(r.issues.is_empty());
    }

    #[test]
    fn a_translation_display_name_is_used_when_the_value_has_none() {
        let c = Code {
            null_flavor: Some("OTH".into()),
            translations: vec![uncoded(""), uncoded("Latex"), uncoded("Rubber")],
            ..Code::default()
        };
        assert_eq!(map(&c).0.unwrap(), json!({ "text": "Latex" }));

        let mut c = uncoded("Latex");
        c.translations = vec![uncoded("Rubber")];
        assert_eq!(map(&c).0.unwrap(), json!({ "text": "Latex" }));
    }

    #[test]
    fn original_text_wins_over_a_display_name() {
        let mut c = uncoded("Latex");
        c.original_text = Some("Latex gloves".into());
        let (v, r) = map(&c);
        assert_eq!(v.unwrap(), json!({ "text": "Latex gloves" }));
        assert!(r.issues.is_empty());
    }

    #[test]
    fn a_display_name_that_names_a_value_is_kept_whatever_its_null_flavor() {
        for (nf, issue) in [
            (None, "coding.display.text-only"),
            (Some("OTH"), "coding.display.text-only"),
            (Some("UNC"), "coding.display.text-only"),
            (Some("INV"), "coding.display.text-only"),
            (Some("UNK"), "coding.null-flavor.display-kept"),
            (Some("NI"), "coding.null-flavor.display-kept"),
            (Some("ASKU"), "coding.null-flavor.display-kept"),
            (Some("NAV"), "coding.null-flavor.display-kept"),
            (Some("NASK"), "coding.null-flavor.display-kept"),
            (Some("MSK"), "coding.null-flavor.display-kept"),
            (Some("NA"), "coding.null-flavor.display-kept"),
        ] {
            let mut c = uncoded("Latex");
            c.null_flavor = nf.map(Into::into);
            let (v, r) = map(&c);
            assert_eq!(v.unwrap(), json!({ "text": "Latex" }), "{nf:?}");
            assert_eq!(r.issues.len(), 1, "{nf:?}");
            assert_eq!(r.issues[0].code, issue, "{nf:?}");
            assert_eq!(r.issues[0].severity, crate::Severity::Info);
            assert!(!r.issues[0].message.contains("Latex"));
        }
        // A name a placeholder's code or a quantity's flavor shares is a name.
        for name in ["Na", "NI", "Trace", "Unknown allergen class"] {
            let mut c = uncoded(name);
            c.null_flavor = Some("UNK".into());
            assert_eq!(map(&c).0.unwrap(), json!({ "text": name }), "{name}");
        }
    }

    #[test]
    fn a_display_name_that_only_says_the_value_is_missing_is_dropped() {
        for name in [
            "Unknown",
            " unknown. ",
            "UNK",
            "N/A",
            "None",
            "Not Applicable",
            "No  information",
            "NoInformation",
            "Asked but unknown",
            "Other",
            "-",
            "?",
        ] {
            for (nf, issue) in [
                (Some("UNK"), "coding.null-flavor.display-dropped"),
                (Some("NI"), "coding.null-flavor.display-dropped"),
                (None, "coding.display.placeholder-dropped"),
                (Some("OTH"), "coding.display.placeholder-dropped"),
            ] {
                let mut c = uncoded(name);
                c.null_flavor = nf.map(Into::into);
                let (v, r) = map(&c);
                assert_eq!(v, None, "{name} {nf:?}");
                assert_eq!(r.issues.len(), 1, "{name} {nf:?}");
                assert_eq!(r.issues[0].code, issue, "{name} {nf:?}");
                assert!(!r.issues[0].message.contains(name.trim()));
            }
        }
    }

    #[test]
    fn a_translation_names_the_value_its_placeholder_value_does_not() {
        // The value's nullFlavor covers its translations for the report, and a translation's
        // covers itself.
        let mut c = uncoded("Unknown");
        c.null_flavor = Some("UNK".into());
        c.translations = vec![uncoded("Latex")];
        let (v, r) = map(&c);
        assert_eq!(v.unwrap(), json!({ "text": "Latex" }));
        assert_eq!(r.issues[0].code, "coding.null-flavor.display-kept");

        let mut unknown = uncoded("Unknown");
        unknown.null_flavor = Some("UNK".into());
        let c = Code {
            translations: vec![unknown, uncoded("Latex")],
            ..Code::default()
        };
        let (v, r) = map(&c);
        assert_eq!(v.unwrap(), json!({ "text": "Latex" }));
        assert_eq!(r.issues[0].code, "coding.display.text-only");

        let mut c = uncoded("Unknown");
        c.translations = vec![uncoded("N/A")];
        c.translations[0].null_flavor = Some("NI".into());
        let (v, r) = map(&c);
        assert_eq!(v, None);
        assert_eq!(r.issues[0].code, "coding.null-flavor.display-dropped");
    }
}

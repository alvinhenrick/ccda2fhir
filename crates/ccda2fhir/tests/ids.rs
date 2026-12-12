//! Resource ids derived from the source document's own ids (ADR 0082).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use ccda2fhir::{convert, Conversion, IdSource, IdStrategy, Options, SourceIds, Uuid};
use serde_json::Value;

const MRN: &str = "MRN-0042";
const PROBLEM: &str = "PROB-1";

/// A document about one patient with the given problem observations: `(id, SNOMED code)`.
fn document(document_id: &str, patient_ids: &str, problems: &[(&str, &str)]) -> String {
    let entries: String = problems
        .iter()
        .map(|(id, code)| {
            format!(
                r#"<entry><act classCode="ACT" moodCode="EVN">
  <templateId root="2.16.840.1.113883.10.20.22.4.3"/>
  <id root="2.16.840.1.113883.19.1" extension="CONCERN-{id}"/><statusCode code="active"/>
  <entryRelationship typeCode="SUBJ"><observation classCode="OBS" moodCode="EVN">
    <templateId root="2.16.840.1.113883.10.20.22.4.4"/>
    <id root="2.16.840.1.113883.19.2" extension="{id}"/>
    <code code="55607006" codeSystem="2.16.840.1.113883.6.96"/><statusCode code="completed"/>
    <effectiveTime><low value="20200101"/></effectiveTime>
    <value xsi:type="CD" code="{code}" codeSystem="2.16.840.1.113883.6.96"/>
  </observation></entryRelationship>
</act></entry>"#
            )
        })
        .collect();
    format!(
        r#"<ClinicalDocument xmlns="urn:hl7-org:v3" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <id root="2.16.840.1.113883.19.9" extension="{document_id}"/>
  <effectiveTime value="20240101120000+0000"/>
  <recordTarget><patientRole>{patient_ids}<patient>
    <name><given>Alice</given><family>Example</family></name><birthTime value="19700101"/>
  </patient></patientRole></recordTarget>
  <component><structuredBody><component><section>
    <templateId root="2.16.840.1.113883.10.20.22.2.5.1"/>
    <code code="11450-4" codeSystem="2.16.840.1.113883.6.1"/>
    {entries}
  </section></component></structuredBody></component>
</ClinicalDocument>"#
    )
}

fn mrn(value: &str) -> String {
    format!(r#"<id root="2.16.840.1.113883.19.5" extension="{value}"/>"#)
}

fn namespace(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn with(strategy: impl IdStrategy + 'static) -> Options {
    Options {
        ids: Some(Arc::new(strategy)),
        ..Options::default()
    }
}

fn derived(xml: &str) -> Conversion {
    convert(xml.as_bytes(), &with(SourceIds::new(namespace(1)))).unwrap()
}

fn entries(c: &Conversion) -> Vec<(String, Value)> {
    c.bundle.to_json()["entry"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["fullUrl"].as_str().unwrap().to_owned(),
                e["resource"].clone(),
            )
        })
        .collect()
}

fn of_type(c: &Conversion, resource_type: &str) -> Vec<(String, Value)> {
    entries(c)
        .into_iter()
        .filter(|(_, r)| r["resourceType"] == resource_type)
        .collect()
}

fn ids(c: &Conversion, resource_type: &str) -> Vec<String> {
    of_type(c, resource_type)
        .into_iter()
        .map(|(_, r)| r["id"].as_str().unwrap().to_owned())
        .collect()
}

/// The issues with this code: one per resource type, each starting with how many resources.
fn issues<'a>(c: &'a Conversion, code: &str) -> Vec<&'a str> {
    c.report
        .issues
        .iter()
        .filter(|i| i.code == code)
        .map(|i| i.message.as_str())
        .collect()
}

/// How many resources the issues with this code count, by the first number in each message.
fn count(c: &Conversion, code: &str) -> usize {
    issues(c, code)
        .iter()
        .map(|m| {
            m.split(|ch: char| !ch.is_ascii_digit())
                .find_map(|n| n.parse::<usize>().ok())
                .unwrap_or(0)
        })
        .sum()
}

fn references<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
    match v {
        Value::Object(map) => {
            for (k, child) in map {
                match child.as_str() {
                    Some(s) if k == "reference" => out.push(s),
                    _ => references(child, out),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|i| references(i, out)),
        _ => {}
    }
}

/// Unique urls, unique `Type/id`, every id the uuid of its own fullUrl, and no `urn:uuid:`
/// reference that leads nowhere.
fn assert_consistent(case: &str, c: &Conversion) {
    let entries = entries(c);
    for (url, resource) in &entries {
        assert_eq!(
            *url,
            format!("urn:uuid:{}", resource["id"].as_str().unwrap()),
            "{case}: an id is not its fullUrl's uuid"
        );
    }
    let urls: BTreeSet<&str> = entries.iter().map(|(u, _)| u.as_str()).collect();
    assert_eq!(urls.len(), entries.len(), "{case}: a fullUrl repeats");
    let names: BTreeSet<String> = entries
        .iter()
        .map(|(_, r)| format!("{}/{}", r["resourceType"], r["id"]))
        .collect();
    assert_eq!(names.len(), entries.len(), "{case}: an id repeats");
    for (_, resource) in &entries {
        let mut found = Vec::new();
        references(resource, &mut found);
        for r in found.into_iter().filter(|r| r.starts_with("urn:uuid:")) {
            assert!(urls.contains(r), "{case}: a reference does not resolve");
        }
    }
}

#[test]
fn an_entry_keeps_its_id_and_url_from_one_document_to_the_next() {
    let first = derived(&document("A", &mrn(MRN), &[(PROBLEM, "38341003")]));
    // A later document: another document id, and a new entry ahead of the old one.
    let second = derived(&document(
        "B",
        &mrn(MRN),
        &[("PROB-0", "195967001"), (PROBLEM, "38341003")],
    ));
    let (url, condition) = of_type(&first, "Condition").remove(0);
    let again = of_type(&second, "Condition");
    assert!(again
        .iter()
        .any(|(u, r)| *u == url && r["id"] == condition["id"]));
    assert_eq!(ids(&first, "Patient"), ids(&second, "Patient"));
    assert_eq!(
        url,
        format!("urn:uuid:{}", condition["id"].as_str().unwrap())
    );
    assert_consistent("first", &first);
    assert_consistent("second", &second);
}

#[test]
fn another_namespace_gives_other_ids() {
    let xml = document("A", &mrn(MRN), &[(PROBLEM, "38341003")]);
    let other = convert(xml.as_bytes(), &with(SourceIds::new(namespace(2)))).unwrap();
    assert_ne!(ids(&derived(&xml), "Condition"), ids(&other, "Condition"));
    assert_ne!(ids(&derived(&xml), "Patient"), ids(&other, "Patient"));
}

#[test]
fn two_patients_never_share_a_clinical_id() {
    let one = derived(&document("A", &mrn("MRN-1"), &[(PROBLEM, "38341003")]));
    let two = derived(&document("A", &mrn("MRN-2"), &[(PROBLEM, "38341003")]));
    assert_ne!(ids(&one, "Condition"), ids(&two, "Condition"));
    assert_ne!(ids(&one, "Composition"), ids(&two, "Composition"));
}

#[test]
fn without_a_usable_patient_id_clinical_resources_get_ids_of_their_own() {
    let ssn = r#"<id root="2.16.840.1.113883.4.1" extension="000-00-0000"/>"#;
    let c = derived(&document("A", ssn, &[(PROBLEM, "38341003")]));
    let named = derived(&document("A", &mrn(MRN), &[(PROBLEM, "38341003")]));
    // None of them is derived, so none matches what the same problem gets with a usable patient.
    for kind in ["Patient", "Condition"] {
        assert_ne!(ids(&c, kind), ids(&named, kind), "{kind}");
    }
    // One issue per resource type, counting every clinical resource that was held back.
    let held_back = issues(&c, "id.patient.unavailable");
    assert!(
        held_back.iter().any(|m| m.contains(" Condition ")),
        "{held_back:?}"
    );
    assert_eq!(held_back.len(), count_types(&held_back));
    assert_consistent("ssn only", &c);
}

fn count_types(messages: &[&str]) -> usize {
    messages.iter().collect::<BTreeSet<_>>().len()
}

#[test]
fn a_patient_id_that_only_names_the_issuer_is_not_used() {
    let issuer = r#"<id root="2.16.840.1.113883.19.5"/>"#;
    let c = derived(&document("A", issuer, &[(PROBLEM, "38341003")]));
    let with_mrn = derived(&document("A", &mrn(MRN), &[(PROBLEM, "38341003")]));
    assert_ne!(ids(&c, "Patient"), ids(&with_mrn, "Patient"));
    assert_ne!(ids(&c, "Condition"), ids(&with_mrn, "Condition"));
    assert_consistent("issuer only", &c);
}

#[test]
fn a_social_security_number_is_passed_over_for_the_next_id() {
    let both = format!(
        r#"<id root="2.16.840.1.113883.4.1" extension="000-00-0000"/>{}"#,
        mrn(MRN)
    );
    let xml = |patient: &str| document("A", patient, &[(PROBLEM, "38341003")]);
    assert_eq!(
        ids(&derived(&xml(&both)), "Patient"),
        ids(&derived(&xml(&mrn(MRN))), "Patient")
    );
}

#[test]
fn different_entries_that_share_an_id_each_get_an_id_of_their_own() {
    let c = derived(&document(
        "A",
        &mrn(MRN),
        &[(PROBLEM, "38341003"), (PROBLEM, "195967001")],
    ));
    let named = derived(&document("A", &mrn(MRN), &[(PROBLEM, "38341003")]));
    // Neither takes the shared id; each gets the uuid of its own fullUrl.
    assert!(ids(&c, "Condition")
        .iter()
        .all(|id| !ids(&named, "Condition").contains(id)));
    assert_eq!(count(&c, "id.source.shared"), 2);
    // One issue for the type, not one per resource, and no ids or values in it.
    assert_eq!(issues(&c, "id.source.shared").len(), 1);
    assert!(issues(&c, "id.source.shared")[0].starts_with("2 Condition"));
    assert_consistent("shared", &c);
}

#[test]
fn identical_copies_of_an_entry_become_one_resource() {
    let c = derived(&document(
        "A",
        &mrn(MRN),
        &[(PROBLEM, "38341003"), (PROBLEM, "38341003")],
    ));
    let conditions = of_type(&c, "Condition");
    assert_eq!(conditions.len(), 1);
    assert_eq!(count(&c, "id.source.collapsed"), 1);
    // Lists that named both copies name the one resource once.
    let composition = of_type(&c, "Composition").remove(0).1;
    let mut listed = Vec::new();
    references(&composition["section"], &mut listed);
    assert_eq!(listed.iter().filter(|r| **r == conditions[0].0).count(), 1);
    assert_consistent("collapsed", &c);
}

#[test]
fn without_a_strategy_nothing_changes() {
    let xml = document("A", &mrn(MRN), &[(PROBLEM, "38341003")]);
    let c = convert(xml.as_bytes(), &Options::default()).unwrap();
    assert_eq!(ids(&c, "Condition"), ["condition-1"]);
    assert!(c.report.issues.iter().all(|i| !i.code.starts_with("id.")));
}

#[test]
fn a_callers_own_strategy_is_used_and_guarded() {
    /// One id for every Condition, whatever it says.
    #[derive(Debug)]
    struct Careless;
    impl IdStrategy for Careless {
        fn id(&self, source: &IdSource<'_>) -> Option<Uuid> {
            (source.resource_type == "Condition").then(|| Uuid::from_u128(7))
        }
    }
    let one = document("A", &mrn(MRN), &[(PROBLEM, "38341003")]);
    let c = convert(one.as_bytes(), &with(Careless)).unwrap();
    assert_eq!(ids(&c, "Condition"), [Uuid::from_u128(7).to_string()]);
    let two = document("A", &mrn(MRN), &[("P1", "38341003"), ("P2", "195967001")]);
    let c = convert(two.as_bytes(), &with(Careless)).unwrap();
    let careless = Uuid::from_u128(7).to_string();
    assert!(!ids(&c, "Condition").contains(&careless));
    assert_eq!(ids(&c, "Condition").len(), 2);
    assert_consistent("careless", &c);
}

#[test]
fn every_fixture_stays_consistent_and_the_report_holds_no_values() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut seen = 0;
    for file in std::fs::read_dir(dir).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_none_or(|e| e != "xml") {
            continue;
        }
        let xml = std::fs::read_to_string(&path).unwrap();
        let case = path.file_name().unwrap().to_string_lossy().into_owned();
        let c = derived(&xml);
        assert_consistent(&case, &c);
        assert_eq!(
            c.bundle.to_json(),
            derived(&xml).bundle.to_json(),
            "{case}: not deterministic"
        );
        for issue in c.report.issues.iter().filter(|i| i.code.starts_with("id.")) {
            for marker in ["Example", "Alice", MRN, PROBLEM, "urn:", "2.16."] {
                assert!(!issue.message.contains(marker), "{case}: {}", issue.code);
            }
        }
        seen += 1;
    }
    assert!(seen > 10, "fixtures were not found");
}

#[test]
fn the_namespace_does_not_show_in_debug_output() {
    let shown = format!("{:?}", with(SourceIds::new(namespace(0xABCDEF))));
    assert!(!shown.to_lowercase().contains("abcdef"), "{shown}");
}

#[test]
fn a_resource_without_a_derived_id_never_collides_across_documents_or_patients() {
    // The same position in two documents, about two people, neither with a usable patient id.
    let ssn = |n: &str| format!(r#"<id root="2.16.840.1.113883.4.1" extension="{n}"/>"#);
    let a = derived(&document("A", &ssn("1"), &[(PROBLEM, "38341003")]));
    let b = derived(&document("B", &ssn("2"), &[(PROBLEM, "38341003")]));
    for kind in ["Patient", "Condition", "Composition"] {
        let both: Vec<_> = ids(&a, kind).into_iter().chain(ids(&b, kind)).collect();
        let unique: BTreeSet<_> = both.iter().collect();
        assert_eq!(unique.len(), both.len(), "{kind}: an id is written twice");
    }
    // The same document converted twice gives the same ids.
    let again = derived(&document("A", &ssn("1"), &[(PROBLEM, "38341003")]));
    assert_eq!(ids(&a, "Condition"), ids(&again, "Condition"));
}

/// A problem list with one problem, and one encounter per id, each with that problem as its
/// encounter diagnosis. The problem list entry and the diagnoses share the observation id.
fn visits(document_id: &str, encounters: &[&str], with_problem_list: bool) -> String {
    let problem_list = if with_problem_list {
        document(document_id, &mrn(MRN), &[(PROBLEM, "38341003")])
    } else {
        document(document_id, &mrn(MRN), &[])
    };
    let encounters: String = encounters
        .iter()
        .map(|e| {
            format!(
                r#"<entry typeCode="DRIV"><encounter classCode="ENC" moodCode="EVN">
  <templateId root="2.16.840.1.113883.10.20.22.4.49"/>
  <id root="1.3.6.1.4.1.22812.4.1" extension="{e}"/>
  <code code="99213" codeSystem="2.16.840.1.113883.6.12"/>
  <effectiveTime><low value="20240601090000-0500"/></effectiveTime>
  <entryRelationship typeCode="REFR"><act classCode="ACT" moodCode="EVN">
    <templateId root="2.16.840.1.113883.10.20.22.4.80"/>
    <code code="29308-4" codeSystem="2.16.840.1.113883.6.1"/><statusCode code="active"/>
    <entryRelationship typeCode="SUBJ"><observation classCode="OBS" moodCode="EVN">
      <templateId root="2.16.840.1.113883.10.20.22.4.4"/>
      <id root="2.16.840.1.113883.19.2" extension="{PROBLEM}"/>
      <code code="282291009" codeSystem="2.16.840.1.113883.6.96"/><statusCode code="completed"/>
      <effectiveTime><low value="20240601"/></effectiveTime>
      <value xsi:type="CD" code="38341003" codeSystem="2.16.840.1.113883.6.96"/>
    </observation></entryRelationship>
  </act></entryRelationship>
</encounter></entry>"#
            )
        })
        .collect();
    let section = format!(
        r#"<component><section>
    <templateId root="2.16.840.1.113883.10.20.22.2.22.1"/>
    <code code="46240-8" codeSystem="2.16.840.1.113883.6.1"/>
    {encounters}
  </section></component>"#
    );
    problem_list.replace("</structuredBody>", &format!("{section}</structuredBody>"))
}

fn encounter_diagnoses(c: &Conversion) -> Vec<String> {
    of_type(c, "Condition")
        .into_iter()
        .filter(|(_, r)| r["encounter"].is_object())
        .map(|(_, r)| r["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn each_visits_diagnosis_has_its_own_stable_id_and_frees_the_problem_list_copy() {
    let c = derived(&visits("A", &["ENC-1", "ENC-2"], true));
    let diagnoses = encounter_diagnoses(&c);
    assert_eq!(diagnoses.len(), 2);
    assert_ne!(diagnoses[0], diagnoses[1]);
    // Three Conditions, none of which fell back: the problem list copy kept the id the source gave.
    assert_eq!(ids(&c, "Condition").len(), 3);
    assert_eq!(count(&c, "id.source.shared"), 0);
    assert_eq!(count(&c, "id.source.declined"), 0);
    assert_consistent("visits", &c);

    // A later document that repeats one visit and adds another: the repeated visit keeps its ids.
    let later = derived(&visits("B", &["ENC-2", "ENC-3"], true));
    let again = encounter_diagnoses(&later);
    assert!(again.contains(&diagnoses[1]));
    assert!(!again.contains(&diagnoses[0]));
    let problem = |c: &Conversion| {
        of_type(c, "Condition")
            .into_iter()
            .find(|(_, r)| r["encounter"].is_null())
            .map(|(_, r)| r["id"].clone())
    };
    assert_eq!(problem(&c), problem(&later));
}

#[test]
fn a_diagnosis_whose_encounter_has_no_identifier_gets_no_derived_id() {
    let xml = visits("A", &["ENC-1"], true).replace(
        r#"<id root="1.3.6.1.4.1.22812.4.1" extension="ENC-1"/>"#,
        "",
    );
    let c = derived(&xml);
    // The problem list copy still gets the source's id; the diagnosis does not take it.
    let named = derived(&document("A", &mrn(MRN), &[(PROBLEM, "38341003")]));
    assert!(ids(&c, "Condition").contains(&ids(&named, "Condition")[0]));
    assert_eq!(count(&c, "id.source.declined"), 1);
    assert_consistent("no encounter id", &c);
}

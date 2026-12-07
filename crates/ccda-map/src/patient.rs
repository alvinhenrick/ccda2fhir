//! Header `recordTarget/patientRole` to a FHIR `Patient`.

use ccda_model::{
    Address, ClinicalDocument, Code, PersonName, StatementKind, Telecom, Value as Cv,
};
use ccda_terminology::{official_display, Terminology};
use serde_json::{json, Map, Value};

use crate::interval::{as_period, point_of};
use crate::{hl7_date_to_fhir_date, map_codeable_concept, map_datetime, map_identifier, Report};

const RACE_URL: &str = "http://hl7.org/fhir/us/core/StructureDefinition/us-core-race";
const ETHNICITY_URL: &str = "http://hl7.org/fhir/us/core/StructureDefinition/us-core-ethnicity";
const BIRTH_SEX_URL: &str = "http://hl7.org/fhir/us/core/StructureDefinition/us-core-birthsex";
const GENDER_IDENTITY_URL: &str =
    "http://hl7.org/fhir/us/core/StructureDefinition/us-core-genderIdentity";
const CDC_RACE_SYSTEM: &str = "urn:oid:2.16.840.1.113883.6.238";
const CDC_RACE_OID: &str = "2.16.840.1.113883.6.238";
const TRIBAL_AFFILIATION_URL: &str =
    "http://hl7.org/fhir/us/core/StructureDefinition/us-core-tribal-affiliation";
const SEX_URL: &str = "http://hl7.org/fhir/us/core/StructureDefinition/us-core-sex";
/// Tribal Affiliation Observation (C-CDA 3.0).
pub(crate) const TRIBAL_AFFILIATION_TEMPLATE: &str = "2.16.840.1.113883.10.20.22.4.506";
/// Sex Observation (C-CDA 3.0).
pub(crate) const SEX_TEMPLATE: &str = "2.16.840.1.113883.10.20.22.4.507";
const DECEASED_OBSERVATION: &str = "2.16.840.1.113883.10.20.22.4.79";
const BIRTH_SEX_TEMPLATE: &str = "2.16.840.1.113883.10.20.22.4.200";
const GENDER_IDENTITY_TEMPLATE: &str = "2.16.840.1.113883.10.20.34.3.45";

/// The OMB categories and their official displays (also the extension's `text` when the document
/// gives no wording). UNK and ASKU are spelled as the v3 NullFlavor code system spells them.
const RACE_OMB: [(&str, &str); 7] = [
    ("1002-5", "American Indian or Alaska Native"),
    ("2028-9", "Asian"),
    ("2054-5", "Black or African American"),
    ("2076-8", "Native Hawaiian or Other Pacific Islander"),
    ("2106-3", "White"),
    ("UNK", "unknown"),
    ("ASKU", "asked but unknown"),
];
const ETHNICITY_OMB: [(&str, &str); 4] = [
    ("2135-2", "Hispanic or Latino"),
    ("2186-5", "Not Hispanic or Latino"),
    ("UNK", "unknown"),
    ("ASKU", "asked but unknown"),
];

/// The `id` of the one Patient a document describes. Other resources refer to it.
pub const PATIENT_ID: &str = "patient-1";

/// Map the document's patient to a FHIR `Patient` resource.
///
/// Scope today: identifiers, name, gender and birth date. Address, telecom, race, ethnicity and
/// the rest of USCDI Patient Demographics come with the coverage matrix.
pub fn map_patient(
    doc: &ClinicalDocument,
    terminology: &dyn Terminology,
    report: &mut Report,
) -> Value {
    let patient = &doc.patient;
    let mut resource = Map::new();
    resource.insert("resourceType".into(), json!("Patient"));
    resource.insert("id".into(), json!(PATIENT_ID));

    let identifiers: Vec<Value> = patient
        .identifiers
        .iter()
        .filter_map(|id| map_identifier(id, terminology, report))
        .collect();
    if !identifiers.is_empty() {
        resource.insert("identifier".into(), json!(identifiers));
    }

    if let Some(code) = &patient.gender_code {
        resource.insert("gender".into(), json!(map_gender(code, report)));
    }

    let names: Vec<PersonName> =
        if patient.names.is_empty() && (patient.family.is_some() || !patient.given.is_empty()) {
            vec![PersonName {
                given: patient.given.clone(),
                family: patient.family.clone(),
                ..PersonName::default()
            }]
        } else {
            patient.names.clone()
        };
    let names: Vec<Value> = names.iter().filter_map(|n| human_name(n, report)).collect();
    if !names.is_empty() {
        resource.insert("name".into(), json!(names));
    }
    let addresses: Vec<Value> = patient
        .addresses
        .iter()
        .filter_map(|a| address(a, report))
        .collect();
    if !addresses.is_empty() {
        resource.insert("address".into(), json!(addresses));
    }
    let telecoms: Vec<Value> = patient
        .telecoms
        .iter()
        .filter_map(|t| telecom(t, report))
        .collect();
    if !telecoms.is_empty() {
        resource.insert("telecom".into(), json!(telecoms));
    }
    if let Some(code) = &patient.marital_status {
        if let Some(c) = map_codeable_concept(code, terminology, report) {
            resource.insert("maritalStatus".into(), c);
        }
    }

    let mut extensions: Vec<Value> = Vec::new();
    extensions.extend(category_extension(
        RACE_URL,
        &patient.race_codes,
        &RACE_OMB,
        5,
        report,
    ));
    extensions.extend(category_extension(
        ETHNICITY_URL,
        &patient.ethnic_codes,
        &ETHNICITY_OMB,
        1,
        report,
    ));
    extensions.extend(sex_and_gender_identity(doc, terminology, report));
    if let Some(r) = patient
        .religion
        .as_ref()
        .and_then(|c| map_codeable_concept(c, terminology, report))
    {
        extensions.push(json!({ "url": RELIGION_URL, "valueCodeableConcept": r }));
    }
    if !extensions.is_empty() {
        resource.insert("extension".into(), json!(extensions));
    }

    let communication: Vec<Value> = patient
        .languages
        .iter()
        .filter_map(|l| {
            let code = l.code.as_deref()?;
            let mut c = Map::new();
            c.insert(
                "language".into(),
                json!({ "coding": [{ "system": "urn:ietf:bcp:47", "code": bcp47_language(code) }] }),
            );
            if let Some(p) = l.preferred {
                c.insert("preferred".into(), json!(p));
            }
            let coding_of = |code: &Option<ccda_model::Code>, report: &mut Report| {
                code.as_ref()
                    .and_then(|c| map_codeable_concept(c, terminology, report))
                    .map(|cc| cc["coding"][0].clone())
                    .filter(|c| !c.is_null())
            };
            let mut proficiency: Vec<Value> = Vec::new();
            if let Some(level) = coding_of(&l.proficiency, report) {
                proficiency.push(json!({ "url": "level", "valueCoding": level }));
            }
            if let Some(mode) = coding_of(&l.mode, report) {
                proficiency.push(json!({ "url": "type", "valueCoding": mode }));
            }
            if !proficiency.is_empty() {
                c.insert(
                    "extension".into(),
                    json!([{ "url": PROFICIENCY_URL, "extension": proficiency }]),
                );
            }
            Some(Value::Object(c))
        })
        .collect();
    if !communication.is_empty() {
        resource.insert("communication".into(), json!(communication));
    }

    let contacts: Vec<Value> = patient
        .guardians
        .iter()
        .filter_map(|g| {
            let mut c = Map::new();
            if let Some(rel) = g
                .relationship
                .as_ref()
                .and_then(|r| map_codeable_concept(r, terminology, report))
            {
                c.insert("relationship".into(), json!([rel]));
            }
            if let Some(n) = g.names.iter().find_map(|n| human_name(n, report)) {
                c.insert("name".into(), n);
            }
            let t: Vec<Value> = g
                .telecoms
                .iter()
                .filter_map(|t| telecom(t, report))
                .collect();
            if !t.is_empty() {
                c.insert("telecom".into(), json!(t));
            }
            if let Some(a) = g.addresses.iter().find_map(|a| address(a, report)) {
                c.insert("address".into(), a);
            }
            let has_detail =
                c.contains_key("name") || c.contains_key("telecom") || c.contains_key("address");
            has_detail.then_some(Value::Object(c))
        })
        .collect();
    let mut contacts = contacts;
    contacts.extend(
        doc.participants
            .iter()
            .filter_map(|p| participant_contact(p, terminology, report)),
    );
    if !contacts.is_empty() {
        resource.insert("contact".into(), json!(contacts));
    }

    if let Some(raw) = patient.deceased_time.as_deref() {
        match crate::map_datetime(raw, report) {
            Some(d) => {
                resource.insert("deceasedDateTime".into(), json!(d));
            }
            None => {
                if let Some(b) = patient.deceased_ind {
                    resource.insert("deceasedBoolean".into(), json!(b));
                }
            }
        }
    } else if let Some(b) = patient.deceased_ind {
        resource.insert("deceasedBoolean".into(), json!(b));
    }

    // A Deceased Observation (4.79) in the body says the same thing when the header does not.
    if !resource.contains_key("deceasedDateTime") && !resource.contains_key("deceasedBoolean") {
        if let Some(deceased) = deceased_observation(doc, report) {
            resource.insert(deceased.0.into(), deceased.1);
        }
    }

    if let Some(raw) = &patient.birth_time {
        match hl7_date_to_fhir_date(raw) {
            Some(date) => {
                resource.insert("birthDate".into(), json!(date));
            }
            None => report.warn(
                "patient.birthTime.invalid",
                "birthTime is not a valid HL7 timestamp; birthDate was omitted",
            ),
        }
    }

    Value::Object(resource)
}

pub(crate) fn human_name(n: &PersonName, report: &mut Report) -> Option<Value> {
    if n.family.is_none() && n.given.is_empty() {
        return None;
    }
    let mut out = Map::new();
    match n.use_code.as_deref() {
        Some("L") => {
            out.insert("use".into(), json!("official"));
        }
        Some("P") => {
            out.insert("use".into(), json!("anonymous"));
        }
        _ => {}
    }
    if let Some(f) = &n.family {
        out.insert("family".into(), json!(f));
    }
    for (key, parts) in [
        ("given", &n.given),
        ("prefix", &n.prefix),
        ("suffix", &n.suffix),
    ] {
        if !parts.is_empty() {
            out.insert(key.into(), json!(parts));
        }
    }
    // A period of dates, each as precise as the document gave it.
    if let Some(period) = n
        .valid_time
        .as_ref()
        .and_then(|t| as_period(t, |v, _| hl7_date_to_fhir_date(v), report))
    {
        out.insert("period".into(), period);
    }
    Some(Value::Object(out))
}

/// A header `participant` (`associatedEntity`: next of kin, emergency contact, ...) as a
/// `Patient.contact`.
fn participant_contact(
    p: &ccda_model::Author,
    terminology: &dyn Terminology,
    report: &mut Report,
) -> Option<Value> {
    let mut c = Map::new();
    let mut relationship: Vec<Value> = Vec::new();
    if let Some(class) = &p.class_code {
        relationship.push(json!({ "coding": [{
            "system": "http://terminology.hl7.org/CodeSystem/v3-RoleClass",
            "code": class,
        }] }));
    }
    if let Some(rel) = p
        .role_code
        .as_ref()
        .and_then(|r| map_codeable_concept(r, terminology, report))
    {
        relationship.push(rel);
    }
    if !relationship.is_empty() {
        c.insert("relationship".into(), json!(relationship));
    }
    let name = PersonName {
        given: p.given.clone(),
        family: p.family.clone(),
        ..PersonName::default()
    };
    if let Some(n) = human_name(&name, report) {
        c.insert("name".into(), n);
    }
    let t: Vec<Value> = p
        .telecoms
        .iter()
        .filter_map(|t| telecom(t, report))
        .collect();
    if !t.is_empty() {
        c.insert("telecom".into(), json!(t));
    }
    if let Some(a) = p.addresses.iter().find_map(|a| address(a, report)) {
        c.insert("address".into(), a);
    }
    let has_detail =
        c.contains_key("name") || c.contains_key("telecom") || c.contains_key("address");
    if let Some(period) = p
        .time
        .as_ref()
        .and_then(|t| as_period(t, map_datetime, report))
    {
        c.insert("period".into(), period);
    }
    has_detail.then_some(Value::Object(c))
}

const RELIGION_URL: &str = "http://hl7.org/fhir/StructureDefinition/patient-religion";
const PROFICIENCY_URL: &str = "http://hl7.org/fhir/StructureDefinition/patient-proficiency";

/// Link the Patient to the organization that provides the care (`providerOrganization`).
pub fn link_managing_organization(
    doc: &ClinicalDocument,
    ctx: &mut crate::Context,
    patient: &mut Value,
) {
    if let Some(org) = doc.patient.provider_organization.as_ref() {
        if let Some(reference) = crate::author::register_organization(org, ctx) {
            patient["managingOrganization"] = json!({ "reference": reference });
        }
    }
}

pub(crate) fn address(a: &Address, report: &mut Report) -> Option<Value> {
    let mut out = Map::new();
    match a.use_code.as_deref() {
        Some("H" | "HP") => {
            out.insert("use".into(), json!("home"));
        }
        Some("WP" | "DIR") => {
            out.insert("use".into(), json!("work"));
        }
        Some("TMP" | "HV") => {
            out.insert("use".into(), json!("temp"));
        }
        Some("BAD") => {
            out.insert("use".into(), json!("old"));
        }
        _ => {}
    }
    if !a.lines.is_empty() {
        out.insert("line".into(), json!(a.lines));
    }
    for (key, v) in [
        ("city", &a.city),
        ("state", &a.state),
        ("postalCode", &a.postal_code),
        ("country", &a.country),
    ] {
        if let Some(v) = v {
            out.insert(key.into(), json!(v));
        }
    }
    // A period of dates, as a name's is.
    if let Some(period) = a
        .useable_period
        .as_ref()
        .and_then(|t| as_period(t, |v, _| hl7_date_to_fhir_date(v), report))
    {
        out.insert("period".into(), period);
    }
    (out.keys().any(|k| k != "use" && k != "period")).then_some(Value::Object(out))
}

pub(crate) fn telecom(t: &Telecom, report: &mut Report) -> Option<Value> {
    // FHIR values may not start or end with whitespace.
    let raw = t.value.as_deref()?.trim();
    // A URI scheme is case-insensitive (RFC 3986), so `TEL:` is a phone too.
    let after = |scheme: &str| {
        raw.get(..scheme.len())
            .filter(|prefix| prefix.eq_ignore_ascii_case(scheme))
            .map(|_| &raw[scheme.len()..])
    };
    let (system, value) = if let Some(v) = after("tel:") {
        ("phone", v)
    } else if let Some(v) = after("fax:") {
        ("fax", v)
    } else if let Some(v) = after("mailto:") {
        ("email", v)
    } else if after("http://").is_some() || after("https://").is_some() {
        ("url", raw)
    } else {
        ("other", raw)
    };
    // FHIR strings may not be empty, so a bare scheme (`tel:`) is skipped like a blank value.
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let mut out = Map::new();
    out.insert("system".into(), json!(system));
    out.insert("value".into(), json!(value));
    match t.use_code.as_deref() {
        Some("H" | "HP") => {
            out.insert("use".into(), json!("home"));
        }
        Some("WP" | "DIR") => {
            out.insert("use".into(), json!("work"));
        }
        Some("MC") => {
            out.insert("use".into(), json!("mobile"));
        }
        Some("TMP" | "HV") => {
            out.insert("use".into(), json!("temp"));
        }
        Some("BAD") => {
            out.insert("use".into(), json!("old"));
        }
        _ => {}
    }
    // A period of dates, as an address's is.
    if let Some(period) = t
        .useable_period
        .as_ref()
        .and_then(|p| as_period(p, |v, _| hl7_date_to_fhir_date(v), report))
    {
        out.insert("period".into(), period);
    }
    Some(Value::Object(out))
}

/// The US Core race or ethnicity extension: OMB categories, detailed codes and the required text.
fn category_extension(
    url: &str,
    codes: &[Code],
    omb: &[(&str, &str)],
    max_omb: usize,
    report: &mut Report,
) -> Option<Value> {
    // (code, official display, the document's wording or the official display)
    let mut categories: Vec<(String, String, String)> = Vec::new();
    let mut detailed: Vec<(String, Option<String>)> = Vec::new();
    for c in codes {
        let value = match (&c.code, &c.null_flavor) {
            (Some(code), _) => code.clone(),
            (None, Some(nf)) if nf == "UNK" || nf == "ASKU" => nf.clone(),
            _ => continue,
        };
        if c.code.is_some() && c.code_system.as_deref().is_some_and(|s| s != CDC_RACE_OID) {
            report.warn(
                "patient.race.system",
                "a race or ethnicity code is not from the CDC Race and Ethnicity code system and was omitted",
            );
            continue;
        }
        match omb.iter().find(|(k, _)| *k == value) {
            Some((k, name)) => {
                let wording = c.display_name.clone().unwrap_or_else(|| (*name).to_owned());
                if !categories.iter().any(|(code, _, _)| code == k) {
                    categories.push(((*k).to_owned(), (*name).to_owned(), wording));
                }
            }
            None => {
                if !detailed.iter().any(|(code, _)| *code == value) {
                    detailed.push((value, c.display_name.clone()));
                }
            }
        }
    }
    if categories.len() > max_omb {
        report.warn(
            "patient.race.too-many",
            "more race or ethnicity categories than US Core allows; the extra ones were omitted",
        );
        categories.truncate(max_omb);
    }
    let text = categories
        .first()
        .map(|(_, _, w)| w.clone())
        .or_else(|| detailed.iter().find_map(|(_, d)| d.clone()))
        .or_else(|| detailed.first().map(|(c, _)| c.clone()))?;
    let coding = |code: &str, display: Option<&str>| {
        // Unknown and asked-but-no-answer are in the OMB value set as v3 null flavors, not as
        // CDC race codes.
        let system = if matches!(code, "UNK" | "ASKU") {
            "http://terminology.hl7.org/CodeSystem/v3-NullFlavor"
        } else {
            CDC_RACE_SYSTEM
        };
        let mut c = json!({ "system": system, "code": code });
        if let Some(d) = display {
            c["display"] = json!(d);
        }
        c
    };
    let mut ext: Vec<Value> = Vec::new();
    // The codings carry the official display; the document's own wording survives in `text`.
    for (code, display, _) in &categories {
        ext.push(json!({ "url": "ombCategory", "valueCoding": coding(code, Some(display)) }));
    }
    for (code, display) in &detailed {
        let display = official_display(CDC_RACE_SYSTEM, code).or(display.as_deref());
        ext.push(json!({ "url": "detailed", "valueCoding": coding(code, display) }));
    }
    ext.push(json!({ "url": "text", "valueString": text }));
    Some(json!({ "url": url, "extension": ext }))
}

/// Birth sex and gender identity observations belong on the Patient as extensions.
fn sex_and_gender_identity(
    doc: &ClinicalDocument,
    terminology: &dyn Terminology,
    report: &mut Report,
) -> Vec<Value> {
    let mut out = Vec::new();
    for section in doc.all_sections() {
        for entry in &section.entries {
            let s = &entry.statement;
            if s.kind != StatementKind::Observation {
                continue;
            }
            let Some(Cv::Coded(value)) = s.values.first() else {
                continue;
            };
            if s.has_template(BIRTH_SEX_TEMPLATE) {
                match value.code.as_deref() {
                    Some(c @ ("M" | "F")) => {
                        out.push(json!({ "url": BIRTH_SEX_URL, "valueCode": c }));
                    }
                    Some("UN" | "UNK") => {
                        out.push(json!({ "url": BIRTH_SEX_URL, "valueCode": "UNK" }));
                    }
                    _ => report.warn(
                        "patient.birth-sex.unrecognized",
                        "a birth sex value is not M, F or UN and was omitted",
                    ),
                }
            } else if s.has_template(GENDER_IDENTITY_TEMPLATE) {
                if let Some(c) = map_codeable_concept(value, terminology, report) {
                    out.push(json!({ "url": GENDER_IDENTITY_URL, "valueCodeableConcept": c }));
                }
            } else if let Some(ext) = observation_extension(s, terminology, report) {
                out.push(ext);
            }
        }
    }
    out
}

/// `deceased[x]` from a Deceased Observation (4.79): its date when it has one, else `true`.
fn deceased_observation(
    doc: &ClinicalDocument,
    report: &mut Report,
) -> Option<(&'static str, Value)> {
    for section in doc.all_sections() {
        for entry in &section.entries {
            let s = &entry.statement;
            if s.kind != StatementKind::Observation || !s.has_template(DECEASED_OBSERVATION) {
                continue;
            }
            let raw = s.effective_time.as_ref().and_then(|t| point_of(t, report));
            return Some(match raw.and_then(|r| crate::map_datetime(r, report)) {
                Some(d) => ("deceasedDateTime", json!(d)),
                None => ("deceasedBoolean", json!(true)),
            });
        }
    }
    None
}

/// The Patient extension for a Tribal Affiliation (4.506) or Sex (4.507) Observation, if its
/// value can be expressed. Those observations are then Patient data, not social history.
pub(crate) fn observation_extension(
    s: &ccda_model::Statement,
    terminology: &dyn Terminology,
    report: &mut Report,
) -> Option<Value> {
    let Some(Cv::Coded(value)) = s.values.first() else {
        return None;
    };
    if s.has_template(TRIBAL_AFFILIATION_TEMPLATE) {
        let c = map_codeable_concept(value, terminology, report)?;
        return Some(json!({
            "url": TRIBAL_AFFILIATION_URL,
            "extension": [{ "url": "tribalAffiliation", "valueCodeableConcept": c }],
        }));
    }
    if s.has_template(SEX_TEMPLATE) {
        // The US Core Sex value set: SNOMED female, male, unknown and nonbinary. Administrative
        // codes are translated; anything else is reported and left as an Observation.
        let code = match value.code.as_deref() {
            Some(c @ ("248152002" | "248153007" | "184115007" | "33791000087105")) => c,
            Some("F") => "248152002",
            Some("M") => "248153007",
            Some("UN" | "UNK") => "184115007",
            _ => {
                report.info(
                    "patient.sex.unrecognized",
                    "a sex value is not in the US Core Sex value set; it stays a social history Observation",
                );
                return None;
            }
        };
        return Some(json!({ "url": SEX_URL, "valueCode": code }));
    }
    None
}

/// HL7 v3 AdministrativeGender to FHIR `Patient.gender`.
///
/// M and F are equivalent; UN maps to `other` ("wider"). Source: the IG's ConceptMap
/// `ConceptMap-CF-AdministrativeGender`. Codes outside that map are our own fallback.
fn map_gender(code: &str, report: &mut Report) -> &'static str {
    match code {
        "M" => "male",
        "F" => "female",
        "UN" => "other",
        _ => {
            report.warn(
                "patient.gender.unrecognized",
                "administrativeGenderCode is not M, F or UN; gender was set to unknown",
            );
            "unknown"
        }
    }
}

/// The two-letter BCP 47 language for an ISO 639-2 three-letter code, when there is one. BCP 47
/// wants the shortest form, so `eng` is `en`; a language with no two-letter code keeps the three.
pub(crate) fn bcp47_language(code: &str) -> String {
    let lower = code.trim().replace('_', "-").to_ascii_lowercase();
    let (primary, rest) = match lower.split_once('-') {
        Some((p, r)) => (p, Some(r)),
        None => (lower.as_str(), None),
    };
    let short = match primary {
        "aar" => "aa",
        "abk" => "ab",
        "afr" => "af",
        "aka" => "ak",
        "alb" => "sq",
        "amh" => "am",
        "ara" => "ar",
        "arg" => "an",
        "arm" => "hy",
        "asm" => "as",
        "ava" => "av",
        "ave" => "ae",
        "aym" => "ay",
        "aze" => "az",
        "bak" => "ba",
        "bam" => "bm",
        "baq" => "eu",
        "bel" => "be",
        "ben" => "bn",
        "bis" => "bi",
        "bod" => "bo",
        "bos" => "bs",
        "bre" => "br",
        "bul" => "bg",
        "bur" => "my",
        "cat" => "ca",
        "ces" => "cs",
        "cha" => "ch",
        "che" => "ce",
        "chi" => "zh",
        "chu" => "cu",
        "chv" => "cv",
        "cor" => "kw",
        "cos" => "co",
        "cre" => "cr",
        "cym" => "cy",
        "cze" => "cs",
        "dan" => "da",
        "deu" => "de",
        "div" => "dv",
        "dut" => "nl",
        "dzo" => "dz",
        "ell" => "el",
        "eng" => "en",
        "epo" => "eo",
        "est" => "et",
        "eus" => "eu",
        "ewe" => "ee",
        "fao" => "fo",
        "fas" => "fa",
        "fij" => "fj",
        "fin" => "fi",
        "fra" => "fr",
        "fre" => "fr",
        "fry" => "fy",
        "ful" => "ff",
        "geo" => "ka",
        "ger" => "de",
        "gla" => "gd",
        "gle" => "ga",
        "glg" => "gl",
        "glv" => "gv",
        "gre" => "el",
        "grn" => "gn",
        "guj" => "gu",
        "hat" => "ht",
        "hau" => "ha",
        "heb" => "he",
        "her" => "hz",
        "hin" => "hi",
        "hmo" => "ho",
        "hrv" => "hr",
        "hun" => "hu",
        "hye" => "hy",
        "ibo" => "ig",
        "ice" => "is",
        "ido" => "io",
        "iii" => "ii",
        "iku" => "iu",
        "ile" => "ie",
        "ina" => "ia",
        "ind" => "id",
        "ipk" => "ik",
        "isl" => "is",
        "ita" => "it",
        "jav" => "jv",
        "jpn" => "ja",
        "kal" => "kl",
        "kan" => "kn",
        "kas" => "ks",
        "kat" => "ka",
        "kau" => "kr",
        "kaz" => "kk",
        "khm" => "km",
        "kik" => "ki",
        "kin" => "rw",
        "kir" => "ky",
        "kom" => "kv",
        "kon" => "kg",
        "kor" => "ko",
        "kua" => "kj",
        "kur" => "ku",
        "lao" => "lo",
        "lat" => "la",
        "lav" => "lv",
        "lim" => "li",
        "lin" => "ln",
        "lit" => "lt",
        "ltz" => "lb",
        "lub" => "lu",
        "lug" => "lg",
        "mac" => "mk",
        "mah" => "mh",
        "mal" => "ml",
        "mao" => "mi",
        "mar" => "mr",
        "may" => "ms",
        "mkd" => "mk",
        "mlg" => "mg",
        "mlt" => "mt",
        "mon" => "mn",
        "mri" => "mi",
        "msa" => "ms",
        "mya" => "my",
        "nau" => "na",
        "nav" => "nv",
        "nbl" => "nr",
        "nde" => "nd",
        "ndo" => "ng",
        "nep" => "ne",
        "nld" => "nl",
        "nno" => "nn",
        "nob" => "nb",
        "nor" => "no",
        "nya" => "ny",
        "oci" => "oc",
        "oji" => "oj",
        "ori" => "or",
        "orm" => "om",
        "oss" => "os",
        "pan" => "pa",
        "per" => "fa",
        "pli" => "pi",
        "pol" => "pl",
        "por" => "pt",
        "pus" => "ps",
        "que" => "qu",
        "roh" => "rm",
        "ron" => "ro",
        "rum" => "ro",
        "run" => "rn",
        "rus" => "ru",
        "sag" => "sg",
        "san" => "sa",
        "sin" => "si",
        "slk" => "sk",
        "slo" => "sk",
        "slv" => "sl",
        "sme" => "se",
        "smo" => "sm",
        "sna" => "sn",
        "snd" => "sd",
        "som" => "so",
        "sot" => "st",
        "spa" => "es",
        "sqi" => "sq",
        "srd" => "sc",
        "srp" => "sr",
        "ssw" => "ss",
        "sun" => "su",
        "swa" => "sw",
        "swe" => "sv",
        "tah" => "ty",
        "tam" => "ta",
        "tat" => "tt",
        "tel" => "te",
        "tgk" => "tg",
        "tgl" => "tl",
        "tha" => "th",
        "tib" => "bo",
        "tir" => "ti",
        "ton" => "to",
        "tsn" => "tn",
        "tso" => "ts",
        "tuk" => "tk",
        "tur" => "tr",
        "twi" => "tw",
        "uig" => "ug",
        "ukr" => "uk",
        "urd" => "ur",
        "uzb" => "uz",
        "ven" => "ve",
        "vie" => "vi",
        "vol" => "vo",
        "wel" => "cy",
        "wln" => "wa",
        "wol" => "wo",
        "xho" => "xh",
        "yid" => "yi",
        "yor" => "yo",
        "zha" => "za",
        "zho" => "zh",
        "zul" => "zu",
        other => other,
    };
    match rest {
        Some(r) => format!("{short}-{}", region_case(r)),
        None => short.to_owned(),
    }
}

/// `us` to `US` for a two-letter region subtag; other subtags are left as they are.
fn region_case(rest: &str) -> String {
    rest.split('-')
        .map(|s| {
            if s.len() == 2 {
                s.to_ascii_uppercase()
            } else {
                s.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("-")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccda_model::{Identifier, Patient};
    use ccda_terminology::BuiltinTerminology;

    fn doc_with(patient: Patient) -> ClinicalDocument {
        ClinicalDocument {
            id: None,
            code: None,
            effective_time: None,
            patient,
            title: None,
            authors: Vec::new(),
            custodian: None,
            confidentiality: None,
            language: None,
            legal_authenticator: None,
            authenticators: Vec::new(),
            data_enterer: None,
            informants: Vec::new(),
            participants: Vec::new(),
            related_documents: Vec::new(),
            service_events: Vec::new(),
            encompassing_encounter: None,
            sections: Vec::new(),
            non_xml_body: None,
        }
    }

    fn map(patient: Patient) -> (Value, Report) {
        let mut report = Report::default();
        let resource = map_patient(&doc_with(patient), &BuiltinTerminology, &mut report);
        (resource, report)
    }

    #[test]
    fn maps_identifiers_name_gender_and_birth_date() {
        let (resource, report) = map(Patient {
            given: vec!["Alice".into(), "Q".into()],
            family: Some("Example".into()),
            birth_time: Some("19700101".into()),
            gender_code: Some("F".into()),
            identifiers: vec![Identifier {
                root: Some("2.16.840.1.113883.19.5".into()),
                extension: Some("MRN-1".into()),
                null_flavor: None,
                ..Identifier::default()
            }],
            ..Patient::default()
        });
        assert_eq!(resource["resourceType"], "Patient");
        assert_eq!(
            resource["identifier"][0],
            json!({ "system": "urn:oid:2.16.840.1.113883.19.5", "value": "MRN-1" })
        );
        assert_eq!(resource["name"][0]["family"], "Example");
        assert_eq!(resource["name"][0]["given"], json!(["Alice", "Q"]));
        assert_eq!(resource["gender"], "female");
        assert_eq!(resource["birthDate"], "1970-01-01");
        assert!(report.issues.is_empty());
    }

    #[test]
    fn gender_follows_the_ig_concept_map() {
        for (code, expected) in [("M", "male"), ("F", "female"), ("UN", "other")] {
            let (resource, report) = map(Patient {
                gender_code: Some(code.into()),
                ..Patient::default()
            });
            assert_eq!(resource["gender"], expected);
            assert!(report.issues.is_empty());
        }
    }

    #[test]
    fn unrecognized_gender_becomes_unknown_with_a_warning() {
        let (resource, report) = map(Patient {
            gender_code: Some("X".into()),
            ..Patient::default()
        });
        assert_eq!(resource["gender"], "unknown");
        assert!(report.has_warnings());
        assert_eq!(report.issues[0].code, "patient.gender.unrecognized");
        assert!(!report.issues[0].message.contains('X'));
    }

    #[test]
    fn invalid_birth_time_is_omitted_with_a_warning() {
        let (resource, report) = map(Patient {
            birth_time: Some("19701301".into()),
            ..Patient::default()
        });
        assert!(resource.get("birthDate").is_none());
        assert_eq!(report.issues[0].code, "patient.birthTime.invalid");
    }

    #[test]
    fn unusable_identifiers_are_dropped_with_a_warning() {
        let (resource, report) = map(Patient {
            identifiers: vec![Identifier::default()],
            ..Patient::default()
        });
        assert!(resource.get("identifier").is_none());
        assert_eq!(report.issues[0].code, "identifier.empty");
    }

    #[test]
    fn empty_patient_yields_a_bare_resource() {
        let (resource, report) = map(Patient::default());
        assert_eq!(
            resource,
            json!({ "resourceType": "Patient", "id": PATIENT_ID })
        );
        assert!(report.issues.is_empty());
    }

    fn parse_doc(patient_xml: &str, body: &str) -> (Value, Report) {
        let xml = format!(
            r#"<ClinicalDocument xmlns="urn:hl7-org:v3" xmlns:sdtc="urn:hl7-org:sdtc" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<recordTarget><patientRole>{patient_xml}</patientRole></recordTarget>
<component><structuredBody><component><section>{body}</section></component></structuredBody></component>
</ClinicalDocument>"#
        );
        let doc = ccda_model::parse(xml.as_bytes()).unwrap();
        let mut report = Report::default();
        let resource = map_patient(&doc, &BuiltinTerminology, &mut report);
        (resource, report)
    }

    #[test]
    fn names_addresses_and_telecoms_keep_their_parts_and_uses() {
        let (r, _) = parse_doc(
            r#"<id root="1.2" extension="A"/>
<addr use="HP"><streetAddressLine>1 Main St</streetAddressLine><streetAddressLine>Apt 2</streetAddressLine><city>Town</city><state>CA</state><postalCode>90000</postalCode><country>US</country></addr>
<addr nullFlavor="NI"/>
<telecom use="MC" value="tel:+1-555-555-0100"/>
<telecom use="WP" value="mailto:a@example.com"/>
<telecom nullFlavor="UNK"/>
<patient>
  <name use="L"><prefix>Dr</prefix><given>Ann</given><given>B</given><family>Example</family><suffix>Jr</suffix></name>
  <name><given>Annie</given></name>
</patient>"#,
            "",
        );
        assert_eq!(r["name"][0]["use"], "official");
        assert_eq!(r["name"][0]["prefix"][0], "Dr");
        assert_eq!(r["name"][0]["suffix"][0], "Jr");
        assert_eq!(r["name"].as_array().unwrap().len(), 2);
        assert_eq!(r["address"].as_array().unwrap().len(), 1);
        assert_eq!(r["address"][0]["line"][1], "Apt 2");
        assert_eq!(r["address"][0]["use"], "home");
        assert_eq!(r["telecom"][0]["system"], "phone");
        assert_eq!(r["telecom"][0]["use"], "mobile");
        assert_eq!(r["telecom"][1]["system"], "email");
        assert_eq!(r["telecom"][1]["value"], "a@example.com");
        assert_eq!(r["telecom"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn name_and_address_periods_take_a_width_and_keep_their_order() {
        let (r, report) = parse_doc(
            r#"<addr use="HP"><city>Town</city><useablePeriod><low value="20240105"/><high value="20240101"/></useablePeriod></addr>
<patient>
  <name><given>Ann</given><validTime><low value="20200101"/><width value="365" unit="d"/></validTime></name>
</patient>"#,
            "",
        );
        assert_eq!(
            r["name"][0]["period"],
            json!({ "start": "2020-01-01", "end": "2020-12-31" })
        );
        assert_eq!(r["address"][0]["period"], json!({ "start": "2024-01-05" }));
        assert!(report.issues.iter().any(|i| i.code == "interval.reversed"));
        // A point is both ends.
        let (r, _) = parse_doc(
            r#"<patient><name><given>Ann</given><validTime value="20200101"/></name></patient>"#,
            "",
        );
        assert_eq!(
            r["name"][0]["period"],
            json!({ "start": "2020-01-01", "end": "2020-01-01" })
        );
    }

    #[test]
    fn a_telecom_useable_period_is_its_period() {
        let (r, _) = parse_doc(
            r#"<telecom use="HP" value="tel:+1-555-555-0100"><useablePeriod><low value="20200101"/><high value="20201231"/></useablePeriod></telecom>
<patient><name><given>Ann</given></name></patient>"#,
            "",
        );
        assert_eq!(
            r["telecom"][0]["period"],
            json!({ "start": "2020-01-01", "end": "2020-12-31" })
        );
    }

    #[test]
    fn a_header_participant_time_is_the_contact_period() {
        let xml = r#"<ClinicalDocument xmlns="urn:hl7-org:v3">
<recordTarget><patientRole><patient><name><given>Ann</given></name></patient></patientRole></recordTarget>
<participant typeCode="IND"><time><low value="20200101"/></time><associatedEntity classCode="NOK"><associatedPerson><name><given>Bo</given><family>Example</family></name></associatedPerson></associatedEntity></participant>
<component><structuredBody><component><section/></component></structuredBody></component>
</ClinicalDocument>"#;
        let doc = ccda_model::parse(xml.as_bytes()).unwrap();
        let mut report = Report::default();
        let r = map_patient(&doc, &BuiltinTerminology, &mut report);
        assert_eq!(r["contact"][0]["period"], json!({ "start": "2020-01-01" }));
    }

    #[test]
    fn telecoms_with_nothing_after_the_scheme_are_skipped() {
        let (r, report) = parse_doc(
            r#"<telecom use="HP" value="tel:"/>
<telecom value="fax:"/>
<telecom use="WP" value="mailto:"/>
<telecom value="tel: "/>
<telecom use="MC" value="tel: +1-555-555-0100 "/>"#,
            "",
        );
        assert_eq!(
            r["telecom"],
            json!([{ "system": "phone", "value": "+1-555-555-0100", "use": "mobile" }])
        );
        assert!(report.issues.is_empty());
    }

    #[test]
    fn a_telecom_scheme_is_read_in_any_case() {
        let (r, report) = parse_doc(
            r#"<telecom use="HP" value="TEL:+1-555-555-0100"/>
<telecom value="Fax:+1-555-555-0101"/>
<telecom use="WP" value="MAILTO:someone@example.com"/>
<telecom value="HTTPS://example.com/portal"/>
<telecom value="TEL:"/>"#,
            "",
        );
        assert_eq!(
            r["telecom"],
            json!([
                { "system": "phone", "value": "+1-555-555-0100", "use": "home" },
                { "system": "fax", "value": "+1-555-555-0101" },
                { "system": "email", "value": "someone@example.com", "use": "work" },
                { "system": "url", "value": "HTTPS://example.com/portal" }
            ])
        );
        assert!(report.issues.is_empty());
    }

    #[test]
    fn race_and_ethnicity_become_us_core_extensions() {
        let (r, _) = parse_doc(
            r#"<patient>
  <raceCode code="2106-3" displayName="White" codeSystem="2.16.840.1.113883.6.238"/>
  <sdtc:raceCode code="2108-9" displayName="European" codeSystem="2.16.840.1.113883.6.238"/>
  <ethnicGroupCode code="2186-5" codeSystem="2.16.840.1.113883.6.238"/>
</patient>"#,
            "",
        );
        let race = &r["extension"][0];
        assert_eq!(
            race["url"],
            "http://hl7.org/fhir/us/core/StructureDefinition/us-core-race"
        );
        assert_eq!(race["extension"][0]["url"], "ombCategory");
        assert_eq!(race["extension"][0]["valueCoding"]["code"], "2106-3");
        assert_eq!(race["extension"][1]["url"], "detailed");
        assert_eq!(
            race["extension"][2],
            json!({ "url": "text", "valueString": "White" })
        );
        let eth = &r["extension"][1];
        assert_eq!(
            eth["extension"][0]["valueCoding"]["display"],
            "Not Hispanic or Latino"
        );
    }

    #[test]
    fn race_with_a_null_flavor_is_unknown_and_foreign_systems_are_dropped() {
        let (r, report) = parse_doc(r#"<patient><raceCode nullFlavor="UNK"/></patient>"#, "");
        assert_eq!(
            r["extension"][0]["extension"][0]["valueCoding"]["code"],
            "UNK"
        );
        let (r, report2) = parse_doc(
            r#"<patient><raceCode code="X" codeSystem="1.2.3"/></patient>"#,
            "",
        );
        assert!(r.get("extension").is_none());
        assert!(report.issues.is_empty());
        assert_eq!(report2.issues[0].code, "patient.race.system");
    }

    #[test]
    fn race_codings_use_the_official_display_and_text_keeps_the_wording() {
        let (r, _) = parse_doc(
            r#"<patient>
  <raceCode code="2106-3" displayName="Caucasian White" codeSystem="2.16.840.1.113883.6.238"/>
  <sdtc:raceCode code="2108-9" displayName="White European" codeSystem="2.16.840.1.113883.6.238"/>
  <ethnicGroupCode nullFlavor="ASKU"/>
</patient>"#,
            "",
        );
        let race = &r["extension"][0]["extension"];
        assert_eq!(race[0]["valueCoding"]["display"], "White");
        assert_eq!(race[1]["valueCoding"]["display"], "European");
        assert_eq!(race[2]["valueString"], "Caucasian White");
        let eth = &r["extension"][1]["extension"];
        assert_eq!(eth[0]["valueCoding"]["code"], "ASKU");
        assert_eq!(eth[0]["valueCoding"]["display"], "asked but unknown");
    }

    #[test]
    fn birth_sex_and_gender_identity_come_from_social_history() {
        let body = r#"<entry><observation classCode="OBS" moodCode="EVN">
  <templateId root="2.16.840.1.113883.10.20.22.4.200"/>
  <code code="76689-9" codeSystem="2.16.840.1.113883.6.1"/>
  <value xsi:type="CD" code="F" codeSystem="2.16.840.1.113883.5.1"/>
</observation></entry>
<entry><observation classCode="OBS" moodCode="EVN">
  <templateId root="2.16.840.1.113883.10.20.34.3.45"/>
  <code code="76691-5" codeSystem="2.16.840.1.113883.6.1"/>
  <value xsi:type="CD" code="446141000124107" codeSystem="2.16.840.1.113883.6.96"/>
</observation></entry>"#;
        let (r, _) = parse_doc("<patient/>", body);
        let ext = r["extension"].as_array().unwrap();
        assert!(ext.iter().any(|e| e["valueCode"] == "F"));
        assert!(ext
            .iter()
            .any(|e| e["valueCodeableConcept"]["coding"][0]["code"] == "446141000124107"));
    }

    #[test]
    fn tribal_affiliation_and_sex_become_patient_extensions() {
        let body = r#"<entry><observation classCode="OBS" moodCode="EVN">
  <templateId root="2.16.840.1.113883.10.20.22.4.506"/>
  <code code="95370-3" codeSystem="2.16.840.1.113883.6.1"/>
  <value xsi:type="CD" code="1" codeSystem="2.16.840.1.113883.5.140"/>
</observation></entry>
<entry><observation classCode="OBS" moodCode="EVN">
  <templateId root="2.16.840.1.113883.10.20.22.4.507"/>
  <code code="46098-0" codeSystem="2.16.840.1.113883.6.1"/>
  <value xsi:type="CD" code="F" codeSystem="2.16.840.1.113883.5.1"/>
</observation></entry>"#;
        let (r, _) = parse_doc("<patient/>", body);
        let ext = r["extension"].as_array().unwrap();
        let tribal = ext
            .iter()
            .find(|e| e["url"] == TRIBAL_AFFILIATION_URL)
            .unwrap();
        assert_eq!(tribal["extension"][0]["url"], "tribalAffiliation");
        assert!(tribal["extension"][0]["valueCodeableConcept"]["coding"][0]["code"] == "1");
        let sex = ext.iter().find(|e| e["url"] == SEX_URL).unwrap();
        assert_eq!(sex["valueCode"], "248152002");
    }

    #[test]
    fn three_letter_languages_become_bcp47() {
        assert_eq!(bcp47_language("eng"), "en");
        assert_eq!(bcp47_language("ita"), "it");
        assert_eq!(bcp47_language("fre"), "fr");
        assert_eq!(bcp47_language("en"), "en");
        assert_eq!(bcp47_language("eng-us"), "en-US");
        assert_eq!(bcp47_language("haw"), "haw");
    }

    #[test]
    fn language_marital_status_and_guardian() {
        let (r, _) = parse_doc(
            r#"<patient>
  <maritalStatusCode code="M" codeSystem="2.16.840.1.113883.5.2"/>
  <guardian>
    <code code="GRD" codeSystem="2.16.840.1.113883.5.111"/>
    <telecom value="tel:555-0101"/>
    <guardianPerson><name><given>Pat</given><family>Parent</family></name></guardianPerson>
  </guardian>
  <languageCommunication><languageCode code="es"/><preferenceInd value="true"/></languageCommunication>
</patient>"#,
            "",
        );
        assert_eq!(
            r["maritalStatus"]["coding"][0]["system"],
            "http://terminology.hl7.org/CodeSystem/v3-MaritalStatus"
        );
        assert_eq!(r["communication"][0]["language"]["coding"][0]["code"], "es");
        assert_eq!(r["communication"][0]["preferred"], true);
        assert_eq!(r["contact"][0]["name"]["family"], "Parent");
        assert_eq!(
            r["contact"][0]["relationship"][0]["coding"][0]["code"],
            "GRD"
        );
    }

    #[test]
    fn deceased_observation_sets_deceased_when_the_header_is_silent() {
        let body = r#"<entry><observation classCode="OBS" moodCode="EVN">
  <templateId root="2.16.840.1.113883.10.20.22.4.79"/>
  <code code="ASSERTION" codeSystem="2.16.840.1.113883.5.4"/>
  <effectiveTime><low value="20240315"/></effectiveTime>
  <value xsi:type="CD" code="419099009" codeSystem="2.16.840.1.113883.6.96"/>
</observation></entry>"#;
        let (r, _) = parse_doc("<patient/>", body);
        assert_eq!(r["deceasedDateTime"], "2024-03-15");
    }
}

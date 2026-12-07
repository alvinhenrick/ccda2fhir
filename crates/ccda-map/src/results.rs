//! Result Organizer and Result Observations to FHIR `DiagnosticReport` and `Observation`.
//!
//! Rules come from the IG page "CF-results". One organizer becomes one `DiagnosticReport` that
//! lists, in `result`, one `Observation` per Result Observation.
//!
//! The IG chooses the category from the LOINC class of the code. LOINC is licensed separately, so
//! the class comes from a table the caller supplies (`LoincTable`). Without one, or for a code the
//! table does not know, a result is treated as laboratory and the assumption is reported
//! (`results.category.assumed-laboratory`).

use ccda_model::{ClinicalDocument, Statement, StatementKind};
use ccda_terminology::LoincClass;
use serde_json::{json, Map, Value};

use crate::interval::point_of;
use crate::observation::{apply_performer, base, category, insert_effective, insert_span, status};
use crate::{
    data_absent_reason_extension, map_codeable_concept, map_datetime, map_identifier, Context,
};

const RESULT_ORGANIZER: &str = "2.16.840.1.113883.10.20.22.4.1";
const RESULT_OBSERVATION: &str = "2.16.840.1.113883.10.20.22.4.2";
const V2_0074: &str = "http://terminology.hl7.org/CodeSystem/v2-0074";

/// Map every result organizer (and any loose Result Observation) in the document.
pub fn map_results(doc: &ClinicalDocument, ctx: &mut Context) -> Vec<Value> {
    let mut out = Vec::new();
    for section in doc.all_sections() {
        for entry in &section.entries {
            let s = &entry.statement;
            if s.kind == StatementKind::Organizer && s.has_template(RESULT_ORGANIZER) {
                report(s, ctx, &mut out);
            } else if s.kind == StatementKind::Observation && s.has_template(RESULT_OBSERVATION) {
                out.push(Value::Object(observation(s, None, ctx)));
            }
        }
    }
    out
}

fn observation(s: &Statement, org: Option<&Statement>, ctx: &mut Context) -> Map<String, Value> {
    let mut r = base(s, "result", ctx);
    if let Some(c) = observation_category(s, ctx) {
        r.insert("category".into(), c);
    }
    // A specimen on the organizer applies to every observation in it; one on the observation
    // itself is added to those.
    let collection = org.and_then(crate::specimen::collection_procedure);
    let mut refs: Vec<String> = org
        .map(|o| crate::specimen::register_specimens(&o.specimens, collection, ctx))
        .unwrap_or_default();
    for reference in crate::specimen::register_specimens(&s.specimens, collection, ctx) {
        if !refs.contains(&reference) {
            refs.push(reference);
        }
    }
    if let Some(first) = refs.first() {
        r.insert("specimen".into(), json!({ "reference": first }));
    }
    if refs.len() > 1 {
        ctx.report.info(
            "results.specimen.extra-dropped",
            "an observation has more than one specimen; only the first was kept on the Observation",
        );
    }
    apply_performer(&mut r, s, org, ctx);
    r
}

const LOINC_OID: &str = "2.16.840.1.113883.6.1";

/// The LOINC `CLASSTYPE` of a statement's code, if the terminology has a table and knows it.
fn class_of(s: &Statement, ctx: &Context) -> Option<LoincClass> {
    let code = s.code.as_ref()?;
    if code.code_system.as_deref() != Some(LOINC_OID) {
        return None;
    }
    ctx.terminology.loinc_class(code.code.as_deref()?)
}

fn assumed_laboratory(ctx: &mut Context) {
    ctx.report.info(
        "results.category.assumed-laboratory",
        "a result was given the laboratory category without checking the LOINC class",
    );
}

fn category_unavailable(ctx: &mut Context) {
    ctx.report.info(
        "results.category.unavailable",
        "a result is not in the LOINC laboratory class and R4 has no matching category; no category was set",
    );
}

/// The Observation category: from the LOINC class when a table is loaded, otherwise laboratory
/// (reported). A clinical or claims class has no R4 category code, so none is set.
fn observation_category(s: &Statement, ctx: &mut Context) -> Option<Value> {
    match class_of(s, ctx) {
        Some(LoincClass::Laboratory) => Some(category("laboratory", "Laboratory")),
        Some(LoincClass::Survey) => Some(category("survey", "Survey")),
        Some(LoincClass::Clinical | LoincClass::Claims) => {
            category_unavailable(ctx);
            None
        }
        None => {
            assumed_laboratory(ctx);
            Some(category("laboratory", "Laboratory"))
        }
    }
}

/// The DiagnosticReport category: laboratory (`LAB`), assumed unless the class says otherwise.
fn report_category(org: &Statement, ctx: &mut Context) -> Option<Value> {
    match class_of(org, ctx) {
        Some(LoincClass::Laboratory) => {}
        Some(_) => {
            category_unavailable(ctx);
            return None;
        }
        None => assumed_laboratory(ctx),
    }
    Some(json!([{ "coding": [{ "system": V2_0074, "code": "LAB", "display": "Laboratory" }] }]))
}

fn report(org: &Statement, ctx: &mut Context, out: &mut Vec<Value>) {
    let members: Vec<Value> = org
        .related
        .iter()
        .map(|r| &r.statement)
        .filter(|m| m.kind == StatementKind::Observation && m.has_template(RESULT_OBSERVATION))
        .map(|m| Value::Object(observation(m, Some(org), ctx)))
        .collect();

    let mut r = Map::new();
    r.insert("resourceType".into(), json!("DiagnosticReport"));
    r.insert("id".into(), json!(ctx.next_id("diagnosticreport")));
    let identifiers: Vec<Value> = org
        .ids
        .iter()
        .filter_map(|id| map_identifier(id, ctx.terminology, ctx.report))
        .collect();
    if !identifiers.is_empty() {
        r.insert("identifier".into(), json!(identifiers));
    }
    r.insert("status".into(), json!(status(org, ctx)));
    if let Some(c) = report_category(org, ctx) {
        r.insert("category".into(), c);
    }
    let code = org.code.as_ref().and_then(|c| {
        map_codeable_concept(c, ctx.terminology, ctx.report).or_else(|| {
            c.null_flavor
                .as_deref()
                .map(|nf| json!({ "extension": [data_absent_reason_extension(nf, ctx.report)] }))
        })
    });
    r.insert(
        "code".into(),
        code.unwrap_or_else(|| {
            ctx.report.warn(
                "results.code.missing",
                "a result organizer has no code; code was marked unknown",
            );
            json!({ "extension": [data_absent_reason_extension("UNK", ctx.report)] })
        }),
    );
    r.insert("subject".into(), json!({ "reference": ctx.patient }));
    let collection = crate::specimen::collection_procedure(org);
    let specimens: Vec<Value> =
        crate::specimen::register_specimens(&org.specimens, collection, ctx)
            .into_iter()
            .map(|reference| json!({ "reference": reference }))
            .collect();
    if !specimens.is_empty() {
        r.insert("specimen".into(), json!(specimens));
    }
    insert_effective(&mut r, org, ctx);
    if !r.contains_key("effectiveDateTime") && !r.contains_key("effectivePeriod") {
        insert_span(&mut r, &members, ctx.report);
    }
    // `issued` is an instant. The report has no such time in C-CDA, so use the latest author
    // time, else the end of the effective time, when either reaches the second with an offset.
    let author_time = org
        .authors
        .iter()
        .filter_map(|a| {
            let t = point_of(a.time.as_ref()?, ctx.report)?;
            map_datetime(t, ctx.report)
        })
        .filter(|t| t.contains('T'))
        .max();
    let effective_end = r
        .get("effectiveDateTime")
        .or_else(|| r.get("effectivePeriod").and_then(|p| p.get("end")))
        .and_then(Value::as_str)
        .filter(|t| t.contains('T'))
        .map(str::to_owned);
    if let Some(issued) = author_time.or(effective_end) {
        r.insert("issued".into(), json!(issued));
        ctx.report.info(
            "results.issued.derived",
            "issued was taken from the author time or the end of the effective time",
        );
    }
    let refs: Vec<Value> = members
        .iter()
        .filter_map(|m| m["id"].as_str())
        .map(|id| json!({ "reference": ctx.reference("Observation", id) }))
        .collect();
    if !refs.is_empty() {
        r.insert("result".into(), json!(refs));
    }
    apply_performer(&mut r, org, None, ctx);

    out.push(Value::Object(r));
    out.extend(members);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Report;
    use ccda_terminology::BuiltinTerminology;

    fn doc(organizer_attrs: &str, members: &str) -> String {
        format!(
            r#"<ClinicalDocument xmlns="urn:hl7-org:v3" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<component><structuredBody><component><section>
  <code code="30954-2" codeSystem="2.16.840.1.113883.6.1"/>
  <entry><organizer classCode="BATTERY" moodCode="EVN">
    <templateId root="2.16.840.1.113883.10.20.22.4.1"/>
    <id root="1.2.3" extension="ORG"/>
    <code code="24357-6" codeSystem="2.16.840.1.113883.6.1"/>
    {organizer_attrs}
    {members}
  </organizer></entry>
</section></component></structuredBody></component></ClinicalDocument>"#
        )
    }

    fn member(code: &str, status: &str, value: &str, time: &str) -> String {
        format!(
            r#"<component><observation classCode="OBS" moodCode="EVN">
  <templateId root="2.16.840.1.113883.10.20.22.4.2"/>
  <id root="1.2.3" extension="{code}"/>
  <code code="{code}" codeSystem="2.16.840.1.113883.6.1"/>
  <statusCode code="{status}"/>
  <effectiveTime value="{time}"/>
  {value}
</observation></component>"#
        )
    }

    fn run(xml: &str) -> (Vec<Value>, Report) {
        let d = ccda_model::parse(xml.as_bytes()).unwrap();
        let mut report = Report::default();
        let mut ctx = Context::new(&BuiltinTerminology, &mut report, "doc");
        let out = map_results(&d, &mut ctx);
        (out, report)
    }

    fn kind<'a>(out: &'a [Value], t: &str) -> Vec<&'a Value> {
        out.iter().filter(|r| r["resourceType"] == t).collect()
    }

    #[test]
    fn organizer_is_a_report_that_lists_its_observations() {
        let m = member(
            "718-7",
            "completed",
            r#"<value xsi:type="PQ" value="17.2" unit="g/dL"/>"#,
            "20240101",
        ) + &member(
            "6690-2",
            "completed",
            r#"<value xsi:type="PQ" value="6.8" unit="10*3/uL"/>"#,
            "20240102",
        );
        let (out, _) = run(&doc(r#"<statusCode code="completed"/>"#, &m));
        let report = kind(&out, "DiagnosticReport")[0];
        assert_eq!(report["status"], "final");
        assert_eq!(report["result"].as_array().unwrap().len(), 2);
        assert_eq!(report["category"][0]["coding"][0]["code"], "LAB");
        // No organizer time: the span of the observations.
        assert_eq!(report["effectivePeriod"]["start"], "2024-01-01");
        assert_eq!(report["effectivePeriod"]["end"], "2024-01-02");
        assert_eq!(kind(&out, "Observation").len(), 2);
    }

    #[test]
    fn the_span_of_the_observations_compares_instants() {
        let pq = r#"<value xsi:type="PQ" value="17.2" unit="g/dL"/>"#;
        // 23:00 at -05:00 is 04:00 UTC the next day, after 01:00 UTC.
        let m = member("718-7", "completed", pq, "202401012300-0500")
            + &member("6690-2", "completed", pq, "202401020100+0000");
        let (out, _) = run(&doc(r#"<statusCode code="completed"/>"#, &m));
        assert_eq!(
            kind(&out, "DiagnosticReport")[0]["effectivePeriod"],
            json!({ "start": "2024-01-02T01:00:00+00:00", "end": "2024-01-01T23:00:00-05:00" })
        );
    }

    #[test]
    fn a_span_of_mixed_precision_shares_one() {
        let pq = r#"<value xsi:type="PQ" value="17.2" unit="g/dL"/>"#;
        let m = member("718-7", "completed", pq, "20240101")
            + &member("6690-2", "completed", pq, "202401011000-0500");
        let (out, report) = run(&doc(r#"<statusCode code="completed"/>"#, &m));
        assert_eq!(
            kind(&out, "DiagnosticReport")[0]["effectivePeriod"],
            json!({ "start": "2024-01-01", "end": "2024-01-01" })
        );
        assert!(report
            .issues
            .iter()
            .any(|i| i.code == "interval.precision.reduced"));
    }

    #[test]
    fn specimen_collection_is_a_time_or_a_period() {
        let collection = |time: &str| {
            let organizer = format!(
                r#"<statusCode code="completed"/>
<specimen typeCode="SPC"><specimenRole classCode="SPEC"><id root="1.2.3" extension="S-1"/><specimenPlayingEntity><code code="122575003" codeSystem="2.16.840.1.113883.6.96"/></specimenPlayingEntity></specimenRole></specimen>
<component><procedure classCode="PROC" moodCode="EVN"><code code="17636008" codeSystem="2.16.840.1.113883.6.96"/>{time}</procedure></component>"#
            );
            let m = member(
                "718-7",
                "completed",
                r#"<value xsi:type="PQ" value="17.2" unit="g/dL"/>"#,
                "20240101",
            );
            let d = ccda_model::parse(doc(&organizer, &m).as_bytes()).unwrap();
            let mut report = Report::default();
            let mut ctx = Context::new(&BuiltinTerminology, &mut report, "doc");
            map_results(&d, &mut ctx);
            let specimen = ctx
                .take_extra()
                .into_iter()
                .find(|r| r["resourceType"] == "Specimen")
                .unwrap();
            (specimen["collection"].clone(), report)
        };
        let (point, _) = collection(r#"<effectiveTime value="202401010900-0500"/>"#);
        assert_eq!(
            point,
            json!({ "collectedDateTime": "2024-01-01T09:00:00-05:00" })
        );
        let (interval, report) = collection(
            r#"<effectiveTime><low value="202401010900-0500"/><high value="202401010915-0500"/></effectiveTime>"#,
        );
        assert_eq!(
            interval,
            json!({ "collectedPeriod": {
                "start": "2024-01-01T09:00:00-05:00",
                "end": "2024-01-01T09:15:00-05:00"
            } })
        );
        assert!(report
            .issues
            .iter()
            .all(|i| i.code != "interval.end.unsupported"));
    }

    #[test]
    fn a_lone_center_is_the_observation_time() {
        let m = member(
            "718-7",
            "completed",
            r#"<value xsi:type="PQ" value="17.2" unit="g/dL"/>"#,
            "20240101",
        )
        .replace(
            r#"<effectiveTime value="20240101"/>"#,
            r#"<effectiveTime><center value="20240101"/></effectiveTime>"#,
        );
        let (out, _) = run(&doc(r#"<statusCode code="completed"/>"#, &m));
        assert_eq!(
            kind(&out, "Observation")[0]["effectiveDateTime"],
            "2024-01-01"
        );
    }

    #[test]
    fn status_follows_the_ig_map() {
        for (code, want) in [
            ("completed", "final"),
            ("active", "registered"),
            ("aborted", "cancelled"),
            ("nullified", "entered-in-error"),
        ] {
            let m = member(
                "718-7",
                code,
                r#"<value xsi:type="ST">x</value>"#,
                "20240101",
            );
            let (out, _) = run(&doc(&format!(r#"<statusCode code="{code}"/>"#), &m));
            assert_eq!(kind(&out, "Observation")[0]["status"], want, "{code}");
        }
    }

    #[test]
    fn value_types_map_to_value_elements() {
        let cases = [
            (r#"<value xsi:type="ST">Yellow</value>"#, "valueString"),
            (r#"<value xsi:type="INT" value="3"/>"#, "valueInteger"),
            (r#"<value xsi:type="REAL" value="2.50"/>"#, "valueQuantity"),
            (
                r#"<value xsi:type="CD" code="1" codeSystem="2.16.840.1.113883.6.96"/>"#,
                "valueCodeableConcept",
            ),
            (r#"<value xsi:type="BL" value="true"/>"#, "valueBoolean"),
            (
                r#"<value xsi:type="IVL_PQ"><low value="1" unit="mg"/><high value="2" unit="mg"/></value>"#,
                "valueRange",
            ),
            (
                r#"<value xsi:type="PQ" nullFlavor="NI"/>"#,
                "dataAbsentReason",
            ),
        ];
        for (value, key) in cases {
            let (out, _) = run(&doc("", &member("1-1", "completed", value, "20240101")));
            assert!(kind(&out, "Observation")[0].get(key).is_some(), "{key}");
        }
    }

    #[test]
    fn only_normal_reference_ranges_are_kept() {
        let value = r#"<value xsi:type="PQ" value="5" unit="mg"/>
<referenceRange><observationRange><value xsi:type="IVL_PQ"><low value="1" unit="mg"/><high value="9" unit="mg"/></value></observationRange></referenceRange>
<referenceRange><observationRange><interpretationCode code="H" codeSystem="2.16.840.1.113883.5.83"/><value xsi:type="IVL_PQ"><low value="9" unit="mg"/></value></observationRange></referenceRange>"#;
        let (out, report) = run(&doc("", &member("1-1", "completed", value, "20240101")));
        let ranges = kind(&out, "Observation")[0]["referenceRange"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0]["high"]["value"], 9);
        assert!(report
            .issues
            .iter()
            .any(|i| i.code == "observation.reference-range.not-normal"));
    }

    #[test]
    #[cfg(feature = "arbitrary_precision")]
    fn decimals_keep_their_written_precision() {
        let (out, _) = run(&doc(
            "",
            &member(
                "1-1",
                "completed",
                r#"<value xsi:type="PQ" value="5.40" unit="mg"/>"#,
                "20240101",
            ),
        ));
        assert_eq!(
            kind(&out, "Observation")[0]["valueQuantity"]["value"].to_string(),
            "5.40"
        );
    }

    #[test]
    #[cfg(not(feature = "arbitrary_precision"))]
    fn decimal_values_become_numbers() {
        let (out, report) = run(&doc(
            "",
            &member(
                "1-1",
                "completed",
                r#"<value xsi:type="PQ" value="5.40" unit="mg"/>"#,
                "20240101",
            ),
        ));
        // The exact text, so a dependency that turns `arbitrary_precision` back on fails here.
        assert_eq!(
            kind(&out, "Observation")[0]["valueQuantity"]["value"].to_string(),
            "5.4"
        );
        assert!(report
            .issues
            .iter()
            .any(|i| i.code == "decimal.precision.reduced"));
        assert!(!report.issues.iter().any(|i| i.code == "decimal.rounded"));
    }

    #[test]
    fn a_loinc_table_sets_the_category_from_the_class() {
        let table = ccda_terminology::LoincTable::from_csv(
            "LOINC_NUM,CLASSTYPE\n2345-7,1\n8480-6,2\n44261-6,4\n",
        )
        .unwrap();
        let xml = doc(
            "",
            &format!(
                "{}{}{}{}",
                member(
                    "2345-7",
                    "completed",
                    r#"<value xsi:type="PQ" value="1" unit="mg/dL"/>"#,
                    "20240101"
                ),
                member(
                    "8480-6",
                    "completed",
                    r#"<value xsi:type="PQ" value="1" unit="mm[Hg]"/>"#,
                    "20240101"
                ),
                member(
                    "44261-6",
                    "completed",
                    r#"<value xsi:type="INT" value="3"/>"#,
                    "20240101"
                ),
                member(
                    "9999-9",
                    "completed",
                    r#"<value xsi:type="INT" value="3"/>"#,
                    "20240101"
                ),
            ),
        );
        let d = ccda_model::parse(xml.as_bytes()).unwrap();
        let mut report = Report::default();
        let mut ctx = Context::new(&table, &mut report, "doc");
        let out = map_results(&d, &mut ctx);
        let cat = |code: &str| {
            kind(&out, "Observation")
                .into_iter()
                .find(|o| o["code"]["coding"][0]["code"] == code)
                .map(|o| o["category"][0]["coding"][0]["code"].clone())
        };
        assert_eq!(cat("2345-7"), Some(json!("laboratory")));
        assert_eq!(cat("8480-6"), Some(Value::Null));
        assert_eq!(cat("44261-6"), Some(json!("survey")));
        assert_eq!(cat("9999-9"), Some(json!("laboratory")));
        let codes: Vec<_> = report.issues.iter().map(|i| i.code).collect();
        assert!(codes.contains(&"results.category.unavailable"));
        assert!(codes.contains(&"results.category.assumed-laboratory"));
    }
}

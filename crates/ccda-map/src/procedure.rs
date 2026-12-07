//! Procedure Activity Procedure / Act (`procedure`, `act`) to FHIR `Procedure`.
//!
//! Rules come from the IG page "CF-procedures", its CSV and the ConceptMap `CF-ProcedureStatus`.
//! Procedure Activity Observation is an observation, not a procedure, and is reported. A planned
//! procedure (mood INT) is a `ServiceRequest` in FHIR and is mapped by `service_request.rs`.

use ccda_model::{ClinicalDocument, Statement, StatementKind, Value as Cv};
use serde_json::{json, Map, Value};

use crate::author::{apply_authors, register_organization, register_practitioner, AuthorFields};
use crate::interval::{ends, omit_participation_time, period, point_value};
use crate::util::nested;
use crate::{
    data_absent_reason_extension, map_codeable_concept, map_datetime, map_identifier, Context,
};

const PROCEDURE_ACTIVITY_PROCEDURE: &str = "2.16.840.1.113883.10.20.22.4.14";
const PROCEDURE_ACTIVITY_ACT: &str = "2.16.840.1.113883.10.20.22.4.12";
const PROCEDURE_ACTIVITY_OBSERVATION: &str = "2.16.840.1.113883.10.20.22.4.13";
const INSTRUCTION: &str = "2.16.840.1.113883.10.20.22.4.20";
const INDICATION: &str = "2.16.840.1.113883.10.20.22.4.19";

/// `Procedure.recorder` holds the latest author; there is no recorded date element.
const FIELDS: AuthorFields = AuthorFields {
    recorder: Some("recorder"),
    date: "_authored",
};

/// Map every Procedure Activity (Procedure or Act) in the document.
pub fn map_procedures(doc: &ClinicalDocument, ctx: &mut Context) -> Vec<Value> {
    let mut out = Vec::new();
    for section in doc.all_sections() {
        for s in crate::util::activities(section) {
            // The IG maps a Procedure Activity Observation to an Observation (see Results).
            // A planned or requested one is a ServiceRequest (see `service_request.rs`).
            if s.has_template(PROCEDURE_ACTIVITY_OBSERVATION) {
                if s.kind == StatementKind::Observation
                    && matches!(s.mood_code.as_deref(), Some("EVN") | None)
                {
                    out.push(map_procedure_observation(s, ctx));
                }
                continue;
            }
            let is_procedure = s.kind == StatementKind::Procedure
                && s.has_template(PROCEDURE_ACTIVITY_PROCEDURE)
                || s.kind == StatementKind::Act && s.has_template(PROCEDURE_ACTIVITY_ACT);
            if !is_procedure {
                continue;
            }
            match s.mood_code.as_deref() {
                Some("EVN") | None => out.push(map_activity(s, ctx)),
                // Planned and requested procedures are ServiceRequests (see `service_request.rs`).
                Some(_) => {}
            }
        }
    }
    out
}

/// A Procedure Activity Observation: an Observation in the `procedure` category.
fn map_procedure_observation(s: &Statement, ctx: &mut Context) -> Value {
    let mut r = crate::observation::base(s, "procedure-observation", ctx);
    r.insert(
        "category".into(),
        crate::observation::category("procedure", "Procedure"),
    );
    crate::observation::apply_performer(&mut r, s, None, ctx);
    Value::Object(r)
}

/// `CF-ProcedureStatus` (ActStatus to event-status), extended for the codes the map omits.
fn status_of(code: &str) -> Option<&'static str> {
    Some(match code {
        "completed" => "completed",
        "active" => "in-progress",
        "aborted" => "stopped",
        "cancelled" => "not-done",
        "nullified" => "entered-in-error",
        "held" | "suspended" => "on-hold",
        "new" => "preparation",
        _ => return None,
    })
}

fn dar(nf: &str, ctx: &mut Context) -> Value {
    json!({ "extension": [data_absent_reason_extension(nf, ctx.report)] })
}

fn map_activity(s: &Statement, ctx: &mut Context) -> Value {
    let mut r = Map::new();
    r.insert("resourceType".into(), json!("Procedure"));
    r.insert("id".into(), json!(ctx.next_id("procedure")));

    let identifiers: Vec<Value> = s
        .ids
        .iter()
        .filter_map(|id| map_identifier(id, ctx.terminology, ctx.report))
        .collect();
    if !identifiers.is_empty() {
        r.insert("identifier".into(), json!(identifiers));
    }

    let status = if s.negation_ind {
        "not-done"
    } else {
        match s.status_code.as_deref() {
            Some(code) => status_of(code).unwrap_or_else(|| {
                ctx.report.warn(
                    "procedure.status.unmapped",
                    "a statusCode is not in the IG's status map; status was set to unknown",
                );
                "unknown"
            }),
            None => {
                ctx.report.warn(
                    "procedure.status.missing",
                    "a procedure has no statusCode; status was set to unknown",
                );
                "unknown"
            }
        }
    };
    r.insert("status".into(), json!(status));

    let code = s.code.as_ref().and_then(|c| {
        map_codeable_concept(c, ctx.terminology, ctx.report)
            .or_else(|| c.null_flavor.as_deref().map(|nf| dar(nf, ctx)))
    });
    r.insert(
        "code".into(),
        code.unwrap_or_else(|| {
            ctx.report.warn(
                "procedure.code.missing",
                "a procedure has no code; code was marked unknown",
            );
            dar("UNK", ctx)
        }),
    );
    r.insert("subject".into(), json!({ "reference": ctx.patient }));

    performed(&mut r, s, ctx);

    if let Some(site) = s
        .target_site_codes
        .first()
        .and_then(|c| map_codeable_concept(c, ctx.terminology, ctx.report))
    {
        r.insert("bodySite".into(), json!([site]));
    }
    if !s.method_codes.is_empty() || s.approach_site_code.is_some() {
        ctx.report.info(
            "procedure.method.unsupported",
            "a method or approach on a procedure has no FHIR element (IG: not supported); it was omitted",
        );
    }

    let mut performers: Vec<Value> = Vec::new();
    for performer in &s.performers {
        let actor = register_practitioner(performer, ctx).or_else(|| {
            performer
                .organization
                .as_ref()
                .and_then(|org| register_organization(org, ctx))
        });
        if let Some(reference) = actor {
            omit_participation_time(performer.time.as_ref(), ctx.report);
            let entry = json!({ "actor": { "reference": reference } });
            if !performers.contains(&entry) {
                performers.push(entry);
            }
        }
    }
    if !performers.is_empty() {
        r.insert("performer".into(), json!(performers));
    }

    if let Some((p, reference)) = s
        .participants
        .iter()
        .filter(|p| p.type_code.as_deref() == Some("LOC"))
        .find_map(|p| Some((p, crate::location::register_location(p, ctx)?)))
    {
        omit_participation_time(p.time.as_ref(), ctx.report);
        r.insert("location".into(), json!({ "reference": reference }));
    }

    let mut reasons: Vec<Value> = Vec::new();
    for related in nested(s) {
        if related.has_template(INDICATION) {
            if let Some(Cv::Coded(code)) = related.values.first() {
                if let Some(c) = map_codeable_concept(code, ctx.terminology, ctx.report) {
                    reasons.push(c);
                }
            }
        }
    }
    if !reasons.is_empty() {
        r.insert("reasonCode".into(), json!(reasons));
    }

    // An Instruction nested in the procedure is what the patient is told to do afterwards.
    let mut follow_up: Vec<Value> = Vec::new();
    for related in nested(s).filter(|n| n.has_template(INSTRUCTION)) {
        let mut c = related
            .code
            .as_ref()
            .and_then(|c| map_codeable_concept(c, ctx.terminology, ctx.report))
            .unwrap_or_else(|| json!({}));
        if let Some(text) = related.text.as_ref().filter(|t| !t.trim().is_empty()) {
            c["text"] = json!(text);
        }
        if c.as_object().is_some_and(|o| !o.is_empty()) && !follow_up.contains(&c) {
            follow_up.push(c);
        }
    }
    if !follow_up.is_empty() {
        r.insert("followUp".into(), json!(follow_up));
    }

    let authors: Vec<_> = s.authors.iter().collect();
    apply_authors(&mut r, FIELDS, &authors, ctx);
    r.remove("_authored");
    let devices = crate::device::device_references(s, ctx);
    if !devices.is_empty() {
        let focal: Vec<Value> = devices
            .into_iter()
            .map(|d| json!({ "manipulated": { "reference": d } }))
            .collect();
        r.insert("focalDevice".into(), json!(focal));
    }
    Value::Object(r)
}

/// `performedDateTime` from the value (or a lone center), else `performedPeriod` from the
/// interval; a data absent reason when there is no time at all (the IG's rule).
fn performed(r: &mut Map<String, Value>, s: &Statement, ctx: &mut Context) {
    let time = s.effective_time.as_ref();
    if let Some(raw) = time.and_then(|t| point_value(t, ctx.report)) {
        if let Some(d) = map_datetime(raw, ctx.report) {
            r.insert("performedDateTime".into(), json!(d));
            return;
        }
        r.insert("_performedDateTime".into(), dar("UNK", ctx));
        return;
    }
    let (start, end) = time.map_or((None, None), |t| ends(t, map_datetime, ctx.report));
    if let Some(period) = period(start, end, ctx.report) {
        r.insert("performedPeriod".into(), period);
        return;
    }
    let nf = time
        .and_then(|t| {
            t.null_flavor
                .clone()
                .or_else(|| t.low.as_ref().and_then(|l| l.null_flavor.clone()))
        })
        .unwrap_or_else(|| {
            ctx.report.warn(
                "procedure.performed.missing",
                "a procedure has no date; performed was marked unknown",
            );
            "UNK".to_owned()
        });
    r.insert("_performedDateTime".into(), dar(&nf, ctx));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Report;
    use ccda_terminology::BuiltinTerminology;

    fn doc(kind: &str, tmpl: &str, attrs: &str, body: &str) -> String {
        format!(
            r#"<ClinicalDocument xmlns="urn:hl7-org:v3" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<component><structuredBody><component><section>
  <code code="47519-4" codeSystem="2.16.840.1.113883.6.1"/>
  <entry><{kind} classCode="PROC" moodCode="{}" {attrs}>
    <templateId root="{tmpl}"/>
    <id root="1.2.3" extension="P-1"/>
    <code code="80146002" codeSystem="2.16.840.1.113883.6.96"/>
    {body}
  </{kind}></entry>
</section></component></structuredBody></component></ClinicalDocument>"#,
            if attrs.contains("INT") { "INT" } else { "EVN" }
        )
    }

    fn run(xml: &str) -> (Vec<Value>, Report) {
        let d = ccda_model::parse(xml.as_bytes()).unwrap();
        let mut report = Report::default();
        let mut ctx = Context::new(&BuiltinTerminology, &mut report, "doc");
        let out = map_procedures(&d, &mut ctx);
        (out, report)
    }

    const PROC: &str = "2.16.840.1.113883.10.20.22.4.14";

    #[test]
    fn status_map_and_negation() {
        for (code, want) in [
            ("completed", "completed"),
            ("active", "in-progress"),
            ("aborted", "stopped"),
            ("cancelled", "not-done"),
        ] {
            let (out, _) = run(&doc(
                "procedure",
                PROC,
                "",
                &format!(r#"<statusCode code="{code}"/>"#),
            ));
            assert_eq!(out[0]["status"], want, "{code}");
        }
        let (out, _) = run(&doc(
            "procedure",
            PROC,
            r#"negationInd="true""#,
            r#"<statusCode code="completed"/>"#,
        ));
        assert_eq!(out[0]["status"], "not-done");
    }

    #[test]
    fn point_period_and_missing_times() {
        let (out, _) = run(&doc(
            "procedure",
            PROC,
            "",
            r#"<statusCode code="completed"/><effectiveTime value="20240102"/>"#,
        ));
        assert_eq!(out[0]["performedDateTime"], "2024-01-02");
        let (out, _) = run(&doc(
            "procedure",
            PROC,
            "",
            r#"<statusCode code="completed"/><effectiveTime><low value="20240102"/><high value="20240103"/></effectiveTime>"#,
        ));
        assert_eq!(out[0]["performedPeriod"]["end"], "2024-01-03");
        let (out, report) = run(&doc(
            "procedure",
            PROC,
            "",
            r#"<statusCode code="completed"/>"#,
        ));
        assert_eq!(
            out[0]["_performedDateTime"]["extension"][0]["valueCode"],
            "unknown"
        );
        assert!(report
            .issues
            .iter()
            .any(|i| i.code == "procedure.performed.missing"));
    }

    #[test]
    fn planned_procedures_are_left_to_service_requests() {
        let (out, _) = run(&doc("procedure", PROC, r#"x="INT""#, ""));
        assert!(out.is_empty());
        let (out, _) = run(&doc(
            "observation",
            "2.16.840.1.113883.10.20.22.4.13",
            r#"x="INT""#,
            "",
        ));
        assert!(out.is_empty());
    }

    #[test]
    fn procedure_activity_observation_is_an_observation_in_the_procedure_category() {
        let (out, _) = run(&doc(
            "observation",
            "2.16.840.1.113883.10.20.22.4.13",
            "",
            r#"<statusCode code="completed"/><effectiveTime value="20240101"/>
<value xsi:type="CD" code="1" codeSystem="2.16.840.1.113883.6.96"/>"#,
        ));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["resourceType"], "Observation");
        assert_eq!(out[0]["category"][0]["coding"][0]["code"], "procedure");
        assert_eq!(out[0]["status"], "final");
    }

    #[test]
    fn a_value_is_the_time_even_beside_the_interval() {
        // The IG: performedDateTime when the value is populated, else performedPeriod.
        for parts in [r#"<high value="20240105"/>"#, r#"<low value="20240101"/>"#] {
            let (out, report) = run(&doc(
                "procedure",
                PROC,
                "",
                &format!(
                    r#"<statusCode code="completed"/><effectiveTime value="20240102">{parts}</effectiveTime>"#
                ),
            ));
            assert_eq!(out[0]["performedDateTime"], "2024-01-02");
            assert!(out[0].get("performedPeriod").is_none());
            assert!(report
                .issues
                .iter()
                .any(|i| i.code == "interval.end.unsupported"));
        }
    }

    #[test]
    fn the_time_of_a_location_is_reported() {
        let location = r#"<participant typeCode="LOC"><time><low value="20240101"/></time>
  <participantRole classCode="SDLOC"><templateId root="2.16.840.1.113883.10.20.22.4.32"/>
    <id root="1.2.3" extension="LOC-1"/>
    <playingEntity classCode="PLC"><name>Example Clinic</name></playingEntity>
  </participantRole></participant>"#;
        let (out, report) = run(&doc(
            "procedure",
            PROC,
            "",
            &format!(r#"<statusCode code="completed"/><effectiveTime value="2024"/>{location}"#),
        ));
        assert!(out[0]["location"]["reference"].is_string());
        assert!(report
            .issues
            .iter()
            .any(|i| i.code == "participant.time.unsupported"));
    }

    #[test]
    fn the_act_variant_maps_the_same_way() {
        let (out, _) = run(&doc(
            "act",
            "2.16.840.1.113883.10.20.22.4.12",
            "",
            r#"<statusCode code="completed"/><effectiveTime value="2024"/>"#,
        ));
        assert_eq!(out[0]["resourceType"], "Procedure");
        assert_eq!(out[0]["performedDateTime"], "2024");
    }

    #[test]
    fn nested_instruction_becomes_follow_up() {
        let body = r#"<entryRelationship typeCode="SUBJ"><act classCode="ACT" moodCode="INT">
  <templateId root="2.16.840.1.113883.10.20.22.4.20"/>
  <code code="409073007" codeSystem="2.16.840.1.113883.6.96"/>
  <text>Return in 10 days to have the stitches removed.</text>
</act></entryRelationship>"#;
        let xml = doc("procedure", "2.16.840.1.113883.10.20.22.4.14", "", body);
        let (out, _) = run(&xml);
        assert_eq!(
            out[0]["followUp"][0]["text"],
            "Return in 10 days to have the stitches removed."
        );
        assert_eq!(out[0]["followUp"][0]["coding"][0]["code"], "409073007");
    }
}

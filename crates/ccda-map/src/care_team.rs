//! Care Team Organizer (template 4.500) to FHIR `CareTeam`.
//!
//! No IG page covers care teams; this follows C-CDA and the US Core CareTeam profile.
//! See `docs/decisions/0016-care-team.md`.

use ccda_model::{Author, ClinicalDocument, Statement, StatementKind, Time};
use serde_json::{json, Map, Value};

use crate::author::{register_organization, register_practitioner};
use crate::interval::{ends_from_value, has_time, omit_participation_time, period};
use crate::{map_codeable_concept, map_datetime, map_identifier, Context};

const CARE_TEAM_ORGANIZER: &str = "2.16.840.1.113883.10.20.22.4.500";

fn status(code: &str) -> Option<&'static str> {
    Some(match code {
        "active" => "active",
        "completed" => "inactive",
        "suspended" | "held" => "suspended",
        "aborted" | "cancelled" => "inactive",
        "nullified" => "entered-in-error",
        "new" => "proposed",
        _ => return None,
    })
}

/// The `period` of a care team or member: its interval, with a point `value` as the start.
fn period_of(t: &Time, ctx: &mut Context) -> Option<Value> {
    let (start, end) = ends_from_value(t, map_datetime, ctx.report);
    period(start, end, ctx.report)
}

/// Map every Care Team Organizer in the document.
pub fn map_care_teams(doc: &ClinicalDocument, ctx: &mut Context) -> Vec<Value> {
    let mut out = Vec::new();
    for section in doc.all_sections() {
        for entry in &section.entries {
            let s = &entry.statement;
            if s.kind == StatementKind::Organizer && s.has_template(CARE_TEAM_ORGANIZER) {
                out.push(map_team(s, ctx));
            }
        }
    }
    out
}

/// A care team member who is a relative of the patient becomes a `RelatedPerson`, not a
/// `Practitioner`. `None` when the member has no name (a `RelatedPerson` without one is of no use).
fn register_relative(member: &Author, relationship: Value, ctx: &mut Context) -> Option<String> {
    if member.family.is_none() && member.given.is_empty() {
        return None;
    }
    let id = ctx.next_id("relatedperson");
    let mut name = Map::new();
    if let Some(family) = &member.family {
        name.insert("family".into(), json!(family));
    }
    if !member.given.is_empty() {
        name.insert("given".into(), json!(member.given));
    }
    let mut r = Map::new();
    r.insert("resourceType".into(), json!("RelatedPerson"));
    r.insert("id".into(), json!(id));
    r.insert("active".into(), json!(true));
    r.insert("patient".into(), json!({ "reference": ctx.patient }));
    r.insert("relationship".into(), json!([relationship]));
    r.insert("name".into(), json!([name]));
    let identifiers: Vec<Value> = member
        .ids
        .iter()
        .filter_map(|i| map_identifier(i, ctx.terminology, ctx.report))
        .collect();
    if !identifiers.is_empty() {
        r.insert("identifier".into(), json!(identifiers));
    }
    let telecoms: Vec<Value> = member
        .telecoms
        .iter()
        .filter_map(|t| crate::patient::telecom(t, ctx.report))
        .collect();
    if !telecoms.is_empty() {
        r.insert("telecom".into(), json!(telecoms));
    }
    let addresses: Vec<Value> = member
        .addresses
        .iter()
        .filter_map(|a| crate::patient::address(a, ctx.report))
        .collect();
    if !addresses.is_empty() {
        r.insert("address".into(), json!(addresses));
    }
    let reference = ctx.reference("RelatedPerson", &id);
    ctx.push_extra(Value::Object(r));
    Some(reference)
}

fn map_team(s: &Statement, ctx: &mut Context) -> Value {
    let mut r = Map::new();
    r.insert("resourceType".into(), json!("CareTeam"));
    r.insert("id".into(), json!(ctx.next_id("careteam")));
    let identifiers: Vec<Value> = s
        .ids
        .iter()
        .filter_map(|id| map_identifier(id, ctx.terminology, ctx.report))
        .collect();
    if !identifiers.is_empty() {
        r.insert("identifier".into(), json!(identifiers));
    }
    match s.status_code.as_deref().and_then(status) {
        Some(st) => {
            r.insert("status".into(), json!(st));
        }
        None => {
            ctx.report.warn(
                "careteam.status.assumed",
                "a care team has no usable statusCode; status was set to active",
            );
            r.insert("status".into(), json!("active"));
        }
    }
    r.insert("subject".into(), json!({ "reference": ctx.patient }));
    if let Some(p) = s.effective_time.as_ref().and_then(|t| period_of(t, ctx)) {
        r.insert("period".into(), p);
    }

    let mut participants = Vec::new();
    for related in &s.related {
        let member = &related.statement;
        for performer in &member.performers {
            let relative = performer
                .patient_relationship
                .as_ref()
                .and_then(|c| map_codeable_concept(c, ctx.terminology, ctx.report))
                .and_then(|rel| register_relative(performer, rel, ctx));
            let reference = match relative {
                Some(r) => Some(r),
                None => register_practitioner(performer, ctx),
            };
            let Some(reference) = reference else {
                ctx.report.warn(
                    "careteam.member.unidentified",
                    "a care team member has no name or id and was skipped",
                );
                continue;
            };
            let mut p = Map::new();
            // US Core allows one role per participant. What the member does on the team
            // (functionCode, on the performer or the act) wins over the performer's own code (a
            // specialty), which is the fallback.
            let role = [
                performer.function_code.as_ref(),
                member.function_code.as_ref(),
                performer.role_code.as_ref(),
            ]
            .into_iter()
            .flatten()
            .find_map(|code| map_codeable_concept(code, ctx.terminology, ctx.report));
            if let Some(role) = role {
                p.insert("role".into(), json!([role]));
            }
            p.insert("member".into(), json!({ "reference": reference }));
            if let Some(org) = performer
                .organization
                .as_ref()
                .and_then(|o| register_organization(o, ctx))
            {
                p.insert("onBehalfOf".into(), json!({ "reference": org }));
            }
            // The member act's time, else the performer's own.
            let time = match member.effective_time.as_ref().filter(|t| has_time(t)) {
                Some(t) => {
                    omit_participation_time(performer.time.as_ref(), ctx.report);
                    Some(t)
                }
                None => performer.time.as_ref(),
            };
            if let Some(per) = time.and_then(|t| period_of(t, ctx)) {
                p.insert("period".into(), per);
            }
            participants.push(Value::Object(p));
        }
    }
    if participants.is_empty() {
        ctx.report.warn(
            "careteam.members.missing",
            "a care team has no members that could be mapped",
        );
    } else {
        r.insert("participant".into(), json!(participants));
    }
    Value::Object(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Report;
    use ccda_terminology::BuiltinTerminology;

    fn run(members: &str, status: &str) -> (Vec<Value>, Report) {
        let xml = format!(
            r#"<ClinicalDocument xmlns="urn:hl7-org:v3"><component><structuredBody><component><section>
<code code="85847-2" codeSystem="2.16.840.1.113883.6.1"/>
<entry><organizer classCode="CLUSTER" moodCode="EVN">
  <templateId root="2.16.840.1.113883.10.20.22.4.500"/>
  <id root="1.2.3" extension="T-1"/>
  <statusCode code="{status}"/>
  <effectiveTime><low value="20240101"/></effectiveTime>
  {members}
</organizer></entry>
</section></component></structuredBody></component></ClinicalDocument>"#
        );
        let d = ccda_model::parse(xml.as_bytes()).unwrap();
        let mut report = Report::default();
        let mut ctx = Context::new(&BuiltinTerminology, &mut report, "doc");
        (map_care_teams(&d, &mut ctx), report)
    }

    const MEMBER: &str = r#"<component><act classCode="PCPR" moodCode="EVN">
  <templateId root="2.16.840.1.113883.10.20.22.4.500.1"/>
  <effectiveTime><low value="20240201"/></effectiveTime>
  <performer><assignedEntity>
    <id root="2.16.840.1.113883.4.6" extension="1234567893"/>
    <code code="163W00000X" codeSystem="2.16.840.1.113883.6.101"/>
    <assignedPerson><name><given>Ann</given><family>Doe</family></name></assignedPerson>
  </assignedEntity></performer>
</act></component>"#;

    #[test]
    fn member_becomes_participant_with_role_and_period() {
        let (out, _) = run(MEMBER, "active");
        assert_eq!(out[0]["status"], "active");
        assert_eq!(out[0]["period"]["start"], "2024-01-01");
        let p = &out[0]["participant"][0];
        assert_eq!(p["role"][0]["coding"][0]["code"], "163W00000X");
        assert_eq!(p["period"]["start"], "2024-02-01");
        assert!(p["member"]["reference"]
            .as_str()
            .unwrap()
            .starts_with("urn:uuid:"));
    }

    #[test]
    fn the_performer_time_is_the_period_when_the_member_has_none() {
        let timed = MEMBER.replace(
            "<performer>",
            r#"<performer><time><low value="20240301"/></time>"#,
        );
        let (out, _) = run(
            &timed.replace(
                r#"<effectiveTime><low value="20240201"/></effectiveTime>"#,
                "",
            ),
            "active",
        );
        assert_eq!(out[0]["participant"][0]["period"]["start"], "2024-03-01");
        let (out, report) = run(&timed, "active");
        assert_eq!(out[0]["participant"][0]["period"]["start"], "2024-02-01");
        assert!(report
            .issues
            .iter()
            .any(|i| i.code == "participant.time.unsupported"));
    }

    #[test]
    fn relative_member_becomes_related_person() {
        let member = MEMBER.replace(
            "</assignedPerson>",
            r#"<sdtc:asPatientRelationship xmlns:sdtc="urn:hl7-org:sdtc" classCode="PRS"><sdtc:code code="SIB" codeSystem="2.16.840.1.113883.5.111"/></sdtc:asPatientRelationship></assignedPerson>"#,
        );
        let mut report = Report::default();
        let xml_doc = |m: &str| {
            format!(
                r#"<ClinicalDocument xmlns="urn:hl7-org:v3"><component><structuredBody><component><section>
<code code="85847-2" codeSystem="2.16.840.1.113883.6.1"/>
<entry><organizer classCode="CLUSTER" moodCode="EVN">
  <templateId root="2.16.840.1.113883.10.20.22.4.500"/>
  <statusCode code="active"/>{m}
</organizer></entry></section></component></structuredBody></component></ClinicalDocument>"#
            )
        };
        let d = ccda_model::parse(xml_doc(&member).as_bytes()).unwrap();
        let mut ctx = Context::new(&BuiltinTerminology, &mut report, "doc");
        let out = map_care_teams(&d, &mut ctx);
        let extras = ctx.take_extra();
        let reference = out[0]["participant"][0]["member"]["reference"]
            .as_str()
            .unwrap();
        let related = extras
            .iter()
            .find(|r| r["resourceType"] == "RelatedPerson")
            .expect("a RelatedPerson");
        assert_eq!(related["relationship"][0]["coding"][0]["code"], "SIB");
        assert_eq!(related["name"][0]["family"], "Doe");
        assert!(reference.starts_with("urn:uuid:"));
        assert!(!extras.iter().any(|r| r["resourceType"] == "Practitioner"));
    }

    #[test]
    fn status_map_and_fallback() {
        assert_eq!(run(MEMBER, "completed").0[0]["status"], "inactive");
        let (out, report) = run(MEMBER, "bogus");
        assert_eq!(out[0]["status"], "active");
        assert!(report
            .issues
            .iter()
            .any(|i| i.code == "careteam.status.assumed"));
    }

    #[test]
    fn team_without_members_is_reported() {
        let (out, report) = run("", "active");
        assert!(out[0].get("participant").is_none());
        assert!(report
            .issues
            .iter()
            .any(|i| i.code == "careteam.members.missing"));
    }

    #[test]
    fn function_code_is_the_role_and_the_specialty_the_fallback() {
        let member = MEMBER.replace(
            "<performer>",
            r#"<functionCode code="106292003" codeSystem="2.16.840.1.113883.6.96"/><performer><functionCode code="PCP" codeSystem="2.16.840.1.113883.5.88"/>"#,
        );
        let (out, _) = run(&member, "active");
        let roles = out[0]["participant"][0]["role"].as_array().unwrap();
        assert_eq!(roles.len(), 1);
        assert_eq!(roles[0]["coding"][0]["code"], "PCP");
        let (out, _) = run(&MEMBER.replace(
            "<performer>",
            r#"<functionCode code="106292003" codeSystem="2.16.840.1.113883.6.96"/><performer>"#,
        ), "active");
        assert_eq!(
            out[0]["participant"][0]["role"][0]["coding"][0]["code"],
            "106292003"
        );
    }
}

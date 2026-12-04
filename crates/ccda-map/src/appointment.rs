//! A planned encounter with mood `APT` (an appointment) to FHIR `Appointment`.
//!
//! Other planned encounters stay `ServiceRequest`s (see `service_request.rs`).

use ccda_model::Statement;
use serde_json::{json, Map, Value};

use crate::author::register_author_agent;
use crate::interval::{as_period, ordered_end, period, period_ends, point_of};
use crate::timestamp::time_key;
use crate::{
    data_absent_reason_extension, map_codeable_concept, map_datetime, map_identifier, Context,
};

fn status(s: &Statement, ctx: &mut Context) -> &'static str {
    match s.status_code.as_deref() {
        Some("active" | "new") => "booked",
        Some("completed") => "fulfilled",
        Some("aborted" | "cancelled") => "cancelled",
        Some("held" | "suspended") => "pending",
        Some("nullified") => "entered-in-error",
        other => {
            ctx.report.info(
                "appointment.status.assumed",
                if other.is_some() {
                    "a statusCode is not a known appointment status; status was set to booked"
                } else {
                    "an appointment has no statusCode; status was set to booked"
                },
            );
            "booked"
        }
    }
}

/// Map one appointment.
pub(crate) fn map_appointment(s: &Statement, ctx: &mut Context) -> Value {
    let mut r = Map::new();
    r.insert("resourceType".into(), json!("Appointment"));
    r.insert("id".into(), json!(ctx.next_id("appointment")));
    let identifiers: Vec<Value> = s
        .ids
        .iter()
        .filter_map(|id| map_identifier(id, ctx.terminology, ctx.report))
        .collect();
    if !identifiers.is_empty() {
        r.insert("identifier".into(), json!(identifiers));
    }
    let st = status(s, ctx);
    r.insert("status".into(), json!(st));
    if let Some(code) = s
        .code
        .as_ref()
        .and_then(|c| map_codeable_concept(c, ctx.terminology, ctx.report))
    {
        r.insert("serviceType".into(), json!([code]));
    }
    if let Some(text) = s.text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        r.insert("description".into(), json!(text));
    }

    if let Some(t) = &s.effective_time {
        let (low, high) = period_ends(t, map_datetime, ctx.report);
        let high = ordered_end(low.as_deref(), high, ctx.report);
        // `start` and `end` are instants (time and offset). Each end of the time that is a date
        // alone goes to the same end of `requestedPeriod` instead.
        let date = |d: &Option<String>| d.clone().filter(|d| !d.contains('T'));
        if let Some(p) = period(date(&low), date(&high), ctx.report) {
            r.insert("requestedPeriod".into(), json!([p]));
        }
        for (key, d) in [("start", low), ("end", high)] {
            if let Some(d) = d.filter(|d| d.contains('T')) {
                r.insert(key.into(), json!(d));
            }
        }
    }
    // FHIR R4 `app-2` and `app-3`: `start` and `end` come together, and an appointment that is not
    // proposed, cancelled or waitlisted has both. One the document does not give as an instant is
    // marked absent, not guessed.
    if r.contains_key("start")
        || r.contains_key("end")
        || !matches!(st, "proposed" | "cancelled" | "waitlist")
    {
        let time = s.effective_time.as_ref();
        let mut absent = false;
        for (key, point) in [
            ("start", time.and_then(|t| t.low.as_ref())),
            ("end", time.and_then(|t| t.high.as_ref())),
        ] {
            if !r.contains_key(key) {
                let nf = point
                    .and_then(|p| p.null_flavor.as_deref())
                    .or(time.and_then(|t| t.null_flavor.as_deref()))
                    .unwrap_or("UNK");
                r.insert(
                    format!("_{key}"),
                    json!({ "extension": [data_absent_reason_extension(nf, ctx.report)] }),
                );
                absent = true;
            }
        }
        if absent {
            ctx.report.info(
                "appointment.time.absent",
                "an appointment lacks a start or end instant that FHIR requires; each missing one was marked absent",
            );
        }
    }

    let mut participants =
        vec![json!({ "actor": { "reference": ctx.patient }, "status": "accepted" })];
    // A performer's time is when it takes part; an author's is when the entry was written.
    let parties = s
        .performers
        .iter()
        .map(|p| (p, true))
        .chain(s.authors.iter().map(|a| (a, false)));
    for (p, performer) in parties {
        if let Some(reference) = register_author_agent(p, ctx) {
            let mut participant =
                json!({ "actor": { "reference": reference }, "status": "accepted" });
            if let Some(period) = p
                .time
                .as_ref()
                .filter(|_| performer)
                .and_then(|t| as_period(t, map_datetime, ctx.report))
            {
                participant["period"] = period;
            }
            participants.push(participant);
        }
    }
    r.insert("participant".into(), json!(participants));
    // An author's time is when the entry was written: the earliest is when the appointment was
    // made.
    if let Some(d) = s
        .authors
        .iter()
        .filter_map(|a| a.time.as_ref().and_then(|t| point_of(t, ctx.report)))
        .min_by_key(|t| time_key(t))
        .and_then(|t| map_datetime(t, ctx.report))
    {
        r.insert("created".into(), json!(d));
    }
    Value::Object(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Report;
    use ccda_terminology::BuiltinTerminology;

    fn run(status: &str, body: &str) -> (Vec<Value>, Report) {
        let xml = format!(
            r#"<ClinicalDocument xmlns="urn:hl7-org:v3" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><component><structuredBody><component><section><entry>
<encounter classCode="ENC" moodCode="APT"><templateId root="2.16.840.1.113883.10.20.22.4.40"/>
<id root="1.2.3" extension="A1"/><code code="99213" codeSystem="2.16.840.1.113883.6.12"/>
<statusCode code="{status}"/>{body}</encounter></entry></section></component></structuredBody></component></ClinicalDocument>"#
        );
        let doc = ccda_model::parse(xml.as_bytes()).unwrap();
        let mut report = Report::default();
        let mut ctx = Context::new(&BuiltinTerminology, &mut report, "doc");
        let out = crate::map_service_requests(&doc, &mut ctx);
        (out, report)
    }

    /// FHIR R4 `app-2` (`start.exists() = end.exists()`) and `app-3` (`(start.exists() and
    /// end.exists()) or (status in ('proposed' | 'cancelled' | 'waitlist'))`). A primitive with
    /// only extensions is written `_start` in JSON and is still there for `exists()`.
    fn meets_app_2_and_app_3(a: &Value) -> bool {
        let exists = |name: &str| a.get(name).is_some() || a.get(format!("_{name}")).is_some();
        exists("start") == exists("end")
            && ((exists("start") && exists("end"))
                || matches!(
                    a["status"].as_str(),
                    Some("proposed" | "cancelled" | "waitlist")
                ))
    }

    #[test]
    fn every_status_and_time_meets_app_2_and_app_3() {
        let times = [
            "",
            r#"<effectiveTime><low value="20250301101500-0500"/></effectiveTime>"#,
            r#"<effectiveTime><high value="20250301111500-0500"/></effectiveTime>"#,
            r#"<effectiveTime value="20250301101500-0500"/>"#,
            r#"<effectiveTime value="20250301"/>"#,
            r#"<effectiveTime value="20250301101500"/>"#,
            r#"<effectiveTime value="2025-03-01T10:15"/>"#,
            r#"<effectiveTime><low value="20250301101500-0500"/><high value="20250301"/></effectiveTime>"#,
            r#"<effectiveTime><low value="20250301"/><high value="20250301111500-0500"/></effectiveTime>"#,
        ];
        let mut broken = Vec::new();
        for status in [
            "active",
            "completed",
            "held",
            "nullified",
            "aborted",
            "obsolete",
        ] {
            for time in times {
                let (out, _) = run(status, time);
                let a = &out[0];
                if !meets_app_2_and_app_3(a) {
                    broken.push(format!("statusCode {status} -> {}, {time:?}", a["status"]));
                }
            }
        }
        assert!(
            broken.is_empty(),
            "app-2 or app-3 broken by:\n{}",
            broken.join("\n")
        );
    }

    #[test]
    fn instant_becomes_start() {
        let (out, _) = run("active", r#"<effectiveTime value="20250301101500-0500"/>"#);
        let a = &out[0];
        assert_eq!(a["status"], "booked");
        assert_eq!(a["start"], "2025-03-01T10:15:00-05:00");
        assert_eq!(a["participant"][0]["status"], "accepted");
    }

    #[test]
    fn an_appointment_that_ends_before_it_starts_loses_its_end() {
        let (out, report) = run(
            "active",
            r#"<effectiveTime><low value="20250301111500-0500"/><high value="20250301101500-0500"/></effectiveTime>"#,
        );
        let a = &out[0];
        assert_eq!(a["start"], "2025-03-01T11:15:00-05:00");
        assert!(a.get("end").is_none() && a.get("_end").is_some());
        assert!(meets_app_2_and_app_3(a));
        assert!(report.issues.iter().any(|i| i.code == "interval.reversed"));
    }

    #[test]
    fn date_only_becomes_requested_period() {
        let (out, _) = run("active", r#"<effectiveTime value="20250301"/>"#);
        let a = &out[0];
        assert!(a.get("start").is_none());
        assert_eq!(a["requestedPeriod"][0]["start"], "2025-03-01");
    }

    #[test]
    fn missing_time_is_marked_absent_and_reported() {
        let (out, report) = run("active", "");
        let a = &out[0];
        assert!(a.get("start").is_none() && a.get("end").is_none());
        for key in ["_start", "_end"] {
            assert_eq!(a[key]["extension"][0]["url"], crate::DATA_ABSENT_REASON_URL);
            assert_eq!(a[key]["extension"][0]["valueCode"], "unknown");
        }
        let absent: Vec<_> = report
            .issues
            .iter()
            .filter(|i| i.code == "appointment.time.absent")
            .collect();
        assert_eq!(absent.len(), 1);
        assert_eq!(absent[0].severity, crate::Severity::Info);
    }

    #[test]
    fn start_without_end_keeps_the_start() {
        let (out, _) = run(
            "completed",
            r#"<effectiveTime><low value="20250301101500-0500"/></effectiveTime>"#,
        );
        let a = &out[0];
        assert_eq!(a["status"], "fulfilled");
        assert_eq!(a["start"], "2025-03-01T10:15:00-05:00");
        assert!(a.get("_start").is_none() && a.get("end").is_none());
        assert_eq!(a["_end"]["extension"][0]["valueCode"], "unknown");
    }

    #[test]
    fn a_cancelled_appointment_with_only_a_start_marks_the_end() {
        let (out, _) = run(
            "aborted",
            r#"<effectiveTime><low value="20250301101500-0500"/></effectiveTime>"#,
        );
        let a = &out[0];
        assert_eq!(a["status"], "cancelled");
        assert_eq!(a["start"], "2025-03-01T10:15:00-05:00");
        assert_eq!(a["_end"]["extension"][0]["valueCode"], "unknown");
    }

    #[test]
    fn a_date_only_end_is_kept() {
        let (out, _) = run(
            "active",
            r#"<effectiveTime><low value="20250301101500-0500"/><high value="20250301"/></effectiveTime>"#,
        );
        let a = &out[0];
        assert_eq!(a["start"], "2025-03-01T10:15:00-05:00");
        assert_eq!(a["requestedPeriod"], json!([{ "end": "2025-03-01" }]));
        assert_eq!(a["_end"]["extension"][0]["valueCode"], "unknown");
    }

    #[test]
    fn an_instant_end_is_the_end_without_an_instant_start() {
        let (out, _) = run(
            "active",
            r#"<effectiveTime><high value="20250301111500-0500"/></effectiveTime>"#,
        );
        let a = &out[0];
        assert_eq!(a["end"], "2025-03-01T11:15:00-05:00");
        assert!(a.get("_end").is_none() && a.get("requestedPeriod").is_none());
        assert_eq!(a["_start"]["extension"][0]["valueCode"], "unknown");
        let (out, _) = run(
            "active",
            r#"<effectiveTime><low value="20250301"/><high value="20250301111500-0500"/></effectiveTime>"#,
        );
        let a = &out[0];
        assert_eq!(a["end"], "2025-03-01T11:15:00-05:00");
        assert_eq!(a["requestedPeriod"], json!([{ "start": "2025-03-01" }]));
    }

    #[test]
    fn null_flavor_gives_the_absent_reason() {
        let (out, _) = run(
            "active",
            r#"<effectiveTime><low value="20250301101500-0500"/><high nullFlavor="NAV"/></effectiveTime>"#,
        );
        let a = &out[0];
        assert_eq!(a["_end"]["extension"][0]["valueCode"], "temp-unknown");
        let (out, _) = run("active", r#"<effectiveTime nullFlavor="ASKU"/>"#);
        let a = &out[0];
        assert_eq!(a["_start"]["extension"][0]["valueCode"], "asked-unknown");
        assert_eq!(a["_end"]["extension"][0]["valueCode"], "asked-unknown");
    }

    #[test]
    fn cancelled_appointment_without_time_is_not_marked() {
        let (out, report) = run("aborted", "");
        let a = &out[0];
        assert_eq!(a["status"], "cancelled");
        assert!(a.get("_start").is_none() && a.get("_end").is_none());
        assert!(report
            .issues
            .iter()
            .all(|i| i.code != "appointment.time.absent"));
    }

    #[test]
    fn a_performer_time_is_the_participant_period() {
        let person = r#"<id root="1.2.3.4" extension="P1"/><assignedPerson><name><given>Ann</given><family>Example</family></name></assignedPerson>"#;
        let (out, _) = run(
            "active",
            &format!(
                r#"<performer><time><low value="20250301101500-0500"/><high value="20250301111500-0500"/></time><assignedEntity>{person}</assignedEntity></performer><author><time value="20250101"/><assignedAuthor>{person}</assignedAuthor></author>"#
            ),
        );
        let participants = out[0]["participant"].as_array().unwrap();
        assert_eq!(
            participants[1]["period"],
            json!({ "start": "2025-03-01T10:15:00-05:00", "end": "2025-03-01T11:15:00-05:00" })
        );
        // An author's time is when the entry was written, not a participant's period.
        assert!(participants[2].get("period").is_none());
    }

    #[test]
    fn the_earliest_author_time_is_when_it_was_created() {
        let author = |time: &str, id: &str| {
            format!(
                r#"<author><time value="{time}"/><assignedAuthor><id root="1.2.3.4" extension="{id}"/></assignedAuthor></author>"#
            )
        };
        let (out, _) = run(
            "active",
            &format!("{}{}", author("20250102", "A1"), author("20250101", "A2")),
        );
        assert_eq!(out[0]["created"], "2025-01-01");
    }

    #[test]
    fn requested_period_ends_share_one_precision() {
        let (out, report) = run(
            "active",
            r#"<effectiveTime><low value="20250301"/><high value="202503"/></effectiveTime>"#,
        );
        assert_eq!(
            out[0]["requestedPeriod"],
            json!([{ "start": "2025-03", "end": "2025-03" }])
        );
        assert!(report
            .issues
            .iter()
            .any(|i| i.code == "interval.precision.reduced"));
    }

    #[test]
    fn an_unparseable_value_is_reported_once() {
        let (_, report) = run("active", r#"<effectiveTime value="2025-03-01T25:15"/>"#);
        let invalid = report
            .issues
            .iter()
            .filter(|i| i.code == "timestamp.invalid")
            .count();
        assert_eq!(invalid, 1);
    }
}

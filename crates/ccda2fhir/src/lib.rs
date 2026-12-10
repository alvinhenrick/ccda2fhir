//! Convert C-CDA documents to FHIR R4 bundles.
//!
//! ```
//! let xml = br#"<ClinicalDocument xmlns="urn:hl7-org:v3"/>"#;
//! let conversion = ccda2fhir::convert(xml, &ccda2fhir::Options::default()).unwrap();
//! assert_eq!(conversion.bundle.to_json()["resourceType"], "Bundle");
//! ```
//!
//! The library is pure: bytes in, a [`Conversion`] out. It performs no I/O and keeps no state.

use ccda_map::{
    add_generated_text, assign_ids, attach_comments, link_care_plan_activities,
    link_care_plan_addresses, link_encounters, link_goal_addresses, link_managing_organization,
    link_reasons, map_advance_directives, map_allergies, map_assessments, map_care_plans,
    map_care_teams, map_composition, map_coverage, map_derivation, map_devices,
    map_encompassing_encounter, map_encounters, map_family_history, map_goals, map_health_concerns,
    map_imaging, map_immunizations, map_medications, map_notes, map_patient, map_problems,
    map_procedures, map_results, map_service_requests, map_social_history, map_unstructured,
    map_vitals, mark_narrative_language, report_unmapped, tag_sdoh, Context, Report,
};
pub use ccda_map::{IdSource, IdStrategy, Issue, Profiles, Severity, SourceIds, Uuid};
pub use ccda_model::Limits;
use ccda_terminology::BuiltinTerminology;
use fhir_out::Bundle;
use thiserror::Error;

/// Settings for a conversion.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Input safety limits applied while parsing.
    pub limits: Limits,
    /// Profiles to declare in `meta.profile`. US Core 6.1.0 by default.
    pub profiles: Profiles,
    /// LOINC classes for result categories. Without it results default to laboratory.
    pub loinc: Option<std::sync::Arc<ccda_terminology::LoincTable>>,
    /// How resources are named. Without it ids are positions (`condition-2`), which are stable for
    /// one input only. [`SourceIds`] derives them from the document's own ids (ADR 0082).
    pub ids: Option<std::sync::Arc<dyn IdStrategy>>,
}

/// The result of a successful conversion.
#[derive(Debug, Clone)]
pub struct Conversion {
    /// The FHIR bundle.
    pub bundle: Bundle,
    /// Everything lossy or unexpected that happened on the way.
    pub report: Report,
}

impl Conversion {
    /// How many report entries are warnings: data that was dropped, defaulted or approximated.
    #[must_use]
    pub fn warnings(&self) -> usize {
        self.report
            .issues
            .iter()
            .filter(|i| i.severity == ccda_map::Severity::Warning)
            .count()
    }

    /// `complete` when nothing was dropped, defaulted or approximated; `partial` when at least
    /// one warning says something was (the report says which).
    #[must_use]
    pub fn status(&self) -> &'static str {
        if self.warnings() == 0 {
            "complete"
        } else {
            "partial"
        }
    }

    /// The bundle with its status and report, as the service returns it with `?report=true`:
    /// `{ status, issues: { total, warnings }, bundle, report: [{ severity, code, message }] }`.
    #[must_use]
    pub fn to_response_json(&self) -> serde_json::Value {
        let report: Vec<serde_json::Value> = self
            .report
            .issues
            .iter()
            .map(|i| {
                serde_json::json!({
                    "severity": format!("{:?}", i.severity).to_lowercase(),
                    "code": i.code,
                    "message": i.message,
                })
            })
            .collect();
        serde_json::json!({
            "status": self.status(),
            "issues": { "total": self.report.issues.len(), "warnings": self.warnings() },
            "bundle": self.bundle.to_json(),
            "report": report,
        })
    }
}

/// Failures that stop a conversion. Data problems are reported in [`Report`] instead.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConvertError {
    /// The input could not be parsed as a C-CDA document.
    #[error("could not parse the C-CDA document: {0}")]
    Parse(#[from] ccda_model::ParseError),
}

/// Convert a C-CDA document to a FHIR R4 bundle.
///
/// # Errors
///
/// Returns [`ConvertError::Parse`] if the input is too large, not UTF-8, not well-formed XML, or
/// not a C-CDA `ClinicalDocument`.
pub fn convert(xml: &[u8], options: &Options) -> Result<Conversion, ConvertError> {
    let document = ccda_model::parse_with_limits(xml, &options.limits)?;

    let mut report = Report::default();
    // Urls are namespaced by the document id, so bundles from different documents never collide.
    let seed = document
        .id
        .as_ref()
        .map(|id| {
            format!(
                "{}|{}",
                id.root.as_deref().unwrap_or_default(),
                id.extension.as_deref().unwrap_or_default()
            )
        })
        .unwrap_or_default();
    let mut bundle = Bundle::with_namespace_seed(&seed);
    let profiles = options.profiles;
    let terminology: &dyn ccda_terminology::Terminology = match options.loinc.as_deref() {
        Some(table) => table,
        None => &BuiltinTerminology,
    };
    let mut ctx = Context::new(terminology, &mut report, &seed);
    let mut patient = map_patient(&document, terminology, ctx.report);
    link_managing_organization(&document, &mut ctx, &mut patient);

    let mut resources: Vec<serde_json::Value> = map_problems(&document, &mut ctx)
        .into_iter()
        .chain(map_allergies(&document, &mut ctx))
        .chain(map_immunizations(&document, &mut ctx))
        .chain(map_medications(&document, &mut ctx))
        .chain(map_vitals(&document, &mut ctx))
        .chain(map_results(&document, &mut ctx))
        .chain(map_procedures(&document, &mut ctx))
        .chain(map_encounters(&document, &mut ctx))
        .chain(map_family_history(&document, &mut ctx))
        .chain(map_social_history(&document, &mut ctx))
        .chain(map_notes(&document, &mut ctx))
        .chain(map_devices(&document, &mut ctx))
        .chain(goals_and_plans(&document, &mut ctx))
        .chain(map_care_teams(&document, &mut ctx))
        .chain(map_coverage(&document, &mut ctx))
        .chain(map_service_requests(&document, &mut ctx))
        .chain(map_assessments(&document, &mut ctx))
        .chain(map_unstructured(&document, &mut ctx))
        .chain(map_imaging(&document, &mut ctx))
        .chain(map_advance_directives(&document, &mut ctx))
        .collect();
    map_encompassing_encounter(&document, &mut ctx, &mut resources);
    // Health concerns mark or add Conditions, so they run after everything else is mapped.
    let concerns = map_health_concerns(&document, &mut ctx, &mut resources);
    resources.extend(concerns);
    link_encounters(&document, &mut ctx, &mut resources);
    link_goal_addresses(&document, &mut ctx, &mut resources);
    link_reasons(&document, &mut ctx, &mut resources);
    attach_comments(&document, &mut ctx, &mut resources);
    tag_sdoh(&mut ctx, &mut resources);
    link_care_plan_activities(&document, &mut ctx, &mut resources);
    link_care_plan_addresses(&mut ctx, &mut resources);
    report_unmapped(&document, &mut ctx);
    // The Composition lists the resources above, so it is built last and placed right after the
    // patient.
    let composition = map_composition(&document, &mut ctx, &resources);
    map_derivation(
        document.effective_time.as_deref(),
        &composition,
        &resources,
        &mut ctx,
    );

    // Patient, Composition, the clinical resources, then the supporting ones.
    let extra = ctx.take_extra();
    let mut entries: Vec<(String, serde_json::Value)> = [patient, composition]
        .into_iter()
        .chain(resources)
        .chain(extra)
        .map(|r| {
            let url = bundle.url_for(
                r["resourceType"].as_str().unwrap_or("Unknown"),
                r["id"].as_str().unwrap_or_default(),
            );
            (url, r)
        })
        .collect();
    if let Some(strategy) = options.ids.as_deref() {
        assign_ids(&mut entries, strategy, &mut report);
    }
    for (url, mut resource) in entries {
        add_generated_text(&mut resource);
        if resource["resourceType"] == "Composition" {
            mark_narrative_language(&mut resource);
        }
        profiles.apply(&mut resource);
        bundle.push_at(url, resource);
    }

    Ok(Conversion { bundle, report })
}

/// Goals, then the care plans that point at them.
fn goals_and_plans(
    document: &ccda_model::ClinicalDocument,
    ctx: &mut Context,
) -> Vec<serde_json::Value> {
    let mut out = map_goals(document, ctx);
    let plans = map_care_plans(document, ctx, &out);
    out.extend(plans);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SAMPLE: &str = r#"<ClinicalDocument xmlns="urn:hl7-org:v3">
  <recordTarget><patientRole>
    <id root="2.16.840.1.113883.4.1" extension="000-00-0000"/>
    <patient>
    <name><given>Alice</given><family>Example</family></name>
    <administrativeGenderCode code="F"/>
    <birthTime value="19700101"/>
  </patient></patientRole></recordTarget>
</ClinicalDocument>"#;

    #[test]
    fn converts_header_patient_to_a_bundle() {
        let conversion = convert(SAMPLE.as_bytes(), &Options::default()).unwrap();
        let json = conversion.bundle.to_json();
        assert_eq!(json["entry"][0]["resource"]["resourceType"], "Patient");
        assert_eq!(json["entry"][0]["resource"]["birthDate"], "1970-01-01");
        assert_eq!(
            json["entry"][0]["resource"]["identifier"][0]["system"],
            "http://hl7.org/fhir/sid/us-ssn"
        );
        // The sample has no author and no document time, so only the Composition and the
        // derivation Provenance are reported as incomplete.
        assert!(conversion
            .report
            .issues
            .iter()
            .all(|i| i.code.starts_with("composition.")
                || i.code == "provenance.derivation.unavailable"));
    }

    #[test]
    fn the_response_json_has_status_counts_bundle_and_report() {
        let c = convert(SAMPLE.as_bytes(), &Options::default()).unwrap();
        let r = c.to_response_json();
        assert_eq!(r["status"], c.status());
        assert_eq!(r["issues"]["total"], c.report.issues.len());
        assert_eq!(r["issues"]["warnings"], c.warnings());
        assert_eq!(r["bundle"]["resourceType"], "Bundle");
        assert_eq!(r["report"].as_array().unwrap().len(), c.report.issues.len());
    }

    #[test]
    fn parse_failures_are_errors_without_document_content() {
        let err = convert(b"<Secret-Name/>", &Options::default()).unwrap_err();
        assert!(matches!(err, ConvertError::Parse(_)));
        assert!(!err.to_string().contains("Secret"));
    }

    #[test]
    fn output_is_deterministic() {
        let a = convert(SAMPLE.as_bytes(), &Options::default()).unwrap();
        let b = convert(SAMPLE.as_bytes(), &Options::default()).unwrap();
        assert_eq!(a.bundle.to_json(), b.bundle.to_json());
        assert_eq!(a.bundle.to_json()["type"], json!("collection"));
    }

    /// The Composition's `date` and the report codes when the document time is `value`.
    fn composition_date(value: &str) -> (serde_json::Value, Vec<&'static str>) {
        let xml = SAMPLE.replace(
            "  <recordTarget>",
            &format!("  <effectiveTime value=\"{value}\"/>\n  <recordTarget>"),
        );
        let conversion = convert(xml.as_bytes(), &Options::default()).unwrap();
        let json = conversion.bundle.to_json();
        let composition = json["entry"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| &e["resource"])
            .find(|r| r["resourceType"] == "Composition")
            .unwrap();
        let codes = conversion.report.issues.iter().map(|i| i.code).collect();
        (composition["date"].clone(), codes)
    }

    #[test]
    fn a_document_time_with_a_colon_in_its_offset_dates_the_composition() {
        let (date, codes) = composition_date("20240305101500+00:00");
        assert_eq!(date, "2024-03-05T10:15:00+00:00");
        assert!(codes.contains(&"timestamp.normalized"));
        assert!(!codes.contains(&"composition.date.missing"));
        assert!(!codes.contains(&"timestamp.invalid"));
    }

    #[test]
    fn a_document_time_written_with_dashes_dates_the_composition() {
        let (date, codes) = composition_date("2024-03-05 10:15:00.123456");
        // No offset, so only the date is kept, as for TS.
        assert_eq!(date, "2024-03-05");
        assert!(codes.contains(&"timestamp.normalized"));
        assert!(codes.contains(&"timestamp.time-dropped.no-offset"));
        assert!(!codes.contains(&"composition.date.missing"));
        assert!(!codes.contains(&"timestamp.invalid"));
    }
}

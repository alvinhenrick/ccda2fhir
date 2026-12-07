//! Medication Activity (`substanceAdministration`) to FHIR `MedicationRequest`.
//!
//! Rules come from the IG page "CF-medications", its CSV and the ConceptMap `CF-MedicationStatus`
//! (HL7/ccda-on-fhir). Where we deliberately differ from the IG, the choice is recorded in
//! `docs/decisions/0005-medications.md`.

use ccda_model::{Author, ClinicalDocument, Quantity, Statement, StatementKind, Time, Value as Cv};
use serde_json::{json, Map, Value};

use crate::author::{apply_authors, register_organization, register_practitioner, AuthorFields};
use crate::interval::{
    as_period, ends, exact_decimal, is_lone_width, omit_participation_time,
    period as interval_period, point_of, seconds_in,
};
use crate::quantity::reported_decimal;
use crate::util::{material_concept, nested};
use crate::{
    data_absent_reason_extension, map_codeable_concept, map_datetime, map_identifier, map_quantity,
    Context, Report,
};

const MEDICATION_ACTIVITY: &str = "2.16.840.1.113883.10.20.22.4.16";
const PLANNED_MEDICATION: &str = "2.16.840.1.113883.10.20.22.4.42";
/// Planned Immunization Activity, and Immunization Activity (4.52) when it is not an event: the
/// IG maps both to MedicationRequest.
const PLANNED_IMMUNIZATION: &str = "2.16.840.1.113883.10.20.22.4.120";
const IMMUNIZATION_ACTIVITY: &str = "2.16.840.1.113883.10.20.22.4.52";
const SUPPLY_ORDER: &str = "2.16.840.1.113883.10.20.22.4.17";
const MEDICATION_DISPENSE: &str = "2.16.840.1.113883.10.20.22.4.18";
const ADMISSION_MEDICATION: &str = "2.16.840.1.113883.10.20.22.4.36";
const DISCHARGE_MEDICATION: &str = "2.16.840.1.113883.10.20.22.4.35";
const CATEGORY_SYSTEM: &str = "http://terminology.hl7.org/CodeSystem/medicationrequest-category";
const INDICATION: &str = "2.16.840.1.113883.10.20.22.4.19";
const INSTRUCTION: &str = "2.16.840.1.113883.10.20.22.4.20";
const FREE_TEXT_SIG: &str = "2.16.840.1.113883.10.20.22.4.147";

const FIELDS: AuthorFields = AuthorFields {
    recorder: Some("requester"),
    date: "authoredOn",
};

/// Map every Medication Activity in the document.
pub fn map_medications(doc: &ClinicalDocument, ctx: &mut Context) -> Vec<Value> {
    let mut out = Vec::new();
    for section in doc.all_sections() {
        for entry in &section.entries {
            let s = &entry.statement;
            // Admission (4.36) and Discharge (4.35) Medication wrap Medication Activities.
            if s.has_template(ADMISSION_MEDICATION) || s.has_template(DISCHARGE_MEDICATION) {
                let discharge = s.has_template(DISCHARGE_MEDICATION);
                for inner in nested(s) {
                    if is_medication(inner) {
                        let mut r = map_one(inner, ctx);
                        if let (Some(r), true) = (r.as_mut(), discharge) {
                            r["category"] = json!([{ "coding": [{
                                "system": CATEGORY_SYSTEM,
                                "code": "discharge",
                            }] }]);
                        }
                        out.extend(r);
                    }
                }
                continue;
            }
            if is_medication(s) {
                out.extend(map_one(s, ctx));
            }
        }
    }
    out
}

fn is_medication(s: &Statement) -> bool {
    s.kind == StatementKind::SubstanceAdministration
        && (s.has_template(MEDICATION_ACTIVITY)
            || s.has_template(PLANNED_MEDICATION)
            || s.has_template(PLANNED_IMMUNIZATION)
            || (s.has_template(IMMUNIZATION_ACTIVITY)
                && matches!(s.mood_code.as_deref(), Some(m) if m != "EVN")))
}

fn map_one(s: &Statement, ctx: &mut Context) -> Option<Value> {
    match s.mood_code.as_deref() {
        Some("EVN" | "INT") | None => Some(map_activity(s, ctx)),
        Some(_) => {
            ctx.report.info(
                "medication.mood.unsupported",
                "a medication with a mood other than EVN or INT was not mapped",
            );
            None
        }
    }
}

/// `CF-MedicationStatus`: v3 ActStatus to medicationrequest-status.
fn status_of(code: &str) -> Option<&'static str> {
    Some(match code {
        "active" => "active",
        "suspended" => "on-hold",
        "aborted" => "stopped",
        "completed" => "completed",
        "nullified" => "entered-in-error",
        "cancelled" => "cancelled",
        _ => return None,
    })
}

fn dar(nf: &str, ctx: &mut Context) -> Value {
    json!({ "extension": [data_absent_reason_extension(nf, ctx.report)] })
}

/// A UCUM unit FHIR's `Timing.repeat.periodUnit` accepts.
fn period_unit(unit: &str) -> Option<&'static str> {
    Some(match unit {
        "s" => "s",
        "min" => "min",
        "h" => "h",
        "d" => "d",
        "wk" => "wk",
        "mo" => "mo",
        "a" => "a",
        _ => return None,
    })
}

/// A period value FHIR can hold, a non-negative decimal, with its text for exact arithmetic.
fn period_value<'a>(
    text: Option<&'a str>,
    report: &mut Report,
) -> Option<(&'a str, serde_json::Number)> {
    let text = text.filter(|t| !t.contains('-'))?;
    Some((text, reported_decimal(text, report)?))
}

/// How many times a day an institution-specified period is: a third of a day is three times
/// ("TID"). `None` for a period over a day or in a unit of no fixed length, which a period already
/// says, and `Some(None)` when it is not a whole number of times. A rounded decimal counts, since
/// HL7's common medication frequencies write TID as 0.3333 d.
fn times_a_day(value: &str, unit: &str) -> Option<Option<u32>> {
    let seconds = seconds_in(unit)?;
    let (digits, places) = exact_decimal(value)?;
    // The period and a day, in seconds times 10^places.
    let period = digits.checked_mul(seconds)?;
    let day = 10u128.checked_pow(places)?.checked_mul(86_400)?;
    if period == 0 || period > day {
        return None;
    }
    // The nearest whole number of times, and how far that many periods are from a day (doubled,
    // to compare with half a unit of the period's last decimal place per time).
    let times = day.checked_mul(2)?.checked_add(period)? / period.checked_mul(2)?;
    let error = times
        .checked_mul(period)?
        .checked_mul(2)?
        .abs_diff(day.checked_mul(2)?);
    let whole = if places == 0 {
        error == 0
    } else {
        error <= times.checked_mul(seconds)?
    };
    Some(whole.then(|| u32::try_from(times).ok()).flatten())
}

/// FHIR R4's EventTiming value set, the required binding of `Timing.repeat.when`. It has every v3
/// TimingEvent code except IC, ICD, ICM and ICV.
const EVENT_TIMING: [&str; 26] = [
    "MORN",
    "MORN.early",
    "MORN.late",
    "NOON",
    "AFT",
    "AFT.early",
    "AFT.late",
    "EVE",
    "EVE.early",
    "EVE.late",
    "NIGHT",
    "PHS",
    "HS",
    "WAKE",
    "C",
    "CM",
    "CD",
    "CV",
    "AC",
    "ACM",
    "ACD",
    "ACV",
    "PC",
    "PCM",
    "PCD",
    "PCV",
];

/// Build `Dosage.timing` from the statement's effective times and repeat number.
fn timing(s: &Statement, ctx: &mut Context) -> Option<Value> {
    let mut timing = Map::new();
    let mut repeat = Map::new();

    for time in &s.effective_times {
        // An excluded time (E) or a hull (H, P) does not narrow the timing, as FHIR's elements do.
        let narrows = !matches!(time.operator.as_deref(), Some("E" | "H" | "P"));
        match time.xsi_type.as_deref() {
            Some("PIVL_TS") if narrows => put(
                &mut repeat,
                &[
                    "frequency",
                    "frequencyMax",
                    "period",
                    "periodMax",
                    "periodUnit",
                    "timeOfDay",
                    "dayOfWeek",
                    "duration",
                    "durationUnit",
                ],
                period(time, ctx),
                ctx,
            ),
            Some("EIVL_TS") if narrows => {
                put(&mut repeat, &["when", "offset"], when(time, ctx), ctx);
            }
            Some("IVL_TS" | "TS") | None if narrows => {
                let mut event = Map::new();
                if let Some(date) = time
                    .value
                    .as_deref()
                    .and_then(|raw| map_datetime(raw, ctx.report))
                {
                    event.insert("event".into(), json!([date]));
                }
                put(&mut timing, &["event"], event, ctx);
                put(
                    &mut repeat,
                    &["boundsPeriod", "boundsDuration"],
                    bounds(time, ctx),
                    ctx,
                );
            }
            // SXPR_TS, PIVL_PPD_TS, EIVL_PPD_TS and the like, which no element holds honestly.
            _ if time.null_flavor.is_none() => ctx.report.warn(
                "medication.timing.unsupported",
                "an effectiveTime of a type or operator FHIR timing has no form for was not mapped",
            ),
            _ => {}
        }
    }

    // FHIR tim-3: a period or frequency, or a `when`, not both; tim-10: a time of day or a `when`.
    // How often is kept over the event: without its period, a weekly dose at bedtime would read
    // as nightly (ADR 0077).
    if ["period", "frequency", "timeOfDay"]
        .iter()
        .any(|key| repeat.contains_key(*key))
        && repeat.remove("when").is_some()
    {
        repeat.remove("offset");
        ctx.report.warn(
            "medication.event.with-period",
            "a medication has both a dosing period and an event, which FHIR does not allow together; the event and its offset were omitted",
        );
    }

    if let Some(raw) = s.repeat_number.as_deref() {
        if s.mood_code.as_deref() == Some("INT") {
            match raw.parse::<u32>().ok().filter(|n| *n > 0) {
                Some(n) => {
                    repeat.insert("count".into(), json!(n));
                }
                None => ctx.report.warn(
                    "medication.repeat-number.invalid",
                    "repeatNumber is not a positive integer; the count was omitted",
                ),
            }
        } else {
            ctx.report.info(
                "medication.repeat-number.unsupported",
                "repeatNumber on a medication event has no FHIR element (IG: not supported); it was omitted",
            );
        }
    }

    if !repeat.is_empty() {
        timing.insert("repeat".into(), Value::Object(repeat));
    }
    (!timing.is_empty()).then_some(Value::Object(timing))
}

/// Add one effectiveTime's `fields` to `into`. `kind` is every element that kind of effectiveTime
/// gives: the last one of a kind wins whole, so no Timing mixes the parts of two (ADR 0077).
fn put(
    into: &mut Map<String, Value>,
    kind: &[&str],
    fields: Map<String, Value>,
    ctx: &mut Context,
) {
    if fields.is_empty() {
        return;
    }
    let mut replaced = false;
    for key in kind {
        replaced |= into.remove(*key).is_some();
    }
    if replaced {
        ctx.report.warn(
            "medication.timing.replaced",
            "a medication has two effectiveTimes that give the same part of its timing; the last was kept",
        );
    }
    into.extend(fields);
}

/// An interval's `boundsPeriod`, or its `boundsDuration` when it has only a width ("for 10 days").
fn bounds(time: &Time, ctx: &mut Context) -> Map<String, Value> {
    let mut fields = Map::new();
    if is_lone_width(time) {
        match time.width.as_ref().and_then(|width| {
            width
                .value
                .as_deref()
                .filter(|v| !v.contains('-') && crate::decimal(v).is_some())
                .filter(|_| width.unit.as_deref().and_then(period_unit).is_some())
                .and_then(|_| map_quantity(width, ctx.report))
        }) {
            Some(duration) => {
                fields.insert("boundsDuration".into(), duration);
            }
            None => ctx.report.warn(
                "interval.width.unsupported",
                "an interval width is not a non-negative time and was omitted",
            ),
        }
        return fields;
    }
    let (start, end) = ends(time, map_datetime, ctx.report);
    if let Some(period) = interval_period(start, end, ctx.report) {
        fields.insert("boundsPeriod".into(), period);
    }
    fields
}

/// `PIVL_TS`: a repeat period, which may be a range ("every 4 to 6 hours"), and its phase. An
/// institution-specified one of at most a day is a number of times a day instead (ADR 0077).
fn period(time: &Time, ctx: &mut Context) -> Map<String, Value> {
    const INVALID: &str = "medication.period.invalid";
    const UNIT: &str = "medication.period.unit";
    let mut fields = Map::new();
    let Some(p) = &time.period else {
        if time.null_flavor.is_none() {
            ctx.report
                .warn(INVALID, "a PIVL_TS has no period and was not mapped");
        }
        return fields;
    };
    // A null period says nothing.
    if *p == Default::default() {
        return fields;
    }
    // One period, or the low and high of a range.
    let (low, high, unit) = match &p.low {
        Some(l) if p.value.is_none() => (
            l.value.as_deref(),
            p.high.as_ref(),
            l.unit.as_deref().or(p.unit.as_deref()),
        ),
        _ => (p.value.as_deref(), None, p.unit.as_deref()),
    };
    let Some((low, low_number)) = period_value(low, ctx.report) else {
        ctx.report.warn(
            INVALID,
            "a dosing period is not a non-negative number and was omitted",
        );
        return fields;
    };
    let Some(unit) = unit else {
        ctx.report
            .warn(UNIT, "a dosing period has no unit and was omitted");
        return fields;
    };
    let Some(unit) = period_unit(unit) else {
        ctx.report.warn(
            UNIT,
            "a dosing period uses a unit FHIR timing does not allow and was omitted",
        );
        return fields;
    };
    // A range's high, in its own unit, or the low's when it has none.
    let high = match high.map(|h| {
        (
            period_value(h.value.as_deref(), ctx.report),
            h.unit.as_deref().map_or(Some(unit), period_unit),
        )
    }) {
        None => None,
        Some((Some((text, _)), Some(high_unit))) => Some((text, high_unit)),
        Some((None, _)) => {
            ctx.report.warn(
                INVALID,
                "the end of a dosing period range is not a non-negative number and was omitted",
            );
            None
        }
        Some((_, None)) => {
            ctx.report.warn(
                UNIT,
                "the end of a dosing period range uses a unit FHIR timing does not allow and was omitted",
            );
            None
        }
    };
    let frequency = if time.institution_specified {
        // CF-medications: "TID" becomes 3 / 1 / d, three times every one day. The longer period
        // of a range gives the fewer times.
        let (longest, longest_unit) = high.unwrap_or((low, unit));
        match (times_a_day(longest, longest_unit), times_a_day(low, unit)) {
            (Some(Some(fewest)), Some(Some(most))) => Some((fewest, most)),
            (None, None) => None,
            _ => {
                ctx.report.warn(
                    "medication.period.institution-specified",
                    "an institution-specified period is not a whole number of times a day, so it was kept as a period",
                );
                None
            }
        }
    } else {
        None
    };
    // How many days the period is, when the phase can give it one time of day.
    let days = if let Some((fewest, most)) = frequency {
        fields.insert("frequency".into(), json!(fewest));
        if most != fewest {
            fields.insert("frequencyMax".into(), json!(most));
        }
        fields.insert("period".into(), json!(1));
        fields.insert("periodUnit".into(), json!("d"));
        (most == 1).then_some(1)
    } else if let Some((high, high_unit)) = high {
        match period_range(low, unit, high, high_unit) {
            Some((period, max, unit)) => {
                fields.insert("period".into(), Value::Number(period));
                fields.insert("periodMax".into(), Value::Number(max));
                fields.insert("periodUnit".into(), json!(unit));
            }
            None => {
                ctx.report.warn(
                    UNIT,
                    "the ends of a dosing period range share no unit FHIR timing allows, so its end was omitted",
                );
                fields.insert("period".into(), Value::Number(low_number));
                fields.insert("periodUnit".into(), json!(unit));
            }
        }
        None
    } else {
        fields.insert("period".into(), Value::Number(low_number));
        fields.insert("periodUnit".into(), json!(unit));
        whole_days(low, unit)
    };
    if let Some(phase) = &time.phase {
        add_phase(phase, days, &mut fields, ctx);
    }
    fields
}

/// `period` and `periodMax` of a range whose ends may differ in unit: the high in the low's unit
/// when it converts exactly, else both in the largest unit that holds both.
fn period_range(
    low: &str,
    unit: &'static str,
    high: &str,
    high_unit: &str,
) -> Option<(serde_json::Number, serde_json::Number, &'static str)> {
    [unit, "wk", "d", "h", "min", "s"]
        .into_iter()
        .find_map(|to| Some((in_unit(low, unit, to)?, in_unit(high, high_unit, to)?, to)))
}

/// `value` in `from` units, written in `to` units, when that is exact and a terminating decimal.
fn in_unit(value: &str, from: &str, to: &str) -> Option<serde_json::Number> {
    if from == to {
        return crate::decimal(value);
    }
    let (digits, places) = exact_decimal(value)?;
    let seconds = digits.checked_mul(seconds_in(from)?)?;
    let per_unit = 10u128.checked_pow(places)?.checked_mul(seconds_in(to)?)?;
    // The fewest decimal places that hold it.
    (0..=38u32).find_map(|k| {
        let scaled = seconds.checked_mul(10u128.checked_pow(k)?)?;
        if scaled % per_unit != 0 {
            return None;
        }
        let k = usize::try_from(k).ok()?;
        let text = format!("{:0>width$}", scaled / per_unit, width = k + 1);
        let (int, frac) = text.split_at(text.len() - k);
        crate::decimal(&if frac.is_empty() {
            int.to_owned()
        } else {
            format!("{int}.{frac}")
        })
    })
}

/// How many days a period is, when it is a whole number of them.
fn whole_days(value: &str, unit: &str) -> Option<u128> {
    let (digits, places) = exact_decimal(value)?;
    let period = digits.checked_mul(seconds_in(unit)?)?;
    let day = 10u128.checked_pow(places)?.checked_mul(86_400)?;
    (period != 0 && period % day == 0).then(|| period / day)
}

/// A `PIVL_TS` `phase`. Its start gives the time of day of a period of `days` whole days and the
/// weekday of one in weeks; its width is how long each occurrence lasts (ADR 0077).
fn add_phase(phase: &Time, days: Option<u128>, fields: &mut Map<String, Value>, ctx: &mut Context) {
    const UNSUPPORTED: &str = "medication.phase.unsupported";
    if let Some(width) = &phase.width {
        match (
            period_value(width.value.as_deref(), ctx.report),
            width.unit.as_deref().and_then(period_unit),
        ) {
            (Some((_, duration)), Some(unit)) => {
                fields.insert("duration".into(), Value::Number(duration));
                fields.insert("durationUnit".into(), json!(unit));
            }
            _ => ctx.report.warn(
                UNSUPPORTED,
                "a phase width is not a non-negative time FHIR's duration can hold and was omitted",
            ),
        }
    }
    if phase.high.is_some() {
        ctx.report.warn(
            UNSUPPORTED,
            "the end of a phase was omitted; FHIR keeps a time of day and a duration",
        );
    }
    let Some(start) = phase.low.as_ref().and_then(|l| l.value.as_deref()) else {
        return;
    };
    let Some((time_of_day, weekday)) = crate::timestamp::time_of_day_and_weekday(start) else {
        ctx.report.warn(
            UNSUPPORTED,
            "a phase start is not a valid timestamp and was omitted",
        );
        return;
    };
    let Some(days) = days else {
        if time_of_day.is_some() || weekday.is_some() {
            ctx.report.warn(
                UNSUPPORTED,
                "a phase start was omitted; FHIR gives a time of day and weekday only to a period of whole days, taken once each",
            );
        }
        return;
    };
    if let Some(time_of_day) = time_of_day {
        fields.insert("timeOfDay".into(), json!([time_of_day]));
    }
    if let Some(weekday) = weekday.as_deref().filter(|_| days % 7 == 0) {
        fields.insert("dayOfWeek".into(), json!([weekday]));
    }
    if weekday.is_some() && days != 1 && days != 7 {
        ctx.report.warn(
            UNSUPPORTED,
            "a phase's date, which picks the days, was omitted; FHIR keeps its time of day and weekday",
        );
    }
}

/// `EIVL_TS`: an event such as before meals (`when`), with an optional offset in minutes.
fn when(time: &Time, ctx: &mut Context) -> Map<String, Value> {
    let mut fields = Map::new();
    let code = match time.event.as_deref().map(str::trim) {
        Some(code) if EVENT_TIMING.contains(&code) => Some(code),
        Some("") | None => None,
        Some(_) => {
            ctx.report.warn(
                "medication.event.unmapped",
                "an event code is not in FHIR's EventTiming value set and was omitted",
            );
            None
        }
    };
    if let Some(code) = code {
        fields.insert("when".into(), json!([code]));
    }
    let Some(offset) = &time.offset else {
        return fields;
    };
    // FHIR tim-9: an offset needs a `when`, and not a meal code with no before or after.
    let minutes = if matches!(code, None | Some("C" | "CM" | "CD" | "CV")) {
        Err("an event offset has no event, or a meal event with no before or after (C, CM, CD, CV), and was omitted")
    } else {
        offset_minutes(offset)
    };
    match minutes {
        Ok(n) => {
            fields.insert("offset".into(), json!(n));
            if time
                .offset_high
                .as_ref()
                .is_some_and(|high| offset_minutes(high) != Ok(n))
            {
                ctx.report.warn(
                    "medication.offset.unsupported",
                    "an event offset is a range, which FHIR's offset cannot hold; only its low was kept",
                );
            }
        }
        Err(message) => ctx.report.warn("medication.offset.unsupported", message),
    }
    fields
}

/// An offset in whole minutes, which is what FHIR's `Timing.repeat.offset` (an unsignedInt)
/// holds, or why it has none. Only units of a fixed length convert: a month or year does not.
fn offset_minutes(offset: &Quantity) -> Result<i32, &'static str> {
    let value = offset
        .value
        .as_deref()
        .filter(|v| crate::decimal(v).is_some())
        .ok_or("an event offset has no numeric value and was omitted")?;
    let seconds = offset
        .unit
        .as_deref()
        .and_then(seconds_in)
        .ok_or("an event offset is not in s, min, h, d or wk and was omitted")?;
    if value.contains('-') {
        return Err("an event offset is negative, which FHIR's offset (unsigned, counted in the direction the event gives) cannot hold, and was omitted");
    }
    // digits / 10^places of the unit, in whole minutes.
    exact_decimal(value)
        .and_then(|(digits, places)| {
            Some((
                digits.checked_mul(seconds)?,
                10u128.checked_pow(places)?.checked_mul(60)?,
            ))
        })
        .filter(|(n, d)| n % d == 0)
        .and_then(|(n, d)| i32::try_from(n / d).ok())
        .ok_or("an event offset is not a whole number of minutes FHIR can hold and was omitted")
}

fn ratio(parts: &(Option<Quantity>, Option<Quantity>), ctx: &mut Context) -> Option<Value> {
    let numerator = map_quantity(parts.0.as_ref()?, ctx.report)?;
    let denominator = map_quantity(parts.1.as_ref()?, ctx.report)?;
    Some(json!({ "numerator": numerator, "denominator": denominator }))
}

fn dosage(s: &Statement, ctx: &mut Context) -> Option<Value> {
    let mut d = Map::new();

    // The free text sig is exactly `Dosage.text`; an Instruction is patient-facing.
    for related in nested(s) {
        if related.has_template(FREE_TEXT_SIG) {
            if let Some(text) = related.text.as_ref().filter(|t| !t.trim().is_empty()) {
                d.insert("text".into(), json!(text));
            }
        } else if related.has_template(INSTRUCTION) {
            if let Some(text) = related.text.as_ref().filter(|t| !t.trim().is_empty()) {
                d.insert("patientInstruction".into(), json!(text));
            } else if let Some(c) = related
                .code
                .as_ref()
                .and_then(|c| map_codeable_concept(c, ctx.terminology, ctx.report))
            {
                if let Some(t) = c["text"].as_str() {
                    d.insert("patientInstruction".into(), json!(t));
                }
            }
        }
    }

    if let Some(t) = timing(s, ctx) {
        d.insert("timing".into(), t);
    }
    if s.has_precondition {
        d.insert("asNeededBoolean".into(), json!(true));
        ctx.report.info(
            "medication.precondition.as-needed-assumed",
            "a precondition was read as 'take as needed'; its criterion was not mapped",
        );
    }
    if let Some(route) = s
        .route_code
        .as_ref()
        .and_then(|c| map_codeable_concept(c, ctx.terminology, ctx.report))
    {
        d.insert("route".into(), route);
    }

    let mut rate = Map::new();
    if let Some(q) = s
        .dose_quantity
        .as_ref()
        .and_then(|q| map_quantity(q, ctx.report))
    {
        rate.insert("doseQuantity".into(), q);
    }
    if let Some((low, high)) = &s.dose_range {
        let mut range = Map::new();
        for (key, q) in [("low", low), ("high", high)] {
            if let Some(v) = q.as_ref().and_then(|q| map_quantity(q, ctx.report)) {
                range.insert(key.into(), v);
            }
        }
        if !range.is_empty() {
            rate.insert("doseRange".into(), Value::Object(range));
        }
    }
    if let Some(q) = s
        .rate_quantity
        .as_ref()
        .and_then(|q| map_quantity(q, ctx.report))
    {
        rate.insert("rateQuantity".into(), q);
    }
    if !rate.is_empty() {
        d.insert("doseAndRate".into(), json!([rate]));
    }
    if let Some(max) = s.max_dose_quantity.as_ref().and_then(|m| ratio(m, ctx)) {
        d.insert("maxDosePerPeriod".into(), max);
    }
    if s.administration_unit_code.is_some() {
        ctx.report.info(
            "medication.administration-unit.unsupported",
            "administrationUnitCode has no MedicationRequest element (IG: not supported); it was omitted",
        );
    }
    (!d.is_empty()).then_some(Value::Object(d))
}

fn map_activity(s: &Statement, ctx: &mut Context) -> Value {
    let mut r = Map::new();
    r.insert("resourceType".into(), json!("MedicationRequest"));
    r.insert("id".into(), json!(ctx.next_id("medicationrequest")));

    let identifiers: Vec<Value> = s
        .ids
        .iter()
        .filter_map(|id| map_identifier(id, ctx.terminology, ctx.report))
        .collect();
    if !identifiers.is_empty() {
        r.insert("identifier".into(), json!(identifiers));
    }

    let status = match s.status_code.as_deref() {
        Some(code) => status_of(code).unwrap_or_else(|| {
            ctx.report.warn(
                "medication.status.unmapped",
                "a statusCode is not in the IG's status map; status was set to unknown",
            );
            "unknown"
        }),
        None => {
            ctx.report.warn(
                "medication.status.missing",
                "a medication has no statusCode; status was set to unknown",
            );
            "unknown"
        }
    };
    r.insert("status".into(), json!(status));
    // Per the IG: INT is an order, EVN a plan.
    let intent = if s.mood_code.as_deref() == Some("EVN") {
        "plan"
    } else {
        "order"
    };
    r.insert("intent".into(), json!(intent));
    if s.negation_ind {
        r.insert("doNotPerform".into(), json!(true));
        ctx.report.info(
            "medication.negation",
            "a negated medication was mapped with doNotPerform set",
        );
    }

    // The drug: a plain code, or a Medication resource when there is a manufacturer.
    let concept = material_concept(s.consumable.as_ref(), ctx).or_else(|| {
        s.consumable
            .as_ref()
            .and_then(|c| c.code.as_ref())
            .and_then(|c| c.null_flavor.as_deref())
            .map(|nf| dar(nf, ctx))
    });
    let manufacturer = s
        .consumable
        .as_ref()
        .and_then(|c| c.manufacturer.as_ref())
        .and_then(|org| register_organization(org, ctx));
    match (concept, manufacturer) {
        (Some(concept), Some(manufacturer)) => {
            let id = ctx.next_id("medication");
            ctx.push_extra(json!({
                "resourceType": "Medication",
                "id": id,
                "code": concept,
                "manufacturer": { "reference": manufacturer },
            }));
            r.insert(
                "medicationReference".into(),
                json!({ "reference": ctx.reference("Medication", &id) }),
            );
        }
        (Some(concept), None) => {
            r.insert("medicationCodeableConcept".into(), concept);
        }
        (None, _) => {
            ctx.report.warn(
                "medication.drug.missing",
                "a medication has no drug code; the medication was marked unknown",
            );
            r.insert("medicationCodeableConcept".into(), dar("UNK", ctx));
        }
    }
    r.insert("subject".into(), json!({ "reference": ctx.patient }));

    if let Some(d) = dosage(s, ctx) {
        r.insert("dosageInstruction".into(), json!([d]));
    }

    // R4 allows one performer.
    let performers: Vec<(&Author, String)> = s
        .performers
        .iter()
        .filter_map(|p| {
            let reference = register_practitioner(p, ctx).or_else(|| {
                p.organization
                    .as_ref()
                    .and_then(|org| register_organization(org, ctx))
            })?;
            Some((p, reference))
        })
        .collect();
    if let Some((performer, first)) = performers.first() {
        omit_participation_time(performer.time.as_ref(), ctx.report);
        r.insert("performer".into(), json!({ "reference": first }));
        if performers.iter().any(|(_, p)| p != first) {
            ctx.report.info(
                "medication.performer.multiple",
                "MedicationRequest allows one performer; the first was kept",
            );
        }
    }

    let mut reasons: Vec<Value> = Vec::new();
    for related in nested(s) {
        if related.has_template(INDICATION) {
            if let Some(Cv::Coded(code)) = related.values.first() {
                if let Some(c) = map_codeable_concept(code, ctx.terminology, ctx.report) {
                    reasons.push(c);
                }
            }
        } else if related.has_template(SUPPLY_ORDER) {
            if dispense_request(related, &mut r, ctx) {
                ctx.report.info(
                    "medication.supply.multiple",
                    "a medication has more than one supply order; the first was kept",
                );
            }
        } else if related.has_template(MEDICATION_DISPENSE) {
            map_dispense(related, &r, ctx);
        }
    }
    if !reasons.is_empty() {
        r.insert("reasonCode".into(), json!(reasons));
    }
    if s.participants
        .iter()
        .any(|p| p.type_code.as_deref() == Some("CSM"))
    {
        ctx.report.info(
            "medication.vehicle.unsupported",
            "a drug vehicle participant has no MedicationRequest element (IG: not supported); it was omitted",
        );
    }

    let authors: Vec<_> = s.authors.iter().collect();
    apply_authors(&mut r, FIELDS, &authors, ctx);
    Value::Object(r)
}

/// `SupplyOrder` (4.17) to `MedicationRequest.dispenseRequest`. Returns true if a request was
/// already present (a second order is dropped).
fn dispense_request(s: &Statement, request: &mut Map<String, Value>, ctx: &mut Context) -> bool {
    if request.contains_key("dispenseRequest") {
        return true;
    }
    let mut d = Map::new();
    if let Some(q) = s
        .quantity
        .as_ref()
        .and_then(|q| map_quantity(q, ctx.report))
    {
        d.insert("quantity".into(), q);
    }
    if let Some(n) = s
        .repeat_number
        .as_deref()
        .and_then(|v| v.trim().parse::<u32>().ok())
    {
        d.insert("numberOfRepeatsAllowed".into(), json!(n));
    }
    if let Some(period) = s
        .effective_time
        .as_ref()
        .and_then(|t| as_period(t, map_datetime, ctx.report))
    {
        d.insert("validityPeriod".into(), period);
    }
    if !d.is_empty() {
        request.insert("dispenseRequest".into(), Value::Object(d));
    }
    false
}

fn dispense_status(code: Option<&str>) -> &'static str {
    match code {
        Some("completed") => "completed",
        Some("active") => "in-progress",
        Some("aborted") => "stopped",
        Some("cancelled") => "cancelled",
        Some("held") => "on-hold",
        Some("nullified") => "entered-in-error",
        Some("new" | "intended") => "preparation",
        _ => "unknown",
    }
}

/// `MedicationDispense` (4.18) to a `MedicationDispense` resource that points back at the
/// request. The drug is the dispense's own product when it has one, else the request's drug.
fn map_dispense(s: &Statement, request: &Map<String, Value>, ctx: &mut Context) {
    let mut r = Map::new();
    r.insert("resourceType".into(), json!("MedicationDispense"));
    r.insert("id".into(), json!(ctx.next_id("medicationdispense")));
    let identifiers: Vec<Value> = s
        .ids
        .iter()
        .filter_map(|id| map_identifier(id, ctx.terminology, ctx.report))
        .collect();
    if !identifiers.is_empty() {
        r.insert("identifier".into(), json!(identifiers));
    }
    let status = dispense_status(s.status_code.as_deref());
    if status == "unknown" {
        ctx.report.warn(
            "dispense.status.unmapped",
            "a dispense has no usable statusCode; status was set to unknown",
        );
    }
    r.insert("status".into(), json!(status));
    match material_concept(s.consumable.as_ref(), ctx) {
        Some(c) => {
            r.insert("medicationCodeableConcept".into(), c);
        }
        None => {
            for key in ["medicationCodeableConcept", "medicationReference"] {
                if let Some(v) = request.get(key) {
                    r.insert(key.into(), v.clone());
                }
            }
        }
    }
    r.insert("subject".into(), json!({ "reference": ctx.patient }));
    if let Some(id) = request.get("id").and_then(Value::as_str) {
        r.insert(
            "authorizingPrescription".into(),
            json!([{ "reference": ctx.reference("MedicationRequest", id) }]),
        );
    }
    if let Some(q) = s
        .quantity
        .as_ref()
        .and_then(|q| map_quantity(q, ctx.report))
    {
        r.insert("quantity".into(), q);
    }
    let handed = s
        .effective_time
        .as_ref()
        .and_then(|t| point_of(t, ctx.report));
    if let Some(v) = handed.and_then(|v| map_datetime(v, ctx.report)) {
        r.insert("whenHandedOver".into(), json!(v));
    }
    let performers: Vec<Value> = s
        .performers
        .iter()
        .filter_map(|p| {
            let reference = register_practitioner(p, ctx).or_else(|| {
                p.organization
                    .as_ref()
                    .and_then(|org| register_organization(org, ctx))
            })?;
            omit_participation_time(p.time.as_ref(), ctx.report);
            Some(json!({ "actor": { "reference": reference } }))
        })
        .collect();
    if !performers.is_empty() {
        r.insert("performer".into(), json!(performers));
    }
    ctx.push_extra(Value::Object(r));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Report, Severity};
    use ccda_terminology::BuiltinTerminology;

    fn document(mood: &str, attrs: &str, body: &str) -> String {
        format!(
            r#"<ClinicalDocument xmlns="urn:hl7-org:v3" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<component><structuredBody><component><section>
  <code code="10160-0" codeSystem="2.16.840.1.113883.6.1"/>
  <entry><substanceAdministration classCode="SBADM" moodCode="{mood}" {attrs}>
    <templateId root="2.16.840.1.113883.10.20.22.4.16"/>
    <id root="1.2.3" extension="MED-1"/>
    {body}
  </substanceAdministration></entry>
</section></component></structuredBody></component></ClinicalDocument>"#
        )
    }

    const DRUG: &str = r#"<consumable><manufacturedProduct>
  <manufacturedMaterial><code code="314076" codeSystem="2.16.840.1.113883.6.88"/></manufacturedMaterial>
</manufacturedProduct></consumable>"#;

    fn run(xml: &str) -> (Vec<Value>, Vec<Value>, Report) {
        let doc = ccda_model::parse(xml.as_bytes()).unwrap();
        let mut report = Report::default();
        let mut ctx = Context::new(&BuiltinTerminology, &mut report, "doc");
        let out = map_medications(&doc, &mut ctx);
        let extra = ctx.take_extra();
        (out, extra, report)
    }

    fn codes(report: &Report) -> Vec<&'static str> {
        report.issues.iter().map(|i| i.code).collect()
    }

    #[test]
    fn status_map_follows_the_ig() {
        for (code, want) in [
            ("active", "active"),
            ("suspended", "on-hold"),
            ("aborted", "stopped"),
            ("completed", "completed"),
            ("nullified", "entered-in-error"),
            ("cancelled", "cancelled"),
        ] {
            let xml = document("EVN", "", &format!(r#"<statusCode code="{code}"/>{DRUG}"#));
            let (out, _, _) = run(&xml);
            assert_eq!(out[0]["status"], want, "{code}");
        }
    }

    #[test]
    fn unknown_or_missing_status_is_unknown_and_reported() {
        let (out, _, report) = run(&document(
            "EVN",
            "",
            &format!(r#"<statusCode code="new"/>{DRUG}"#),
        ));
        assert_eq!(out[0]["status"], "unknown");
        assert!(codes(&report).contains(&"medication.status.unmapped"));
        let (out, _, report) = run(&document("EVN", "", DRUG));
        assert_eq!(out[0]["status"], "unknown");
        assert!(codes(&report).contains(&"medication.status.missing"));
    }

    #[test]
    fn the_time_of_a_performer_is_reported() {
        let performer = r#"<performer><time><low value="20240101"/></time><assignedEntity>
  <id root="2.16.840.1.113883.4.6" extension="1234567893"/>
  <assignedPerson><name><given>Pat</given><family>Doe</family></name></assignedPerson>
</assignedEntity></performer>"#;
        let (out, _, report) = run(&document("INT", "", &format!("{DRUG}{performer}")));
        assert!(out[0]["performer"]["reference"].is_string());
        assert!(codes(&report).contains(&"participant.time.unsupported"));
    }

    #[test]
    fn intent_follows_mood() {
        let (out, _, _) = run(&document("INT", "", DRUG));
        assert_eq!(out[0]["intent"], "order");
        let (out, _, _) = run(&document("EVN", "", DRUG));
        assert_eq!(out[0]["intent"], "plan");
    }

    #[test]
    fn other_moods_are_not_mapped() {
        let (out, _, report) = run(&document("RQO", "", DRUG));
        assert!(out.is_empty());
        assert!(codes(&report).contains(&"medication.mood.unsupported"));
    }

    #[test]
    fn negation_sets_do_not_perform() {
        let (out, _, report) = run(&document("EVN", r#"negationInd="true""#, DRUG));
        assert_eq!(out[0]["doNotPerform"], true);
        assert!(codes(&report).contains(&"medication.negation"));
    }

    #[test]
    fn missing_drug_is_marked_unknown() {
        let (out, _, report) = run(&document("EVN", "", ""));
        assert_eq!(
            out[0]["medicationCodeableConcept"]["extension"][0]["valueCode"],
            "unknown"
        );
        assert!(codes(&report).contains(&"medication.drug.missing"));
    }

    /// A drug named in `manufacturedMaterial/name`, beside `code`.
    fn named_drug(code: &str) -> String {
        format!(
            r#"<consumable><manufacturedProduct><manufacturedMaterial>
  {code}
  <name>Zestril 10 MG Oral Tablet</name>
</manufacturedMaterial></manufacturedProduct></consumable>"#
        )
    }

    #[test]
    fn a_material_name_is_the_text_of_a_drug_code_that_gives_none() {
        let (out, _, report) = run(&document(
            "EVN",
            "",
            &named_drug(
                r#"<code code="314076" codeSystem="2.16.840.1.113883.6.88" displayName="lisinopril 10 MG Oral Tablet"/>"#,
            ),
        ));
        let drug = &out[0]["medicationCodeableConcept"];
        assert_eq!(drug["coding"][0]["code"], "314076");
        assert_eq!(drug["coding"][0]["display"], "lisinopril 10 MG Oral Tablet");
        assert_eq!(drug["text"], "Zestril 10 MG Oral Tablet");
        assert!(codes(&report).contains(&"material.name.as-text"));
    }

    #[test]
    fn original_text_comes_before_a_material_name() {
        let (out, _, report) = run(&document(
            "EVN",
            "",
            &named_drug(
                r#"<code code="314076" codeSystem="2.16.840.1.113883.6.88"><originalText>lisinopril 10 mg tablet</originalText></code>"#,
            ),
        ));
        assert_eq!(
            out[0]["medicationCodeableConcept"]["text"],
            "lisinopril 10 mg tablet"
        );
        assert!(!codes(&report).contains(&"material.name.as-text"));
    }

    #[test]
    fn a_material_name_alone_names_a_drug_whose_code_maps_to_nothing() {
        for code in ["", r#"<code nullFlavor="UNK"/>"#] {
            let (out, _, report) = run(&document("EVN", "", &named_drug(code)));
            assert_eq!(
                out[0]["medicationCodeableConcept"],
                json!({ "text": "Zestril 10 MG Oral Tablet" }),
                "{code}"
            );
            assert!(codes(&report).contains(&"material.name.as-text"));
            assert!(!codes(&report).contains(&"medication.drug.missing"));
        }
    }

    #[test]
    fn manufacturer_makes_a_medication_resource() {
        let body = r#"<consumable><manufacturedProduct>
  <manufacturedMaterial><code code="314076" codeSystem="2.16.840.1.113883.6.88"/></manufacturedMaterial>
  <manufacturerOrganization><name>Maker</name></manufacturerOrganization>
</manufacturedProduct></consumable>"#;
        let (out, extra, _) = run(&document("EVN", "", body));
        assert!(out[0]["medicationReference"]["reference"].is_string());
        assert!(out[0].get("medicationCodeableConcept").is_none());
        let med = extra
            .iter()
            .find(|r| r["resourceType"] == "Medication")
            .unwrap();
        assert_eq!(med["code"]["coding"][0]["code"], "314076");
        assert!(med["manufacturer"]["reference"].is_string());
    }

    #[test]
    fn period_and_range() {
        let body = format!(
            r#"<statusCode code="active"/>
<effectiveTime xsi:type="PIVL_TS"><period value="8" unit="h"/></effectiveTime>{DRUG}"#
        );
        let (out, _, _) = run(&document("EVN", "", &body));
        let repeat = &out[0]["dosageInstruction"][0]["timing"]["repeat"];
        assert_eq!(repeat["period"], 8);
        assert_eq!(repeat["periodUnit"], "h");
        assert!(repeat.get("periodMax").is_none());
    }

    #[test]
    fn unknown_period_unit_is_dropped_with_a_warning() {
        let body = format!(
            r#"<effectiveTime xsi:type="PIVL_TS"><period value="1" unit="fortnight"/></effectiveTime>{DRUG}"#
        );
        let (out, _, report) = run(&document("EVN", "", &body));
        assert!(out[0].get("dosageInstruction").is_none());
        assert!(codes(&report).contains(&"medication.period.unit"));
    }

    #[test]
    #[cfg(not(feature = "arbitrary_precision"))]
    fn a_rounded_dosing_period_is_warned() {
        let body = format!(
            r#"<effectiveTime xsi:type="PIVL_TS"><period value="9007199254740993.0" unit="h"/></effectiveTime>{DRUG}"#
        );
        let (_, _, report) = run(&document("EVN", "", &body));
        assert!(codes(&report).contains(&"decimal.rounded"));
    }

    #[test]
    fn repeat_number_is_a_count_for_orders_only() {
        let body = format!(r#"<repeatNumber value="3"/>{DRUG}"#);
        let (out, _, _) = run(&document("INT", "", &body));
        assert_eq!(
            out[0]["dosageInstruction"][0]["timing"]["repeat"]["count"],
            3
        );
        let (out, _, report) = run(&document("EVN", "", &body));
        assert!(out[0].get("dosageInstruction").is_none());
        assert!(codes(&report).contains(&"medication.repeat-number.unsupported"));
        let bad = format!(r#"<repeatNumber value="x"/>{DRUG}"#);
        let (_, _, report) = run(&document("INT", "", &bad));
        assert!(codes(&report).contains(&"medication.repeat-number.invalid"));
    }

    fn eivl(inner: &str) -> String {
        format!(r#"<effectiveTime xsi:type="EIVL_TS" operator="A">{inner}</effectiveTime>"#)
    }

    /// `Dosage.timing` for a medication with these effective times.
    fn timing_of(times: &str) -> (Value, Report) {
        let (out, _, report) = run(&document("EVN", "", &format!("{times}{DRUG}")));
        (out[0]["dosageInstruction"][0]["timing"].clone(), report)
    }

    fn messages<'a>(report: &'a Report, code: &str) -> Vec<&'a str> {
        report
            .issues
            .iter()
            .filter(|i| i.code == code)
            .map(|i| i.message.as_str())
            .collect()
    }

    #[test]
    fn offset_is_converted_to_whole_minutes() {
        for (value, unit, want) in [
            ("30", "min", Some(30)),
            ("30.0", "min", Some(30)),
            ("1", "h", Some(60)),
            ("0.5", "h", Some(30)),
            ("120", "s", Some(2)),
            ("1", "d", Some(1440)),
            ("1", "wk", Some(10080)),
            ("90", "s", None),
            ("1", "mo", None),
            ("1", "hr", None),
            ("99999999999", "wk", None),
            ("1e2", "min", None),
        ] {
            let (timing, report) = timing_of(&eivl(&format!(
                r#"<event code="PC"/><offset value="{value}" unit="{unit}"/>"#
            )));
            let repeat = &timing["repeat"];
            assert_eq!(repeat["when"][0], "PC");
            assert_eq!(repeat["offset"].as_u64(), want, "{value} {unit}");
            assert_eq!(
                messages(&report, "medication.offset.unsupported").len(),
                usize::from(want.is_none()),
                "{value} {unit}"
            );
        }
    }

    #[test]
    fn negative_offset_is_reported_as_negative() {
        let (timing, report) = timing_of(&eivl(
            r#"<event code="HS"/><offset value="-30" unit="min"/>"#,
        ));
        assert_eq!(timing["repeat"]["when"][0], "HS");
        assert!(timing["repeat"].get("offset").is_none());
        let messages = messages(&report, "medication.offset.unsupported");
        assert!(
            matches!(messages[..], [m] if m.contains("negative")),
            "{messages:?}"
        );
    }

    #[test]
    fn offset_range_keeps_its_low_and_reports_a_different_high() {
        let range = |high: &str| {
            eivl(&format!(
                r#"<event code="PC"/><offset xsi:type="IVL_PQ"><low value="30" unit="min"/>{high}</offset>"#
            ))
        };
        for (high, reported) in [
            (r#"<high value="1" unit="h"/>"#, true),
            (r#"<high value="0.5" unit="h"/>"#, false),
            // "30 minutes or more": the open end is lost too.
            (r#"<high nullFlavor="PINF"/>"#, true),
            ("", false),
        ] {
            let (timing, report) = timing_of(&range(high));
            assert_eq!(timing["repeat"]["offset"], 30, "{high}");
            let messages = messages(&report, "medication.offset.unsupported");
            assert_eq!(
                matches!(messages[..], [m] if m.contains("range")),
                reported,
                "{high}: {messages:?}"
            );
            assert_eq!(messages.len(), usize::from(reported), "{high}");
        }
    }

    #[test]
    fn offset_needs_an_event_other_than_a_plain_meal() {
        const OFFSET: &str = r#"<offset value="30" unit="min"/>"#;
        let mut cases = vec![
            (String::new(), None),
            (r#"<event nullFlavor="UNK"/>"#.to_owned(), None),
            (r#"<event code=" "/>"#.to_owned(), None),
            (r#"<event code="IC"/>"#.to_owned(), None),
        ];
        for code in ["C", "CM", "CD", "CV"] {
            cases.push((format!(r#"<event code="{code}"/>"#), Some(code)));
        }
        for (event, when) in cases {
            let (timing, report) = timing_of(&eivl(&format!("{event}{OFFSET}")));
            let repeat = &timing["repeat"];
            assert!(repeat.get("offset").is_none(), "{event}: {repeat}");
            assert_eq!(repeat["when"][0].as_str(), when, "{event}");
            assert_eq!(
                messages(&report, "medication.offset.unsupported").len(),
                1,
                "{event}"
            );
        }
    }

    #[test]
    fn event_codes_follow_the_event_timing_binding() {
        for (code, want) in [
            ("HS", Some("HS")),
            (" ACM ", Some("ACM")),
            ("MORN", Some("MORN")),
            ("IC", None),
            ("ICD", None),
            ("ICM", None),
            ("ICV", None),
            ("hs", None),
        ] {
            let (timing, report) = timing_of(&eivl(&format!(r#"<event code="{code}"/>"#)));
            assert_eq!(timing["repeat"]["when"][0].as_str(), want, "{code:?}");
            assert_eq!(
                codes(&report).contains(&"medication.event.unmapped"),
                want.is_none(),
                "{code:?}"
            );
        }
    }

    #[test]
    fn blank_event_gives_no_when() {
        for code in ["", " ", "\t"] {
            let (timing, report) = timing_of(&eivl(&format!(r#"<event code="{code}"/>"#)));
            assert!(timing.get("repeat").is_none(), "{code:?}: {timing}");
            assert!(
                !codes(&report).contains(&"medication.event.unmapped"),
                "{code:?}"
            );
        }
    }

    fn pivl(attrs: &str, period: &str) -> String {
        format!(
            r#"<effectiveTime xsi:type="PIVL_TS" operator="A" {attrs}>{period}</effectiveTime>"#
        )
    }

    const INSTITUTION: &str = r#"institutionSpecified="true""#;

    #[test]
    fn period_is_kept_over_an_event() {
        for (period, want) in [
            (
                pivl("", r#"<period value="1" unit="wk"/>"#),
                json!({ "period": 1, "periodUnit": "wk" }),
            ),
            // tim-3 counts a frequency as well.
            (
                pivl(INSTITUTION, r#"<period value="8" unit="h"/>"#),
                json!({ "frequency": 3, "period": 1, "periodUnit": "d" }),
            ),
            // tim-10: a time of day, too.
            (
                pivl(
                    "",
                    r#"<phase><low value="202401010800"/></phase><period value="1" unit="d"/>"#,
                ),
                json!({ "period": 1, "periodUnit": "d", "timeOfDay": ["08:00:00"] }),
            ),
        ] {
            let (timing, report) = timing_of(&format!(
                "{period}{}",
                eivl(r#"<event code="HS"/><offset value="30" unit="min"/>"#)
            ));
            assert_eq!(timing["repeat"], want, "{period}");
            assert!(codes(&report).contains(&"medication.event.with-period"));
            assert!(!codes(&report).contains(&"medication.offset.unsupported"));
        }
    }

    #[test]
    fn institution_specified_period_is_a_frequency_per_day() {
        let tid = json!({ "frequency": 3, "period": 1, "periodUnit": "d" });
        for (times, want) in [
            (
                pivl(INSTITUTION, r#"<period value="8" unit="h"/>"#),
                tid.clone(),
            ),
            // HL7's common medication frequencies write TID as a rounded third of a day.
            (
                pivl(INSTITUTION, r#"<period value="0.3333" unit="d"/>"#),
                tid,
            ),
            // Each end in its own unit.
            (
                pivl(
                    INSTITUTION,
                    r#"<period><low value="6" unit="h"/><high value="0.3333" unit="d"/></period>"#,
                ),
                json!({ "frequency": 3, "frequencyMax": 4, "period": 1, "periodUnit": "d" }),
            ),
            (
                pivl(INSTITUTION, r#"<period value="0.5" unit="d"/>"#),
                json!({ "frequency": 2, "period": 1, "periodUnit": "d" }),
            ),
            (
                pivl(
                    INSTITUTION,
                    r#"<period><low value="6" unit="h"/><high value="8" unit="h"/></period>"#,
                ),
                json!({ "frequency": 3, "frequencyMax": 4, "period": 1, "periodUnit": "d" }),
            ),
            (
                pivl(INSTITUTION, r#"<period value="1" unit="d"/>"#),
                json!({ "frequency": 1, "period": 1, "periodUnit": "d" }),
            ),
            // Less often than daily is a period already.
            (
                pivl(INSTITUTION, r#"<period value="2" unit="d"/>"#),
                json!({ "period": 2, "periodUnit": "d" }),
            ),
            (
                pivl(INSTITUTION, r#"<period value="1" unit="mo"/>"#),
                json!({ "period": 1, "periodUnit": "mo" }),
            ),
            (
                pivl("", r#"<period value="8" unit="h"/>"#),
                json!({ "period": 8, "periodUnit": "h" }),
            ),
            (
                pivl(
                    r#"institutionSpecified="false""#,
                    r#"<period value="8" unit="h"/>"#,
                ),
                json!({ "period": 8, "periodUnit": "h" }),
            ),
        ] {
            let (timing, report) = timing_of(&times);
            assert_eq!(timing["repeat"], want, "{times}");
            assert!(
                !codes(&report).contains(&"medication.period.institution-specified"),
                "{times}"
            );
        }
        // Not a whole number of times a day: kept as a period, and reported.
        for period in [
            r#"<period value="7" unit="h"/>"#,
            r#"<period value="0.4" unit="d"/>"#,
        ] {
            let (timing, report) = timing_of(&pivl(INSTITUTION, period));
            assert!(timing["repeat"].get("frequency").is_none(), "{period}");
            assert!(timing["repeat"]["period"].is_number(), "{period}");
            assert!(
                codes(&report).contains(&"medication.period.institution-specified"),
                "{period}"
            );
        }
    }

    #[test]
    fn unusable_period_is_reported() {
        for (period, code) in [
            (
                r#"<period value="x" unit="h"/>"#,
                "medication.period.invalid",
            ),
            (r#"<period unit="h"/>"#, "medication.period.invalid"),
            // FHIR tim-5: a period is not negative.
            (
                r#"<period value="-8" unit="h"/>"#,
                "medication.period.invalid",
            ),
            (r#"<period value="8"/>"#, "medication.period.unit"),
            ("", "medication.period.invalid"),
        ] {
            let (timing, report) = timing_of(&pivl("", period));
            assert!(timing.get("repeat").is_none(), "{period}: {timing}");
            assert!(codes(&report).contains(&code), "{period}");
        }
        // An unusable high loses only the end of the range.
        let (timing, report) = timing_of(&pivl(
            "",
            r#"<period><low value="4" unit="h"/><high value="x" unit="h"/></period>"#,
        ));
        assert_eq!(timing["repeat"], json!({ "period": 4, "periodUnit": "h" }));
        assert!(codes(&report).contains(&"medication.period.invalid"));
        // A null period says nothing, so nothing is lost.
        for times in [
            pivl(r#"nullFlavor="UNK""#, ""),
            pivl("", r#"<period nullFlavor="UNK"/>"#),
        ] {
            let (_, report) = timing_of(&times);
            assert!(
                !codes(&report)
                    .iter()
                    .any(|c| c.starts_with("medication.period.")),
                "{times}"
            );
        }
    }

    #[test]
    fn unsupported_timing_is_a_warning() {
        for times in [
            r#"<effectiveTime xsi:type="SXPR_TS" operator="A"/>"#,
            r#"<effectiveTime xsi:type="IVL_PPD_TS"><low value="20240101"/></effectiveTime>"#,
            r#"<effectiveTime xsi:type="EIVL_PPD_TS" operator="A"><event code="HS"/></effectiveTime>"#,
            // An excluded time, or a hull, is not a narrower timing.
            r#"<effectiveTime xsi:type="PIVL_TS" operator="E"><period value="8" unit="h"/></effectiveTime>"#,
            r#"<effectiveTime xsi:type="IVL_TS" operator="H"><low value="20240101"/></effectiveTime>"#,
        ] {
            let (timing, report) = timing_of(times);
            assert!(timing.is_null(), "{times}: {timing}");
            let issue = report
                .issues
                .iter()
                .find(|i| i.code == "medication.timing.unsupported")
                .unwrap();
            assert_eq!(issue.severity, Severity::Warning, "{times}");
        }
    }

    #[test]
    fn period_range_ends_share_a_unit() {
        for (period, want) in [
            // The high converts into the low's unit.
            (
                r#"<low value="4" unit="h"/><high value="1" unit="d"/>"#,
                json!({ "period": 4, "periodMax": 24, "periodUnit": "h" }),
            ),
            (
                r#"<low value="1" unit="d"/><high value="36" unit="h"/>"#,
                json!({ "period": 1, "periodMax": 1.5, "periodUnit": "d" }),
            ),
            // It does not (10 days is no whole decimal of weeks), so both go into days.
            (
                r#"<low value="1" unit="wk"/><high value="10" unit="d"/>"#,
                json!({ "period": 7, "periodMax": 10, "periodUnit": "d" }),
            ),
            // A high with no unit of its own is in the low's.
            (
                r#"<low value="4" unit="h"/><high value="6"/>"#,
                json!({ "period": 4, "periodMax": 6, "periodUnit": "h" }),
            ),
        ] {
            let (timing, report) = timing_of(&pivl("", &format!("<period>{period}</period>")));
            assert_eq!(timing["repeat"], want, "{period}");
            assert!(
                !codes(&report).contains(&"medication.period.unit"),
                "{period}"
            );
        }
        // A month has no fixed length, so no one unit holds both ends.
        let (timing, report) = timing_of(&pivl(
            "",
            r#"<period><low value="1" unit="mo"/><high value="45" unit="d"/></period>"#,
        ));
        assert_eq!(timing["repeat"], json!({ "period": 1, "periodUnit": "mo" }));
        assert!(codes(&report).contains(&"medication.period.unit"));
    }

    #[test]
    fn phase_gives_the_time_of_day_weekday_and_duration() {
        let phase = |phase: &str, period: &str| {
            pivl(
                "",
                &format!(r#"<phase>{phase}</phase><period value="{period}"/>"#),
            )
        };
        for (times, want, reported) in [
            (
                phase(r#"<low value="20240101083000"/>"#, r#"1" unit="d"#),
                json!({ "period": 1, "periodUnit": "d", "timeOfDay": ["08:30:00"] }),
                false,
            ),
            (
                phase(
                    r#"<low value="202401010800-0500"/><width value="10" unit="min"/>"#,
                    r#"24" unit="h"#,
                ),
                json!({ "duration": 10, "durationUnit": "min", "period": 24, "periodUnit": "h", "timeOfDay": ["08:00:00"] }),
                false,
            ),
            // A date alone says nothing more about a daily dose.
            (
                phase(r#"<low value="20240101"/>"#, r#"1" unit="d"#),
                json!({ "period": 1, "periodUnit": "d" }),
                false,
            ),
            // 2024-01-01 is a Monday.
            (
                phase(r#"<low value="202401010900"/>"#, r#"1" unit="wk"#),
                json!({ "dayOfWeek": ["mon"], "period": 1, "periodUnit": "wk", "timeOfDay": ["09:00:00"] }),
                false,
            ),
            // Every other day: which days is lost.
            (
                phase(r#"<low value="202401010800"/>"#, r#"2" unit="d"#),
                json!({ "period": 2, "periodUnit": "d", "timeOfDay": ["08:00:00"] }),
                true,
            ),
            // Every 8 hours from 06:00 has no one time of day.
            (
                phase(r#"<low value="202401010600"/>"#, r#"8" unit="h"#),
                json!({ "period": 8, "periodUnit": "h" }),
                true,
            ),
            // Which day of the month, or which week of a range, is lost.
            (
                phase(r#"<low value="20240115"/>"#, r#"1" unit="mo"#),
                json!({ "period": 1, "periodUnit": "mo" }),
                true,
            ),
            (
                pivl(
                    "",
                    r#"<phase><low value="20240101"/></phase><period><low value="1" unit="wk"/><high value="2" unit="wk"/></period>"#,
                ),
                json!({ "period": 1, "periodMax": 2, "periodUnit": "wk" }),
                true,
            ),
            (
                phase(r#"<low value="20240101083000.5"/>"#, r#"1" unit="d"#),
                json!({ "period": 1, "periodUnit": "d", "timeOfDay": ["08:30:00.5"] }),
                false,
            ),
            (
                phase(
                    r#"<low value="2024010108"/><width value="-5" unit="min"/>"#,
                    r#"1" unit="d"#,
                ),
                json!({ "period": 1, "periodUnit": "d", "timeOfDay": ["08:00:00"] }),
                true,
            ),
        ] {
            let (timing, report) = timing_of(&times);
            assert_eq!(timing["repeat"], want, "{times}");
            assert_eq!(
                codes(&report).contains(&"medication.phase.unsupported"),
                reported,
                "{times}"
            );
        }
    }

    #[test]
    fn interval_width_is_a_bounds_duration_or_the_end_of_its_period() {
        let (timing, report) = timing_of(
            r#"<effectiveTime xsi:type="IVL_TS"><width value="10" unit="d"/></effectiveTime>"#,
        );
        assert_eq!(
            timing["repeat"]["boundsDuration"],
            json!({ "value": 10, "unit": "d", "system": "http://unitsofmeasure.org", "code": "d" })
        );
        assert!(!codes(&report).contains(&"interval.width.unsupported"));
        // Beside a start, the width gives the end.
        let (timing, report) = timing_of(
            r#"<effectiveTime xsi:type="IVL_TS"><low value="20240101"/><width value="10" unit="d"/></effectiveTime>"#,
        );
        assert_eq!(
            timing["repeat"],
            json!({ "boundsPeriod": { "start": "2024-01-01", "end": "2024-01-11" } })
        );
        assert!(!codes(&report).contains(&"interval.width.unsupported"));
    }

    #[test]
    fn a_reversed_interval_keeps_its_start() {
        let (timing, report) = timing_of(
            r#"<effectiveTime xsi:type="IVL_TS"><low value="20250101"/><high value="20240101"/></effectiveTime>"#,
        );
        assert_eq!(
            timing["repeat"],
            json!({ "boundsPeriod": { "start": "2025-01-01" } })
        );
        assert!(codes(&report).contains(&"interval.reversed"));
    }

    #[test]
    fn a_later_effective_time_of_the_same_kind_replaces_the_earlier_one() {
        let pivl =
            |period: &str| format!(r#"<effectiveTime xsi:type="PIVL_TS">{period}</effectiveTime>"#);
        let ivl = |low: &str| {
            format!(r#"<effectiveTime xsi:type="IVL_TS"><low value="{low}"/></effectiveTime>"#)
        };
        for (times, want) in [
            (
                pivl(r#"<period><low value="4" unit="h"/><high value="6" unit="h"/></period>"#)
                    + &pivl(r#"<period value="1" unit="d"/>"#),
                json!({ "repeat": { "period": 1, "periodUnit": "d" } }),
            ),
            (
                eivl(r#"<event code="HS"/><offset value="30" unit="min"/>"#)
                    + &eivl(r#"<event code="C"/>"#),
                json!({ "repeat": { "when": ["C"] } }),
            ),
            (
                ivl("20240101") + &ivl("20250101"),
                json!({ "repeat": { "boundsPeriod": { "start": "2025-01-01" } } }),
            ),
            (
                r#"<effectiveTime value="20240101"/><effectiveTime value="20250101"/>"#.to_owned(),
                json!({ "event": ["2025-01-01"] }),
            ),
        ] {
            let (timing, report) = timing_of(&times);
            assert_eq!(timing, want, "{times}");
            assert_eq!(
                messages(&report, "medication.timing.replaced").len(),
                1,
                "{times}"
            );
            assert!(
                !codes(&report).contains(&"medication.offset.unsupported"),
                "{times}"
            );
        }
    }

    #[test]
    #[cfg(feature = "arbitrary_precision")]
    fn exact_decimals_are_kept() {
        let body = format!(r#"<doseQuantity value="0.50" unit="mg"/>{DRUG}"#);
        let (out, _, _) = run(&document("EVN", "", &body));
        let dose = &out[0]["dosageInstruction"][0]["doseAndRate"][0]["doseQuantity"]["value"];
        assert_eq!(dose.to_string(), "0.50");
    }

    #[test]
    #[cfg(not(feature = "arbitrary_precision"))]
    fn decimal_doses_become_numbers() {
        let body = format!(r#"<doseQuantity value="0.50" unit="mg"/>{DRUG}"#);
        let (out, _, report) = run(&document("EVN", "", &body));
        let dose = &out[0]["dosageInstruction"][0]["doseAndRate"][0]["doseQuantity"]["value"];
        assert_eq!(dose.to_string(), "0.5");
        assert!(report
            .issues
            .iter()
            .any(|i| i.code == "decimal.precision.reduced"));
        assert!(!report.issues.iter().any(|i| i.code == "decimal.rounded"));
    }

    #[test]
    fn messages_never_contain_document_values() {
        let body = format!(
            r#"<statusCode code="SecretStatus"/><precondition><criterion/></precondition>
<effectiveTime xsi:type="PIVL_TS"><period value="1" unit="SecretUnit"/></effectiveTime>{DRUG}"#
        );
        let (_, _, report) = run(&document("EVN", "", &body));
        for issue in &report.issues {
            assert!(!issue.message.contains("Secret"), "{}", issue.message);
        }
    }

    const SUPPLY: &str = r#"<entryRelationship typeCode="REFR"><supply classCode="SPLY" moodCode="INT">
  <templateId root="2.16.840.1.113883.10.20.22.4.17"/>
  <id root="1.2.3" extension="SUP-1"/>
  <statusCode code="completed"/>
  <effectiveTime xsi:type="IVL_TS"><low value="20250101"/><high value="20251231"/></effectiveTime>
  <repeatNumber value="3"/>
  <quantity value="30" unit="1"/>
</supply></entryRelationship>"#;

    const DISPENSE: &str = r#"<entryRelationship typeCode="REFR"><supply classCode="SPLY" moodCode="EVN">
  <templateId root="2.16.840.1.113883.10.20.22.4.18"/>
  <id root="1.2.3" extension="DISP-1"/>
  <statusCode code="completed"/>
  <effectiveTime value="20250105"/>
  <quantity value="30" unit="1"/>
</supply></entryRelationship>"#;

    #[test]
    fn supply_order_becomes_dispense_request() {
        let (out, _, report) = run(&document("INT", "", &format!("{DRUG}{SUPPLY}")));
        let d = &out[0]["dispenseRequest"];
        assert_eq!(d["quantity"]["value"], 30);
        assert_eq!(d["numberOfRepeatsAllowed"], 3);
        assert_eq!(d["validityPeriod"]["start"], "2025-01-01");
        assert!(!codes(&report).contains(&"medication.supply.unsupported"));
    }

    #[test]
    fn dispense_becomes_a_resource_pointing_at_the_request() {
        let (out, extra, _) = run(&document("EVN", "", &format!("{DRUG}{DISPENSE}")));
        let d = extra
            .iter()
            .find(|r| r["resourceType"] == "MedicationDispense")
            .unwrap();
        assert_eq!(d["status"], "completed");
        assert_eq!(d["whenHandedOver"], "2025-01-05");
        assert_eq!(d["quantity"]["value"], 30);
        assert_eq!(
            d["medicationCodeableConcept"],
            out[0]["medicationCodeableConcept"]
        );
        assert!(d["authorizingPrescription"][0]["reference"]
            .as_str()
            .unwrap()
            .starts_with("urn:uuid:"));
    }

    #[test]
    fn a_dispense_whose_product_is_only_named_is_that_drug() {
        let dispense = DISPENSE.replace(
            "</supply>",
            r#"<product><manufacturedProduct><manufacturedMaterial>
  <name>Zestril 10 MG Oral Tablet</name>
</manufacturedMaterial></manufacturedProduct></product></supply>"#,
        );
        let (_, extra, _) = run(&document("EVN", "", &format!("{DRUG}{dispense}")));
        let d = extra
            .iter()
            .find(|r| r["resourceType"] == "MedicationDispense")
            .unwrap();
        assert_eq!(
            d["medicationCodeableConcept"],
            json!({ "text": "Zestril 10 MG Oral Tablet" })
        );
    }

    #[test]
    fn second_supply_order_is_dropped_and_reported() {
        let (out, _, report) = run(&document("INT", "", &format!("{DRUG}{SUPPLY}{SUPPLY}")));
        assert_eq!(out[0]["dispenseRequest"]["numberOfRepeatsAllowed"], 3);
        assert!(codes(&report).contains(&"medication.supply.multiple"));
    }

    #[test]
    fn discharge_medication_wrapper_gives_discharge_category() {
        let xml = r#"<ClinicalDocument xmlns="urn:hl7-org:v3" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<component><structuredBody><component><section><entry><act classCode="ACT" moodCode="EVN">
<templateId root="2.16.840.1.113883.10.20.22.4.35"/>
<entryRelationship typeCode="SUBJ"><substanceAdministration classCode="SBADM" moodCode="EVN">
<templateId root="2.16.840.1.113883.10.20.22.4.16"/><statusCode code="active"/>
<consumable><manufacturedProduct><manufacturedMaterial><code code="314076" codeSystem="2.16.840.1.113883.6.88"/></manufacturedMaterial></manufacturedProduct></consumable>
</substanceAdministration></entryRelationship></act></entry></section></component></structuredBody></component></ClinicalDocument>"#;
        let (out, _, _) = run(xml);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["category"][0]["coding"][0]["code"], "discharge");
    }

    #[test]
    fn planned_immunization_becomes_a_medication_request() {
        let xml = r#"<ClinicalDocument xmlns="urn:hl7-org:v3" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<component><structuredBody><component><section><entry><substanceAdministration classCode="SBADM" moodCode="INT">
<templateId root="2.16.840.1.113883.10.20.22.4.120"/><statusCode code="active"/>
<effectiveTime value="20251101"/>
<consumable><manufacturedProduct><manufacturedMaterial><code code="140" codeSystem="2.16.840.1.113883.12.292"/></manufacturedMaterial></manufacturedProduct></consumable>
</substanceAdministration></entry></section></component></structuredBody></component></ClinicalDocument>"#;
        let (out, _, _) = run(xml);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["resourceType"], "MedicationRequest");
        assert_eq!(out[0]["intent"], "order");
        assert_eq!(
            out[0]["medicationCodeableConcept"]["coding"][0]["system"],
            "http://hl7.org/fhir/sid/cvx"
        );
    }
}

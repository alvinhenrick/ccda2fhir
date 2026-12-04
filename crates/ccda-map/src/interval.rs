//! HL7 `IVL_TS` intervals to FHIR: the start and end of an interval, an end the document gives
//! only by its `width` (or around its `center`), and FHIR's rule (per-1) that a `Period` does not
//! end before it starts, which FHIRPath must be able to tell (ADR 0079).

use ccda_model::{Quantity, Time, TimePoint};
use serde_json::{json, Map, Value};

use crate::{map_datetime, Report};

const WIDTH: &str = "interval.width.unsupported";
const CENTER: &str = "interval.center.unsupported";
const PRECISION: &str = "interval.precision.reduced";
const VALUE: &str = "interval.value.unsupported";

/// Fourteen hours in seconds: FHIR's offsets run from -14:00 to +14:00.
const MAX_OFFSET: i64 = 50_400;

/// Ten thousand years in days: no shift this long ends on a FHIR date.
const MAX_DAYS: i64 = 3_652_425;

/// Seconds in a UCUM time unit of fixed length. A month or year has none: UCUM's are averages.
pub(crate) fn seconds_in(unit: &str) -> Option<u128> {
    Some(match unit {
        "s" => 1,
        "min" => 60,
        "h" => 3_600,
        "d" => 86_400,
        "wk" => 604_800,
        _ => return None,
    })
}

/// A non-negative decimal as digits over a power of ten, for exact arithmetic: `1.50` is
/// `(15, 1)`. `None` if `text` is not one, or has too many digits.
pub(crate) fn exact_decimal(text: &str) -> Option<(u128, u32)> {
    crate::decimal(text).filter(|_| !text.contains('-'))?;
    let text = text.strip_prefix('+').unwrap_or(text);
    let (int, frac) = text.split_once('.').unwrap_or((text, ""));
    let frac = frac.trim_end_matches('0');
    Some((
        format!("{int}{frac}").parse().ok()?,
        u32::try_from(frac.len()).ok()?,
    ))
}

/// True if FHIR `dateTime` `start` is after `end`, which a `Period` does not allow (per-1). Two
/// values with a time are instants and compare in UTC. Otherwise they compare as written, year,
/// month and day, to the precision both have: equal there is not after.
pub(crate) fn is_after(start: &str, end: &str) -> bool {
    match (instant(start), instant(end)) {
        (Some(start), Some(end)) => start > end,
        _ => {
            let n = start.len().min(end.len()).min(10);
            start.get(..n) > end.get(..n)
        }
    }
}

/// `end`, unless the interval ends before `start` (FHIR per-1). A reversed interval keeps its
/// start, and its end is omitted and reported: which of the two is wrong is not known.
pub(crate) fn ordered_end(
    start: Option<&str>,
    end: Option<String>,
    report: &mut Report,
) -> Option<String> {
    match (start, end) {
        (Some(start), Some(end)) if is_after(start, &end) => {
            report.warn(
                "interval.reversed",
                "an interval ends before it starts, which FHIR does not allow; its end was omitted",
            );
            None
        }
        (_, end) => end,
    }
}

/// A FHIR `Period` from its ends, with the end ordered after the start (per-1). Ends that
/// FHIRPath cannot order are cut to one precision and reported. `None` when it has neither.
pub(crate) fn period(
    start: Option<String>,
    end: Option<String>,
    report: &mut Report,
) -> Option<Value> {
    let end = ordered_end(start.as_deref(), end, report);
    let (start, end) = match (start, end) {
        (Some(mut start), Some(mut end)) if !comparable(&start, &end) => {
            report.warn(
                PRECISION,
                "an interval's start and end are written to different precisions, which FHIR cannot order; the more precise one was cut to the other's precision",
            );
            let n = precision(&start).min(precision(&end));
            start.truncate(n);
            end.truncate(n);
            (Some(start), Some(end))
        }
        pair => pair,
    };
    let mut period = Map::new();
    for (key, value) in [("start", start), ("end", end)] {
        if let Some(value) = value {
            period.insert(key.into(), json!(value));
        }
    }
    (!period.is_empty()).then_some(Value::Object(period))
}

/// `time` as a FHIR `Period`, for an element that is one even when the document gives one time:
/// the [`period`] of its [`period_ends`].
pub(crate) fn as_period(
    time: &Time,
    convert: fn(&str, &mut Report) -> Option<String>,
    report: &mut Report,
) -> Option<Value> {
    let (start, end) = period_ends(time, convert, report);
    period(start, end, report)
}

/// The ends of `time` for an element that is a `Period` even when the document gives one time: a
/// `value` alone is both ends, converted (and reported) once. Otherwise [`ends_from_value`].
pub(crate) fn period_ends(
    time: &Time,
    convert: fn(&str, &mut Report) -> Option<String>,
    report: &mut Report,
) -> (Option<String>, Option<String>) {
    match time.value.as_deref().filter(|_| !has_parts(time)) {
        Some(v) => {
            let d = convert(v, report);
            (d.clone(), d)
        }
        None => ends_from_value(time, convert, report),
    }
}

/// The one time of `time` for an element that holds a point or a period, when it has one: its
/// `value`, which the IG makes the point whenever it is populated, else a lone `center`. A `high`,
/// `width`, `center` or different `low` beside the value is reported, since the element then has
/// no place for it. `None` leaves the interval to [`ends`].
pub(crate) fn point_value<'a>(time: &'a Time, report: &mut Report) -> Option<&'a str> {
    let part = |p: &'a Option<TimePoint>| p.as_ref().and_then(|p| p.value.as_deref());
    match time.value.as_deref() {
        Some(value) => {
            if part(&time.high).is_some()
                || part(&time.center).is_some()
                || time.width.as_ref().is_some_and(|w| w.value.is_some())
                || part(&time.low).is_some_and(|low| low != value)
            {
                report.warn(
                    "interval.end.unsupported",
                    "an interval's start, end, width or center beside its value was omitted; this element holds the value as one time",
                );
            }
            Some(value)
        }
        None if is_lone_center(time) => part(&time.center),
        None => None,
    }
}

/// `time` for an element that holds one time or a `Period` (`occurrence[x]`, say): the choice's
/// suffix and value. A [`point_value`] is a `DateTime`, anything else a [`period`] of its
/// [`ends`].
pub(crate) fn time_or_period(time: &Time, report: &mut Report) -> Option<(&'static str, Value)> {
    match point_value(time, report) {
        Some(v) => map_datetime(v, report).map(|d| ("DateTime", json!(d))),
        None => {
            let (start, end) = ends(time, map_datetime, report);
            period(start, end, report).map(|p| ("Period", p))
        }
    }
}

/// True if `time` places anything: a `value`, or a `low`, `high`, `center` or `width` with one.
pub(crate) fn has_time(time: &Time) -> bool {
    time.value.is_some() || has_parts(time)
}

/// True if `time` has a `low`, `high`, `center` or `width` with a value.
pub(crate) fn has_parts(time: &Time) -> bool {
    [&time.low, &time.high, &time.center]
        .into_iter()
        .any(|p| p.as_ref().is_some_and(|p| p.value.is_some()))
        || time.width.as_ref().is_some_and(|w| w.value.is_some())
}

/// Reports `time`, when a party took part, for a participation that FHIR records with no time
/// (a `Procedure.performer`, say).
pub(crate) fn omit_participation_time(time: Option<&Time>, report: &mut Report) {
    if time.is_some_and(has_time) {
        report.warn(
            "participant.time.unsupported",
            "the time a party took part was omitted; FHIR has no place for it on this participation",
        );
    }
}

/// True if `time` has a `center` and nothing else that places it: a point inside the interval.
fn is_lone_center(time: &Time) -> bool {
    time.center.is_some() && time.low.is_none() && time.high.is_none() && time.width.is_none()
}

/// True if `time` has a `width` and nothing that places it: a duration, for an element that can
/// hold one.
pub(crate) fn is_lone_width(time: &Time) -> bool {
    time.width.is_some() && time.low.is_none() && time.high.is_none() && time.center.is_none()
}

/// The one time of `time`, unconverted, for an element that holds one: its `low`, else its
/// `value`, else its `center`. A `high`, `width` or `center` beyond the time it gives is reported,
/// since the element has no place for it, and so is a `value` beside a different `low`.
pub(crate) fn point_of<'a>(time: &'a Time, report: &mut Report) -> Option<&'a str> {
    let value = |p: &'a Option<TimePoint>| p.as_ref().and_then(|p| p.value.as_deref());
    let low = value(&time.low);
    let first = low.or(time.value.as_deref());
    let point = first.or(value(&time.center));
    if point.is_some()
        && (value(&time.high).is_some()
            || time.width.as_ref().is_some_and(|w| w.value.is_some())
            || (first.is_some() && value(&time.center).is_some()))
    {
        report.warn(
            "interval.end.unsupported",
            "an interval's end, width or center was omitted; this element holds one time, its start (or center)",
        );
    }
    if low.is_some() && time.value.is_some() && low != time.value.as_deref() {
        report.warn(
            VALUE,
            "an interval's value beside a different start was omitted; this element holds one time, its start",
        );
    }
    point
}

/// [`ends`], with the `value` as the start when there is no `low`: senders write a value beside
/// a `high` or `width` for the interval from it. A value beside a different `low` has no place
/// and is reported.
pub(crate) fn ends_from_value(
    time: &Time,
    convert: fn(&str, &mut Report) -> Option<String>,
    report: &mut Report,
) -> (Option<String>, Option<String>) {
    let low = time.low.as_ref().and_then(|l| l.value.as_deref());
    match (time.value.as_deref(), low) {
        (Some(v), None) => {
            let low = TimePoint {
                value: Some(v.to_owned()),
                ..TimePoint::default()
            };
            let time = Time {
                low: Some(low),
                ..time.clone()
            };
            ends(&time, convert, report)
        }
        (Some(v), Some(low)) => {
            if v != low {
                report.warn(
                    VALUE,
                    "an interval's value beside a different start was omitted; this element holds a start and end",
                );
            }
            ends(time, convert, report)
        }
        (None, _) => ends(time, convert, report),
    }
}

/// The start and end of `time`, each converted by `convert` (`map_datetime`, or a conversion to a
/// date): its `low` and `high`, an end it lacks from the other and its `width` (HL7 defines the
/// width as high minus low), or both from its `center` and width. A width or center that places no
/// end, or a width that does not match both ends, is reported. A caller whose element holds a
/// point or a duration places a lone center or width itself, before calling this. The `value` is
/// not read: [`ends_from_value`] reads it as the start. The ends are not ordered: a `Period`
/// orders them with [`period`].
pub(crate) fn ends(
    time: &Time,
    convert: fn(&str, &mut Report) -> Option<String>,
    report: &mut Report,
) -> (Option<String>, Option<String>) {
    let mut start = point(time.low.as_ref(), convert, report);
    let mut end = point(time.high.as_ref(), convert, report);
    let mut center = None;
    if time.low.is_some() || time.high.is_some() {
        if time.center.as_ref().is_some_and(|c| c.value.is_some()) {
            report.warn(
                CENTER,
                "an interval center beside its start or end was omitted",
            );
        }
    } else {
        center = point(time.center.as_ref(), convert, report);
    }
    // A width with no value says nothing.
    if let Some(width) = time.width.as_ref().filter(|w| w.value.is_some()) {
        let width = span(width);
        let placed = match (&start, &end, &center) {
            (Some(s), None, _) => {
                end = width.and_then(|w| shift(s, w, true));
                end.is_some()
            }
            (None, Some(e), _) => {
                start = width.and_then(|w| shift(e, w, false));
                start.is_some()
            }
            (Some(s), Some(e), _) => {
                if !width
                    .and_then(|w| shift(s, w, true))
                    .is_some_and(|computed| !is_after(&computed, e) && !is_after(e, &computed))
                {
                    report.warn(
                        WIDTH,
                        "an interval width that its start and end do not bear out was omitted",
                    );
                }
                true
            }
            (None, None, Some(c)) => {
                let half = width.and_then(|(n, d)| Some((n, d.checked_mul(2)?)));
                if let Some((s, e)) =
                    half.and_then(|h| Some((shift(c, h, false)?, shift(c, h, true)?)))
                {
                    (start, end, center) = (Some(s), Some(e), None);
                }
                center.is_none()
            }
            (None, None, None) => false,
        };
        if !placed {
            report.warn(
                WIDTH,
                "an interval width places no end FHIR can hold and was omitted; it needs a start, end or center, and a whole number of seconds (of days, beside a date) in s, min, h, d or wk",
            );
        }
    }
    if center.is_some() {
        report.warn(
            CENTER,
            "an interval center was omitted; this element holds a start and end, not a midpoint",
        );
    }
    (start, end)
}

fn point(
    point: Option<&TimePoint>,
    convert: fn(&str, &mut Report) -> Option<String>,
    report: &mut Report,
) -> Option<String> {
    point
        .and_then(|p| p.value.as_deref())
        .and_then(|v| convert(v, report))
}

/// A width as exact seconds: a numerator and a denominator.
fn span(width: &Quantity) -> Option<(u128, u128)> {
    let (digits, places) = exact_decimal(width.value.as_deref()?)?;
    Some((
        digits.checked_mul(seconds_in(width.unit.as_deref()?)?)?,
        10u128.checked_pow(places)?,
    ))
}

/// `value` moved later (or earlier) by `num / den` seconds, kept at its precision: a value with a
/// time moves by whole seconds, a full date by whole days, and a year or month not at all.
fn shift(value: &str, (num, den): (u128, u128), later: bool) -> Option<String> {
    let (date, clock) = match value.split_once('T') {
        Some((date, clock)) => (date, Some(clock)),
        None => (value, None),
    };
    let per = if clock.is_some() {
        den
    } else {
        den.checked_mul(86_400)?
    };
    if num % per != 0 {
        return None;
    }
    let step = i64::try_from(num / per).ok()?;
    let step = if later { step } else { -step };
    let day = days(date)?;
    let Some(clock) = clock else {
        return (step.abs() <= MAX_DAYS)
            .then(|| civil(day + step))
            .flatten();
    };
    let (hms, zone) = clock.split_at(clock.find(['+', '-'])?);
    let (whole, fraction) = hms.split_at(hms.find('.').unwrap_or(hms.len()));
    let mut parts = whole.split(':').map(str::parse::<i64>);
    let (Some(Ok(h)), Some(Ok(m)), Some(Ok(s)), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    if step.abs() > MAX_DAYS * 86_400 {
        return None;
    }
    let total = day * 86_400 + h * 3_600 + m * 60 + s + step;
    let second = total.rem_euclid(86_400);
    Some(format!(
        "{}T{:02}:{:02}:{:02}{fraction}{zone}",
        civil(total.div_euclid(86_400))?,
        second / 3_600,
        second % 3_600 / 60,
        second % 60
    ))
}

/// How far a FHIR `dateTime` is written: the length of a date (`YYYY`, `YYYY-MM` or
/// `YYYY-MM-DD`), or `usize::MAX` for a time. FHIRPath counts seconds and their fraction as one
/// precision, and every time the converter writes has seconds.
fn precision(value: &str) -> usize {
    if value.contains('T') {
        usize::MAX
    } else {
        value.len()
    }
}

/// True if FHIRPath can order the ends of a `Period` that does not end before it starts. It
/// compares two values a precision at a time from the year, and is empty when one runs out of
/// precision before they differ (N1 6.2). A date has no offset to compare a time in, and FHIRPath
/// leaves the offset to the evaluator (N1 6.1.1), so beside a date a time counts as each date it
/// falls on in an offset from -14:00 to +14:00.
fn comparable(start: &str, end: &str) -> bool {
    if precision(start) == precision(end) {
        return true;
    }
    let n = precision(start).min(precision(end));
    // The earliest and latest date of a time, or a date itself.
    let dates = |value: &str| match instant(value) {
        Some((seconds, _)) => {
            [-MAX_OFFSET, MAX_OFFSET].map(|shift| civil((seconds + shift).div_euclid(86_400)))
        }
        None => [Some(value.to_owned()), Some(value.to_owned())],
    };
    let ([_, latest], [earliest, _]) = (dates(start), dates(end));
    latest
        .zip(earliest)
        .is_some_and(|(start, end)| start.get(..n) < end.get(..n))
}

/// The UTC instant of a FHIR `dateTime` with a time, for comparison: seconds, then the fraction's
/// digits (which compare as text once trailing zeros are gone).
fn instant(value: &str) -> Option<(i64, &str)> {
    let (date, clock) = value.split_once('T')?;
    let (hms, zone) = clock.split_at(clock.find(['+', '-'])?);
    let (whole, fraction) = hms.split_once('.').unwrap_or((hms, ""));
    let field = |s: &str, range: std::ops::Range<usize>| s.get(range)?.parse::<i64>().ok();
    let offset = field(zone, 1..3)? * 3_600 + field(zone, 4..6)? * 60;
    let offset = if zone.starts_with('-') {
        -offset
    } else {
        offset
    };
    Some((
        days(date)? * 86_400
            + field(whole, 0..2)? * 3_600
            + field(whole, 3..5)? * 60
            + field(whole, 6..8)?
            - offset,
        fraction.trim_end_matches('0'),
    ))
}

/// Days from 1970-01-01 to a full FHIR date (`YYYY-MM-DD`), by Hinnant's civil-days method.
fn days(date: &str) -> Option<i64> {
    if date.len() != 10 {
        return None;
    }
    let field = |range: std::ops::Range<usize>| date.get(range)?.parse::<i64>().ok();
    let (y, m, d) = (field(0..4)?, field(5..7)?, field(8..10)?);
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    Some(era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468)
}

/// The FHIR date (`YYYY-MM-DD`) `z` days after 1970-01-01, if its year is one FHIR allows.
fn civil(z: i64) -> Option<String> {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (1..=9_999)
        .contains(&y)
        .then(|| format!("{y:04}-{m:02}-{d:02}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instants_compare_in_utc_and_dates_as_written() {
        for (start, end, after) in [
            ("2024-01-02", "2024-01-01", true),
            ("2024-01-01", "2024-01-01", false),
            ("2024-02", "2024-01-15", true),
            ("2024", "2024-06-30", false),
            ("2024-06", "2024", false),
            ("2025", "2024-12-31", true),
            // 04:00 and 01:00 UTC.
            (
                "2024-01-01T23:00:00-05:00",
                "2024-01-02T01:00:00+00:00",
                true,
            ),
            (
                "2024-01-02T01:00:00+00:00",
                "2024-01-01T23:00:00-05:00",
                false,
            ),
            (
                "2024-01-01T10:00:00.5-05:00",
                "2024-01-01T10:00:00.45-05:00",
                true,
            ),
            (
                "2024-01-01T10:00:00.50-05:00",
                "2024-01-01T10:00:00.5-05:00",
                false,
            ),
            (
                "2024-01-01T10:00:00-05:00",
                "2024-01-01T15:00:00+00:00",
                false,
            ),
            // A date against an instant: the instant's date as written.
            ("2024-01-02", "2024-01-01T23:00:00-05:00", true),
            ("2024-01-01", "2024-01-01T08:00:00-05:00", false),
        ] {
            assert_eq!(is_after(start, end), after, "{start} {end}");
        }
    }

    fn ivl(xml: &str) -> Time {
        let doc = format!(
            r#"<ClinicalDocument xmlns="urn:hl7-org:v3"><component><structuredBody><component><section><entry><observation classCode="OBS" moodCode="EVN"><effectiveTime>{xml}</effectiveTime></observation></entry></section></component></structuredBody></component></ClinicalDocument>"#
        );
        let doc = ccda_model::parse(doc.as_bytes()).unwrap();
        doc.all_sections()[0].entries[0]
            .statement
            .effective_time
            .clone()
            .unwrap()
    }

    #[test]
    fn a_value_beside_the_parts_is_the_start_unless_a_low_is_given() {
        let at = |v: &str| {
            Some(TimePoint {
                value: Some(v.into()),
                ..TimePoint::default()
            })
        };
        let value = Time {
            value: Some("20240101".into()),
            ..Time::default()
        };
        let mut report = Report::default();
        let both = |d: &str| (Some(d.to_owned()), Some(d.to_owned()));
        assert_eq!(
            period_ends(&value, map_datetime, &mut report),
            both("2024-01-01")
        );
        let with_high = Time {
            high: at("20240105"),
            ..value.clone()
        };
        assert_eq!(
            ends_from_value(&with_high, map_datetime, &mut report),
            (Some("2024-01-01".into()), Some("2024-01-05".into()))
        );
        assert!(report.issues.is_empty());
        let with_low = Time {
            low: at("20240102"),
            ..with_high
        };
        assert_eq!(
            ends_from_value(&with_low, map_datetime, &mut report),
            (Some("2024-01-02".into()), Some("2024-01-05".into()))
        );
        assert_eq!(point_of(&with_low, &mut report), Some("20240102"));
        let codes: Vec<_> = report.issues.iter().map(|i| i.code).collect();
        assert_eq!(codes, [VALUE, "interval.end.unsupported", VALUE]);
    }

    #[test]
    fn width_gives_the_missing_end() {
        for (xml, want, reported) in [
            (
                r#"<low value="20240101"/><width value="10" unit="d"/>"#,
                (Some("2024-01-01"), Some("2024-01-11")),
                false,
            ),
            (
                r#"<low value="20240225"/><width value="1" unit="wk"/>"#,
                (Some("2024-02-25"), Some("2024-03-03")),
                false,
            ),
            (
                r#"<high value="20240301"/><width value="1" unit="d"/>"#,
                (Some("2024-02-29"), Some("2024-03-01")),
                false,
            ),
            (
                r#"<low value="202312312330-0500"/><width value="45" unit="min"/>"#,
                (
                    Some("2023-12-31T23:30:00-05:00"),
                    Some("2024-01-01T00:15:00-05:00"),
                ),
                false,
            ),
            (
                r#"<low value="20240101083000.25+0100"/><width value="1.5" unit="h"/>"#,
                (
                    Some("2024-01-01T08:30:00.25+01:00"),
                    Some("2024-01-01T10:00:00.25+01:00"),
                ),
                false,
            ),
            (
                r#"<center value="20240110"/><width value="4" unit="d"/>"#,
                (Some("2024-01-08"), Some("2024-01-12")),
                false,
            ),
            (
                r#"<low value="20240101"/><high value="20240111"/><width value="10" unit="d"/>"#,
                (Some("2024-01-01"), Some("2024-01-11")),
                false,
            ),
            // A date moves by whole days only, a month or year has no fixed length, and the
            // width must be a non-negative number.
            (
                r#"<low value="20240101"/><width value="12" unit="h"/>"#,
                (Some("2024-01-01"), None),
                true,
            ),
            (
                r#"<low value="202401"/><width value="1" unit="d"/>"#,
                (Some("2024-01"), None),
                true,
            ),
            (
                r#"<low value="20240101"/><width value="1" unit="mo"/>"#,
                (Some("2024-01-01"), None),
                true,
            ),
            (
                r#"<low value="20240101"/><width value="-1" unit="d"/>"#,
                (Some("2024-01-01"), None),
                true,
            ),
            (
                r#"<low value="20240101"/><width value="99999999" unit="wk"/>"#,
                (Some("2024-01-01"), None),
                true,
            ),
            (
                r#"<center value="20240110"/><width value="3" unit="d"/>"#,
                (None, None),
                true,
            ),
            (
                r#"<low value="20240101"/><high value="20240105"/><width value="10" unit="d"/>"#,
                (Some("2024-01-01"), Some("2024-01-05")),
                true,
            ),
            (r#"<width value="10" unit="d"/>"#, (None, None), true),
            (
                r#"<low value="20240101"/><width nullFlavor="UNK"/>"#,
                (Some("2024-01-01"), None),
                false,
            ),
        ] {
            let mut report = Report::default();
            let (start, end) = ends(&ivl(xml), map_datetime, &mut report);
            assert_eq!((start.as_deref(), end.as_deref()), want, "{xml}");
            assert_eq!(
                report.issues.iter().any(|i| i.code == WIDTH),
                reported,
                "{xml}"
            );
        }
    }

    #[test]
    fn a_center_that_places_no_ends_is_reported() {
        for xml in [
            r#"<center value="20240110"/>"#,
            r#"<low value="20240101"/><center value="20240110"/>"#,
        ] {
            let mut report = Report::default();
            ends(&ivl(xml), map_datetime, &mut report);
            assert!(report.issues.iter().any(|i| i.code == CENTER), "{xml}");
        }
        assert!(is_lone_center(&ivl(r#"<center value="20240110"/>"#)));
        assert!(!is_lone_center(&ivl(
            r#"<center value="20240110"/><width value="4" unit="d"/>"#
        )));
    }

    #[test]
    fn a_reversed_period_keeps_its_start() {
        let mut report = Report::default();
        assert_eq!(
            period(
                Some("2024-02-01".into()),
                Some("2024-01-01".into()),
                &mut report
            ),
            Some(json!({ "start": "2024-02-01" }))
        );
        assert_eq!(
            period(
                Some("2024-01-01".into()),
                Some("2024-02-01".into()),
                &mut report
            ),
            Some(json!({ "start": "2024-01-01", "end": "2024-02-01" }))
        );
        assert_eq!(period(None, None, &mut report), None);
        let codes: Vec<_> = report.issues.iter().map(|i| i.code).collect();
        assert_eq!(codes, ["interval.reversed"]);
    }

    #[test]
    fn period_ends_fhirpath_cannot_order_share_one_precision() {
        for (start, end, want) in [
            ("2024", "2024-06", ("2024", "2024")),
            ("2024-06-15", "2024", ("2024", "2024")),
            (
                "2024-06-01",
                "2024-06-01T10:00:00-05:00",
                ("2024-06-01", "2024-06-01"),
            ),
            // 04:00 UTC on the 2nd: a date in UTC after the end.
            (
                "2024-06-01T23:00:00-05:00",
                "2024-06-01",
                ("2024-06-01", "2024-06-01"),
            ),
            // 20:00 UTC on the 1st, the start's date in UTC.
            (
                "2024-06-01",
                "2024-06-02T01:00:00+05:00",
                ("2024-06-01", "2024-06-02"),
            ),
        ] {
            let mut report = Report::default();
            assert_eq!(
                period(Some(start.into()), Some(end.into()), &mut report),
                Some(json!({ "start": want.0, "end": want.1 })),
                "{start} {end}"
            );
            let codes: Vec<_> = report.issues.iter().map(|i| i.code).collect();
            assert_eq!(codes, ["interval.precision.reduced"], "{start} {end}");
        }
        // Ends that differ at the precision both have are ordered, in every offset.
        for (start, end) in [
            ("2023", "2024-06"),
            ("2024-05", "2024-06-01"),
            ("2024-06-01T10:00:00-05:00", "2024-06-05"),
            ("2024-06-01", "2024-06-03T01:00:00+05:00"),
            ("2024-06-01T10:00:00-05:00", "2024-06-01T10:00:00.5-05:00"),
        ] {
            let mut report = Report::default();
            assert_eq!(
                period(Some(start.into()), Some(end.into()), &mut report),
                Some(json!({ "start": start, "end": end })),
                "{start} {end}"
            );
            assert!(report.issues.is_empty(), "{start} {end}");
        }
    }
}

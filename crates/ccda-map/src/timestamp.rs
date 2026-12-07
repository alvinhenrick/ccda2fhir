//! HL7 v3 timestamps (`TS`) to FHIR `date` and `dateTime`.
//!
//! The grammar is `YYYY[MM[DD[HH[MM[SS[.S+]]]]]][+/-ZZ[zz]]`. Rules follow the IG's "CDA <-> FHIR
//! Time/Dates" guidance: keep the precision the source has, preserve the offset, and never invent
//! one.
//!
//! A value written in another standard form that can be read only one way is read as the `TS` it
//! stands for, under the same rules. [`hl7_ts_to_fhir_datetime`] lists the forms, and ADR 0073
//! has the reasons.

use crate::Report;

/// What was lost or assumed while converting a timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loss {
    /// The value had a time but no offset. FHIR requires an offset once a time is present, so the
    /// time was dropped and only the date was kept. (The IG lists this as one valid approach.)
    TimeDroppedNoOffset,
    /// The value had no seconds (or no minutes). FHIR R4 `dateTime` requires `hh:mm:ss`, so the
    /// missing parts were filled with zeros.
    PrecisionExtended,
}

/// A successfully converted timestamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Converted {
    /// The FHIR `dateTime` string.
    pub value: String,
    /// Set when the conversion was lossy or assumed something.
    pub loss: Option<Loss>,
}

/// The value is not a valid HL7 timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidTimestamp;

/// RFC 5322's month names, which match in any case, with their numbers.
const MONTHS: [(&str, &str); 12] = [
    ("Jan", "01"),
    ("Feb", "02"),
    ("Mar", "03"),
    ("Apr", "04"),
    ("May", "05"),
    ("Jun", "06"),
    ("Jul", "07"),
    ("Aug", "08"),
    ("Sep", "09"),
    ("Oct", "10"),
    ("Nov", "11"),
    ("Dec", "12"),
];

/// RFC 5322's day names, from Sunday.
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// A one-digit day, which RFC 5322 allows, as `TS` writes it, by its digit.
const ONE_DIGIT_DAYS: [&str; 10] = ["00", "01", "02", "03", "04", "05", "06", "07", "08", "09"];

/// The pieces of a timestamp. All slices are ASCII digits.
#[derive(Default)]
struct Parts<'a> {
    year: &'a str,
    month: Option<&'a str>,
    day: Option<&'a str>,
    hour: Option<&'a str>,
    minute: Option<&'a str>,
    second: Option<&'a str>,
    fraction: Option<&'a str>,
    /// Sign, hours, minutes of the offset.
    offset: Option<(char, &'a str, &'a str)>,
    /// The value was not written as an HL7 `TS`.
    normalized: bool,
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// `s`, if it is `len` ASCII digits.
fn digits(s: &str, len: usize) -> Option<&str> {
    (s.len() == len && all_digits(s)).then_some(s)
}

fn num(s: &str) -> u32 {
    s.parse().unwrap_or(u32::MAX)
}

fn is_leap(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        _ => 28,
    }
}

fn parse(value: &str) -> Option<Parts<'_>> {
    let text = value.trim();
    let mut p = basic(text)
        .or_else(|| extended(text))
        .or_else(|| rfc5322(text))?;
    p.normalized |= text.len() != value.len();

    let y = num(p.year);
    if let Some(m) = p.month {
        if !(1..=12).contains(&num(m)) {
            return None;
        }
    }
    if let (Some(m), Some(d)) = (p.month, p.day) {
        if !(1..=days_in_month(y, num(m))).contains(&num(d)) {
            return None;
        }
    }
    if p.hour.is_some_and(|h| num(h) > 23)
        || p.minute.is_some_and(|m| num(m) > 59)
        || p.second.is_some_and(|s| num(s) > 60)
    {
        return None;
    }
    Some(p)
}

/// HL7 `TS`, and ISO 8601's basic format: a `T`, `t` or space before the time, a comma before the
/// fraction, and one space before the offset.
fn basic(text: &str) -> Option<Parts<'_>> {
    let (main, offset_text) = text.split_at(text.find(['+', '-', 'Z', 'z']).unwrap_or(text.len()));
    let main = main.strip_suffix(' ').unwrap_or(main);
    let (main, fraction) = match main.split_once(['.', ',']) {
        Some((m, f)) => (m, Some(f)),
        None => (main, None),
    };
    let (date, time) = match main.split_once(['T', 't', ' ']) {
        Some((date, time)) if date.len() == 8 && !time.is_empty() => (date, time),
        Some(_) => return None,
        None => main.split_at_checked(8).unwrap_or((main, "")),
    };
    if !all_digits(date)
        || !matches!(date.len(), 4 | 6 | 8)
        || !(time.is_empty() || (all_digits(time) && matches!(time.len(), 2 | 4 | 6)))
    {
        return None;
    }
    // A fraction only makes sense after seconds.
    if fraction.is_some_and(|f| time.len() != 6 || !all_digits(f)) {
        return None;
    }
    Some(Parts {
        year: date.get(0..4)?,
        month: date.get(4..6),
        day: date.get(6..8),
        hour: time.get(0..2),
        minute: time.get(2..4),
        second: time.get(4..6),
        fraction,
        offset: offset(offset_text)?,
        normalized: text.contains(['T', 't', ' ', ',', ':', 'Z', 'z']),
    })
}

/// ISO 8601's extended format, which RFC 3339 profiles: `YYYY-MM-DD`, then a `T`, `t` or space
/// and a time, then an offset, which may follow one space. A date alone may carry an offset, as XML
/// Schema's `date` allows.
fn extended(text: &str) -> Option<Parts<'_>> {
    let (date, rest) = text.split_at_checked(10)?;
    let mut fields = date.split('-');
    let date = Parts {
        year: digits(fields.next()?, 4)?,
        month: Some(digits(fields.next()?, 2)?),
        day: Some(digits(fields.next()?, 2)?),
        normalized: true,
        ..Parts::default()
    };
    let (p, offset_text) = match rest.strip_prefix(['T', 't', ' ']) {
        Some(rest) => {
            let (time, offset_text) = match rest.split_once(' ') {
                Some(split) => split,
                None => rest.split_at(rest.find(['+', '-', 'Z', 'z']).unwrap_or(rest.len())),
            };
            (clock(time, date)?, offset_text)
        }
        None => (date, rest),
    };
    Some(Parts {
        offset: offset(offset_text)?,
        ..p
    })
}

/// RFC 5322's date and time (`Tue, 05 Mar 2024 10:15:00 +0000`), or its date alone. The obsolete
/// US zone names are not read: a sender may write `EST` for a time in summer.
fn rfc5322(text: &str) -> Option<Parts<'_>> {
    let mut words = text.split_ascii_whitespace().peekable();
    let weekday = words
        .next_if(|w| w.ends_with(','))
        .and_then(|w| w.strip_suffix(','));
    let (day, month, year) = (words.next()?, words.next()?, words.next()?);
    let (index, &(_, month)) = MONTHS
        .iter()
        .enumerate()
        .find(|(_, (name, _))| name.eq_ignore_ascii_case(month))?;
    let day = match day.len() {
        1 => ONE_DIGIT_DAYS.get(num(day) as usize).copied()?,
        _ => digits(day, 2)?,
    };
    let date = Parts {
        year: digits(year, 4)?,
        month: Some(month),
        day: Some(day),
        normalized: true,
        ..Parts::default()
    };
    let p = match words.next() {
        Some(time) => Parts {
            offset: offset(words.next().unwrap_or(""))?,
            ..clock(time, date)?
        },
        None => date,
    };
    let weekday_matches = weekday.is_none_or(|w| {
        weekday_of(num(p.year), index, num(day)).is_some_and(|name| name.eq_ignore_ascii_case(w))
    });
    (words.next().is_none() && weekday_matches).then_some(p)
}

/// `HH`, `HH:MM` or `HH:MM:SS`, with `.` or `,` before a fraction of the seconds, on `date`.
fn clock<'a>(text: &'a str, date: Parts<'a>) -> Option<Parts<'a>> {
    let (hms, fraction) = match text.split_once(['.', ',']) {
        Some((hms, f)) => (hms, Some(f)),
        None => (text, None),
    };
    let fields: Vec<&str> = hms
        .split(':')
        .map(|f| digits(f, 2))
        .collect::<Option<_>>()?;
    let (hour, minute, second) = match fields[..] {
        [h] => (h, None, None),
        [h, m] => (h, Some(m), None),
        [h, m, s] => (h, Some(m), Some(s)),
        _ => return None,
    };
    if fraction.is_some_and(|f| second.is_none() || !all_digits(f)) {
        return None;
    }
    Some(Parts {
        hour: Some(hour),
        minute,
        second,
        fraction,
        ..date
    })
}

/// An offset: `Z`, `UT`, `UTC` or `GMT` for UTC, or a sign and `HH`, `HHMM` or `HH:MM`.
/// `Some(None)` if `text` is empty.
fn offset(text: &str) -> Option<Option<(char, &str, &str)>> {
    if text.is_empty() {
        return Some(None);
    }
    if ["Z", "UT", "UTC", "GMT"]
        .iter()
        .any(|utc| utc.eq_ignore_ascii_case(text))
    {
        return Some(Some(('+', "00", "00")));
    }
    let sign = text.chars().next().filter(|c| matches!(c, '+' | '-'))?;
    let rest = text.get(1..)?;
    let (hh, mm) = match rest.split_once(':') {
        Some(split) => split,
        None if rest.len() == 2 => (rest, "00"),
        None => rest.split_at_checked(2)?,
    };
    let (hh, mm) = (digits(hh, 2)?, digits(mm, 2)?);
    let (h, m) = (num(hh), num(mm));
    if h > 14 || m > 59 || (h == 14 && m != 0) {
        return None;
    }
    Some(Some((sign, hh, mm)))
}

/// The name of the day of the week, by Sakamoto's method. `month` counts from 0 for January.
fn weekday_of(year: u32, month: usize, day: u32) -> Option<&'static str> {
    const SHIFT: [u32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    // January and February count in the year before. 400 years are a whole number of weeks, so
    // adding them keeps year 0 from going below zero.
    let y = year + 400 - u32::from(month < 2);
    let days = y + y / 4 - y / 100 + y / 400 + SHIFT.get(month)? + day;
    WEEKDAYS.get((days % 7) as usize).copied()
}

fn date_string(p: &Parts) -> String {
    match (p.month, p.day) {
        (Some(m), Some(d)) => format!("{}-{m}-{d}", p.year),
        (Some(m), None) => format!("{}-{m}", p.year),
        _ => p.year.to_owned(),
    }
}

/// Convert an HL7 `TS` value to a FHIR `date`, keeping the precision it has.
///
/// `19700101120000-0500` becomes `1970-01-01`, `197001` becomes `1970-01`, `1970` becomes `1970`.
/// It reads the same other forms as [`hl7_ts_to_fhir_datetime`]. Returns `None` if the value is
/// not a valid timestamp (wrong length, non-digits, impossible month or day, bad offset). The time
/// and offset are dropped on purpose: a `date` has neither.
#[must_use]
pub fn hl7_date_to_fhir_date(value: &str) -> Option<String> {
    parse(value).map(|p| date_string(&p))
}

/// Convert an HL7 `TS` value to a FHIR `dateTime`.
///
/// A value in one of these forms is read as the `TS` it stands for, with the same checks:
///
/// - surrounding whitespace, and one space before an offset;
/// - an offset of `Z` or `z`, or with a colon (`+05:30`);
/// - ISO 8601's basic format, with a `T`, `t` or space before the time (`20240305T101500Z`) and a
///   comma before a fraction;
/// - ISO 8601's extended format and RFC 3339: `YYYY-MM-DD`, then a `T`, `t` or space and `HH`,
///   `HH:MM` or `HH:MM:SS`, with `.` or `,` before a fraction (`2024-03-05 10:15:00.123456`). A
///   date alone may carry an offset, as XML Schema's `date` allows;
/// - RFC 5322 (`Tue, 05 Mar 2024 10:15:00 +0000`) or its date alone. A day name must match the
///   date;
/// - `UT`, `UTC` or `GMT` for UTC, after a space in the last two forms.
///
/// A form that could be read more than one way is invalid: dates with slashes (`03/05/2024`),
/// two-digit years, and zone names other than UTC's. `2024-03` is a year with an offset in the
/// `TS` grammar, so it is read as `2024`, which is also true of March 2024.
///
/// # Errors
///
/// Returns [`InvalidTimestamp`] if the value is not a valid timestamp in any of these forms.
pub fn hl7_ts_to_fhir_datetime(value: &str) -> Result<Converted, InvalidTimestamp> {
    let p = parse(value).ok_or(InvalidTimestamp)?;
    let date = date_string(&p);

    let (Some(hour), Some((sign, off_h, off_m))) = (p.hour, p.offset) else {
        // Date only (offset on a date is meaningless), or a time with no offset.
        let loss = p.hour.map(|_| Loss::TimeDroppedNoOffset);
        return Ok(Converted { value: date, loss });
    };

    let extended = p.minute.is_none() || p.second.is_none();
    let minute = p.minute.unwrap_or("00");
    let second = p.second.unwrap_or("00");
    let fraction = p.fraction.map(|f| format!(".{f}")).unwrap_or_default();
    Ok(Converted {
        value: format!("{date}T{hour}:{minute}:{second}{fraction}{sign}{off_h}:{off_m}"),
        loss: extended.then_some(Loss::PrecisionExtended),
    })
}

/// Convert a timestamp and record anything lossy in the report. A value not written as an HL7
/// `TS` is noted too (`timestamp.normalized`).
///
/// Returns `None` (with a warning) if the value is invalid.
pub fn map_datetime(value: &str, report: &mut Report) -> Option<String> {
    match hl7_ts_to_fhir_datetime(value) {
        Ok(converted) => {
            if parse(value).is_some_and(|p| p.normalized) {
                report.info(
                    "timestamp.normalized",
                    "a timestamp was not written as an HL7 TS; it was read as the TS it stands for",
                );
            }
            match converted.loss {
                Some(Loss::TimeDroppedNoOffset) => report.warn(
                    "timestamp.time-dropped.no-offset",
                    "a timestamp had a time but no time zone offset; FHIR requires an offset, so only the date was kept",
                ),
                Some(Loss::PrecisionExtended) => report.info(
                    "timestamp.precision-extended",
                    "a timestamp had no seconds (or minutes); FHIR requires them, so zeros were filled in",
                ),
                None => {}
            }
            Some(converted.value)
        }
        Err(InvalidTimestamp) => {
            report.warn(
                "timestamp.invalid",
                "a value is not a valid HL7 timestamp and was omitted",
            );
            None
        }
    }
}

/// The time of day (FHIR `time`, `hh:mm:ss`) and the weekday (FHIR `days-of-week`) of a
/// timestamp, each when the value has one. The offset is left out, since a time of day is local.
/// `None` if the value is not a valid timestamp.
pub(crate) fn time_of_day_and_weekday(value: &str) -> Option<(Option<String>, Option<String>)> {
    let p = parse(value)?;
    let time = p.hour.map(|h| {
        format!(
            "{h}:{}:{}{}",
            p.minute.unwrap_or("00"),
            p.second.unwrap_or("00"),
            p.fraction.map(|f| format!(".{f}")).unwrap_or_default()
        )
    });
    let weekday = p.month.zip(p.day).and_then(|(m, d)| {
        let month = usize::try_from(num(m)).ok()?.checked_sub(1)?;
        weekday_of(num(p.year), month, num(d)).map(str::to_ascii_lowercase)
    });
    Some((time, weekday))
}

/// A sortable key for a timestamp: its date and time digits padded to 14. Offsets are ignored,
/// which is accurate enough to order the times within one document. A value that is not a
/// timestamp keys on its leading digits.
pub(crate) fn time_key(raw: &str) -> String {
    match parse(raw) {
        Some(p) => [
            p.year,
            p.month.unwrap_or("00"),
            p.day.unwrap_or("00"),
            p.hour.unwrap_or("00"),
            p.minute.unwrap_or("00"),
            p.second.unwrap_or("00"),
        ]
        .concat(),
        None => {
            let digits: String = raw.chars().take_while(char::is_ascii_digit).collect();
            format!("{digits:0<14}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values, each with the FHIR `dateTime` it converts to.
    type Rows = &'static [(&'static str, &'static str)];

    fn dt(value: &str) -> Converted {
        hl7_ts_to_fhir_datetime(value).unwrap()
    }

    #[test]
    fn date_keeps_available_precision() {
        assert_eq!(hl7_date_to_fhir_date("1970").as_deref(), Some("1970"));
        assert_eq!(hl7_date_to_fhir_date("197001").as_deref(), Some("1970-01"));
        assert_eq!(
            hl7_date_to_fhir_date("19700102").as_deref(),
            Some("1970-01-02")
        );
    }

    #[test]
    fn date_drops_time_and_offset() {
        assert_eq!(
            hl7_date_to_fhir_date("19700102120000-0500").as_deref(),
            Some("1970-01-02")
        );
    }

    #[test]
    fn rejects_bad_values() {
        for bad in [
            "",
            "19",
            "abcd",
            "19701301",
            "19700132",
            "19700230",
            "197",
            "19700",
            "19700102120000+5",
            "19700102120000+1500",
            "1970.5",
            "19700102246000-0500",
            "19700102120060-0500x",
        ] {
            assert_eq!(hl7_date_to_fhir_date(bad), None, "{bad}");
            assert_eq!(hl7_ts_to_fhir_datetime(bad), Err(InvalidTimestamp), "{bad}");
        }
    }

    #[test]
    fn validates_leap_days() {
        assert!(hl7_date_to_fhir_date("20240229").is_some());
        assert!(hl7_date_to_fhir_date("20230229").is_none());
        assert!(hl7_date_to_fhir_date("19000229").is_none());
        assert!(hl7_date_to_fhir_date("20000229").is_some());
    }

    #[test]
    fn datetime_date_only_has_no_loss() {
        assert_eq!(
            dt("20230531"),
            Converted {
                value: "2023-05-31".into(),
                loss: None
            }
        );
        assert_eq!(dt("202305").value, "2023-05");
        assert_eq!(dt("2023").value, "2023");
    }

    #[test]
    fn datetime_preserves_offset_and_seconds() {
        assert_eq!(
            dt("20230531220500-0500"),
            Converted {
                value: "2023-05-31T22:05:00-05:00".into(),
                loss: None
            }
        );
        assert_eq!(dt("20230531220500+0530").value, "2023-05-31T22:05:00+05:30");
        assert_eq!(dt("20230531220500+00").value, "2023-05-31T22:05:00+00:00");
    }

    #[test]
    fn datetime_keeps_fractional_seconds() {
        assert_eq!(
            dt("20230531220500.123-0500").value,
            "2023-05-31T22:05:00.123-05:00"
        );
    }

    #[test]
    fn datetime_fills_missing_seconds_and_says_so() {
        // The IG's example shows T22:05-05:00, but FHIR R4 dateTime requires seconds.
        assert_eq!(
            dt("202305312205-0500"),
            Converted {
                value: "2023-05-31T22:05:00-05:00".into(),
                loss: Some(Loss::PrecisionExtended)
            }
        );
        assert_eq!(dt("2023053122-0500").value, "2023-05-31T22:00:00-05:00");
    }

    #[test]
    fn datetime_without_offset_drops_the_time() {
        assert_eq!(
            dt("20230531220500"),
            Converted {
                value: "2023-05-31".into(),
                loss: Some(Loss::TimeDroppedNoOffset)
            }
        );
    }

    #[test]
    fn map_datetime_reports_loss_without_values() {
        let mut report = Report::default();
        assert_eq!(
            map_datetime("20230531220500", &mut report).as_deref(),
            Some("2023-05-31")
        );
        assert_eq!(
            map_datetime("20230531", &mut report).as_deref(),
            Some("2023-05-31")
        );
        assert_eq!(map_datetime("nonsense", &mut report), None);
        let codes: Vec<_> = report.issues.iter().map(|i| i.code).collect();
        assert_eq!(
            codes,
            ["timestamp.time-dropped.no-offset", "timestamp.invalid"]
        );
        assert!(report.issues.iter().all(|i| !i.message.contains("2023")));
    }

    /// Each form `TS` allows, with its output before other forms were read.
    #[test]
    fn every_hl7_form_reads_as_before() {
        let cases: [(Rows, Option<Loss>); 3] = [
            (
                &[
                    ("1970", "1970"),
                    ("197001", "1970-01"),
                    ("19700102", "1970-01-02"),
                    ("1970+05", "1970"),
                    ("1970-0530", "1970"),
                    ("197001-05", "1970-01"),
                    ("19700102+0000", "1970-01-02"),
                    ("19700102123045+1400", "1970-01-02T12:30:45+14:00"),
                    ("19700102123045-00", "1970-01-02T12:30:45-00:00"),
                    ("19700102123045-0000", "1970-01-02T12:30:45-00:00"),
                    ("19700102123060+0100", "1970-01-02T12:30:60+01:00"),
                    ("19700102123045.123-0500", "1970-01-02T12:30:45.123-05:00"),
                    ("20240229", "2024-02-29"),
                    // A year with an offset, which ISO 8601 would read as a month.
                    ("2024-03", "2024"),
                    ("2024-0305", "2024"),
                ],
                None,
            ),
            (
                &[
                    ("1970010212", "1970-01-02"),
                    ("197001021230", "1970-01-02"),
                    ("19700102123045", "1970-01-02"),
                    ("19700102123045.5", "1970-01-02"),
                ],
                Some(Loss::TimeDroppedNoOffset),
            ),
            (
                &[
                    ("1970010212+05", "1970-01-02T12:00:00+05:00"),
                    ("1970010212-0530", "1970-01-02T12:00:00-05:30"),
                    ("197001021230+0000", "1970-01-02T12:30:00+00:00"),
                    ("197001021230-14", "1970-01-02T12:30:00-14:00"),
                ],
                Some(Loss::PrecisionExtended),
            ),
        ];
        for (rows, loss) in cases {
            for &(value, datetime) in rows {
                let converted = dt(value);
                assert_eq!(converted.value, datetime, "{value}");
                assert_eq!(converted.loss, loss, "{value}");
                let date = hl7_date_to_fhir_date(value);
                assert_eq!(date.as_deref(), datetime.split('T').next(), "{value}");
                let mut report = Report::default();
                map_datetime(value, &mut report);
                let normalized = report
                    .issues
                    .iter()
                    .any(|i| i.code == "timestamp.normalized");
                assert!(!normalized, "{value}");
            }
        }
    }

    #[test]
    fn other_forms_read_as_the_ts_they_stand_for() {
        const NORMALIZED: &str = "timestamp.normalized";
        let cases: [(Rows, &[&str]); 3] = [
            (
                &[
                    // Whitespace around TS.
                    (" 20240305101500-0500\n", "2024-03-05T10:15:00-05:00"),
                    ("\t20240305 ", "2024-03-05"),
                    // Offsets after TS.
                    ("20240305101500+00:00", "2024-03-05T10:15:00+00:00"),
                    ("20240305101500-05:30", "2024-03-05T10:15:00-05:30"),
                    ("20240305101500Z", "2024-03-05T10:15:00+00:00"),
                    ("20240305101500z", "2024-03-05T10:15:00+00:00"),
                    ("20240305101500 -0500", "2024-03-05T10:15:00-05:00"),
                    ("20240305101500.25Z", "2024-03-05T10:15:00.25+00:00"),
                    ("20240305+05:00", "2024-03-05"),
                    // ISO 8601 basic.
                    ("20240305T101500Z", "2024-03-05T10:15:00+00:00"),
                    ("20240305T101500,5-0500", "2024-03-05T10:15:00.5-05:00"),
                    ("20240305 101500+0100", "2024-03-05T10:15:00+01:00"),
                    // ISO 8601 extended and RFC 3339.
                    ("2024-03-05", "2024-03-05"),
                    ("2024-03-05Z", "2024-03-05"),
                    ("2024-03-05-05:00", "2024-03-05"),
                    ("2024-03-05T10:15:00Z", "2024-03-05T10:15:00+00:00"),
                    ("2024-03-05t10:15:00z", "2024-03-05T10:15:00+00:00"),
                    ("2024-03-05T10:15:00-05", "2024-03-05T10:15:00-05:00"),
                    ("2024-03-05T10:15:00+0530", "2024-03-05T10:15:00+05:30"),
                    ("2024-03-05T10:15:00.000Z", "2024-03-05T10:15:00.000+00:00"),
                    ("2024-03-05T10:15:00,5+01:00", "2024-03-05T10:15:00.5+01:00"),
                    ("2024-03-05 10:15:00.5+00:00", "2024-03-05T10:15:00.5+00:00"),
                    ("2024-03-05 10:15:00 -05:00", "2024-03-05T10:15:00-05:00"),
                    ("2024-03-05 10:15:00 UTC", "2024-03-05T10:15:00+00:00"),
                    ("2024-02-29T23:59:60Z", "2024-02-29T23:59:60+00:00"),
                    // RFC 5322.
                    ("Tue, 05 Mar 2024 10:15:00 GMT", "2024-03-05T10:15:00+00:00"),
                    ("05 Mar 2024 10:15:00 +0000", "2024-03-05T10:15:00+00:00"),
                    ("05 Mar 2024 10:15:00 -0500", "2024-03-05T10:15:00-05:00"),
                    ("05 Mar 2024 10:15:00 UTC", "2024-03-05T10:15:00+00:00"),
                    ("Tue, 05 Mar 2024", "2024-03-05"),
                    ("29 Feb 2024", "2024-02-29"),
                ],
                &[NORMALIZED],
            ),
            (
                &[
                    ("202403051015+14:00", "2024-03-05T10:15:00+14:00"),
                    ("20240305T1015+0000", "2024-03-05T10:15:00+00:00"),
                    ("20240305t10Z", "2024-03-05T10:00:00+00:00"),
                    ("2024-03-05T10:15+05:30", "2024-03-05T10:15:00+05:30"),
                    ("2024-03-05T10Z", "2024-03-05T10:00:00+00:00"),
                    ("Tue, 05 Mar 2024 10:15 +0000", "2024-03-05T10:15:00+00:00"),
                    ("tue, 5 MAR 2024 10:15 ut", "2024-03-05T10:15:00+00:00"),
                ],
                &[NORMALIZED, "timestamp.precision-extended"],
            ),
            (
                &[
                    ("20240305T101500", "2024-03-05"),
                    ("2024-03-05T10:15", "2024-03-05"),
                    ("2024-03-05 10:15:00.123456", "2024-03-05"),
                    ("05 Mar 2024 10:15:00", "2024-03-05"),
                ],
                &[NORMALIZED, "timestamp.time-dropped.no-offset"],
            ),
        ];
        for (rows, codes) in cases {
            for &(value, datetime) in rows {
                let mut report = Report::default();
                let converted = map_datetime(value, &mut report);
                assert_eq!(converted.as_deref(), Some(datetime), "{value}");
                let reported: Vec<_> = report.issues.iter().map(|i| i.code).collect();
                assert_eq!(reported, codes, "{value}");
                assert!(report.issues.iter().all(|i| !i.message.contains("2024")));
                let date = hl7_date_to_fhir_date(value);
                assert_eq!(date.as_deref(), datetime.split('T').next(), "{value}");
            }
        }
    }

    #[test]
    fn rejects_ambiguous_and_malformed_forms() {
        for bad in [
            // Day and month in an order that depends on the sender, or a two-digit year.
            "03/05/2024",
            "2024/03/05",
            "05-03-2024",
            "05.03.2024",
            "24-03-05",
            "05 Mar 24",
            "March 5, 2024",
            // Zone names other than UTC's, and a zone name after an offset.
            "Tue, 05 Mar 2024 10:15:00 EST",
            "Tue Mar 05 10:15:00 EST 2024",
            "2024-03-05 10:15:00 -0500 EST",
            "2024-03-05 10:15:00 +0000 UTC",
            "2024-03-05 10:15:00 EST",
            "20240305101500 UTC",
            "2024-03-05T10:15:00UTC",
            "2024-03-05T10:15:00-05:00[America/New_York]",
            // A day name that does not match the date.
            "Wed, 05 Mar 2024 10:15:00 +0000",
            // Calendar and clock checks, as for TS.
            "2024-02-30",
            "2023-02-29",
            "2024-13-01",
            "2024-00-10",
            "2024-03-05T24:00:00Z",
            "2024-03-05T10:60Z",
            "2024-03-05T10:15:61Z",
            "2024-03-05T10:15:00+15:00",
            "2024-03-05T10:15:00+14:30",
            "2024-03-05T10:15:00+05:60",
            "20240305101500+14:01",
            // Malformed.
            "#timestamp",
            "Tue 05 Mar 2024",
            "2024-3-5",
            "2024-03-5",
            "2024-03-05T",
            "2024-03-05T10:15:00.",
            "2024-03-05T10:15.5Z",
            "2024-03-05T1015",
            "20240305T10:15",
            "2024T10",
            "20240305T",
            "2024-03-05  10:15",
            "2024-03-05 +05:00",
            "2024-03-05T10:15:00+5:30",
            "2024-03-05T10:15:00+05:3",
            "2024-03-05T10:15:00+05:",
            "2024-03-05T10:15:00+0530:00",
            "20240305101500ZZ",
            "20240305101500+Z",
            "2024-W10-2",
            "2024-065",
            "５ Mar 2024",
        ] {
            assert_eq!(hl7_date_to_fhir_date(bad), None, "{bad}");
            assert_eq!(hl7_ts_to_fhir_datetime(bad), Err(InvalidTimestamp), "{bad}");
            let mut report = Report::default();
            assert_eq!(map_datetime(bad, &mut report), None, "{bad}");
            let codes: Vec<_> = report.issues.iter().map(|i| i.code).collect();
            assert_eq!(codes, ["timestamp.invalid"], "{bad}");
        }
    }

    #[test]
    fn time_key_orders_every_form_alike() {
        for (value, key) in [
            ("20240305101500-0500", "20240305101500"),
            ("2024-03-05T10:15:00+05:30", "20240305101500"),
            ("Tue, 05 Mar 2024 10:15:00 GMT", "20240305101500"),
            ("202403", "20240300000000"),
            ("2024-03-05", "20240305000000"),
            ("20240305101500.5", "20240305101500"),
            // Not a timestamp: its leading digits, as before.
            ("2024030", "20240300000000"),
            ("#timestamp", "00000000000000"),
        ] {
            assert_eq!(time_key(value), key, "{value}");
        }
    }
}

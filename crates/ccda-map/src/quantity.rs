//! C-CDA `PQ` to FHIR `Quantity` / `Age`.
//!
//! Numbers are validated against the FHIR decimal grammar, then parsed into a JSON number. By
//! default that number is an `f64`, so trailing zeros are dropped (`5.40` becomes `5.4`). With the
//! `arbitrary_precision` feature, which turns on `serde_json`'s feature of the same name, the
//! number keeps the source text and FHIR decimals keep their written precision.

use ccda_model::Quantity;
use serde_json::{json, Map, Number, Value};

use crate::Report;

/// UCUM, the code system FHIR expects for units.
const UCUM: &str = "http://unitsofmeasure.org";

/// True for the FHIR/XML Schema decimal grammar: optional sign, digits, optional fraction.
/// Exponents are not allowed in FHIR decimals.
fn is_decimal(text: &str) -> bool {
    let body = text.strip_prefix(['-', '+']).unwrap_or(text);
    let (int, frac) = body
        .split_once('.')
        .map_or((body, None), |(i, f)| (i, Some(f)));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    digits(int) && frac.is_none_or(digits)
}

/// A FHIR decimal number, or `None` if `text` is not a decimal. It keeps the source's precision
/// only with the `arbitrary_precision` feature; without it the number is an `f64`, and nothing is
/// reported if that drops trailing zeros or rounds. The mappers report both.
#[must_use]
pub fn decimal(text: &str) -> Option<Number> {
    let text = text.strip_prefix('+').unwrap_or(text);
    if !is_decimal(text) {
        return None;
    }
    serde_json::from_str(text).ok()
}

/// How a parsed number differs from the decimal text it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Loss {
    /// Same value, same written precision.
    None,
    /// Same value, fewer digits after the point (`5.40` became `5.4`).
    Precision,
    /// A different value: significant digits changed (`9007199254740993` became `...994`).
    Rounded,
}

/// A numeral as `±0.digits × 10^point`, with leading and trailing zeros removed from `digits`.
#[derive(Debug, PartialEq, Eq)]
struct Numeral {
    negative: bool,
    digits: String,
    point: i64,
    /// Digits written after the decimal point, never below zero.
    scale: i64,
}

/// Split a numeral. Accepts the decimal grammar plus the exponent forms `serde_json` writes for
/// very large and very small `f64`s (`1e20`, `1.5e-7`).
fn parts(text: &str) -> Option<Numeral> {
    let (negative, body) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (mantissa, exponent) = match body.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i64>().ok()?),
        None => (body, 0),
    };
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let all = format!("{int}{frac}");
    let significant = all.trim_start_matches('0');
    let leading = i64::try_from(all.len() - significant.len()).ok()?;
    let digits = significant.trim_end_matches('0').to_owned();
    let point = i64::try_from(int.len()).ok()? + exponent - leading;
    let scale = (i64::try_from(frac.len()).ok()? - exponent).max(0);
    if digits.is_empty() {
        // Zero: its sign and point carry no value.
        return Some(Numeral {
            negative: false,
            digits,
            point: 0,
            scale,
        });
    }
    Some(Numeral {
        negative,
        digits,
        point,
        scale,
    })
}

/// Compare the source text of a decimal with the text of the number it was parsed into.
fn loss(source: &str, written: &str) -> Loss {
    let (Some(src), Some(out)) = (parts(source), parts(written)) else {
        return Loss::Rounded;
    };
    if (src.negative, &src.digits, src.point) != (out.negative, &out.digits, out.point) {
        Loss::Rounded
    } else if out.scale < src.scale {
        Loss::Precision
    } else {
        Loss::None
    }
}

/// [`decimal`], reporting when the number is not exactly what the document wrote. Without the
/// `arbitrary_precision` feature numbers are `f64`s: dropping trailing zeros is an info (the value
/// is unchanged), rounding to a different value is a warning. Returns `None`, without reporting,
/// when `text` is not a decimal; callers report that in their own terms.
pub(crate) fn reported_decimal(text: &str, report: &mut Report) -> Option<Number> {
    let number = decimal(text)?;
    match loss(text, &number.to_string()) {
        Loss::None => {}
        Loss::Precision => report.info(
            "decimal.precision.reduced",
            "a decimal lost trailing zeros of its written precision; the `arbitrary_precision` \
             feature keeps them",
        ),
        Loss::Rounded => report.warn(
            "decimal.rounded",
            "a decimal has more significant digits than a 64-bit float holds and was rounded; \
             the `arbitrary_precision` feature keeps it exact",
        ),
    }
    Some(number)
}

/// The UCUM code for a unit string. Documents often use common non-UCUM spellings (`lb`, `in`,
/// `F`, `mcg`, `10+3/ul`); the well-known ones are replaced, anything else is passed through
/// unchanged.
fn ucum_code(unit: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    let whole = match unit {
        "lb" | "lbs" | "lb_av" => "[lb_av]",
        "oz" | "oz_av" => "[oz_av]",
        "in" | "inch" | "inches" | "in_i" => "[in_i]",
        "ft" | "foot" | "feet" | "ft_i" => "[ft_i]",
        "F" | "degF" | "deg F" => "[degF]",
        "C" | "degC" | "deg C" => "Cel",
        "bpm" | "beats/min" | "breaths/min" | "/minute" => "/min",
        _ => "",
    };
    if !whole.is_empty() {
        return Cow::Borrowed(whole);
    }
    // Pieces: `mcg` is `ug`, `10+3` and `10^3` are `10*3`, a litre is `L` after a prefix, and a
    // bare count such as `actuat` is an annotation.
    let mut code = unit.to_owned();
    if let Some(rest) = code.strip_prefix("mcg") {
        code = format!("ug{rest}");
    }
    code = code.replace("10+", "10*").replace("10^", "10*");
    for (from, to) in [("/ul", "/uL"), ("/ml", "/mL"), ("/dl", "/dL"), ("/l", "/L")] {
        if code.ends_with(from) {
            code.truncate(code.len() - from.len());
            code.push_str(to);
        }
    }
    if let Some(i) = code.find("/actuat") {
        code.replace_range(i + 1..i + 7, "{actuat}");
    }
    if code == unit {
        Cow::Borrowed(unit)
    } else {
        Cow::Owned(code)
    }
}

/// Map a physical quantity to a FHIR `Quantity`. Returns `None` (with a warning) when the value
/// is missing or not a decimal.
pub fn map_quantity(quantity: &Quantity, report: &mut Report) -> Option<Value> {
    let raw = quantity.value.as_deref()?;
    let Some(number) = reported_decimal(raw, report) else {
        report.warn(
            "quantity.value.invalid",
            "a quantity value is not a decimal number and was omitted",
        );
        return None;
    };
    let mut out = Map::new();
    out.insert("value".into(), Value::Number(number));
    if let Some(unit) = quantity.unit.as_deref().filter(|u| *u != "1") {
        let code = ucum_code(unit);
        if code != unit {
            report.info(
                "quantity.unit.normalized",
                "a unit that is not valid UCUM was replaced by its UCUM equivalent in `code`",
            );
        }
        out.insert("unit".into(), json!(unit));
        out.insert("system".into(), json!(UCUM));
        out.insert("code".into(), json!(code.as_ref()));
    }
    Some(Value::Object(out))
}

/// Map a physical quantity to a FHIR `Age`. FHIR restricts ages to the UCUM units
/// `a`, `mo`, `wk`, `d`, `h` and `min`; anything else is reported and dropped.
pub fn map_age(quantity: &Quantity, report: &mut Report) -> Option<Value> {
    let unit = quantity.unit.as_deref().unwrap_or_default();
    if !matches!(unit, "a" | "mo" | "wk" | "d" | "h" | "min") {
        report.warn(
            "quantity.age.unit",
            "an age quantity does not use a UCUM time unit FHIR allows for Age and was omitted",
        );
        return None;
    }
    map_quantity(quantity, report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(value: &str, unit: Option<&str>) -> Quantity {
        Quantity {
            value: Some(value.into()),
            unit: unit.map(Into::into),
            null_flavor: None,
        }
    }

    #[test]
    #[cfg(feature = "arbitrary_precision")]
    fn keeps_decimal_precision() {
        let mut report = Report::default();
        let v = map_quantity(&q("5.40", Some("mg/dL")), &mut report).unwrap();
        assert_eq!(v["unit"], "mg/dL");
        assert_eq!(v["system"], "http://unitsofmeasure.org");
        assert_eq!(v["code"], "mg/dL");
        // Written precision survives: 5.40, not 5.4.
        assert_eq!(v["value"].to_string(), "5.40");
        assert!(report.issues.is_empty());
    }

    #[test]
    #[cfg(not(feature = "arbitrary_precision"))]
    fn decimals_become_numbers() {
        let mut report = Report::default();
        let v = map_quantity(&q("5.40", Some("mg/dL")), &mut report).unwrap();
        assert_eq!(v["unit"], "mg/dL");
        assert_eq!(v["system"], "http://unitsofmeasure.org");
        assert_eq!(v["code"], "mg/dL");
        // The exact text, so a dependency that turns `arbitrary_precision` back on fails here.
        assert_eq!(v["value"].to_string(), "5.4");
        assert_eq!(report.issues.len(), 1);
        assert_eq!(report.issues[0].code, "decimal.precision.reduced");
        assert_eq!(report.issues[0].severity, crate::Severity::Info);
    }

    #[test]
    #[cfg(not(feature = "arbitrary_precision"))]
    fn rounded_decimals_are_warned_without_echoing_them() {
        for text in [
            "9007199254740993.0",
            "0.12345678901234567891",
            "12345678901234567890.5",
            "-12345678901234567890",
        ] {
            let mut report = Report::default();
            assert!(
                map_quantity(&q(text, None), &mut report).is_some(),
                "{text}"
            );
            assert_eq!(report.issues.len(), 1, "{text}");
            assert_eq!(report.issues[0].code, "decimal.rounded", "{text}");
            assert_eq!(report.issues[0].severity, crate::Severity::Warning);
            assert!(!report.issues[0].message.contains("12345"), "{text}");
        }
    }

    #[test]
    fn exact_decimals_are_not_reported() {
        for text in [
            "5.4",
            "7",
            "+7",
            "-0.5",
            "0.0",
            "100",
            "12345678901234567890",
        ] {
            let mut report = Report::default();
            assert!(
                map_quantity(&q(text, None), &mut report).is_some(),
                "{text}"
            );
            assert!(report.issues.is_empty(), "{text}");
        }
    }

    #[test]
    #[cfg(feature = "arbitrary_precision")]
    fn arbitrary_precision_keeps_long_decimals_exactly() {
        for text in ["9007199254740993.0", "0.12345678901234567891", "0.000"] {
            let mut report = Report::default();
            let v = map_quantity(&q(text, None), &mut report).unwrap();
            assert_eq!(v["value"].to_string(), text);
            assert!(report.issues.is_empty(), "{text}");
        }
    }

    #[test]
    fn loss_compares_digits_and_written_precision() {
        for (source, written, want) in [
            ("5.40", "5.4", Loss::Precision),
            ("0.000", "0.0", Loss::Precision),
            ("0.00000010", "1e-7", Loss::Precision),
            ("5.40", "5.40", Loss::None),
            ("+7", "7", Loss::None),
            ("007", "7", Loss::None),
            ("-0.0", "0.0", Loss::None),
            ("0.0000001", "1e-7", Loss::None),
            ("100000000000000000000", "1e20", Loss::None),
            ("9007199254740993.0", "9007199254740994.0", Loss::Rounded),
            (
                "0.12345678901234567891",
                "0.12345678901234568",
                Loss::Rounded,
            ),
            (
                "12345678901234567890.5",
                "1.2345678901234567e19",
                Loss::Rounded,
            ),
            ("-1", "1", Loss::Rounded),
            ("1.5", "15", Loss::Rounded),
        ] {
            assert_eq!(loss(source, written), want, "{source} -> {written}");
        }
    }

    #[test]
    fn common_non_ucum_spellings_become_ucum() {
        for (from, to) in [
            ("mcg", "ug"),
            ("mcg/mL", "ug/mL"),
            ("10+3/ul", "10*3/uL"),
            ("10^3/ml", "10*3/mL"),
            ("mg/actuat", "mg/{actuat}"),
            ("mg", "mg"),
        ] {
            assert_eq!(ucum_code(from), to, "{from}");
        }
    }

    #[test]
    fn unity_unit_means_no_unit() {
        let mut report = Report::default();
        let v = map_quantity(&q("3", Some("1")), &mut report).unwrap();
        assert_eq!(v.to_string(), r#"{"value":3}"#);
    }

    #[test]
    fn rejects_non_decimals_without_echoing_them() {
        for bad in ["", "abc", "1e3", "1.", ".5", "--1", "1,5", "NaN", "1.2.3"] {
            assert_eq!(decimal(bad), None, "{bad}");
        }
        let mut report = Report::default();
        assert_eq!(map_quantity(&q("12x", None), &mut report), None);
        assert_eq!(report.issues[0].code, "quantity.value.invalid");
        assert!(!report.issues[0].message.contains("12x"));
    }

    #[test]
    fn accepts_signed_decimals() {
        assert!(decimal("-0.5").is_some());
        assert!(decimal("+7").is_some());
        assert_eq!(decimal("+7").unwrap().to_string(), "7");
    }

    #[test]
    fn missing_value_is_none_without_a_warning() {
        let mut report = Report::default();
        let none = Quantity::default();
        assert_eq!(map_quantity(&none, &mut report), None);
        assert!(report.issues.is_empty());
    }

    #[test]
    fn age_requires_an_allowed_unit() {
        let mut report = Report::default();
        assert!(map_age(&q("45", Some("a")), &mut report).is_some());
        assert!(map_age(&q("45", Some("kg")), &mut report).is_none());
        assert_eq!(report.issues.len(), 1);
        assert_eq!(report.issues[0].code, "quantity.age.unit");
    }
}

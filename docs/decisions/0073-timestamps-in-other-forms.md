# 0073: Timestamps in other standard forms

Status: accepted

## Context

C-CDA requires the HL7 `TS` grammar, `YYYYMMDDHHMMSS.S+ZZzz`. Some documents write a timestamp as ISO 8601 or
RFC 3339 instead (`2024-03-05T10:15:00+05:30`, or Python's `2024-03-05 10:15:00.123456`), put a colon in the offset
(`20240305101500+00:00`), use `Z`, or leave whitespace around the value. ADR 0002 parsed only the HL7 grammar, so
these values were dropped as `timestamp.invalid`. When the value was the document's own `effectiveTime`, the
Composition lost its `date`, which is 1..1.

The IG's "CDA <-> FHIR Time/Dates" guidance is written for conformant `TS`: keep the source's precision, keep its
offset, never invent one. It says nothing about other forms.

## Decision

- A value in another standard form that can be read only one way is read as the `TS` it stands for. The IG's three
  rules and the calendar checks apply as before. Impossible dates, hours past 23, minutes past 59, seconds past 60
  (a leap second) and offsets past 14:00 are invalid, and a time with no offset keeps only its date
  (`timestamp.time-dropped.no-offset`). Anything else, such as an unfilled template placeholder, stays
  `timestamp.invalid`.
- The forms are:
  - surrounding whitespace, and one space before an offset;
  - an offset of `Z`, or with a colon (`+05:30`);
  - ISO 8601's basic format, with a `T` before the time (`20240305T101500Z`) and a comma before a fraction;
  - ISO 8601's extended format and RFC 3339: `YYYY-MM-DD`, then `T`, `t` or a space and `HH`, `HH:MM` or `HH:MM:SS`,
    with an optional fraction and offset. A date alone may carry an offset, as XML Schema's `date` allows;
  - RFC 5322 (`Tue, 05 Mar 2024 10:15:00 +0000`), and its date alone. A day name must match the date;
  - `UT`, `UTC` or `GMT` for UTC, after a space in the last two forms.
- `map_datetime` reports a value read from another form as `timestamp.normalized`. It is info: nothing is lost, but
  the sender may want to fix its output. `hl7_ts_to_fhir_datetime` and `hl7_date_to_fhir_date` read the same forms and
  report nothing, as they report no loss either, so their signatures and `Converted` stay as they are.
- Every value the HL7 grammar read converts byte for byte as under ADR 0002, with no new issue. `YYYY-MM` is one of
  them. The `TS` grammar reads it as a year with an offset, ISO 8601 as a month. Both readings contain the year, so
  it is still read as the year alone.
- Not read, because one of its readings would be wrong: dates with slashes, or with the day or month first
  (`03/05/2024`, `05-03-2024`); two-digit years; zone names other than UTC's, which can stand for more than one offset
  (`IST`), or for a standard time a sender wrote in summer (`EST`); and a zone name after an offset. A wrong date is
  worse than a missing one.
- Author times are ordered by the same reading, so `recorder` and `recordedDate` stay right when one entry mixes
  forms.

## Not done

Forms rare in a `TS` attribute, or that need calendar arithmetic: ISO week and ordinal dates (`2024-W10-2`,
`2024-065`), `24:00`, a fraction of a minute or an hour, month names in prose order (`March 5, 2024`), and an
RFC 9557 zone suffix (`[America/New_York]`).

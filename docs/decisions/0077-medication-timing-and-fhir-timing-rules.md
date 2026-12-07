# 0077: Medication timing within FHIR's Timing rules

Status: accepted

## Context

The IG maps a Medication Activity's first `effectiveTime` to `timing.event` or `timing.repeat.boundsPeriod`, a PIVL_TS
to `frequency` / `period` / `periodUnit`, and an EIVL_TS `event/@code` to `when` with its `offset` "converted to
minutes" (ADR 0005). Some C-CDA timings have no valid FHIR R4 form: `when` has a required binding to EventTiming,
`offset` is one unsignedInt, `periodMax` shares `period`'s one `periodUnit`, tim-5 forbids a negative period, tim-3
forbids a `period` or `frequency` with a `when`, tim-9 forbids an offset with no `when` or with C, CM, CD or CV (a meal
with no before or after), and tim-10 forbids a `timeOfDay` with a `when`. The IG does not say what to do with them,
nor with more than one `effectiveTime` of a kind. Neither the IG nor HL7's Common Medication Frequencies mentions a
PIVL_TS `phase` or an IVL_TS `width`.

## Decision

- **Institution-specified periods.** The IG says to compare HL7's Common Medication Frequencies with FHIR's Timing to
  choose `frequency` or `period`: "Every 8 hours" is 1 / 8 / h and "TID" is 3 / 1 / d. Those frequencies mark TID,
  BID and QID `institutionSpecified="true"`, with periods of 0.3333, 0.5 and 0.25 days. So an institution-specified
  period of at most a day that fits a day a whole number of times becomes `frequency` that many per `period` 1 d, and
  a period written as a rounded decimal counts. In a range, the longer period gives `frequency` and the shorter one
  `frequencyMax`: 6 to 8 hours is 3 to 4 times a day. The IG says the low maps to `frequency`, but the shorter period
  is the larger number of times. A longer institution-specified period stays a period, which says the same thing. One
  shorter than a day that is not a whole number of times stays a period and is reported
  (`medication.period.institution-specified`), since the institution's choice of times is lost.
- **A period range's ends** may be in different units. The high goes into the low's unit when that is exact, else
  both go into the largest fixed unit (`wk`, `d`, `h`, `min`, `s`) that holds both as terminating decimals: 4 hours
  to 1 day is 4 to 24 h, 1 week to 10 days is 7 to 10 d. A high with no unit is in the low's. A range no one unit
  holds, such as 1 month to 45 days (a month has no fixed length), keeps its low and reports the high
  (`medication.period.unit`). An institution-specified range counts times a day from each end in its own unit.
- **A PIVL_TS `phase`** places each occurrence in its period. Its `low`'s time of day becomes `timeOfDay`, without the
  offset, since a time of day is local, and its `width` becomes `duration` / `durationUnit`. A `timeOfDay` is a time
  in each day, so it is kept only for a period of a whole number of days taken once each (a frequency of 1 per day
  included). A weekly period, or one of whole weeks, also gets `dayOfWeek` from the date. What is left out is
  reported (`medication.phase.unsupported`): the time of day of a shorter or range period, or one in months or years;
  the date of a period of other whole days, which picks the days; the phase's `high`; and a width FHIR cannot hold.
  A date alone, with a daily period, picks nothing and is not reported. tim-10 is held with tim-3 below.
- **An IVL_TS `width`** alone ("for 10 days") becomes `boundsDuration`. Beside a `low` or `high` it gives the other end
  of `boundsPeriod`, as for every interval (ADR 0079), since a Timing has one `bounds[x]`.
- **Unusable periods** are reported: a period whose value is missing, not a number or negative (tim-5), a period with
  no unit, a range end that is not a usable number, and a PIVL_TS with no period (`medication.period.invalid`,
  `medication.period.unit`). A null period, or a null PIVL_TS, says nothing and is not reported.
- **Unsupported types and operators.** Only PIVL_TS, EIVL_TS, IVL_TS, TS and an untyped time are read. Any other
  `xsi:type`, such as SXPR_TS, SXCM_TS, PPD_TS or the `_PPD_` variants, is reported as a warning, not info: its timing
  is lost, and only a warning makes a document `partial` (ADR 0065). The `_PPD_` variants hold a probability
  distribution, so reading only their `low` or `period` as an exact time would claim a precision the document does
  not have. So is a time with operator `E` (exclude), `H` or `P` (hulls): FHIR's elements only narrow a timing, and
  reading an excluded period as the dosing period would invert it. A null time is not reported.
- **Event codes** are trimmed, and a blank one is no event. A code outside EventTiming (the v3 TimingEvent codes IC,
  ICD, ICM and ICV, or anything else) is omitted and reported (`medication.event.unmapped`). Case is kept, since codes
  are case-sensitive.
- **Offset units** convert exactly to whole minutes from `s`, `min`, `h`, `d` and `wk`. UCUM's `mo` and `a` are
  averages, not fixed lengths, so they are reported like any other unit, as is a fraction of a minute or a value too
  large for an unsignedInt.
- **A negative offset** is omitted and reported. FHIR's offset counts in the direction the event code gives (before
  for AC and HS, after for PC and WAKE), so it has no sign. Dropping the sign would guess which side of the event the
  document means.
- **A range offset** keeps its `low`. A `high` that differs, an open end included, is reported.
- **tim-9:** an offset with no event, or with C, CM, CD or CV, is omitted and reported. The event is kept, not turned
  into a before or after code, since the document does not say which side of the meal it means.
- **tim-3 and tim-10:** with both a period, frequency or time of day and an event, the period is kept and the event
  and its offset are omitted and reported (`medication.event.with-period`). How often matters more than when in the
  day: without its period, a weekly dose at bedtime would read as nightly.
- **More than one `effectiveTime` of a kind:** the last wins, as before, and the replacement is reported
  (`medication.timing.replaced`). The kinds are a time value (`event`), an interval (`boundsPeriod`,
  `boundsDuration`), a PIVL_TS (`frequency`, `frequencyMax`, `period`, `periodMax`, `periodUnit`, `timeOfDay`,
  `dayOfWeek`, `duration`, `durationUnit`) and an EIVL_TS (`when`, `offset`). The last wins whole, so an earlier
  range's `periodMax` or an earlier event's offset never stays beside the later one's values. A later one that gives
  nothing, such as an invalid date or an unsupported unit, replaces nothing.
- Every omitted offset is reported as `medication.offset.unsupported`, with a message for each cause.

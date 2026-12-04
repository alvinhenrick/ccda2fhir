# 0079: Time intervals

Status: accepted

## Context

C-CDA sends a time interval as an `IVL_TS` with a `low`, a `high`, a `width` and a `center`. HL7 defines the width as
high minus low and the center as their midpoint. Each mapper read `low` and `high` in its own way, and none read the
rest:

- A `width` was dropped without a report, even where it gives an end FHIR can hold ("from 1 January, for 10 days").
- `center` was not parsed, so an interval sent as a midpoint lost its time without a report.
- An interval that ends before it starts became a `Period` that breaks FHIR's per-1 ("If present, start SHALL have a
  lower value than end": `start.hasValue().not() or end.hasValue().not() or (start <= end)`).
- An organizer with no time of its own took the span of its members' times sorted as text, so times in different
  offsets could give a span that ends before it starts.
- An element that holds one time, such as an immunization's occurrence, took the `low` and dropped the `high` without a
  report.
- A name's `validTime`, an address's `useablePeriod` and a participant's `time` were parsed as strings, so their width
  and center were never read.
- A `Period` whose ends were written to different precisions and agree as far as the coarser goes, such as `2024` to
  `2024-06` or a date to a time on that date, was kept as it was, and per-1 cannot be true for it (see "Ends FHIRPath
  cannot order").
- A performer's and an encounter participant's `time` became one point that nothing read, and a header participant's
  `time`, a location participant's `time` and a telecom's `useablePeriod` were not read, although FHIR has a `period`
  for each.
- A supply's time and a specimen's collection time each fit one choice: a point `value` on a supply was dropped, and a
  collection interval kept its start and reported its end. A name's or address's point `value` was dropped too.
- An interval with a `value` beside its `low`, `high` or `width` lost part of itself without a report. In a `Period`
  the value won and the rest was dropped. An element that holds one time dropped a `low` beside the value. A supply
  order's validity period and an advance directive's provision period dropped the value.
- An `author/time` written as an interval lost its time without a report, since only its `value` was read. A header
  author's time and an appointment's author times were not read at all.
- A party's `time` that FHIR has no period for was dropped without a report. That covered the performers of a
  procedure, immunization, medication or dispense, a service event's performers, an advance directive's custodian, a
  policy's holder and payer, a procedure's location, a device, a referral's recipient, an allergen's participant and
  the data enterer.
- A Family History Observation's `effectiveTime` was not read.

## Decision

- Every mapper reads an `IVL_TS` through one module, `interval`. `Time` has a `center`, and a name's `validTime`, an
  address's `useablePeriod`, a telecom's `useablePeriod` and a participant's or performer's `time` are parsed as a
  `Time`.
- **Comparing times.** Two values with a time are instants (the converter writes an offset with every time) and
  compare in UTC, fraction included. Otherwise they compare as written, year, month and day, to the precision both
  have. A date against an instant uses the instant's date as written, since a document's dates are local. Values equal
  at that precision are not reversed.
- **Ends FHIRPath cannot order.** R4 says an invariant is an expression that "must evaluate to true when run on the
  element" (Conformance Rules, 2.1.0.6). FHIRPath compares dates and times "at each precision, beginning with years",
  and "If one value is specified to a different level of precision than the other, the result is empty" (N1, 6.2). So
  per-1 on `2024` to `2024-06` is empty, which is not true. The HL7 validator (`org.hl7.fhir.core`) agrees:
  `FHIRPathEngine.opLessOrEqual` gives an empty result when `BaseDateTimeType.compareTimes` runs out of one value's
  precision before the values differ, and `convertToBoolean` counts an empty result as false. A `Period` whose ends
  FHIRPath cannot order is cut to the coarser end's precision, the finer end as written, and reported
  (`interval.precision.reduced`, a warning). `2024` to `2024-06` becomes `2024` to `2024`, which is still true of the
  interval. Read alone, the sentence in 6.2 would make any two precisions empty, but the comparison it describes
  is the one equality spells out (N1, 6.1.1): it stops where the values first differ, and the validator orders such
  values. So `2023` to `2024-06` is kept. A date has no offset to compare a time in, and FHIRPath leaves the offset to
  the evaluator ("whether or not to provide a default timezone offset is a policy decision", N1, 6.1.1); the validator
  reads the time in UTC. So a time beside a date is kept only when it falls on the far side of the date in every
  offset from -14:00 to +14:00. An organizer's span and an Appointment's `requestedPeriod` are `Period`s too.
- **A reversed `Period`** keeps its start. Its end is omitted and reported (`interval.reversed`, a warning). The
  document contradicts itself and either end may be the wrong one; swapping them would guess that they were
  transposed. The start is the end an element with one time reads, so the two agree. An Appointment's `start` and
  `end` follow the same rule, and the omitted end is marked absent as app-2 requires (ADR 0078).
- **Dates that are not a `Period`** stay as written: a problem's onset and abatement, an allergy's onset and abatement
  extension, a goal's start and due dates. FHIR has no order rule for them, and dropping an abatement would change the
  clinical status that con-4 ties to it.
- **A width** gives the end an interval lacks: `high` is `low` plus the width, `low` is `high` minus it, and a `center`
  gives both, half the width either side. The arithmetic is exact and keeps the precision of the value it starts from.
  A time moves by whole seconds in its own offset, a full date by whole days, and a year or a month not at all. Only
  UCUM units of a fixed length count (`s`, `min`, `h`, `d`, `wk`), since UCUM's `mo` and `a` are averages. Beside
  both ends a width adds nothing. A width that places no end, or that the ends do not bear out, is reported
  (`interval.width.unsupported`).
- **A width alone** has nothing to start from. It is `boundsDuration` in a medication's timing (ADR 0077) and
  `target.dueDuration` for a goal ("within 3 months"). Elsewhere it is reported.
- **A center** is a point inside the interval. An element whose one time says when something happened takes a lone
  center as it takes a `value`: `effectiveDateTime`, `performedDateTime`, `occurrenceDateTime`, an immunization's
  occurrence, a study's `started`, `timingDateTime`, `collectedDateTime`. With a width, the center gives both ends
  instead.
  Anywhere else, and beside a `low` or `high` (which the C-CDA schema does not allow), it is reported
  (`interval.center.unsupported`): a midpoint is neither a start nor an end.
- **An element that holds one time** takes the `low`, else the `value`, else the `center`. A `high`, `width` or
  `center` it cannot keep is reported (`interval.end.unsupported`, a warning).
- **A value beside the parts.** In an element that is a `Period` or a date, a `value` with a `high` or `width` but no
  `low` is the start. Senders write it that way for the interval that starts there, and the onset, goal, care team and
  coverage readers already read it so. A value beside a `low` that differs from it is reported
  (`interval.value.unsupported`, a warning), and the `low` is kept: it is the start C-CDA asks for. A `value` alone is
  still one point, and both ends of an element that is a `Period` (a supply order's validity period too). A
  medication's value is still `timing.event` beside its bounds (ADR 0077), and an advance directive's value alone is
  still only its `dateTime`.
- **An element that holds one time or a `Period`** (`effective[x]`, `performed[x]`, `occurrence[x]`, a supply's
  `timing[x]`, a specimen's `collected[x]`) takes its `value`, which the IG makes the point whenever it is populated,
  else a lone `center`, as its time. A `high`, `width`, `center` or different `low` beside the value is reported
  (`interval.end.unsupported`). Anything else is a `Period` of its ends.
- **An author's time** is read as one time, as above, once for each author, so an interval keeps its start and
  reports the rest. A signer's is read the same way. A header author's time is the Composition's `date` when the two
  agree to the precision both have. One that differs is reported (`participant.time.unsupported`, a warning), since
  `Composition.author` has no time. An appointment's earliest author time is its `created`, when the appointment was
  made.
- **When a party took part.** A performer's or encounter participant's `time` is `Encounter.participant.period` or
  `Appointment.participant.period`, a location participant's `time` is `Encounter.location.period`, a header
  participant's `time` is `Patient.contact.period`, and a telecom's `useablePeriod` is `ContactPoint.period` (in
  dates, as an address's is). A point `value` is both ends there and in a name's or address's period, as it is for
  the encounter. A care team member's period is its act's time, else its performer's. An author's time is never an
  Appointment participant's period.
- **A time FHIR has no place for** is reported (`participant.time.unsupported`, a warning) where the party is mapped.
  That covers the performers of a procedure, immunization, medication or dispense, a service event's performers, an
  advance directive's custodian, a policy's holder and payer, a procedure's location, a device, a referral's
  recipient, an allergen's participant and the data enterer. The same goes for a member's performer beside the act's
  time and a covered party beside the policy's own time. A data enterer's time is not the header Provenance's
  `occurred`, since that Provenance also lists the informants, and its `recorded` is the document's date.
- **A family history condition's time** is its `onsetPeriod`, since `onset[x]` has no dateTime. An interval is read
  as above, and a point is both ends. When an Age Observation gives the onset age, the age is `onsetAge` and the time
  is reported (`familyhistory.onset.time-omitted`, a warning), since `onset[x]` holds one value. A condition the
  relative does not have is a note, and its time is reported the same way.
- An organizer with no time of its own takes the earliest and latest of its members' times, compared as above.

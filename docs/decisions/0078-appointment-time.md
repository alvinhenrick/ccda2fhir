# 0078: Appointment time

Status: accepted

## Context

FHIR R4 has two rules on an Appointment's time. `app-2` ("Either start and end are specified, or
neither") is `start.exists() = end.exists()`. `app-3` ("Only proposed or cancelled appointments
can be missing start/end dates") is
`(start.exists() and end.exists()) or (status in ('proposed' | 'cancelled' | 'waitlist'))`.
The Planned Encounter template (4.40) only SHOULD have an `effectiveTime` (CONF:1098-30440). ADR
0034 put `start`/`end` in the resource only when the time was an instant, else `requestedPeriod`.
The code applied that test to `low` alone:
- An appointment with no time, a date only, only `low`, only `high` or a time that does not parse
  came out `booked`, `fulfilled`, `pending` or `entered-in-error` without one or both.
- A cancelled one with only `low` had a `start` and no `end`.
- With an instant `low`, a date-only `high` was dropped without a report.
- With no instant `low`, an instant `high` went to `requestedPeriod`, not `end`.

The IG has no Appointment mapping and US Core has no Appointment profile.

## Decision

- Each end of the time is placed on its own. An instant (time and offset) is `start` or `end`;
  a date alone is the same end of `requestedPeriod`. This is ADR 0034's test applied to each end
  instead of the whole time. A single `value`, two instants or two dates give the same result as
  before. In a mixed interval, the instant is not hidden in `requestedPeriod` and the date is not
  dropped, and each end is written in one place only.
- When the status is not proposed, cancelled or waitlist (`app-3`), or when the other end is
  present (`app-2`), a missing `start` or `end` gets a data-absent-reason (`_start`, `_end`).
  The reason is the `low` or `high` nullFlavor, else the `effectiveTime` nullFlavor, else
  `unknown`. `appointment.time.absent` (info) is reported. A `requestedPeriod` date on the same
  end still says which day.
- This meets both rules. In JSON a primitive with extensions and no value is written as `_start`
  only, and FHIRPath still sees the element: `exists()` is true, and `hasValue()` is the test
  for a value ("as opposed to not having a value and just having extensions"). It is also US
  Core's rule for a required non-coded element with no data.
- Not chosen:
  - `end` copied from `low`: the document gives no end, so this would invent a zero-length
    appointment. A single `value` still fills both, as before.
  - Status `proposed`: it says no participant has finalized acceptance, and for `fulfilled` that
    the visit has not happened. The document says neither.
  - Leaving the appointment out: it would be lost.
- Info, like `practitioner.name.absent`: the resource says what the document says, that the
  time is not known, and nothing is dropped or approximated (ADR 0065).

## Consequences

Golden `small_templates` has an appointment with no time. The validator run checks it.

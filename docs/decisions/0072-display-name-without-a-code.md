# 0072: A display name without a code

Status: accepted

## Context

Some documents write a coded value with a `displayName` and no `code`, like
`<code codeSystem="2.16.840.1.113883.6.96" displayName="Latex"/>`. CDA defines `displayName` as "a name or title for
the code", so the value is malformed, but it still says what the value is. The IG's "CDA Coding → FHIR
CodeableConcept" table maps `@displayName` only to `coding.display`, which means nothing without a code, and is silent
on this case. The concept came back empty, so callers left the element out or marked it absent, and the name was
lost.

US Core's "Missing Data" rule for coded elements with an example, preferred or extensible binding: "if the source
systems has text but no coded data, only the text element is used".

## Decision

- When nothing in a coded value has a code and there is no `originalText`, a display name that names a value becomes
  `text`.
- The code system is left out. With no code it names nothing a receiver can look up. The issue is info, not a
  warning: the name is kept, and an `originalText`-only value gives the same output with no issue at all.
- Display names are trimmed, and an empty one counts as absent. A blank `code` counts as no code.
- The display name decides whether it names a value, not the `nullFlavor`. Senders write UNK or NI beside a name to
  say they have no code for it, like an allergy reaction `nullFlavor="UNK" displayName="Hives"` or a result panel's
  name, and in the documents we've seen those far outnumber the placeholders the flavor was meant to keep out. The
  flavor also lets placeholders through: `displayName="Unknown"` with no `nullFlavor`.
- A display name that only says the value is missing is a placeholder and is dropped, under any `nullFlavor` or
  none: one with no letter or digit, or, ignoring case, spacing and the punctuation around it, a v3 NullFlavor code or
  display of a flavor that says there is no value or none that can be named (`unknown`, `asked but unknown`,
  `no information`, `not applicable`, `other`, …), or `none` or `n/a`. NA and NI are left off, since a name can be
  sodium or nickel, and so are the flavors of a quantity, since a result can be "trace". The v3 NullFlavor usage notes
  say a property on an UNK value should itself mean "unknown", and these are those properties. There the concept
  stays empty and the caller's data-absent-reason stands.
- Every other display name becomes `text`, under any `nullFlavor`. MSK isn't excepted: a sender that masks a value
  doesn't name it, and "masked" is a placeholder.
- The flavor decides the report. Under no `nullFlavor`, or INV, OTH or UNC, which say the value exists but is not in
  the code system, a kept name is `coding.display.text-only` and a dropped placeholder is
  `coding.display.placeholder-dropped`. Under a flavor that says there is no value, they are
  `coding.null-flavor.display-kept` and `coding.null-flavor.display-dropped`. All are info: a kept name loses nothing,
  and a placeholder names nothing to lose.
- The first display name that isn't a placeholder is used, the value's own before its translations'. For the report,
  the value's `nullFlavor` covers its translations, and a translation's own covers that translation.
- A display name is the last resort. `originalText`, a replaced display (ADR 0027) and a NUCC grouping's wording
  (ADR 0066) come first.

## Not done

A display name with no code, on a value whose translation has a code, is still left out without a report. The concept
is not empty there, and adding `text` to it is a separate change.

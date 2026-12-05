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

- When nothing in a coded value has a code and there is no `originalText`, a display name becomes `text`
  (`coding.display.text-only`). The value's own display name comes first, then the first translation's.
- The code system is left out. With no code it names nothing a receiver can look up. The issue is info, not a
  warning: the name is kept, and an `originalText`-only value gives the same output with no issue at all.
- Display names are trimmed, and an empty one counts as absent. A blank `code` counts as no code.
- A display name is used when there is no `nullFlavor`, or under INV, OTH or UNC, which say the value exists but is
  not in the code system. C-CDA's "Value Known, Code for Value Not Known" example is OTH with `originalText`. Every
  other flavor (NI, UNK, ASKU, NAV, NASK, MSK, NA and the rest) says there is no value to name, and the v3 NullFlavor
  usage notes say a property on an UNK value should itself mean "unknown". There the concept stays empty, the
  caller's data-absent-reason stands, and the dropped display name is reported (`coding.null-flavor.display-dropped`).
  It is info, because the `nullFlavor`, not the display name, is the sender's statement about the value.
- The value's `nullFlavor` covers its translations. A translation's own `nullFlavor` covers that translation.
- A display name is the last resort. `originalText`, a replaced display (ADR 0027) and a NUCC grouping's wording
  (ADR 0066) come first.

## Not done

A display name with no code, on a value whose translation has a code, is still left out without a report. The concept
is not empty there, and adding `text` to it is a separate change.

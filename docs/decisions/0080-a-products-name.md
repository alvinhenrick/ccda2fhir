# 0080: A product's name

Status: accepted

## Context

Medication Information (4.23) and Immunization Medication Information (4.54) name their product in
`manufacturedMaterial/code`, and may also give `manufacturedMaterial/name`. The IG maps only the code: to
`medicationCodeableConcept` or `Medication.code` on its Medications page, and to `vaccineCode` on its Immunizations
page. Some documents give the code no `displayName` and no `originalText`, and name the product only in `name`. The
concept then had a code and no words. With no code that maps, the drug was marked absent, though the document names
it.

US Core's "Missing Data" rule for coded elements with an example, preferred or extensible binding: "if the source
systems has text but no coded data, only the text element is used". `MedicationRequest.medication[x]`,
`MedicationDispense.medication[x]` and `Immunization.vaccineCode` are extensible in US Core 6.1.0.

## Decision

- When the code gives the concept no `text`, the material's `name` becomes it, and the codings stay
  (`material.name.as-text`). Text the code gives comes first: its `originalText`, a replaced display (ADR 0027), a
  NUCC grouping's wording (ADR 0066) or a display name without a code (ADR 0072). That is the document's wording for
  the code itself.
- With no code, or one that maps to nothing, such as a code with only a `nullFlavor`, the name alone is the concept,
  reported the same way. The `nullFlavor` belongs to the code: it says the product isn't coded, not that it's
  unknown. ADR 0072 drops a display name under such a `nullFlavor` because the display name is part of the code,
  while the name is the material's own. A drug or vaccine named this way isn't missing, so `medication.drug.missing`
  and `immunization.vaccine.missing` aren't reported.
- The issue is info, since the name is kept.
- The parser collapses the name's whitespace, and a blank name counts as absent.
- A dispense whose own product is only named takes that name as its drug, as it takes its own code. The request it
  points to keeps its own drug.

## Not done

A name beside text the code gives is left out without a report. A `CodeableConcept` holds one text, and the code's
own wording comes first.

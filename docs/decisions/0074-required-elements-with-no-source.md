# 0074: Required elements the document has nothing for

Status: accepted

## Context

`Composition.type` (1..1), `Goal.description` (1..1), `DocumentReference.content` (1..*) and `Coverage.payor` (1..*)
were left out when the document gave nothing for them, and only the report said so. The resource was then not valid
R4, and a reader whose model requires the element could not read it, or the bundle it came in.

US Core's "Missing Data" rule: a required element with no data is still sent. A non-coded element gets the
data-absent-reason extension. A coded element with an example, preferred or extensible binding uses only `text` when
there is text but no code. With neither, it takes the value set's "unknown" concept, or else `unknown` from the
data-absent-reason code system.

## Decision

- **Composition.type** is coded, with a preferred binding to LOINC document codes, which have no "unknown"
  document. When the document code gives nothing, `type` is a coding from the data-absent-reason code system
  (`composition.type.missing`), from the code's `nullFlavor`, else `unknown`, as `date` and `author` already are
  marked absent (ADR 0020).
- **Goal.description** is coded, and US Core binds it (extensible) to a value set of all of SNOMED CT and LOINC.
  - When the code and the value give nothing, the goal's own `text` is the description. Nothing is lost, so nothing is
    reported.
  - With no text either, `description` is a coding from the data-absent-reason code system (`goal.description.missing`).
    The code is the IG's mapping of the code's `nullFlavor`, else the value's, else `unknown`. SNOMED CT's 261665006
    "Unknown" is in the value set, but it is a qualifier, not a goal, and as a coding it would read as a stated goal.
  - The goal is kept: its status, dates, progress, priority, author and the problems it addresses are data. It now
    claims `us-core-goal`, because US Core counts a data-absent-reason as present.
- **DocumentReference.content**: a Note Activity with no usable body (no text, or base64 that is not) becomes no
  DocumentReference (`note.content.missing`). A DocumentReference only points at content. US Core needs
  `content.attachment` with `data` or `url` (us-core-6), which a data-absent-reason cannot honestly give, and a
  placeholder would show a receiver an empty note. The decision is made before anything else is mapped, so no
  Practitioner or Provenance is made for a note that is not there. An unstructured body with no content is already
  left out the same way (`unstructured.content.missing`).
- **Coverage.payor** is a Reference, which is not coded. With no payer organization that has a name, it is a reference
  with only the data-absent-reason extension, `unknown` (`coverage.payor.missing`). The Coverage is kept: the member
  id, subscriber, group, plan, period and type do not depend on the payer. It claims `us-core-coverage` when
  `relationship` and `subscriberId` are present, as before.
- The issue codes stay and are still warnings: a value was defaulted or a note was dropped. Their messages now say
  what happens.

## Not done

- A payer that has an id but no name is still marked unknown. Its id could go in `payor.identifier`, or in an
  Organization whose name is marked absent, as ADR 0066 does for a Practitioner with no name.

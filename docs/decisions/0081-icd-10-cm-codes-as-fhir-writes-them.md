# 0081: ICD-10-CM codes as FHIR writes them

Status: accepted

## Context

FHIR writes ICD codes with the period ([Using ICD with FHIR](https://hl7.org/fhir/R4/icd.html): "ICD codes SHALL be
represented with the period included"), and ICD-10-CM writes its letters in upper case. Some documents write
ICD-10-CM codes without the period (`E119`) or in lower case (`e11.9`). Under ICD-10-CM's OID, its URI or its name,
such a code was kept as written, which is not how the FHIR system writes it. Under a bare `ICD-10` name (ADR 0075),
it got no system (`coding.system.invalid`, `coding.system.missing`): the form check needs upper case and the period,
and `E` and three digits is also ICD-9-CM's E code form. In ICD-10-CM the period always follows the third character,
so where it goes is known.

## Decision

- Whenever a coding's system is ICD-10-CM, however it was found, a code that has ICD-10-CM's form in upper case, as
  written or once a period follows its third character, is written that way: `E119` and `e11.9` are `E11.9`,
  `T23179A` is `T23.179A`. A code that does not, such as `V700`, an ICD-10-PCS code or one too short, is kept as
  written.
- Under ICD-10-CM's OID, a `urn:oid:` form of it, its URI or its name, a rewritten code is reported as
  `coding.code.normalized`. It is info, as `timestamp.normalized` is (ADR 0073): nothing is lost, but the sender may
  want to fix its output. A code already written as FHIR writes it is not reported.
- Under a bare `ICD-10` name, the code's form gives the system, so such a code is read as ICD-10-CM and written the
  same way. `coding.system.from-ambiguous-name` (warning) is its only report, since that already says the code's form
  was read.
- The official display (ADR 0027) is the one for the code as FHIR writes it.
- ICD-9-CM's form is checked on the code as FHIR would write it.
  - `E119` has an ICD-9-CM E code's form only for want of the period, and `E11.9` does not. Checked as written,
    `E039`, `E785` and every other `E` and three digits would stay without a system under a bare name.
  - `V700` is `V70.0`, which has ICD-9-CM's form, so a bare name gives it no system, like `V70.0` (ADR 0075).
  - `E880` has ICD-9-CM's E code form, and is ICD-10-CM's `E88.0` without the period. Under `ICD-10` it is
    `E88.0`, as the name says. Under `ICD-9` it is ICD-9-CM's, kept as written.
- A name in `codeSystem` is still read before one in `codeSystemName` (ADR 0075).
  - `codeSystem="ICD10"` with `codeSystemName="ICD-10-CM"` and `E119` reads through the bare name: `E11.9`, with
    the `coding.system.from-ambiguous-name` warning. Before, the bare name refused `E119`, and `codeSystemName` gave
    it as written (`coding.system.from-name`, info). Another system's name in `codeSystemName` is passed over the
    same way.
  - A code the bare name refuses, like `V700`, still leaves the choice to `codeSystemName`.
- `ccda_terminology::icd_10_cm_code` holds the rule, so the lookup and the coding agree on it.

## Not done

ICD-9-CM codes are not rewritten. One without its period or in lower case is kept as written under ICD-9-CM's OIDs
or name, and gets no system under a bare `ICD-9` name.

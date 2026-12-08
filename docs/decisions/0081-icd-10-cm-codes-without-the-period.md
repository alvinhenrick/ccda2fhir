# 0081: ICD-10-CM codes without the period

Status: accepted

## Context

ADR 0075 reads a bare `ICD-10` name as ICD-10-CM when the code has ICD-10-CM's form, period included, because FHIR
writes ICD codes with it ([Using ICD with FHIR](https://hl7.org/fhir/R4/icd.html): "ICD codes SHALL be represented
with the period included"). Some documents write ICD-10-CM codes without the period. `E119` under `ICD10` had no
period after its third character, and `E` and three digits is also ICD-9-CM's E code form, so its coding had no
system (`coding.system.invalid`, `coding.system.missing`). In ICD-10-CM the period always follows the third
character, so where it goes is known.

## Decision

- Under a bare `ICD-10` name, a code that has ICD-10-CM's form once a period follows its third character is read as
  ICD-10-CM, and the coding's `code` has the period: `E119` is `E11.9`, `T23179A` is `T23.179A`. It is reported as
  any code read under that name is (`coding.system.from-ambiguous-name`, warning). The official display (ADR 0027) is
  the one for the code with its period.
- ICD-9-CM's form is checked on the code with its period.
  - `E119` has an ICD-9-CM E code's form only for want of the period, and `E11.9` does not. Checked as written,
    `E039`, `E785` and every other `E` and three digits would stay without a system.
  - `V700` is `V70.0`, which has ICD-9-CM's form, so it gets no system, like `V70.0` (ADR 0075).
  - `E880` has ICD-9-CM's E code form, and is ICD-10-CM's `E88.0` without the period. Under `ICD-10` it is
    `E88.0`, as the name says. Under `ICD-9` it is ICD-9-CM's, kept as written.
- A name in `codeSystem` is still read before one in `codeSystemName` (ADR 0075).
  - `codeSystem="ICD10"` with `codeSystemName="ICD-10-CM"` and `E119` reads through the bare name: `E11.9`, with
    the `coding.system.from-ambiguous-name` warning. Before, the bare name refused `E119`, and `codeSystemName` gave
    it as written (`coding.system.from-name`, info). Another system's name in `codeSystemName` is passed over the
    same way.
  - A code the bare name refuses, like `V700`, still leaves the choice to `codeSystemName`.
- The code is rewritten only where its form decides the system. When ICD-10-CM's OID, its URI or its name gives the
  system, the system does not depend on the code, and the code is kept as written.
- `ccda_terminology::icd_10_cm_code` holds the rule, so the lookup and the coding agree on it.

## Not done

- A code without its period under ICD-10-CM's OID, URI or name is kept as written, which FHIR does not allow.
- Lower-case codes, and codes without the period under a bare `ICD-9` name, still get no system.

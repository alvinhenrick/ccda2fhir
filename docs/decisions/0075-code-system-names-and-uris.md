# 0075: A code system given as a URI or a name instead of an OID

Status: accepted

## Context

CDA's `codeSystem` is an OID (or a UUID or RUID). The IG's "CDA Coding → FHIR CodeableConcept" table maps it to
`coding.system` by "mapping OID → URI or adding urn:oid: prefix", and has no row for `codeSystemName`, which CDA
defines as "the common name of the coding system". Some documents put a name (`ICD10CM`) or a FHIR URI in
`codeSystem`, or give only `codeSystemName`. Those codings lost their system (`coding.system.invalid`,
`coding.system.missing`), so a reader could not tell what the code meant, and a server that requires a coding's
system rejected the resource.

## Decision

- An OID in `codeSystem` is mapped as before and wins. `codeSystemName` is then not read, even when it names another
  code system.
- Otherwise the system is recovered from what the document wrote, in this order, and each recovery is reported:
  - `urn:oid:` and an OID in `codeSystem`: the OID is mapped as usual (`coding.system.from-urn-oid`, info).
  - A FHIR URI that the built-in OID table maps to, compared exactly: kept as written (`coding.system.from-uri`,
    info). Any other URI is not used, because nothing says it identifies a code system.
  - A well-known code system name in `codeSystem`, else in `codeSystemName` (`coding.system.from-name`, info). The
    name gives an OID, which goes through `Terminology::system_for_oid` like any other.
- Names are compared on their letters and digits only, in any case, so `ICD10CM`, `ICD10-CM`, `ICD-10-CM` and
  `icd 10 cm` are one name.
- ICD-9-CM's diagnosis OID (`2.16.840.1.113883.6.103`) and procedure OID (`2.16.840.1.113883.6.104`) map to
  `http://hl7.org/fhir/sid/icd-9-cm`. HL7 Terminology gives that URI for both: "FHIR identifies them under the same
  system". A coding under either OID gets the URI instead of `urn:oid:`. `2.16.840.1.113883.6.2` is not mapped: HL7
  retired it for ICD-9-CM, under another URI.
- Only names of code systems in the OID table are read, and only names that stand for one of them: SNOMED CT
  (`SNOMED`, `SNOMED CT`, `SNOMEDCT_US`), LOINC, RxNorm, ICD-10-CM, ICD-10-PCS, ICD-9-CM, CPT (`CPT`, `CPT-4`), NDC,
  CVX, NUCC (`NUCC`, `Healthcare Provider Taxonomy`), CDT, NCI Thesaurus (`NCIt`), UCUM, HSLOC (`Healthcare Service
  Location`) and Source of Payment Typology (`SOPT`).
- `ICD-9-CM` does not say diagnoses or procedures, and is read as the diagnosis OID. Both OIDs give the same system,
  so a procedure code gets the right `coding.system` too.
- `HCPCS` also covers CPT, which is HCPCS level I. The table's HCPCS row is level II, so the name is read only for a
  level II code: a letter and four digits.
- `ICD-10` and `ICD-9` alone can also mean WHO's ICD-10 and ICD-9, whose codes have the same forms as the US clinical
  modifications'. C-CDA documents are US Realm (the US Realm Header requires `realmCode="US"`), where ICD-10-CM and
  ICD-9-CM are the ones used, and US Core's condition codes include both and neither of WHO's. So a bare name gives
  the clinical modification when the code has its form. The edition is an assumption, so this is a warning
  (`coding.system.from-ambiguous-name`).
  - ICD-10-CM's form is a letter, a digit, a letter or digit, then optionally a period and one to four letters or
    digits.
  - ICD-9-CM's form is three digits, `V` and two digits, or `E` and three digits for a diagnosis, or two digits for a
    procedure, then optionally a period and one or two digits (one after an `E` code).
  - FHIR writes ICD codes with the period, so a code with its decimals run on (`E119`, `25000`) gets no system, and
    neither does an ICD-10-PCS code or a code with WHO's dagger or asterisk.
  - The forms do not overlap, so neither name takes the other revision's codes. `V70.0` fits both shapes and is
    read as ICD-9-CM, because an ICD-10-CM `V` code is complete only with a seventh character.
- A name that is not listed, or one whose code does not have the form it needs, leaves the system out with
  `coding.system.invalid` or `coding.system.missing`, as before.
- A NUCC grouping code (ADR 0066) is recognised under a recovered system too, so `NUCC` with `200000000X` is kept as
  text, as it is under the OID.

## Not done

- HL7 v3 vocabulary names (`ActCode`, `RoleCode`) are not read. Some of them do not stand for one system: `Route of
  Administration` is used both for the v3 code system and for FDA's route terms in NCI Thesaurus.
- Mappers that pick a coding by its OID, such as vital signs by LOINC, still compare `codeSystem` only.

## Update

An ICD-10-CM code is written in upper case with its period, however its system was found, and a bare `ICD-10` name
reads a code written without the period or in lower case (ADR 0081).

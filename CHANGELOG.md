# Changelog

## [0.4.2](https://github.com/alvinhenrick/ccda2fhir/compare/v0.4.1...v0.4.2) - 2026-12-19

### Fixed

- *(server)* respect `--max-body-bytes` for bodies over 2 MB ([#137](https://github.com/alvinhenrick/ccda2fhir/pull/137))

## [0.4.1](https://github.com/alvinhenrick/ccda2fhir/compare/v0.4.0...v0.4.1) - 2026-12-12

### Fixed

- *(ids)* safe fallback ids, a stable id per visit's diagnosis, one report per type ([#132](https://github.com/alvinhenrick/ccda2fhir/pull/132))

## [0.4.0](https://github.com/alvinhenrick/ccda2fhir/compare/v0.3.3...v0.4.0) - 2026-12-10

### Added

- *(ids)* derive resource ids from the source document's own ids ([#124](https://github.com/alvinhenrick/ccda2fhir/pull/124))

## [0.3.3](https://github.com/alvinhenrick/ccda2fhir/compare/v0.3.2...v0.3.3) - 2026-12-09

### Fixed

- *(coding)* write UNII and DICOM codes under their FHIR system URIs ([#118](https://github.com/alvinhenrick/ccda2fhir/pull/118))

## [0.3.2](https://github.com/alvinhenrick/ccda2fhir/compare/v0.3.1...v0.3.2) - 2026-12-09

### Fixed

- *(coding)* keep a display name under any nullFlavor unless it only says the value is missing ([#111](https://github.com/alvinhenrick/ccda2fhir/pull/111))
- *(coding)* write every ICD-10-CM code in upper case with its period ([#109](https://github.com/alvinhenrick/ccda2fhir/pull/109))
- *(coding)* read an ICD-10-CM code written without its period under a bare ICD-10 name ([#109](https://github.com/alvinhenrick/ccda2fhir/pull/109))

## [0.3.1](https://github.com/alvinhenrick/ccda2fhir/compare/v0.3.0...v0.3.1) - 2026-12-07

### Fixed

- *(medication)* keep a product's manufacturedMaterial name as the drug's or vaccine's text ([#105](https://github.com/alvinhenrick/ccda2fhir/pull/105))

## [0.3.0](https://github.com/alvinhenrick/ccda2fhir/compare/v0.2.1...v0.3.0) - 2026-12-07

### Fixed

- *(time)* [**breaking**] read more timestamp forms, and keep time intervals, timings and appointment times within FHIR's rules
- *(timestamp)* read ISO 8601, RFC 3339 and RFC 5322 timestamps, and colon offsets

### Other

- Merge remote-tracking branch 'upstream/main' into fix-timestamp-formats

## [0.2.0](https://github.com/alvinhenrick/ccda2fhir/compare/v0.1.2...v0.2.0) - 2026-12-05

### Added

- [**breaking**] make serde_json arbitrary_precision optional for the library ([#99](https://github.com/alvinhenrick/ccda2fhir/pull/99))

## 0.1.0

First release. A C-CDA to FHIR R4 converter in Rust, library first, with a command line tool and an
HTTP service.

### Conversion

- C-CDA R2.1 and 3.0 documents to a FHIR R4 (4.0.1) bundle claiming US Core 6.1.0 profiles only where the
  required elements exist. USCDI v1 and v3 data classes are covered; see `docs/uscdi.md` and `docs/coverage.md`
  for every element and the few known gaps.
- Patient and demographics, problems, health concerns, allergies, medications (and planned medications,
  supply and dispense), immunizations, vital signs, results and specimens, procedures, encounters (with links
  and reasons), social history and SDOH, family history, devices and UDI, goals, care plans, care teams,
  coverage, service requests and referrals, assessments, notes and unstructured documents, imaging studies,
  advance directives, Composition with narrative, and Provenance.
- Never invents values: missing required elements carry a data-absent-reason. Anything lossy is listed in a
  report with a stable, document-free code. Output is deterministic.
- Official-display policy for well-known codes (ADR 0027), OID to URI mapping, optional LOINC class table.

### Quality

- Golden tests on synthetic fixtures; the HL7 validator (US Core 6.1.0) runs in CI on the fixtures and on the
  19 complete documents of the HL7 C-CDA examples (a handful of documented source-data errors remain).
- Fuzzing of the parser and converter, `cargo deny` for licences and advisories, a Docker image with a
  validator test rig.

### Service and CLI

- `ccda2fhir convert`, `serve` and `healthcheck`. `POST /convert` takes XML, base64 JSON or a
  DocumentReference, returns the bundle with a per-document status, and `?report=true` adds the report.
- Optional JWT bearer authentication (RS256 and ES256, JWKS by URL or inline, issuer, audience, scope).
  See ADR 0067.

### Not in 0.1

Web UI, WASM build, TLS termination, per-client rate limits and audit export. ONC certification is not a goal.

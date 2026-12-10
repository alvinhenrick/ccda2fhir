# 0082: Resource ids from the source document's own ids

Status: proposed

## Context

Ids are positions (`condition-2`, ADR 0003) and `fullUrl`s derive from the document id. A new document that overlaps the
last one, or the same one with an entry added, names the same entry differently. Issue #123 proposes deriving ids from
the entry's own CDA `id`, based on Jeffrey Fagerberg's measurements on real documents.

Two public sample sets (523 documents) show what source ids can and cannot be trusted for:

- Different entries share one id inside a document, such as every reading of a panel.
- Different patients' documents reuse clinical entry ids, often UUIDs copied from HL7's examples. With a hash of only the
  namespace, type and source id, 60 ids named entries with different codes for people with different family names. A
  consumer that updates by id would write one patient's record over another's.

## Decision

- `Options.ids` takes an `IdStrategy`. Without one nothing changes: position ids, and `fullUrl`s from the document id.
- `SourceIds::new(namespace)` is the built-in strategy. The id is a UUID v5 under the caller's namespace of
  `<resourceType>|<patient id or empty>|<system>|<value>`.
- The identifier used is the resource's first with a system and a value that is not a social security number. It comes
  from the element the resource maps from, so a concern act's id does not name its observation's Condition.
- **Clinical resources are scoped to the patient** (a change from #123). Everything except Patient, Practitioner,
  Organization and Location hashes the patient's derived id. If the patient has none, they all keep position ids
  (`id.patient.unavailable`).
- For the Patient, an OID with no extension is passed over: it names the issuer, so every patient of that sender would be
  one.
- The converter guards every strategy. Resources given the same id keep position ids unless they are identical apart from
  the id (`id.source.shared`). Identical copies become one resource, and references follow (`id.source.collapsed`).
- A renamed resource's `fullUrl` is `urn:uuid:<id>`, with no part of the document id in it.
- Every other fallback is reported (`id.source.absent`, `id.source.declined`). Messages hold resource types and position
  ids only. Provenance is not reported: R4 gives it no identifier.

## Consequences

- On the two sample sets 45% of resources get a derived id: Practitioner 91%, Patient 71%, Condition 51%, Observation
  50%, MedicationRequest 36%. These are test documents, so real senders will differ.
- A derived id is stable only while the sender keeps both the entry id and the patient id.
- Two documents that give different people the same patient id still collide. In the sample sets 5 patient ids do this
  (short test numbers such as `3` and `78`), and 74 of 4,647 derived clinical ids are shared across family names because
  of it. Identifier-based matching has the same limit.
- Practitioner, Organization and Location ids are not tied to the patient, so a sender that reuses one provider id for two
  providers merges them.
- A sender that reuses an entry id for a different record of the same patient in a later document gives both one id.
  Nothing inside one document can show this.
- A v5 UUID is an unsalted SHA-1. Whoever knows the namespace can recover a record number from a Patient id by trying
  values, so the namespace is a secret.
- Consumers still need `identifier` (conditional create) or their own matching.
- `Options` has a new field, which breaks a struct literal written without `..Options::default()`.

## Not done

Content hashing, patient matching, a keyed hash (HMAC) in place of v5, and command line or service flags for the
namespace.

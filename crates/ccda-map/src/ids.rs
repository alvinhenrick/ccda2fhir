//! Resource ids that come from the source document's own ids (ADR 0082).
//!
//! By default a resource's id is its position (`condition-2`, ADR 0003). With an [`IdStrategy`],
//! [`assign_ids`] runs once over the finished resources and replaces those ids where the strategy
//! can name the resource, then rewrites every reference to match. Mappers do not know about it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde_json::Value;
use uuid::Uuid;

use crate::Report;

/// Identifier systems that are never hashed into an id: a social security number is not a key we
/// want to be recoverable from a resource id.
const SSN_SYSTEMS: [&str; 2] = [
    "http://hl7.org/fhir/sid/us-ssn",
    "urn:oid:2.16.840.1.113883.4.1",
];

/// Resources that stand for someone or something shared between patients, or for the patient.
/// Their id does not depend on who the document is about.
const NOT_PATIENT_SCOPED: [&str; 4] = ["Patient", "Practitioner", "Organization", "Location"];

/// What an [`IdStrategy`] is told about one resource.
#[derive(Debug)]
#[non_exhaustive]
pub struct IdSource<'a> {
    /// The resource as mapped, still carrying its position id.
    pub resource: &'a Value,
    /// Its `resourceType`.
    pub resource_type: &'a str,
    /// The first source identifier with a system and a value that is not a social security number.
    pub identifier: Option<(&'a str, &'a str)>,
    /// The patient's derived id. `None` for the Patient itself, and for every resource of a
    /// document whose patient the strategy could not name.
    pub patient: Option<Uuid>,
    /// The first usable source identifier of the Encounter this resource's `encounter` points at,
    /// when that Encounter is in the same bundle.
    pub encounter: Option<(&'a str, &'a str)>,
}

impl IdSource<'_> {
    /// True if the resource belongs to one patient (everything but Patient, Practitioner,
    /// Organization and Location).
    #[must_use]
    pub fn is_patient_scoped(&self) -> bool {
        !NOT_PATIENT_SCOPED.contains(&self.resource_type)
    }

    /// True for a Condition whose category is `encounter-diagnosis`. It is a Condition of its own,
    /// and carries the same source identifier as the problem-list copy of the same problem.
    #[must_use]
    pub fn is_encounter_diagnosis(&self) -> bool {
        self.resource_type == "Condition" && is_encounter_diagnosis(self.resource)
    }
}

fn is_encounter_diagnosis(condition: &Value) -> bool {
    let category = &condition["category"];
    let concepts = match category.as_array() {
        Some(list) => list.as_slice(),
        None => std::slice::from_ref(category),
    };
    concepts.iter().any(|concept| {
        concept["coding"]
            .as_array()
            .is_some_and(|codings| codings.iter().any(|c| c["code"] == "encounter-diagnosis"))
    })
}

/// Chooses resource ids. [`SourceIds`] is the built-in one.
pub trait IdStrategy: fmt::Debug + Send + Sync {
    /// The id of a resource, or `None` to keep its position id.
    ///
    /// The converter guards the result: if two resources get the same id and are not identical,
    /// both keep their position ids; if they are identical, one is kept.
    fn id(&self, source: &IdSource<'_>) -> Option<Uuid>;
}

/// Ids hashed (UUID v5) from a caller's namespace, the resource type, the patient and the source
/// identifier.
///
/// The name that is hashed is `<resourceType>|<patient id or empty>|<system>|<value>`. A resource
/// that belongs to a patient gets no id when the patient has none: documents reuse entry ids
/// between patients, and two patients' records must never share a resource id.
///
/// An encounter diagnosis also hashes the identifier of its encounter, as `|<system>|<value>`
/// after the rest: it has the same source identifier as the problem-list copy of the problem, and
/// each visit's diagnosis is a record of its own. One whose encounter has no identifier gets no id.
///
/// A v5 UUID is an unsalted SHA-1. Keep the namespace secret: whoever knows it can find a medical
/// record number from a Patient id by trying values.
#[derive(Clone, Copy)]
pub struct SourceIds {
    namespace: Uuid,
}

impl SourceIds {
    /// Ids under `namespace`. Use one namespace per deployment, and keep it: another namespace
    /// gives every resource another id.
    #[must_use]
    pub fn new(namespace: Uuid) -> Self {
        Self { namespace }
    }
}

impl fmt::Debug for SourceIds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SourceIds { namespace: <redacted> }")
    }
}

impl IdStrategy for SourceIds {
    fn id(&self, source: &IdSource<'_>) -> Option<Uuid> {
        let (system, value) = source.identifier?;
        let patient = if source.is_patient_scoped() {
            source.patient?.to_string()
        } else {
            String::new()
        };
        let mut name = format!("{}|{patient}|{system}|{value}", source.resource_type);
        if source.is_encounter_diagnosis() {
            let (encounter_system, encounter_value) = source.encounter?;
            name = format!("{name}|{encounter_system}|{encounter_value}");
        }
        Some(Uuid::new_v5(&self.namespace, name.as_bytes()))
    }
}

/// The first identifier of a resource that can name it.
///
/// For the Patient, an OID with no extension is passed over: documents use it to name the system
/// that issued the id, not the person, so every patient of that sender would be one.
fn usable_identifier(resource: &Value) -> Option<(&str, &str)> {
    let patient = type_of(resource) == "Patient";
    // Composition.identifier is one Identifier, everywhere else it is a list.
    let identifier = &resource["identifier"];
    let list = match identifier.as_array() {
        Some(list) => list.as_slice(),
        None => std::slice::from_ref(identifier),
    };
    list.iter().find_map(|i| {
        let system = i["system"].as_str().filter(|s| !s.is_empty())?;
        let value = i["value"].as_str().filter(|v| !v.is_empty())?;
        let bare_oid = system == "urn:ietf:rfc:3986" && value.starts_with("urn:oid:");
        (!SSN_SYSTEMS.contains(&system) && !(patient && bare_oid)).then_some((system, value))
    })
}

fn type_of(resource: &Value) -> &str {
    resource["resourceType"].as_str().unwrap_or("Unknown")
}

/// Everything but the id, which differs between two copies of one entry by construction.
fn same_content(a: &Value, b: &Value) -> bool {
    match (a.as_object(), b.as_object()) {
        (Some(a), Some(b)) => {
            a.len() == b.len() && a.iter().all(|(k, v)| k == "id" || b.get(k) == Some(v))
        }
        _ => false,
    }
}

/// Replace position ids with the strategy's ids and rewrite references to match.
///
/// `entries` are the bundle's `(fullUrl, resource)` pairs. A renamed resource's `fullUrl` is
/// `urn:uuid:<id>`, so it does not depend on the document. A resource that cannot be named keeps
/// its `fullUrl`, which is derived from the document's id and its position, and takes that uuid as
/// its id: every id in the bundle is then safe to write to a server, and an id that is not derived
/// from the source is still not the same one in another document.
///
/// Fallbacks are reported once per resource type and reason, with a count. Messages hold resource
/// types and counts, never document values.
pub fn assign_ids(
    entries: &mut Vec<(String, Value)>,
    strategy: &dyn IdStrategy,
    report: &mut Report,
) {
    let patient = entries
        .iter()
        .find(|(_, r)| type_of(r) == "Patient")
        .and_then(|(_, r)| {
            strategy.id(&IdSource {
                resource: r,
                resource_type: "Patient",
                identifier: usable_identifier(r),
                patient: None,
                encounter: None,
            })
        });

    // How many resources of each type fell back, by reason.
    let mut fallbacks = Tally::default();
    // Which entries ask for which id.
    let mut wanted: BTreeMap<Uuid, Vec<usize>> = BTreeMap::new();
    {
        let by_url: BTreeMap<&str, &Value> = entries
            .iter()
            .map(|(url, resource)| (url.as_str(), resource))
            .collect();
        for (index, (_, resource)) in entries.iter().enumerate() {
            let resource_type = type_of(resource);
            // R4 Provenance has no identifier, so it can never be named from the source.
            if resource_type == "Provenance" {
                continue;
            }
            let encounter = resource["encounter"]["reference"]
                .as_str()
                .and_then(|url| by_url.get(url))
                .filter(|encounter| type_of(encounter) == "Encounter")
                .and_then(|encounter| usable_identifier(encounter));
            let source = IdSource {
                resource,
                resource_type,
                identifier: usable_identifier(resource),
                patient: if resource_type == "Patient" {
                    None
                } else {
                    patient
                },
                encounter,
            };
            match strategy.id(&source) {
                Some(id) => wanted.entry(id).or_default().push(index),
                None if source.identifier.is_none() => {
                    fallbacks.add("id.source.absent", resource_type)
                }
                None if source.is_patient_scoped() && patient.is_none() => {
                    fallbacks.add("id.patient.unavailable", resource_type);
                }
                None => fallbacks.add("id.source.declined", resource_type),
            }
        }
    }

    // Old url to new url, for references; and the entries that are copies of another.
    let mut renamed: BTreeMap<String, String> = BTreeMap::new();
    let mut copies: Vec<usize> = Vec::new();
    let mut collapsed: BTreeSet<String> = BTreeSet::new();
    for (id, indexes) in wanted {
        let Some((&first, rest)) = indexes.split_first() else {
            continue;
        };
        if !rest
            .iter()
            .all(|&i| same_content(&entries[first].1, &entries[i].1))
        {
            for &i in &indexes {
                fallbacks.add("id.source.shared", type_of(&entries[i].1));
            }
            continue;
        }
        let url = format!("urn:uuid:{id}");
        for &i in &indexes {
            renamed.insert(entries[i].0.clone(), url.clone());
        }
        if !rest.is_empty() {
            for _ in rest {
                fallbacks.add("id.source.collapsed", type_of(&entries[first].1));
            }
            copies.extend_from_slice(rest);
            collapsed.insert(url.clone());
        }
        entries[first].1["id"] = Value::String(id.to_string());
        entries[first].0 = url;
    }
    fallbacks.report(report);

    copies.sort_unstable();
    for i in copies.into_iter().rev() {
        entries.remove(i);
    }
    for (url, resource) in entries.iter_mut() {
        // A renamed resource already has this id. A fallback takes the uuid of its own fullUrl.
        if let Some(uuid) = url.strip_prefix("urn:uuid:") {
            resource["id"] = Value::String(uuid.to_owned());
        }
        rewrite(resource, &renamed, &collapsed);
    }
}

/// Fallbacks and collapsed copies, counted per reason and resource type.
#[derive(Default)]
struct Tally(BTreeMap<(&'static str, String), usize>);

impl Tally {
    fn add(&mut self, code: &'static str, resource_type: &str) {
        *self.0.entry((code, resource_type.to_owned())).or_default() += 1;
    }

    fn report(self, report: &mut Report) {
        for ((code, resource_type), n) in self.0 {
            let message = match code {
                "id.source.absent" => format!(
                    "{n} {resource_type} resources have no usable source identifier; each got an id of its own in this document, not one that is stable across documents"
                ),
                "id.patient.unavailable" => format!(
                    "the patient has no derived id, so {n} {resource_type} resources with a source identifier got ids of their own in this document"
                ),
                "id.source.declined" => format!(
                    "the id strategy gave {n} {resource_type} resources no id; each got an id of its own in this document"
                ),
                "id.source.shared" => format!(
                    "{n} {resource_type} resources share a source identifier with a different entry; each got an id of its own in this document"
                ),
                _ => format!(
                    "{n} identical copies of {resource_type} resources were collapsed into the first one"
                ),
            };
            report.info(code, message);
        }
    }
}

/// Point every `reference` at the new urls. A list that referred to two copies of one entry would
/// now name it twice, so such a repeat is removed.
fn rewrite(value: &mut Value, renamed: &BTreeMap<String, String>, collapsed: &BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                match child {
                    Value::String(s) if key == "reference" => {
                        if let Some(new) = renamed.get(s.as_str()) {
                            s.clone_from(new);
                        }
                    }
                    _ => rewrite(child, renamed, collapsed),
                }
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                rewrite(item, renamed, collapsed);
            }
            if !collapsed.is_empty() {
                let mut seen = BTreeSet::new();
                items.retain(|item| !refers_to(item, collapsed) || seen.insert(item.to_string()));
            }
        }
        _ => {}
    }
}

/// True if there is a reference to one of `urls` anywhere inside `value`.
fn refers_to(value: &Value, urls: &BTreeSet<String>) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, child)| match child {
            Value::String(s) if key == "reference" => urls.contains(s),
            _ => refers_to(child, urls),
        }),
        Value::Array(items) => items.iter().any(|item| refers_to(item, urls)),
        _ => false,
    }
}

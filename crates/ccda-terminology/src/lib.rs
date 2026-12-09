//! Code system helpers.
//!
//! C-CDA identifies code systems by OID; FHIR uses URIs. This crate owns that translation behind a
//! trait so callers can later swap in a richer implementation (for example one backed by a
//! terminology server) without touching the mappers. It also reads a code system that a document
//! gives as a URI or a well-known name instead of an OID.

use std::borrow::Cow;

/// True if `s` looks like an OID: two or more dot-separated groups of digits.
#[must_use]
pub fn is_oid(s: &str) -> bool {
    s.split('.').count() >= 2
        && s.split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// Translates between C-CDA code system OIDs and FHIR system URIs.
pub trait Terminology {
    /// The FHIR system URI for a code system OID, if known.
    fn oid_to_uri(&self, oid: &str) -> Option<&str>;

    /// Like [`Terminology::oid_to_uri`], but falls back to the `urn:oid:` form that FHIR allows
    /// for code systems without a canonical URI.
    fn system_for_oid(&self, oid: &str) -> String {
        match self.oid_to_uri(oid) {
            Some(uri) => uri.to_owned(),
            None => format!("urn:oid:{oid}"),
        }
    }

    /// True if the OID names an identifier system such as SSN or NPI (as opposed to a code
    /// system). The IG says the OID itself must never be sent as an identifier value for these.
    fn is_identifier_system(&self, oid: &str) -> bool;

    /// The `CLASSTYPE` of a LOINC code, when this implementation knows it. The default does not.
    fn loinc_class(&self, _code: &str) -> Option<LoincClass> {
        None
    }

    /// The official display for a code, when this implementation knows it (see
    /// [`official_display`] for the built-in rows). The default uses only those.
    fn official_display(&self, system: &str, code: &str) -> Option<String> {
        official_display(system, code).map(str::to_owned)
    }

    /// The FHIR system for a coded value's `codeSystem`, `codeSystemName` and code, and where it
    /// came from, or `None` if none of them gives one.
    ///
    /// An OID in `codeSystem` wins, and the name is then not read. Otherwise the system comes
    /// from a `urn:oid:` URI or a FHIR system URI of the built-in table in `codeSystem`, or from
    /// a well-known code system name in `codeSystem`, then in `codeSystemName`. Every OID found,
    /// named or not, is mapped by [`Terminology::system_for_oid`]. See
    /// `docs/decisions/0075-code-system-names-and-uris.md`.
    fn system_for_code(
        &self,
        code_system: Option<&str>,
        code_system_name: Option<&str>,
        code: &str,
    ) -> Option<(String, SystemSource)> {
        if let Some(system) = code_system {
            if is_oid(system) {
                return Some((self.system_for_oid(system), SystemSource::Oid));
            }
            if let Some(oid) = system.strip_prefix("urn:oid:").filter(|oid| is_oid(oid)) {
                return Some((self.system_for_oid(oid), SystemSource::UrnOid));
            }
            if BUILTIN.iter().any(|&(_, uri)| uri == system) {
                return Some((system.to_owned(), SystemSource::Uri));
            }
        }
        code_system
            .into_iter()
            .chain(code_system_name)
            .find_map(|name| oid_for_name(name, code))
            .map(|(oid, source)| (self.system_for_oid(oid), source))
    }
}

/// Where [`Terminology::system_for_code`] found a coding's system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemSource {
    /// `codeSystem` is an OID.
    Oid,
    /// `codeSystem` is an OID written as a `urn:oid:` URI.
    UrnOid,
    /// `codeSystem` is the FHIR URI of a code system in the built-in table.
    Uri,
    /// A name that stands for one code system.
    Name,
    /// A name that can mean more than one code system, read as the one US documents mean by it
    /// because the code has that system's form: `ICD-10` or `ICD-9` alone with a code of the US
    /// clinical modification's form, though WHO's ICD-10 and ICD-9 have codes of the same form.
    /// Under `ICD-10`, the code may be in lower case or leave out its period, as
    /// [`icd_10_cm_code`] allows.
    AmbiguousName,
}

/// The `CLASSTYPE` of a LOINC code: which broad kind of observation it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoincClass {
    /// 1: laboratory.
    Laboratory,
    /// 2: clinical (vital signs, EKG, and similar tests).
    Clinical,
    /// 3: claims attachments.
    Claims,
    /// 4: surveys and questionnaires.
    Survey,
}

/// LOINC `CLASSTYPE` for each code, loaded from a LOINC release (`Loinc.csv`).
///
/// LOINC is licensed separately, so the library does not bundle it. When a table is supplied the
/// converter sets result categories from it; without one it keeps its documented default.
#[derive(Debug, Clone, Default)]
pub struct LoincTable {
    classes: std::collections::HashMap<String, LoincClass>,
    /// `LONG_COMMON_NAME` per code, when the file has that column.
    names: std::collections::HashMap<String, String>,
}

impl LoincTable {
    /// Read the `LOINC_NUM` and `CLASSTYPE` columns of a `Loinc.csv` file's text.
    ///
    /// Returns `None` if the header has neither column. Rows that do not parse are skipped.
    #[must_use]
    pub fn from_csv(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        let header = split_csv(lines.next()?.trim_start_matches('\u{feff}'));
        let num = header.iter().position(|h| h == "LOINC_NUM")?;
        let class = header.iter().position(|h| h == "CLASSTYPE")?;
        let long_name = header.iter().position(|h| h == "LONG_COMMON_NAME");
        let mut classes = std::collections::HashMap::new();
        let mut names = std::collections::HashMap::new();
        for line in lines {
            let row = split_csv(line);
            let (Some(code), Some(kind)) = (row.get(num), row.get(class)) else {
                continue;
            };
            let kind = match kind.as_str() {
                "1" => LoincClass::Laboratory,
                "2" => LoincClass::Clinical,
                "3" => LoincClass::Claims,
                "4" => LoincClass::Survey,
                _ => continue,
            };
            classes.insert(code.clone(), kind);
            if let Some(name) = long_name
                .and_then(|i| row.get(i))
                .filter(|n| !n.trim().is_empty())
            {
                names.insert(code.clone(), name.clone());
            }
        }
        Some(Self { classes, names })
    }

    /// Number of codes in the table.
    #[must_use]
    pub fn len(&self) -> usize {
        self.classes.len()
    }

    /// True if the table has no codes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.classes.is_empty()
    }
}

/// Split one CSV line into fields, honouring double quotes and doubled quotes inside them.
/// A quoted field that spans lines is not supported (`Loinc.csv` keeps each row on one line).
fn split_csv(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            ('"', _) => quoted = !quoted,
            (',', false) => out.push(std::mem::take(&mut field)),
            (c, _) => field.push(c),
        }
    }
    out.push(field);
    out
}

impl Terminology for LoincTable {
    fn oid_to_uri(&self, oid: &str) -> Option<&str> {
        BuiltinTerminology.oid_to_uri(oid)
    }

    fn is_identifier_system(&self, oid: &str) -> bool {
        BuiltinTerminology.is_identifier_system(oid)
    }

    fn loinc_class(&self, code: &str) -> Option<LoincClass> {
        self.classes.get(code).copied()
    }

    /// LOINC displays come from the table's long common names (the display the validator
    /// accepts); other systems use the built-in rows.
    fn official_display(&self, system: &str, code: &str) -> Option<String> {
        if system == "http://loinc.org" {
            if let Some(name) = self.names.get(code) {
                return Some(name.clone());
            }
        }
        official_display(system, code).map(str::to_owned)
    }
}

/// OID to URI pairs bundled with the library.
///
/// NOTE: every row must be checked against the HL7 OID registry and the FHIR terminology pages
/// before a release. Tracked in the coverage matrix work.
const BUILTIN: &[(&str, &str)] = &[
    ("2.16.840.1.113883.6.96", "http://snomed.info/sct"),
    ("2.16.840.1.113883.6.1", "http://loinc.org"),
    (
        "2.16.840.1.113883.5.140",
        "http://terminology.hl7.org/CodeSystem/v3-TribalEntityUS",
    ),
    (
        "2.16.840.1.113883.5.88",
        "http://terminology.hl7.org/CodeSystem/v3-ParticipationFunction",
    ),
    (
        "2.16.840.1.113883.18.317",
        "http://terminology.hl7.org/CodeSystem/v2-0493",
    ),
    (
        "2.16.840.1.113883.5.1076",
        "http://terminology.hl7.org/CodeSystem/v3-ReligiousAffiliation",
    ),
    (
        "2.16.840.1.113883.5.60",
        "http://terminology.hl7.org/CodeSystem/v3-LanguageAbilityMode",
    ),
    (
        "2.16.840.1.113883.5.61",
        "http://terminology.hl7.org/CodeSystem/v3-LanguageAbilityProficiency",
    ),
    (
        "2.16.840.1.113883.6.88",
        "http://www.nlm.nih.gov/research/umls/rxnorm",
    ),
    ("2.16.840.1.113883.12.292", "http://hl7.org/fhir/sid/cvx"),
    // CDC's own OID for CVX; real documents use both.
    ("2.16.840.1.113883.6.59", "http://hl7.org/fhir/sid/cvx"),
    (
        "2.16.840.1.113883.5.110",
        "http://terminology.hl7.org/CodeSystem/v3-RoleClass",
    ),
    (
        "2.16.840.1.113883.5.112",
        "http://terminology.hl7.org/CodeSystem/v3-RouteOfAdministration",
    ),
    (
        "2.16.840.1.113883.12.443",
        "http://terminology.hl7.org/CodeSystem/v2-0443",
    ),
    ("2.16.840.1.113883.6.13", "http://www.ada.org/cdt"),
    (
        "2.16.840.1.113883.6.101",
        "http://nucc.org/provider-taxonomy",
    ),
    (
        "2.16.840.1.113883.5.83",
        "http://terminology.hl7.org/CodeSystem/v3-ObservationInterpretation",
    ),
    (
        "2.16.840.1.113883.5.4",
        "http://terminology.hl7.org/CodeSystem/v3-ActCode",
    ),
    (
        "2.16.840.1.113883.6.90",
        "http://hl7.org/fhir/sid/icd-10-cm",
    ),
    // ICD-9-CM diagnosis and procedure codes: an OID each, one FHIR system.
    (
        "2.16.840.1.113883.6.103",
        "http://hl7.org/fhir/sid/icd-9-cm",
    ),
    (
        "2.16.840.1.113883.6.104",
        "http://hl7.org/fhir/sid/icd-9-cm",
    ),
    ("2.16.840.1.113883.6.69", "http://hl7.org/fhir/sid/ndc"),
    // UNII and DICOM's controlled terminology, as FHIR's code system registry gives them
    // (https://hl7.org/fhir/R4/terminologies-systems.html).
    ("2.16.840.1.113883.4.9", "http://fdasis.nlm.nih.gov"),
    (
        "1.2.840.10008.2.16.4",
        "http://dicom.nema.org/resources/ontology/DCM",
    ),
    (
        "2.16.840.1.113883.5.8",
        "http://terminology.hl7.org/CodeSystem/v3-ActReason",
    ),
    (
        "2.16.840.1.113883.3.26.1.1",
        "http://ncicb.nci.nih.gov/xml/owl/EVS/Thesaurus.owl",
    ),
    ("2.16.840.1.113883.6.8", "http://unitsofmeasure.org"),
    ("2.16.840.1.113883.6.12", "http://www.ama-assn.org/go/cpt"),
    (
        "2.16.840.1.113883.5.2",
        "http://terminology.hl7.org/CodeSystem/v3-MaritalStatus",
    ),
    (
        "2.16.840.1.113883.5.111",
        "http://terminology.hl7.org/CodeSystem/v3-RoleCode",
    ),
    (
        "2.16.840.1.113883.6.4",
        "http://www.cms.gov/Medicare/Coding/ICD10",
    ),
    (
        "2.16.840.1.113883.6.285",
        "http://www.cms.gov/Medicare/Coding/HCPCSReleaseCodeSets",
    ),
    (
        "2.16.840.1.113883.5.1",
        "http://terminology.hl7.org/CodeSystem/v3-AdministrativeGender",
    ),
    (
        "2.16.840.1.113883.5.1008",
        "http://terminology.hl7.org/CodeSystem/v3-NullFlavor",
    ),
    // CDC Healthcare Service Location (HSLOC).
    (
        "2.16.840.1.113883.6.259",
        "https://www.cdc.gov/nhsn/cdaportal/terminology/codesystem/hsloc.html",
    ),
    // Source of Payment Typology (PHDSC).
    ("2.16.840.1.113883.3.221.5", "https://nahdo.org/sopt"),
    ("2.16.840.1.113883.4.1", "http://hl7.org/fhir/sid/us-ssn"),
    ("2.16.840.1.113883.4.6", "http://hl7.org/fhir/sid/us-npi"),
];

/// OIDs that identify people or organizations rather than concepts.
const IDENTIFIER_SYSTEMS: &[&str] = &["2.16.840.1.113883.4.1", "2.16.840.1.113883.4.6"];

/// The default, offline [`Terminology`] implementation.
#[derive(Debug, Default, Clone, Copy)]
pub struct BuiltinTerminology;

impl Terminology for BuiltinTerminology {
    fn oid_to_uri(&self, oid: &str) -> Option<&str> {
        BUILTIN
            .iter()
            .find(|(known, _)| *known == oid)
            .map(|(_, uri)| *uri)
    }

    fn is_identifier_system(&self, oid: &str) -> bool {
        IDENTIFIER_SYSTEMS.contains(&oid)
    }
}

/// The OID of a code system that a document named instead of identifying, for the names that
/// stand for one code system in [`BUILTIN`]. Only letters and digits count, in any case, so
/// `ICD-10-CM`, `ICD10-CM`, `ICD10CM` and `icd 10 cm` are one name.
fn oid_for_name(name: &str, code: &str) -> Option<(&'static str, SystemSource)> {
    const ICD_10_CM: &str = "2.16.840.1.113883.6.90";
    // ICD-9-CM's diagnosis OID. A name does not say diagnoses or procedures, and the procedure
    // OID maps to the same system.
    const ICD_9_CM: &str = "2.16.840.1.113883.6.103";
    let name: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let oid = match name.as_str() {
        "SNOMED" | "SNOMEDCT" | "SNOMEDCTUS" => "2.16.840.1.113883.6.96",
        "LOINC" => "2.16.840.1.113883.6.1",
        "RXNORM" => "2.16.840.1.113883.6.88",
        "ICD10CM" => ICD_10_CM,
        "ICD10PCS" => "2.16.840.1.113883.6.4",
        "ICD9CM" => ICD_9_CM,
        "CPT" | "CPT4" => "2.16.840.1.113883.6.12",
        // HCPCS level I is CPT; only a level II code says level II is meant.
        "HCPCS" if has_hcpcs_level_ii_form(code) => "2.16.840.1.113883.6.285",
        "NDC" => "2.16.840.1.113883.6.69",
        "CVX" => "2.16.840.1.113883.12.292",
        "NUCC" | "HEALTHCAREPROVIDERTAXONOMY" => "2.16.840.1.113883.6.101",
        "CDT" => "2.16.840.1.113883.6.13",
        "NCITHESAURUS" | "NCIT" => "2.16.840.1.113883.3.26.1.1",
        "UCUM" => "2.16.840.1.113883.6.8",
        "HSLOC" | "HEALTHCARESERVICELOCATION" => "2.16.840.1.113883.6.259",
        "SOPT" | "SOURCEOFPAYMENTTYPOLOGY" => "2.16.840.1.113883.3.221.5",
        // ICD-10 and ICD-9 alone could be WHO's.
        "ICD10" if icd_10_cm_code(code).is_some() => {
            return Some((ICD_10_CM, SystemSource::AmbiguousName))
        }
        "ICD9" if has_icd_9_cm_form(code) => return Some((ICD_9_CM, SystemSource::AmbiguousName)),
        _ => return None,
    };
    Some((oid, SystemSource::Name))
}

/// `code` as FHIR writes it in ICD-10-CM, if in upper case it has ICD-10-CM's form as written or
/// once a period follows its third character, where ICD-10-CM puts it: `e119` is `E11.9`. Some
/// documents write lower case or leave the period out. A code with ICD-9-CM's form once the period
/// is in is not ICD-10-CM's (`V700` is `V70.0`), but one with that form only without it is
/// (`E119`). The code is borrowed when it is already written as FHIR writes it.
#[must_use]
pub fn icd_10_cm_code(code: &str) -> Option<Cow<'_, str>> {
    if has_icd_10_cm_form(code) {
        return Some(Cow::Borrowed(code));
    }
    let upper = code.to_ascii_uppercase();
    if has_icd_10_cm_form(&upper) {
        return Some(Cow::Owned(upper));
    }
    let (category, rest) = upper.split_at_checked(3)?;
    let with_period = format!("{category}.{rest}");
    has_icd_10_cm_form(&with_period).then_some(Cow::Owned(with_period))
}

/// True if `code` has ICD-10-CM's form: a letter, a digit, a letter or digit, then optionally a
/// period and one to four letters or digits (`I10`, `E11.9`, `T23.179A`). FHIR writes ICD codes
/// with the period. A code that also has ICD-9-CM's form (`V70.0`) is ICD-9-CM's: an ICD-10-CM
/// `V` code is complete only with a seventh character.
fn has_icd_10_cm_form(code: &str) -> bool {
    let alphanumeric = |b: &u8| b.is_ascii_uppercase() || b.is_ascii_digit();
    let form = match code.as_bytes() {
        [first, second, third, rest @ ..] => {
            first.is_ascii_uppercase()
                && second.is_ascii_digit()
                && alphanumeric(third)
                && match rest {
                    [] => true,
                    [b'.', tail @ ..] => {
                        (1..=4).contains(&tail.len()) && tail.iter().all(alphanumeric)
                    }
                    _ => false,
                }
        }
        _ => false,
    };
    form && !has_icd_9_cm_form(code)
}

/// True if `code` has ICD-9-CM's form: a diagnosis code (three digits, `V` and two digits, or `E`
/// and three digits) or a procedure code (two digits), then optionally a period and one or two
/// digits, only one after an `E` code (`250.00`, `V58.61`, `E880.9`, `45.23`).
fn has_icd_9_cm_form(code: &str) -> bool {
    let (head, decimals) = match code.split_once('.') {
        Some((head, decimals)) => (head, Some(decimals)),
        None => (code, None),
    };
    let digits = |s: &str, len: usize| s.len() == len && s.bytes().all(|b| b.is_ascii_digit());
    let most_decimals = match head.as_bytes() {
        [b'E', ..] if digits(&head[1..], 3) => 1,
        [b'V', ..] if digits(&head[1..], 2) => 2,
        _ if digits(head, 3) || digits(head, 2) => 2,
        _ => return false,
    };
    decimals.is_none_or(|d| (1..=most_decimals).any(|len| digits(d, len)))
}

/// True if `code` has HCPCS level II's form: a letter and four digits (`J3490`).
fn has_hcpcs_level_ii_form(code: &str) -> bool {
    match code.as_bytes() {
        [letter, digits @ ..] => {
            letter.is_ascii_uppercase()
                && digits.len() == 4
                && digits.iter().all(u8::is_ascii_digit)
        }
        [] => false,
    }
}

/// The official display for a code, for the few systems and codes this library carries.
///
/// Real documents often carry a wrong or shortened display for a well-known code, and the HL7
/// validator rejects those. When a code is listed here the converter uses this display and keeps
/// the document's own wording as the concept's text (see `docs/decisions/0027-display-names.md`).
/// A code that is not listed keeps the document's display: nothing is guessed.
///
/// Every row is checked against the HL7 validator (LOINC long common names, NUCC and NCI route
/// terms as the validator spells them).
#[must_use]
pub fn official_display(system: &str, code: &str) -> Option<&'static str> {
    match system {
        "http://loinc.org" => loinc_display(code),
        "http://nucc.org/provider-taxonomy" => nucc_display(code),
        "http://ncicb.nci.nih.gov/xml/owl/EVS/Thesaurus.owl" => nci_display(code),
        "http://hl7.org/fhir/sid/cvx" => match code {
            "09" => Some("Td (adult), 2 Lf tetanus toxoid, preservative free, adsorbed"),
            "111" => Some("Influenza, live, trivalent, intranasal, PF"),
            "141" => Some("Influenza, split virus, trivalent, preservative"),
            "03" => Some("MMR"),
            "21" => Some("varicella"),
            "45" => Some("Hep B, unspecified formulation"),
            "48" => Some("Hib (PRP-T)"),
            "83" => Some("Hep A, ped/adol, 2 dose"),
            "88" => Some("influenza, unspecified formulation"),
            "106" => Some("DTaP, 5 pertussis antigens"),
            "113" => Some("Td (adult), 5 Lf tetanus toxoid, preservative free, adsorbed"),
            "118" => Some("HPV, bivalent"),
            "121" => Some("zoster live"),
            "133" => Some("Pneumococcal conjugate PCV 13"),
            "139" => Some("Td(adult) unspecified formulation"),
            "150" => Some("Influenza, split virus, quadrivalent, PF"),
            "166" => Some("influenza, intradermal, quadrivalent, preservative free"),
            _ => None,
        },
        "http://hl7.org/fhir/sid/icd-10-cm" => icd10cm_display(code),
        "urn:oid:2.16.840.1.113883.6.238" => match code {
            "2106-3" => Some("White"),
            "2108-9" => Some("European"),
            "2135-2" => Some("Hispanic or Latino"),
            "2186-5" => Some("Not Hispanic or Latino"),
            _ => None,
        },
        "https://www.cdc.gov/nhsn/cdaportal/terminology/codesystem/hsloc.html" => match code {
            "1117-1" => Some("Family Medicine Clinic"),
            "1118-9" => Some("Gastrointestinal Clinic"),
            "1120-5" => Some("Medical Clinic"),
            "1160-1" => Some("Urgent Care Center"),
            _ => None,
        },
        "http://terminology.hl7.org/CodeSystem/v3-NullFlavor" => match code {
            "ASKU" => Some("asked but unknown"),
            "UNK" => Some("unknown"),
            _ => None,
        },
        "http://terminology.hl7.org/CodeSystem/v3-MaritalStatus" => match code {
            "S" => Some("Never Married"),
            _ => None,
        },
        "http://terminology.hl7.org/CodeSystem/v3-LanguageAbilityMode" => match code {
            "RWR" => Some("Received written"),
            _ => None,
        },
        "http://terminology.hl7.org/CodeSystem/v3-ParticipationFunction" => match code {
            "ADMPHYS" => Some("admitting physician"),
            "ATTPHYS" => Some("attending physician"),
            "PCP" => Some("primary care physician"),
            _ => None,
        },
        "http://terminology.hl7.org/CodeSystem/v3-ActReason" => match code {
            "PATOBJ" => Some("patient objection"),
            _ => None,
        },
        "http://terminology.hl7.org/CodeSystem/v3-ObservationInterpretation" => match code {
            "N" => Some("Normal"),
            _ => None,
        },
        "http://terminology.hl7.org/CodeSystem/v3-RoleCode" => match code {
            "GRPRN" => Some("grandparent"),
            _ => None,
        },
        "http://snomed.info/sct" => match code {
            "410942007" => Some("Drug or medicament"),
            "71181003" => Some("Product containing vaccine"),
            _ => None,
        },
        "http://terminology.hl7.org/CodeSystem/v3-ReligiousAffiliation" => match code {
            "1013" => Some("Christian (non-Catholic, non-specific)"),
            _ => None,
        },
        "http://terminology.hl7.org/CodeSystem/v3-RouteOfAdministration" => match code {
            "IM" => Some("Injection, intramuscular"),
            _ => None,
        },
        "http://terminology.hl7.org/CodeSystem/v2-0443" => match code {
            "PP" => Some("Primary Care Provider"),
            _ => None,
        },
        _ => None,
    }
}

/// ICD-10-CM: documents often shorten or reword the official title.
fn icd10cm_display(code: &str) -> Option<&'static str> {
    Some(match code {
        "D50.9" => "Iron deficiency anemia, unspecified",
        "D63.1" => "Anemia in chronic kidney disease",
        "E03.8" => "Other specified hypothyroidism",
        "E03.9" => "Hypothyroidism, unspecified",
        "I10" => "Essential (primary) hypertension",
        "J17" => "Pneumonia in diseases classified elsewhere",
        "J18.9" => "Pneumonia, unspecified organism",
        "J45.20" => "Mild intermittent asthma, uncomplicated",
        "J45.909" => "Unspecified asthma, uncomplicated",
        "J84.9" => "Interstitial pulmonary disease, unspecified",
        "N18.9" => "Chronic kidney disease, unspecified",
        "R41.3" => "Other amnesia",
        "R50.9" => "Fever, unspecified",
        "T23.179A" => "Burn of first degree of unspecified wrist, initial encounter",
        "T86.10" => "Unspecified complication of kidney transplant",
        "T86.11" => "Kidney transplant rejection",
        "Z00.00" => "Encounter for general adult medical examination without abnormal findings",
        "Z68.27" => "Body mass index [BMI] 27.0-27.9, adult",
        "Z78.9" => "Other specified health status",
        _ => return None,
    })
}

/// NUCC taxonomy: documents tend to write "classification; specialization".
fn nucc_display(code: &str) -> Option<&'static str> {
    Some(match code {
        "111NR0200X" => "Radiology Chiropractor",
        "1223G0001X" => "General Practice Dentistry",
        "207Q00000X" => "Family Medicine Physician",
        "207R00000X" => "Internal Medicine Physician",
        "208M00000X" => "Hospitalist Physician",
        "246YC3302X" => "Physician Office Based Coding Specialist",
        "261QE0002X" => "Emergency Care Clinic/Center",
        "332B00000X" => "Durable Medical Equipment & Medical Supplies",
        "163W00000X" => "Registered Nurse",
        "2085R0202X" => "Diagnostic Radiology Physician",
        "207KA0200X" => "Allergy Physician",
        "207QA0505X" => "Adult Medicine Physician",
        "207RC0000X" => "Cardiovascular Disease Physician",
        "207RN0300X" => "Nephrology Physician",
        "208D00000X" => "General Practice Physician",
        "246Q00000X" => "Pathology Specialist/Technologist",
        "281P00000X" => "Chronic Disease Hospital",
        _ => return None,
    })
}

/// NCI Thesaurus route-of-administration codes (FDA route terms).
fn nci_display(code: &str) -> Option<&'static str> {
    Some(match code {
        "C38216" => "RESPIRATORY (INHALATION)",
        "C28161" => "INTRAMUSCULAR",
        "C38276" => "INTRAVENOUS",
        "C38288" => "ORAL",
        "C38192" => "AURICULAR (OTIC)",
        "C48623" => "NOT APPLICABLE",
        _ => return None,
    })
}

fn loinc_display(code: &str) -> Option<&'static str> {
    Some(match code {
        "10154-3" => "Chief complaint Narrative - Reported",
        "10159-2" => "History of Industrial exposure Narrative",
        "10184-0" => "Hospital discharge physical findings Narrative",
        "10216-0" => "Surgical operation note fluids Narrative",
        "10223-6" => "Surgical operation note surgical procedure Narrative",
        "18841-7" => "Hospital consultations Document",
        "26515-7" => "Platelets [#/volume] in Blood",
        "30313-1" => "Hemoglobin [Mass/volume] in Arterial blood",
        "33765-9" => {
            "Leukocytes [#/volume] in Blood Product unit.platelet pheresis by Automated count"
        }
        "42347-5" => "Admission diagnosis (narrative)",
        "42348-3" => "Advance Healthcare Directives",
        "46008-9" => "Bathing during assessment period [CMS Assessment]",
        "46241-6" => "Hospital admission diagnosis Narrative - Reported",
        "48768-6" => "Payment sources Document",
        "59769-0" => "Postprocedure diagnosis Narrative",
        "61149-1" => "Objective Narrative",
        "62959-2" => "PhenX - colorectal procedures and outcomes protocol 190401",
        "71850-2" => {
            "Deprecated Oxygen saturation [Pure mass fraction] in Capillary blood by Oximetry"
        }
        "8648-8" => "Hospital course note",
        "10164-2" => "History of Present illness Narrative",
        "10218-6" => "Surgical operation note postoperative diagnosis Narrative",
        "10219-4" => "Surgical operation note preoperative diagnosis Narrative",
        "11348-0" => "History of Past illness note",
        "11535-2" => "Hospital discharge diagnosis note",
        "2710-2" => "Deprecated Oxygen saturation in Capillary blood by Oximetry",
        "29545-1" => "Physical findings note",
        "29554-3" => "Procedure Narrative",
        "3094-0" => "Urea nitrogen [Mass/volume] in Serum or Plasma",
        "42346-7" => "Medications on admission (narrative)",
        "42349-1" => "Reason for referral (narrative)",
        "44616-1" => "Deprecated Pulse oximetry panel",
        "4544-3" => "Hematocrit [Volume Fraction] of Blood by Automated count",
        "45735-8" => "Weight loss [Minimum Data Set]",
        "46239-0" => "Chief complaint+Reason for visit Narrative",
        "52521-2" => "Deprecated Overall Plan of Care/Advance Care Directives",
        "57021-8" => "CBC W Auto Differential panel - Blood",
        "57782-5" => "CBC W Ordered Manual Differential panel - Blood",
        "59768-2" => "Procedure indications [Interpretation] Narrative",
        "59770-8" => "Procedure estimated blood loss Narrative",
        "59771-6" => "Procedure implants Narrative",
        "59773-2" => "Procedure specimens taken Narrative",
        "59774-0" => "Procedure anesthesia Narrative",
        "59775-7" => "Procedure disposition Narrative",
        "59776-5" => "Procedure findings Narrative",
        "61144-2" => "Diet and nutrition Narrative",
        "62387-6" => "Interventions Narrative",
        "6690-2" => "Leukocytes [#/volume] in Blood by Automated count",
        "718-7" => "Hemoglobin [Mass/volume] in Blood",
        "75311-1" => "Discharge medications note",
        "777-3" => "Platelets [#/volume] in Blood by Automated count",
        "789-8" => "Erythrocytes [#/volume] in Blood by Automated count",
        "804-5" => "Leukocytes [#/volume] in Blood by Manual count",
        "10157-6" => "History of family member diseases note",
        "10160-0" => "History of Medication use Narrative",
        "11369-6" => "History of Immunization note",
        "2708-6" => "Oxygen saturation in Arterial blood",
        "29463-7" => "Body weight",
        "3141-9" => "Body weight Measured",
        "39156-5" => "Body mass index (BMI) [Ratio]",
        "59408-5" => "Oxygen saturation in Arterial blood by Pulse oximetry",
        "72166-2" => "Tobacco smoking status",
        "8302-2" => "Body height",
        "8310-5" => "Body temperature",
        "8462-4" => "Diastolic blood pressure",
        "8480-6" => "Systolic blood pressure",
        "85354-9" => "Blood pressure panel with all children optional",
        "8867-4" => "Heart rate",
        "9279-1" => "Respiratory rate",
        "11450-4" => "Problem list - Reported",
        "18776-5" => "Plan of Care Note",
        "29762-2" => "Social history note",
        "30954-2" => "Relevant diagnostic tests/laboratory data note",
        "34133-9" => "Summary of Episode Note",
        "46240-8" => "History of Hospitalizations+Outpatient visits Narrative",
        "47420-5" => "Functional Status Assessment Note",
        "47519-4" => "History of Procedures Document",
        "48765-2" => "Allergies and adverse reactions Document",
        "75310-3" => "Health concerns Document",
        "8716-3" => "Vital signs note",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_oid_maps_to_uri() {
        assert_eq!(
            BuiltinTerminology.oid_to_uri("2.16.840.1.113883.6.96"),
            Some("http://snomed.info/sct")
        );
    }

    #[test]
    fn unknown_oid_falls_back_to_urn_oid() {
        assert_eq!(BuiltinTerminology.oid_to_uri("1.2.3"), None);
        assert_eq!(BuiltinTerminology.system_for_oid("1.2.3"), "urn:oid:1.2.3");
    }

    #[test]
    fn recognizes_oids() {
        assert!(is_oid("2.16.840.1.113883.6.1"));
        assert!(is_oid("1.2"));
        for bad in ["", "1", "1.", ".1", "1..2", "1.a", "urn:oid:1.2", "1.2 "] {
            assert!(!is_oid(bad), "{bad:?}");
        }
    }

    #[test]
    fn ssn_and_npi_are_identifier_systems_with_uris() {
        assert!(BuiltinTerminology.is_identifier_system("2.16.840.1.113883.4.1"));
        assert_eq!(
            BuiltinTerminology.oid_to_uri("2.16.840.1.113883.4.6"),
            Some("http://hl7.org/fhir/sid/us-npi")
        );
        assert!(!BuiltinTerminology.is_identifier_system("2.16.840.1.113883.6.1"));
    }

    #[test]
    fn identifier_systems_all_have_uris() {
        for oid in IDENTIFIER_SYSTEMS {
            assert!(BuiltinTerminology.oid_to_uri(oid).is_some(), "{oid}");
        }
    }

    #[test]
    fn displays_the_validator_asked_for() {
        for (system, code, display) in [
            (
                "http://terminology.hl7.org/CodeSystem/v3-NullFlavor",
                "ASKU",
                "asked but unknown",
            ),
            (
                "http://terminology.hl7.org/CodeSystem/v3-MaritalStatus",
                "S",
                "Never Married",
            ),
            (
                "http://terminology.hl7.org/CodeSystem/v3-ParticipationFunction",
                "PCP",
                "primary care physician",
            ),
            ("urn:oid:2.16.840.1.113883.6.238", "2108-9", "European"),
            (
                "http://hl7.org/fhir/sid/cvx",
                "88",
                "influenza, unspecified formulation",
            ),
            (
                "http://hl7.org/fhir/sid/icd-10-cm",
                "I10",
                "Essential (primary) hypertension",
            ),
            (
                "http://terminology.hl7.org/CodeSystem/v3-ObservationInterpretation",
                "N",
                "Normal",
            ),
            (
                "http://nucc.org/provider-taxonomy",
                "207R00000X",
                "Internal Medicine Physician",
            ),
            (
                "https://www.cdc.gov/nhsn/cdaportal/terminology/codesystem/hsloc.html",
                "1160-1",
                "Urgent Care Center",
            ),
        ] {
            assert_eq!(
                official_display(system, code),
                Some(display),
                "{system}#{code}"
            );
        }
    }

    #[test]
    fn both_cvx_oids_map_to_cvx() {
        for oid in ["2.16.840.1.113883.12.292", "2.16.840.1.113883.6.59"] {
            assert_eq!(
                BuiltinTerminology.oid_to_uri(oid),
                Some("http://hl7.org/fhir/sid/cvx")
            );
        }
    }

    #[test]
    fn icd_9_cm_diagnosis_and_procedure_oids_share_one_system() {
        for oid in ["2.16.840.1.113883.6.103", "2.16.840.1.113883.6.104"] {
            assert_eq!(BuiltinTerminology.oid_to_uri(oid), Some(ICD_9_CM));
        }
        // HL7 retired 6.2 for ICD-9-CM, under another URI.
        assert_eq!(BuiltinTerminology.oid_to_uri("2.16.840.1.113883.6.2"), None);
    }

    #[test]
    fn unii_and_dicom_oids_map_to_their_fhir_systems() {
        for (oid, uri) in [
            ("2.16.840.1.113883.4.9", "http://fdasis.nlm.nih.gov"),
            (
                "1.2.840.10008.2.16.4",
                "http://dicom.nema.org/resources/ontology/DCM",
            ),
        ] {
            assert_eq!(BuiltinTerminology.oid_to_uri(oid), Some(uri), "{oid}");
            assert!(!BuiltinTerminology.is_identifier_system(oid), "{oid}");
        }
    }

    #[test]
    fn builtin_oids_are_unique() {
        for (i, (a, _)) in BUILTIN.iter().enumerate() {
            assert!(
                BUILTIN.iter().skip(i + 1).all(|(b, _)| a != b),
                "duplicate OID {a}"
            );
        }
    }

    #[test]
    fn loinc_table_reads_the_class_columns() {
        let csv = "\"LOINC_NUM\",\"COMPONENT\",\"CLASSTYPE\"\n\"2345-7\",\"Glucose, serum\",\"1\"\n\"8480-6\",\"Systolic\",\"2\"\n\"44261-6\",\"PHQ-9\",\"4\"\n\"bad\",\"x\",\"9\"\n";
        let t = LoincTable::from_csv(csv).unwrap();
        assert_eq!(t.len(), 3);
        assert_eq!(t.loinc_class("2345-7"), Some(LoincClass::Laboratory));
        assert_eq!(t.loinc_class("8480-6"), Some(LoincClass::Clinical));
        assert_eq!(t.loinc_class("44261-6"), Some(LoincClass::Survey));
        assert_eq!(t.loinc_class("bad"), None);
        assert_eq!(BuiltinTerminology.loinc_class("2345-7"), None);
        assert!(LoincTable::from_csv("A,B\n1,2\n").is_none());
    }

    const ICD_10_CM: &str = "http://hl7.org/fhir/sid/icd-10-cm";
    const ICD_9_CM: &str = "http://hl7.org/fhir/sid/icd-9-cm";

    fn system(
        code_system: Option<&str>,
        name: Option<&str>,
        code: &str,
    ) -> Option<(String, SystemSource)> {
        BuiltinTerminology.system_for_code(code_system, name, code)
    }

    #[test]
    fn an_oid_wins_then_a_urn_oid_then_a_known_uri_and_the_name_is_not_read() {
        use SystemSource::{Oid, Uri, UrnOid};
        const RXNORM: &str = "http://www.nlm.nih.gov/research/umls/rxnorm";
        for (code_system, uri, source) in [
            ("2.16.840.1.113883.6.96", "http://snomed.info/sct", Oid),
            ("1.2.3", "urn:oid:1.2.3", Oid),
            ("urn:oid:2.16.840.1.113883.6.90", ICD_10_CM, UrnOid),
            ("urn:oid:1.2.3", "urn:oid:1.2.3", UrnOid),
            ("http://loinc.org", "http://loinc.org", Uri),
            (ICD_10_CM, ICD_10_CM, Uri),
            (RXNORM, RXNORM, Uri),
        ] {
            assert_eq!(
                system(Some(code_system), Some("SNOMED CT"), "E11.9"),
                Some((uri.to_owned(), source)),
                "{code_system}"
            );
        }
    }

    #[test]
    fn a_name_is_read_from_code_system_then_from_code_system_name() {
        use SystemSource::{AmbiguousName, Name};
        for (code_system, name, code, source) in [
            (Some("ICD10CM"), Some("SNOMED CT"), "E11.9", Name),
            (None, Some("ICD-10-CM"), "E11.9", Name),
            (Some("not a system"), Some("ICD-10-CM"), "E11.9", Name),
            (Some(""), Some("ICD-10-CM"), "E11.9", Name),
            (Some("ICD10"), None, "E11.9", AmbiguousName),
            (None, Some("ICD-10"), "E11.9", AmbiguousName),
            // A bare name in codeSystem is read first, for a code with or without its period.
            (Some("ICD10"), Some("ICD-10-CM"), "E11.9", AmbiguousName),
            (Some("ICD10"), Some("ICD-10-CM"), "E119", AmbiguousName),
            // A code without ICD-10-CM's form leaves the choice to codeSystemName.
            (Some("ICD10"), Some("ICD-10-CM"), "V700", Name),
        ] {
            assert_eq!(
                system(code_system, name, code),
                Some((ICD_10_CM.to_owned(), source)),
                "{code_system:?} {name:?} {code}"
            );
        }
    }

    #[test]
    fn no_system_without_an_oid_a_known_uri_or_a_known_name() {
        for (code_system, name, code) in [
            (None, None, "E11.9"),
            (Some("ICD10"), None, "250.00"),
            (Some("urn:oid:not-an-oid"), None, "1"),
            (Some("http://example.org/codes"), None, "1"),
            (Some("http://loinc.org/"), None, "8480-6"),
            (None, Some("Local codes"), "1"),
            // WHO's ICD-10 and ICD-9 have no row in the table.
            (None, Some("WHO ICD-10"), "E11.9"),
            (None, Some("WHO ICD-9"), "250.00"),
            // HL7 v3 vocabulary is not read by name.
            (None, Some("HL7 ActCode"), "AMB"),
        ] {
            assert_eq!(
                system(code_system, name, code),
                None,
                "{code_system:?} {name:?}"
            );
        }
    }

    #[test]
    fn well_known_names_in_any_spelling_map_to_their_systems() {
        const SNOMED: &str = "http://snomed.info/sct";
        const RXNORM: &str = "http://www.nlm.nih.gov/research/umls/rxnorm";
        const ICD_10_PCS: &str = "http://www.cms.gov/Medicare/Coding/ICD10";
        const CPT: &str = "http://www.ama-assn.org/go/cpt";
        const NUCC: &str = "http://nucc.org/provider-taxonomy";
        const NCI: &str = "http://ncicb.nci.nih.gov/xml/owl/EVS/Thesaurus.owl";
        const HSLOC: &str = "https://www.cdc.gov/nhsn/cdaportal/terminology/codesystem/hsloc.html";
        const SOPT: &str = "https://nahdo.org/sopt";
        for (name, uri) in [
            ("ICD10CM", ICD_10_CM),
            ("ICD10-CM", ICD_10_CM),
            ("ICD-10-CM", ICD_10_CM),
            ("icd 10 cm", ICD_10_CM),
            ("ICD 10-CM", ICD_10_CM),
            ("ICD.10.CM", ICD_10_CM),
            ("ICD-10-PCS", ICD_10_PCS),
            ("ICD10PCS", ICD_10_PCS),
            ("ICD9CM", ICD_9_CM),
            ("ICD-9-CM", ICD_9_CM),
            ("ICD9-CM", ICD_9_CM),
            ("ICD-9CM", ICD_9_CM),
            ("icd 9 cm", ICD_9_CM),
            ("SNOMED", SNOMED),
            ("SNOMED-CT", SNOMED),
            ("SNOMEDCT", SNOMED),
            ("SNOMED CT", SNOMED),
            ("snomed ct", SNOMED),
            ("SNOMEDCT_US", SNOMED),
            ("LOINC", "http://loinc.org"),
            ("RxNorm", RXNORM),
            ("RXNORM", RXNORM),
            ("CPT", CPT),
            ("CPT-4", CPT),
            ("CPT4", CPT),
            ("NDC", "http://hl7.org/fhir/sid/ndc"),
            ("CVX", "http://hl7.org/fhir/sid/cvx"),
            ("NUCC", NUCC),
            ("Healthcare Provider Taxonomy", NUCC),
            ("Health Care Provider Taxonomy", NUCC),
            ("CDT", "http://www.ada.org/cdt"),
            ("NCI Thesaurus", NCI),
            ("NCIt", NCI),
            ("UCUM", "http://unitsofmeasure.org"),
            ("HSLOC", HSLOC),
            ("Healthcare Service Location", HSLOC),
            ("SOPT", SOPT),
            ("Source of Payment Typology", SOPT),
        ] {
            assert_eq!(
                system(None, Some(name), "1"),
                Some((uri.to_owned(), SystemSource::Name)),
                "{name}"
            );
        }
    }

    #[test]
    fn of_two_bare_icd_names_that_fit_the_code_code_systems_is_read() {
        for (code_system, name, uri) in
            [("ICD10", "ICD-9", ICD_10_CM), ("ICD9", "ICD-10", ICD_9_CM)]
        {
            assert_eq!(
                system(Some(code_system), Some(name), "E880"),
                Some((uri.to_owned(), SystemSource::AmbiguousName)),
                "{code_system}"
            );
        }
    }

    #[test]
    fn an_icd_10_cm_code_is_written_in_upper_case_with_its_period() {
        for code in ["I10", "E11.9", "T23.179A"] {
            assert!(
                matches!(icd_10_cm_code(code), Some(Cow::Borrowed(c)) if c == code),
                "{code}"
            );
        }
        for (code, written) in [
            ("E119", "E11.9"),
            ("E880", "E88.0"),
            ("J45909", "J45.909"),
            ("T23179A", "T23.179A"),
            ("e11.9", "E11.9"),
            ("e119", "E11.9"),
            ("i10", "I10"),
            ("T23.179a", "T23.179A"),
            ("c4a0", "C4A.0"),
        ] {
            assert!(
                matches!(icd_10_cm_code(code), Some(Cow::Owned(c)) if c == written),
                "{code}"
            );
        }
        for code in [
            "V700",
            "V70.0",
            "v70.0",
            "v700",
            "25000",
            "0dtj4zz",
            "E1",
            "E11.",
            "E1.19",
            "E11649XY",
            "t23.179ab",
            "a17.0†",
        ] {
            assert_eq!(icd_10_cm_code(code), None, "{code}");
        }
    }

    #[test]
    fn icd_10_alone_is_icd_10_cm_only_for_a_code_of_its_form() {
        for code in [
            "I10", "E11.9", "C4A.0", "J45.909", "T23.179A", "U07.1", "E119", "E039", "C4A0",
            "J45909", "T23179A", "V0001XA", "e11.9", "e119", "T23.179a",
        ] {
            assert_eq!(
                system(None, Some("ICD-10"), code),
                Some((ICD_10_CM.to_owned(), SystemSource::AmbiguousName)),
                "{code}"
            );
        }
        // ICD-9 codes (a V code like V70.0 too, with or without its period), ICD-10-PCS codes,
        // too short or too long, and WHO's dagger and asterisk marks, in either case.
        for code in [
            "250.00",
            "25000",
            "E880.9",
            "V70.0",
            "v70.0",
            "V700",
            "V5861",
            "45.23",
            "0DTJ4ZZ",
            "0dtj4zz",
            "E1",
            "E11.",
            "T23.179AB",
            "A17.0†",
            "G01*",
        ] {
            assert_eq!(system(None, Some("ICD-10"), code), None, "{code}");
        }
    }

    #[test]
    fn icd_9_alone_is_icd_9_cm_only_for_a_code_of_its_form() {
        // Diagnosis codes, V and E codes, and procedure codes.
        for code in [
            "250.00", "401.9", "042", "V58.61", "V70.0", "E880.9", "45.23", "00.66",
        ] {
            assert_eq!(
                system(None, Some("ICD-9"), code),
                Some((ICD_9_CM.to_owned(), SystemSource::AmbiguousName)),
                "{code}"
            );
        }
        // ICD-10 codes, codes without the period, too many decimals, and lower case.
        for code in [
            "E11.9", "I10", "J45.909", "T23.179A", "Z68.27", "25000", "250.", "250.000", "E880.99",
            "e880.9", "4523",
        ] {
            assert_eq!(system(None, Some("ICD-9"), code), None, "{code}");
        }
    }

    #[test]
    fn hcpcs_is_level_ii_only_for_a_code_of_its_form() {
        const LEVEL_II: &str = "http://www.cms.gov/Medicare/Coding/HCPCSReleaseCodeSets";
        for code in ["J3490", "G0438", "A0021"] {
            assert_eq!(
                system(None, Some("HCPCS"), code),
                Some((LEVEL_II.to_owned(), SystemSource::Name)),
                "{code}"
            );
        }
        // CPT codes (HCPCS level I) and codes of neither form.
        for code in ["99213", "0001F", "J349", "J34900", "j3490", ""] {
            assert_eq!(system(None, Some("HCPCS"), code), None, "{code}");
        }
    }
}

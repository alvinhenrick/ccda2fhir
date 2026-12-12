# Using the library

Add the facade crate (not yet on crates.io: use a path or git dependency for now):

```toml
[dependencies]
ccda2fhir = { git = "https://github.com/alvinhenrick/ccda2fhir" }
```

## Convert a document

```rust
use ccda2fhir::{convert, Options};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let xml = std::fs::read("ccd.xml")?;
    let conversion = convert(&xml, &Options::default())?;

    // The FHIR bundle as serde_json::Value.
    let bundle = conversion.bundle.to_json();
    println!("{}", serde_json::to_string_pretty(&bundle)?);

    // What was lossy or unexpected.
    for issue in &conversion.report.issues {
        eprintln!("{:?} {}: {}", issue.severity, issue.code, issue.message);
    }
    Ok(())
}
```

`convert` takes bytes and returns a `Conversion` or a `ConvertError`. It performs no I/O, keeps no state and is safe to
call from many threads at once.

## The result

| Item | Meaning |
|---|---|
| `conversion.bundle` | The FHIR `Bundle`. `to_json()` gives a `serde_json::Value`. |
| `conversion.report` | Every judgment call, as `Issue { severity, code, message }`. |
| `conversion.status()` | `"complete"` (no warnings) or `"partial"` (at least one warning). |
| `conversion.warnings()` | How many report entries are warnings. |
| `conversion.to_response_json()` | `{ status, issues, bundle, report }`, the shape the service returns with `?report=true`. |

`Severity::Info` means no data was lost; `Severity::Warning` means data was dropped, defaulted or approximated.
Report codes are stable (`condition.status.defaulted`, `entry.unmapped`, ...). Messages never contain document
values, so they are safe to log.

## Options

```rust
use ccda2fhir::{Limits, Options, Profiles};

let options = Options {
    profiles: Profiles::None,                 // leave out meta.profile (default: UsCore610)
    limits: Limits { max_bytes: 5 * 1024 * 1024, ..Limits::default() },
    ..Options::default()
};
```

| Option | Default | Meaning |
|---|---|---|
| `profiles` | `Profiles::UsCore610` | Profiles to declare in `meta.profile`. `Profiles::None` declares none. |
| `limits` | 50 MiB, 5,000,000 nodes, depth 256 | Input safety limits applied while parsing. Exceeding one is a `ConvertError`, not a crash. |
| `loinc` | `None` | A `LoincTable` (from your own LOINC download) that sets each result's category. Without it results are laboratory. |
| `ids` | `None` | An `IdStrategy` that names resources. Without it ids are positions. See [Stable ids](#stable-ids). |

## Cargo features

| Feature | Default | Meaning |
|---|---|---|
| `arbitrary_precision` | off | Decimals keep their written precision (`5.40` stays `5.40`). Without it they are `f64` numbers, so trailing zeros are dropped (`5.4`). |

Without the feature, every decimal that changes is reported: `decimal.precision.reduced` (info) when only trailing
zeros were dropped, `decimal.rounded` (warning, so the conversion is `partial`) when the value itself was rounded
because it has more significant digits than an `f64` holds.

`arbitrary_precision` turns on `serde_json`'s feature of the same name. Cargo enables a feature for every crate in a
build that uses `serde_json`, not just this one, and with it numbers can no longer be deserialized through buffered
serde paths (internally tagged and untagged enums, `#[serde(flatten)]`) in those crates. A FHIR model whose resources
are an enum tagged by `resourceType` fails on any bundle holding a decimal. Turn the feature on only when nothing else
in your build deserializes numbers that way:

```toml
[dependencies]
ccda2fhir = { git = "https://github.com/alvinhenrick/ccda2fhir", features = ["arbitrary_precision"] }
```

The `ccda2fhir` command line tool, HTTP service and WebAssembly build turn it on.

## Errors

`ConvertError::Parse` means the input is too large, not UTF-8, not well-formed XML, has a `DOCTYPE`, or is not a
C-CDA `ClinicalDocument`. Its message never includes document content. For XML that does not parse, it gives the
parser's reason and position, such as `a closing tag doesn't match its element at 2:16`, without the names the parser
can quote: a word written as markup inside text, as in `<word>`, is a name to the parser. `ParseError::Xml` holds the
`roxmltree::Error`, with the full reason. Data problems inside a valid document are not errors; they are report
entries.

## Determinism

The same document and options always give the same bundle: ids are sequential per resource type
(`condition-1`, `condition-2`, ...) and every `fullUrl` is a UUID v5 derived from the document id, so bundles from
different documents never collide and re-running a conversion gives identical output.

## Stable ids

Position ids are stable for one input only. To name an entry the same way from one document to the next, derive ids from
the document's own ids:

```rust
use std::sync::Arc;
use ccda2fhir::{Options, SourceIds, Uuid};

// One namespace per deployment. Keep it secret and keep it: another one renames every resource.
let namespace: Uuid = "9b2f5c0e-1d6a-4d0c-9a53-7f1e2c4b8a11".parse()?; // use your own
let options = Options {
    ids: Some(Arc::new(SourceIds::new(namespace))),
    ..Options::default()
};
```

Only some resources can be named this way. One that cannot gets the uuid of its own `fullUrl` as its id: unique, so safe
to write, but not the same in another document. That happens when it has no usable source id, when different entries
share it, or when the patient has none, and the report says so once per resource type and reason, with a count. Clinical
ids are tied to the patient, so two patients never share one while their patient ids differ. An encounter diagnosis is
also tied to its encounter. For anything else, implement `IdStrategy`. See ADR 0082 for the rules and their limits.

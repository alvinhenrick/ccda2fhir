# 0071: XML parse errors carry the parser's reason

Status: accepted

## Context

`ParseError::Xml` said only that the XML could not be parsed or exceeded a safety limit. A caller could not tell a
malformed file from a `DOCTYPE` or the node limit, or say where the file is broken.

## Decision

- `ParseError::Xml` wraps `roxmltree::Error`, so a caller has the kind and position as data.
- The message is the parser's reason and position, without names. roxmltree's messages (0.20) can hold element,
  attribute, namespace prefix and entity names. A name is whatever the parser read as one, so in input that is not
  well-formed, a word the sender meant as text but wrote as markup (`<word>`, `</word>`, `&word;`) would be quoted.
  The five reasons that carry a name are reworded without it, such as `a closing tag doesn't match its element at
  2:16`. The rest hold a position, one offending character or fixed text, and are kept as roxmltree writes them.
- A caller that wants the names, for a document it may show, reads them from the wrapped error.

## Consequences

- roxmltree is part of `ccda-model`'s public API. Moving to a new roxmltree minor version is a breaking change.
- A new roxmltree version needs its messages reviewed again. 0.21 adds `EntityResolver(TextPos, String)`, whose
  string comes from a caller-supplied resolver, which `ccda-model` doesn't set.

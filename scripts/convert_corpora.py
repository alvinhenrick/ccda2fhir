#!/usr/bin/env python3
"""Convert every document in two public C-CDA sample sets and fail if any conversion misbehaves.

Usage: convert_corpora.py <convert_file binary> [work-dir]

The sets are fetched at run time at pinned commits (neither repository carries a licence, so they
are not copied into this one):

  jddamore/ccda-samples                          vendor documents from the ONC Connectathon
  onc-healthit/2015-ccda-certification-samples   ONC 2015 Edition certification samples

A document fails the run if the converter exits non-zero (an error or a panic), or if the bundle
holds a JSON `null` (invalid FHIR JSON: see #81). This does not run the HL7 validator, so it takes
seconds; it is the cheap regression net for "real-shaped input must never break the converter".
"""
import json
import os
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET

CORPORA = [
    # name, repository, commit, the fewest documents we expect (a guard against an empty clone)
    ("ccda-samples", "jddamore/ccda-samples", "96a8e7a54e7e1eeb6b200ad26740ca6ff55dfb46", 390),
    (
        "2015-ccda-certification-samples",
        "onc-healthit/2015-ccda-certification-samples",
        "046ead4c3e779faf278f8139eabc8e935c45f753",
        115,
    ),
]


def fetch(repo, commit, dest):
    url = f"https://github.com/{repo}.git"
    steps = [
        ["git", "init", "-q", dest],
        ["git", "-C", dest, "fetch", "-q", "--depth", "1", url, commit],
        ["git", "-C", dest, "checkout", "-q", "FETCH_HEAD"],
    ]
    for attempt in range(1, 4):
        if all(subprocess.run(s, capture_output=True).returncode == 0 for s in steps):
            return
        print(f"fetching {repo} failed (attempt {attempt}/3)", file=sys.stderr)
    sys.exit(f"cannot fetch {repo}@{commit}")


def documents(root):
    """Well-formed ClinicalDocuments; the repositories also hold other files."""
    for folder, _, files in sorted(os.walk(root)):
        if ".git" in folder.split(os.sep):
            continue
        for name in sorted(files):
            if not name.lower().endswith(".xml"):
                continue
            path = os.path.join(folder, name)
            try:
                if ET.parse(path).getroot().tag.endswith("}ClinicalDocument"):
                    yield path
            except ET.ParseError:
                continue


def nulls(value, path="$"):
    if value is None:
        yield path
    elif isinstance(value, dict):
        for k, v in value.items():
            yield from nulls(v, f"{path}.{k}")
    elif isinstance(value, list):
        for i, v in enumerate(value):
            yield from nulls(v, f"{path}[{i}]")


def main():
    binary = os.path.abspath(sys.argv[1])
    work = sys.argv[2] if len(sys.argv) > 2 else tempfile.mkdtemp()
    failures = []
    for name, repo, commit, minimum in CORPORA:
        root = os.path.join(work, name)
        fetch(repo, commit, root)
        docs = list(documents(root))
        if len(docs) < minimum:
            failures.append(f"{name}: found {len(docs)} documents, expected at least {minimum}")
        bad = 0
        for path in docs:
            rel = os.path.relpath(path, root)
            out = os.path.join(work, "out.json")
            run = subprocess.run([binary, path, out], capture_output=True, text=True)
            if run.returncode != 0:
                # stderr holds the panic or error message, never document values for report codes.
                first = (run.stderr.strip().splitlines() or ["no output"])[-1][:200]
                failures.append(f"{name}/{rel}: exit {run.returncode}: {first}")
                bad += 1
                continue
            found = list(nulls(json.load(open(out))))
            if found:
                failures.append(f"{name}/{rel}: JSON null at {found[0]} (+{len(found) - 1} more)")
                bad += 1
        print(f"{name}@{commit[:7]}: {len(docs)} documents, {bad} failed")
    for f in failures[:50]:
        print(f"::error title=Public corpus::{f}")
    if failures:
        print(f"{len(failures)} failure(s)", file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())

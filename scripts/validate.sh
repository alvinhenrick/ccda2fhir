#!/usr/bin/env bash
# Validate converter output with the official HL7 FHIR validator.
#
# The validator runs once as a web service (`-server`) and every bundle is posted to it, which
# avoids a Java start and an IG load per fixture.
#
# Usage: scripts/validate.sh [fixture-name ...]    (default: every fixture)
# Set FIXTURE_DIR to validate the .xml files of another folder (names without spaces).
# VALIDATOR_START_ATTEMPTS (default 3) is how often to start the validator if it exits at startup.
# Needs: Java 17+, curl, python3, network access to github.com, packages.fhir.org and tx.fhir.org.
set -euo pipefail

VALIDATOR_VERSION="${VALIDATOR_VERSION:-7.0.3}"
FHIR_VERSION="4.0.1"
US_CORE_PACKAGE="${US_CORE_PACKAGE:-hl7.fhir.us.core#6.1.0}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CACHE="$ROOT/.cache/validator"
JAR="$CACHE/validator_cli-$VALIDATOR_VERSION.jar"
OUT="${VALIDATION_OUT:-$ROOT/target/validation}"
FIXTURES="${FIXTURE_DIR:-$ROOT/crates/ccda2fhir/tests/fixtures}"

mkdir -p "$CACHE" "$OUT"
if [ ! -f "$JAR" ]; then
  curl -fsSL -o "$JAR" \
    "https://github.com/hapifhir/org.hl7.fhir.core/releases/download/$VALIDATOR_VERSION/validator_cli.jar"
  echo "downloaded validator $VALIDATOR_VERSION, sha256: $(sha256sum "$JAR" | cut -d' ' -f1)"
fi

names=("$@")
if [ ${#names[@]} -eq 0 ]; then
  for f in "$FIXTURES"/*.xml; do names+=("$(basename "$f" .xml)"); done
fi

# Build the converter once, then convert every fixture with the binary.
cargo build -q -p ccda2fhir --example convert_file
CONVERT="$ROOT/target/debug/examples/convert_file"
for name in "${names[@]}"; do
  "$CONVERT" "$FIXTURES/$name.xml" "$OUT/$name.bundle.json"
done

# Start the validator once as a web service so FHIR R4 and US Core load a single time, then post
# every bundle to it. PARALLEL requests run at the same time.
PORT="${VALIDATOR_PORT:-8090}"
PARALLEL="${PARALLEL:-4}"
ATTEMPTS="${VALIDATOR_START_ATTEMPTS:-3}"
SERVER_PID=""
trap 'kill "$SERVER_PID" 2>/dev/null || true' EXIT

# Start the validator and wait for its port. Returns 1 if it exited first, 2 if it was still not
# listening after six minutes. The validator asks tx.fhir.org for its capabilities as it starts
# and exits when it cannot reach it, so a network blip on the runner ends it before it listens.
start_validator() {
  java -jar "$JAR" -server "$PORT" -version "$FHIR_VERSION" -ig "$US_CORE_PACKAGE" \
    >"$OUT/server.log" 2>&1 &
  SERVER_PID=$!
  for _ in $(seq 1 180); do
    if curl -s -o /dev/null -m 3 "http://localhost:$PORT/"; then return 0; fi
    if ! kill -0 "$SERVER_PID" 2>/dev/null; then return 1; fi
    sleep 2
  done
  return 2
}

# Try again only when it exited, which is what a network failure does. A validator that is up but
# slow is not retried, and nor is one that exits on the last attempt.
echo "waiting for the validator service on port $PORT"
for attempt in $(seq 1 "$ATTEMPTS"); do
  rc=0
  start_validator || rc=$?
  [ "$rc" -eq 0 ] && break
  kill "$SERVER_PID" 2>/dev/null || true
  wait "$SERVER_PID" 2>/dev/null || true
  echo "validator did not start (attempt $attempt of $ATTEMPTS)"
  tail -30 "$OUT/server.log"
  if [ "$rc" -ne 1 ] || [ "$attempt" -eq "$ATTEMPTS" ]; then exit 1; fi
  sleep $((attempt * 10))
done

validate_one() {
  name="$1"
  curl -sS -m 600 -X POST -H 'Content-Type: application/fhir+json' \
    --data-binary "@$OUT/$name.bundle.json" "http://localhost:$PORT/validateResource" \
    -o "$OUT/$name.outcome.json" || echo '{}' >"$OUT/$name.outcome.json"
  # The loop at the end decides pass or fail.
  python3 "$ROOT/scripts/oo_to_text.py" "$OUT/$name.outcome.json" >"$OUT/$name.validation.txt" || true
}
export -f validate_one
export OUT PORT ROOT

printf '%s\n' "${names[@]}" | xargs -P "$PARALLEL" -I{} bash -c 'validate_one {}'

# A fixture fails when its validation fails, unless every error matches a line of
# scripts/fixture-known-errors.txt. A failure with no error lines, such as an unreadable
# response, always fails.
KNOWN="$(mktemp)"
grep -v '^#' "$ROOT/scripts/fixture-known-errors.txt" | grep . >"$KNOWN" || true
status=0
for name in "${names[@]}"; do
  echo "== $name"
  cat "$OUT/$name.validation.txt"
  if grep -q '^\*FAILURE\*' "$OUT/$name.validation.txt"; then
    errors="$(grep -E '^\s*Error @' "$OUT/$name.validation.txt" || true)"
    if [ -z "$errors" ] || grep -vEf "$KNOWN" <<<"$errors" >/dev/null; then
      status=1
    fi
  fi
done
rm -f "$KNOWN"
exit $status

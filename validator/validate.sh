#!/usr/bin/env bash
# Convert every *.xml in /input with the converter service, then validate each bundle.
# Exits non-zero if any bundle has validation errors or any document fails to convert.
set -uo pipefail

SERVICE="${CONVERTER_URL:-http://ccda2fhir:8080}"
FHIR_VERSION="${FHIR_VERSION:-4.0.1}"
US_CORE_PACKAGE="${US_CORE_PACKAGE:-hl7.fhir.us.core#6.1.0}"
OUT=/work
mkdir -p "$OUT"
# The validator asks tx.fhir.org for its capabilities as it starts, and that name sometimes does not resolve
# in CI. A run that ends with no verdict and a network error is an infrastructure failure, not a finding:
# it is tried again. A run that reaches a verdict (Success or *FAILURE*) is final, and so is any other failure.
ATTEMPTS="${VALIDATOR_ATTEMPTS:-3}"
RETRY_DELAY="${VALIDATOR_RETRY_DELAY:-10}"

validate() {
  local bundle="$1" log="$2" attempt=1 rc
  while :; do
    java -jar /opt/validator_cli.jar "$bundle" -version "$FHIR_VERSION" -ig "$US_CORE_PACKAGE" | tee "$log"
    rc="${PIPESTATUS[0]}"
    [ "$rc" -eq 0 ] && return 0
    grep -qE '^(Success|\*FAILURE\*)' "$log" && return "$rc"
    grep -qE "UnknownHostException|SocketTimeoutException|ConnectException|Error fetching the server's capability statement" "$log" || return "$rc"
    [ "$attempt" -lt "$ATTEMPTS" ] || return "$rc"
    echo "validator could not reach its terminology server (attempt $attempt of $ATTEMPTS); trying again in $((attempt * RETRY_DELAY))s"
    sleep $((attempt * RETRY_DELAY))
    attempt=$((attempt + 1))
  done
}

status=0
count=0
for doc in /input/*.xml; do
  [ -e "$doc" ] || { echo "no .xml files in /input"; exit 2; }
  name="$(basename "$doc" .xml)"
  count=$((count + 1))
  if ! curl -fsS -X POST -H 'Content-Type: application/xml' --data-binary "@$doc" \
        "$SERVICE/convert" -o "$OUT/$name.bundle.json"; then
    echo "FAILED to convert $name"
    status=1
    continue
  fi
  echo "== validating $name"
  if ! validate "$OUT/$name.bundle.json" "$OUT/$name.validation.txt"; then status=1; fi
done
echo "validated $count document(s); status $status"
exit $status

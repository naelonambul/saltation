#!/usr/bin/env bash
set -euo pipefail
umask 077

if [[ $# != 3 ]]; then
  printf 'Usage: %s IMAGE@sha256:DIGEST MAC_LIFECYCLE_EVIDENCE_DIR OCI_EVIDENCE_DIR\n' "$0" >&2
  exit 2
fi

root=$(cd "$(dirname "$0")/../.." && pwd)
image=$1
mac_evidence=$2
oci_evidence=$3
if [[ ! "$image" =~ ^[^@[:space:]]+@sha256:[a-f0-9]{64}$ || ! -f "$mac_evidence/image.json" ||
      ! -f "$mac_evidence/lifecycle-reconciliation.json" || ! -f "$mac_evidence/fixture.json" || ! -f "$mac_evidence/bank-verifier.log" ]]; then
  printf 'A digest-pinned image and completed Mac lifecycle evidence are required.\n' >&2
  exit 2
fi
if [[ "$(uname -s)" != Linux || "$(uname -m)" != aarch64 ]]; then
  printf 'The OCI candidate proof requires an ARM64 Linux host.\n' >&2
  exit 2
fi

received=$(docker image inspect -f '{{json .RepoDigests}} {{.Os}}/{{.Architecture}} {{.Id}}' "$image")
python3 -B "$root/generator/tests/candidate_harness/oci_evidence.py" verify-image "$image" "$received" "$mac_evidence"

mkdir -m 700 "$oci_evidence"
oci_evidence=$(cd "$oci_evidence" && pwd)
mac_evidence=$(cd "$mac_evidence" && pwd)
export SALTATION_IT_PROJECT="saltation-it-rust-oci-$(python3 -c 'import secrets; print(secrets.token_hex(8))')"
export SALTATION_IT_GENERATOR_IMAGE="$image"
export SALTATION_CANDIDATE_EVIDENCE_DIR="$oci_evidence"
export SALTATION_CANDIDATE_REQUIRE_LOOPBACK=1
SALTATION_IT_DIR=$(mktemp -d)
export SALTATION_IT_DIR
trap 'rm -f "$SALTATION_IT_DIR/env"; rmdir "$SALTATION_IT_DIR"' EXIT

docker info --format '{"cpus":{{.NCPU}},"memory_bytes":{{.MemTotal}},"architecture":{{json .Architecture}}}'   >"$oci_evidence/host.json"
printf '%s\n' "$SALTATION_IT_PROJECT" >"$oci_evidence/project.txt"
printf '%s\n' "$received" >"$oci_evidence/received-image.txt"

status=0
"$root/scripts/dev/it-oracle.sh" generator-lifecycle 2>&1 | tee "$oci_evidence/verifier.log" || status=$?
if (( status == 0 )); then
  python3 -B "$root/generator/tests/candidate_harness/oci_evidence.py" compare     "$mac_evidence" "$oci_evidence" || status=$?
fi
printf '%s\n' "$status" >"$oci_evidence/exit-code.txt"
exit "$status"

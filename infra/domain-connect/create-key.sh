#!/usr/bin/env bash
# Creates the key that signs the Domain Connect links, stores it in the cluster and prints
# the TXT records with its public half. The private half is never written to disk.
#
#   ./create-key.sh [key host]
set -euo pipefail

key_host="${1:-_dck1}"
domain="oxid.uk"
namespace="oxid"
secret="oxid-domain-connect"

# Replacing the key breaks every link until the new TXT records are visible.
if kubectl get secret "$secret" -n "$namespace" >/dev/null 2>&1; then
  echo "The secret $secret already exists. Nothing was changed." >&2
  exit 1
fi

key="$(openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 2>/dev/null)"
private="$(openssl pkcs8 -topk8 -nocrypt -outform DER <<<"$key" | base64 | tr -d '\n')"
public="$(openssl pkey -pubout -outform DER <<<"$key" | base64 | tr -d '\n')"

kubectl create secret generic "$secret" -n "$namespace" \
  --from-file=private-key=<(printf '%s' "$private") \
  --from-literal=key-host="$key_host"

echo
echo "Create these TXT records, all named $key_host.$domain:"
part=1
while read -r chunk; do
  echo "p=$part,a=RS256,d=$chunk"
  part=$((part + 1))
done < <(fold -w 200 <<<"$public")
echo
echo "Then restart the API: kubectl rollout restart deployment/api -n $namespace"

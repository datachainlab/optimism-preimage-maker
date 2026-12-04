#!/bin/bash
set -euo pipefail

# The dependency set the supernode was launched with. The proof must use the same one, or
# executing messages validate against a different cluster.
container=$(docker ps --format '{{.Names}}' | grep "op-supernode-" | head -1)
path=$(docker inspect "${container}" | jq -r '.[0].Args[] | select(startswith("--dependency-set="))' | cut -d= -f2-)
docker cp "${container}:${path}" depset.json > /dev/null
cat depset.json

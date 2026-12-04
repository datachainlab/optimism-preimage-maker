#!/bin/bash
set -euo pipefail

function hostPort() {
  prefix=$1
  port=$2
  echo "Getting host port for ${prefix}:${port}" >&2
  docker ps | grep "${prefix}" | awk '{print $NF}' | xargs docker inspect \
    | jq '.[].NetworkSettings.Ports' | jq ".\"${port}/tcp\"" | jq -r '.[0].HostPort'
}

l1BeaconPort=$(hostPort "cl-1-lodestar-geth" 4000)
l1GethPort=$(hostPort "el-1-geth-lodestar" 8545)
supernodePort=$(hostPort "op-supernode-" 8545)

# Every chain in the dependency set is needed: the interop proof derives them all.
chainIds=$(docker ps --format '{{.Names}}' | sed -n 's/^op-cl-\([0-9]\{1,\}\)-.*/\1/p' | sort -u)
if [ -z "${chainIds}" ]; then
  echo "no op-cl-<chainId>- containers found" >&2
  exit 1
fi

chains="[]"
for chainId in ${chainIds}; do
  rollupPort=$(hostPort "op-cl-${chainId}-" 8547)
  gethPort=$(hostPort "op-el-${chainId}-" 8545)
  chains=$(echo "${chains}" | jq \
    --argjson chainId "${chainId}" \
    --argjson rollupPort "${rollupPort}" \
    --argjson gethPort "${gethPort}" \
    '. + [{chainId: $chainId, rollupPort: $rollupPort, gethPort: $gethPort}]')
done

jq -n \
  --argjson l1BeaconPort "${l1BeaconPort}" \
  --argjson l1GethPort "${l1GethPort}" \
  --argjson supernodePort "${supernodePort}" \
  --argjson chains "${chains}" \
  '{l1BeaconPort: $l1BeaconPort, l1GethPort: $l1GethPort, supernodePort: $supernodePort, chains: $chains}' \
  > hostPort.json

firstGethPort=$(jq -r '.chains[0].gethPort' hostPort.json)
sed "s/L2_GETH_PORT/${firstGethPort}/g" "$(dirname "$0")/../tx/hardhat.config.template" > "$(dirname "$0")/../tx/hardhat.config.js"

cat hostPort.json

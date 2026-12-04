#!/bin/bash

for i in {1..360}
do
  METADATA=$(curl -s -X POST localhost:10080/get_latest_metadata | jq -r '.claimed // empty')
  if [ -n "$METADATA" ]; then
    echo "preimage collected: claimed=$METADATA"
    exit 0
  fi
  echo "waiting for the first preimage"
  sleep 10
done
exit 1

SED = $(shell which gsed 2>/dev/null || echo sed)

.PHONY: set-port
set-port:
	scripts/port.sh
	scripts/get_l1_config.sh
	scripts/get_depset.sh

.PHONY: status
status:
	@PORT=$$(jq -r '.supernodePort' hostPort.json);\
	curl -X POST localhost:$$PORT -d '{"method":"superroot_atTimestamp", "jsonrpc": "2.0", "id":1, "params":["0xffffffff"]}' -H "Content-Type: application/json" | jq .result

.PHONY: wait
wait:
	./scripts/wait.sh

.PHONY: wait-preimage
wait-preimage:
	./scripts/wait_preimage.sh

.PHONY: server-up
server-up:
	$(MAKE) _server-up PREIMAGE_DISTANCE=50

.PHONY: server-up-long
server-up-long:
	$(MAKE) _server-up PREIMAGE_DISTANCE=300

.PHONY: _server-up
_server-up:
	mkdir -p .preimage && true
	mkdir -p .finalized_l1 && true
	@ROLLUPS=$$(jq -r '[.chains[] | "http://localhost:\(.rollupPort)"] | join(",")' hostPort.json);\
	L2S=$$(jq -r '[.chains[] | "http://localhost:\(.gethPort)"] | join(",")' hostPort.json);\
	TARGET_CHAIN_ID=$$(jq -r '.chains[0].chainId' hostPort.json);\
	SUPERNODE_PORT=$$(jq -r '.supernodePort' hostPort.json);\
	L1_GETH_PORT=$$(jq -r '.l1GethPort' hostPort.json);\
	L1_BEACON_PORT=$$(jq -r '.l1BeaconPort' hostPort.json);\
	L1_CHAIN_CONFIG=$$(cat l1_chain_config.json | base64 -w 0);\
	DEPENDENCY_SET=$$(cat depset.json | base64 -w 0);\
	INITIAL_CLAIMED=$$(curl -s -X POST localhost:$$SUPERNODE_PORT -H 'Content-Type: application/json' \
		-d '{"jsonrpc":"2.0","id":1,"method":"superroot_atTimestamp","params":["0xffffffff"]}' \
		| jq -r '.result.finalized_timestamp');\
	cargo run --release --features=minimal --bin=optimism-preimage-maker -- \
		--rollups=$$ROLLUPS \
		--l2s=$$L2S \
		--supernode=http://localhost:$$SUPERNODE_PORT \
		--target-chain-id=$$TARGET_CHAIN_ID \
		--l1=http://localhost:$$L1_GETH_PORT \
		--beacon=http://localhost:$$L1_BEACON_PORT \
		--l1-chain-config=$$L1_CHAIN_CONFIG \
		--dependency-set=$$DEPENDENCY_SET \
		--initial-claimed-l2-timestamp=$$INITIAL_CLAIMED \
		--ttl=1800 \
		--preimage-distance=$(PREIMAGE_DISTANCE) \
		--purger-interval-seconds=100

.PHONY: test
test:
	@SUPERNODE_PORT=$$(jq -r '.supernodePort' hostPort.json);\
	TARGET_CHAIN_ID=$$(jq -r '.chains[0].chainId' hostPort.json);\
	SUPERNODE_ADDR=http://localhost:$$SUPERNODE_PORT TARGET_CHAIN_ID=$$TARGET_CHAIN_ID cargo test --release --features=minimal --manifest-path=./server/Cargo.toml

.PHONY: inspect
inspect:
	cargo test --manifest-path=./server/Cargo.toml -- --ignored

.PHONY: sync-lock
sync-lock:
	cargo update -p kona-client
	cd scripts && python sync_lock.py
	# Check build
	# Downgrade the crate that does not exist in op-rs, which was unnecessarily upgraded by cargo update.
	cargo build

.PHONY: test-deploy-tx
test-deploy-tx:
	cd tx && npm install && npx hardhat run ./scripts/deploy.js --network eth_local

.PHONY: test-tx
test-tx:
	cd tx && npx hardhat run ./scripts/exec.js --network eth_local

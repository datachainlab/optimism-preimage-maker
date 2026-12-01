//! Replays a collected preimage through the light client's derivation.
//!
//! The host answers output root lookups for one super root timestamp per run, so the preimages
//! are collected one step at a time while the light client runs the whole range in one loop.
//! This checks that what the stepped collection gathered is what the single loop asks for.
//!
//! Needs a running devnet and preimages under `.preimage`:
//!
//!   make set-port && make server-up      # until a few preimages exist
//!   SUPERNODE_ADDR=http://localhost:$(jq -r .supernodePort hostPort.json) \
//!   TARGET_CHAIN_ID=$(jq -r .chains[0].chainId hostPort.json) \
//!     cargo test --features=minimal --test replay -- --ignored --nocapture

use alloy_primitives::{hex::FromHex, B256};
use optimism_derivation::interop::InteropDerivation;
use optimism_derivation::oracle::MemoryOracleClient;
use optimism_derivation::types::Preimages;
use optimism_preimage_maker::client::supernode_client::{HttpSupernodeClient, SupernodeClient};
use prost::Message;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn replay_collected_preimages() {
    let supernode_addr = std::env::var("SUPERNODE_ADDR").expect("SUPERNODE_ADDR");
    let target_chain_id: u64 = std::env::var("TARGET_CHAIN_ID")
        .expect("TARGET_CHAIN_ID")
        .parse()
        .unwrap();
    let supernode = HttpSupernodeClient::new(supernode_addr, Duration::from_secs(30));

    let preimage_dir = std::env::var("PREIMAGE_DIR").unwrap_or_else(|_| "../.preimage".into());
    let mut entries = std::fs::read_dir(&preimage_dir)
        .expect("run the collector first")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    entries.sort();
    assert!(!entries.is_empty(), "no preimages collected");

    for name in entries {
        let parts = name.split('_').collect::<Vec<_>>();
        let agreed: u64 = parts[0].parse().unwrap();
        let claimed: u64 = parts[1].parse().unwrap();
        let l1_head = B256::from_hex(parts[2]).unwrap();

        let agreed_pre_state = supernode
            .super_root_at(agreed)
            .await
            .unwrap()
            .data
            .unwrap()
            .super_root;
        let claimed_post_state = supernode
            .super_root_at(claimed)
            .await
            .unwrap()
            .data
            .unwrap()
            .super_root;

        // The collector's purger may drop a file between listing and reading it.
        let Ok(raw) = std::fs::read(format!("{preimage_dir}/{name}")) else {
            println!("{name}: purged while replaying, skipping");
            continue;
        };
        let oracle: MemoryOracleClient = Preimages::decode(raw.as_slice())
            .unwrap()
            .preimages
            .try_into()
            .unwrap();

        let derivation =
            InteropDerivation::new(l1_head, agreed_pre_state, claimed_post_state, claimed);
        // `verify` only wraps this in the light client's own executor.
        let result = derivation
            .run(target_chain_id, oracle)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));

        assert_eq!(result.super_root.hash(), claimed_post_state);
        println!(
            "{name}: ok, head={} ts={}",
            result.target_header.number, result.target_header.timestamp
        );
    }
}

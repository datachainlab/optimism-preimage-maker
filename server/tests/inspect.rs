use alloy_primitives::keccak256;
use optimism_derivation::types::Preimages;
use optimism_preimage_maker::client::supernode_client::{HttpSupernodeClient, SupernodeClient};
use optimism_preimage_maker::derivation::host::interop::config::Config;
use optimism_preimage_maker::derivation::host::interop::handler::{
    Derivation, DerivationConfig, DerivationRequest,
};
use prost::Message;
use serial_test::serial;
use std::env;
use std::sync::Arc;
use tracing::info;

mod e2e;
use crate::e2e::derivation_in_light_client;
use e2e::get_supernode_client;
use e2e::init;
use optimism_preimage_maker::client::l2_client::{Block, RpcRequest, RpcResult};
use optimism_preimage_maker::data::preimage_repository::PreimageMetadata;

async fn get_block_by_number(number: u64, l1_geth_addr: &str) -> anyhow::Result<Block> {
    let client = reqwest::Client::new();
    let body = RpcRequest {
        method: "eth_getBlockByNumber".into(),
        params: vec![format!("0x{number:X}").into(), false.into()],
        ..Default::default()
    };
    let response = client
        .post(l1_geth_addr)
        .header("Content-Type", "application/json")
        .json(&body)
        .send()
        .await?;
    if !response.status().is_success() {
        return Err(anyhow::anyhow!(
            "failed to get block by number: {response:?}"
        ));
    }
    let result: RpcResult<Block> = response.json().await?;
    Ok(result.result)
}

/*
CLAIMED and AGREED are super root timestamps, as the preimage metadata is.

ex)
export SUPERNODE_ADDR=http://localhost:8545
export TARGET_CHAIN_ID=2151908
export L2S=http://localhost:8546,http://localhost:8547
export L1_GETH_ADDR=http://localhost:8545
export L1_BEACON_ADDR=http://localhost:9596
export CLAIMED=1796046268
export AGREED=1796046218
*/
#[serial]
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn test_derivation() {
    init();
    let claimed: u64 = env::var("CLAIMED").unwrap().parse().unwrap();
    let agreed: u64 = env::var("AGREED").unwrap().parse().unwrap();
    let supernode = get_supernode_client();

    let supernode_addr = env::var("SUPERNODE_ADDR").unwrap();
    let l2s: Vec<String> = env::var("L2S")
        .unwrap()
        .split(',')
        .map(str::to_string)
        .collect();
    let l1_geth_addr = env::var("L1_GETH_ADDR").unwrap();
    let l1_beacon_addr = env::var("L1_BEACON_ADDR").unwrap();

    let agreed_data = encoded_super_root(&supernode, agreed).await;
    let mut steps = Vec::with_capacity((claimed - agreed) as usize);
    for timestamp in (agreed + 1)..=claimed {
        steps.push(encoded_super_root(&supernode, timestamp).await);
    }
    let claimed_post_state = keccak256(steps.last().unwrap().as_ref());

    let current_l1 = supernode
        .super_root_at(claimed)
        .await
        .unwrap()
        .current_l1
        .number;
    let l1_hash = get_block_by_number(current_l1, &l1_geth_addr)
        .await
        .unwrap()
        .hash;

    let request = DerivationRequest {
        l1_head_hash: l1_hash,
        agreed_pre_state: agreed_data,
        claimed_post_state,
        claimed_l2_timestamp: claimed,
        steps,
    };

    let config = Arc::new(DerivationConfig {
        config: Config {
            l2_node_addresses: l2s,
            l1_node_address: l1_geth_addr.to_string(),
            l1_beacon_address: l1_beacon_addr.to_string(),
            supernode_address: supernode_addr,
            target_chain_id: env::var("TARGET_CHAIN_ID").unwrap().parse().unwrap(),
            ..Default::default()
        },
        ..Default::default()
    });

    info!("start derivation in preimage maker: claimed={claimed} agreed={agreed}");
    let derivation = Derivation { config, request };
    let preimage = match derivation.start().await {
        Ok(preimage) => {
            info!("derivation success");
            Preimages::decode(preimage.as_slice()).unwrap()
        }
        Err(e) => panic!("derivation failed: {e:?}"),
    };

    derivation_in_light_client(
        &supernode,
        preimage,
        PreimageMetadata {
            agreed,
            claimed,
            l1_head: l1_hash,
        },
    )
    .await;
}

async fn encoded_super_root(
    client: &HttpSupernodeClient,
    timestamp: u64,
) -> alloy_primitives::Bytes {
    client
        .super_root_at(timestamp)
        .await
        .unwrap()
        .data
        .unwrap_or_else(|| panic!("no super root at {timestamp}"))
        .encoded()
        .unwrap()
}

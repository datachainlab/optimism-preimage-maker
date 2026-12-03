//! These tests are required to run the preimage server.

use optimism_derivation::interop::InteropDerivation;
use optimism_derivation::oracle::MemoryOracleClient;
use optimism_derivation::types::Preimages;
use optimism_preimage_maker::client::beacon_client::LightClientFinalityUpdateResponse;
use optimism_preimage_maker::client::supernode_client::{HttpSupernodeClient, SupernodeClient};
use optimism_preimage_maker::data::finalized_l1_repository::FinalizedL1Data;
use optimism_preimage_maker::data::preimage_repository::PreimageMetadata;
use optimism_preimage_maker::web::{
    GetFinalizedL1Request, GetPreimageRequest, ListMetadataRequest,
};
use prost::Message;
use std::env;
use tracing_subscriber::filter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

const VERIFY_COUNT: usize = 3;

pub fn init() {
    let filter = filter::EnvFilter::from_default_env().add_directive("info".parse().unwrap());
    let _ = tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer())
        .with(filter)
        .try_init();
}

pub fn get_supernode_client() -> HttpSupernodeClient {
    let addr = env::var("SUPERNODE_ADDR").unwrap();
    tracing::info!("Starting with supernode_addr: {}", addr);
    HttpSupernodeClient::new(addr, std::time::Duration::from_secs(30))
}

pub fn target_chain_id() -> u64 {
    env::var("TARGET_CHAIN_ID").unwrap().parse().unwrap()
}

async fn super_root_at(client: &HttpSupernodeClient, timestamp: u64) -> alloy_primitives::B256 {
    client
        .super_root_at(timestamp)
        .await
        .unwrap()
        .data
        .unwrap_or_else(|| panic!("no super root at {timestamp}"))
        .super_root
}

/// Replays a collected preimage through the light client's derivation.
///
/// The host answers output root lookups for one super root timestamp per run, so the preimages
/// are collected one step at a time while the light client runs the whole range in one loop.
/// This checks that what the stepped collection gathered is what the single loop asks for.
pub async fn derivation_in_light_client(
    supernode: &HttpSupernodeClient,
    preimages: Preimages,
    metadata: PreimageMetadata,
) {
    let agreed_pre_state = super_root_at(supernode, metadata.agreed).await;
    let claimed_post_state = super_root_at(supernode, metadata.claimed).await;

    let oracle = MemoryOracleClient::try_from(preimages.preimages).unwrap();
    let derivation = InteropDerivation::new(
        metadata.l1_head,
        agreed_pre_state,
        claimed_post_state,
        metadata.claimed,
    );
    tracing::info!("start derivation {:?}", derivation);

    // `verify` only wraps this in the light client's own executor.
    let result = derivation.run(target_chain_id(), oracle).await;
    match result {
        Ok(h) => tracing::info!("Derivation verified successfully {:? }", h),
        Err(e) => {
            tracing::error!("Derivation verification failed: {:?}", e);
            panic!("Derivation verification failed");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
pub async fn test_derivation_success() {
    init();
    let supernode = get_supernode_client();
    let client = reqwest::Client::new();
    let root_path = "http://localhost:10080";
    let latest_metadata: PreimageMetadata = client
        .post(format!("{root_path}/get_latest_metadata"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let metadata_list: Vec<PreimageMetadata> = client
        .post(format!("{root_path}/list_metadata"))
        .json(&ListMetadataRequest {
            lt_claimed: latest_metadata.claimed + 1,
            gt_claimed: 1,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!metadata_list.is_empty(), "No metadata found");

    // Newest first, and only a few: one interop derivation takes minutes, and the server purges
    // entries while the test is still running.
    for metadata in metadata_list.into_iter().rev().take(VERIFY_COUNT) {
        assert!(metadata.claimed < latest_metadata.claimed + 1);

        // Assert finalized l1
        let finalized_l1_data: FinalizedL1Data = client
            .post(format!("{root_path}/get_finalized_l1"))
            .json(&GetFinalizedL1Request {
                l1_head_hash: metadata.l1_head,
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let finalized_l1: LightClientFinalityUpdateResponse =
            serde_json::from_value(finalized_l1_data.raw_finality_update).unwrap();
        assert_eq!(
            finalized_l1.data.finalized_header.execution_block_hash,
            metadata.l1_head
        );

        // Get preimage
        let preimage_bytes = client
            .post(format!("{root_path}/get_preimage"))
            .json(&GetPreimageRequest {
                agreed: metadata.agreed,
                claimed: metadata.claimed,
                l1_head: metadata.l1_head,
            })
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();

        let preimages = Preimages::decode(preimage_bytes).unwrap();
        derivation_in_light_client(&supernode, preimages, metadata).await;
    }
}

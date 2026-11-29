//! Contains a concrete implementation of the [KeyValueStore] trait that serves the interop
//! client's local inputs from the [Derivation] config.

use crate::derivation::host::interop::handler::Derivation;
use alloy_primitives::{keccak256, B256};
use kona_host::{HostError, KeyValueStore};
use kona_preimage::{
    PreimageKey, DEPENDENCY_SET_KEY, L1_CONFIG_KEY, L1_HEAD_KEY, L2_CLAIM_BLOCK_NUMBER_KEY,
    L2_CLAIM_KEY, L2_OUTPUT_ROOT_KEY, L2_ROLLUP_CONFIG_KEY,
};

#[derive(Debug)]
pub struct LocalKeyValueStore {
    cfg: Derivation,
}

impl LocalKeyValueStore {
    pub const fn new(cfg: Derivation) -> Self {
        Self { cfg }
    }
}

impl KeyValueStore for LocalKeyValueStore {
    fn get(&self, key: B256) -> Option<Vec<u8>> {
        let preimage_key = PreimageKey::try_from(*key).ok()?;
        match preimage_key.key_value() {
            L1_HEAD_KEY => Some(self.cfg.request.l1_head_hash.to_vec()),
            L2_OUTPUT_ROOT_KEY => {
                Some(keccak256(self.cfg.request.agreed_pre_state.as_ref()).to_vec())
            }
            L2_CLAIM_KEY => Some(self.cfg.request.claimed_post_state.to_vec()),
            L2_CLAIM_BLOCK_NUMBER_KEY => {
                Some(self.cfg.request.claimed_l2_timestamp.to_be_bytes().to_vec())
            }
            L2_ROLLUP_CONFIG_KEY => match &self.cfg.config.rollup_configs {
                None => {
                    tracing::error!("Rollup configs are not provided in derivation request");
                    None
                }
                Some(rollup_configs) => serde_json::to_vec(rollup_configs).ok(),
            },
            L1_CONFIG_KEY => match &self.cfg.config.l1_chain_config {
                None => {
                    tracing::error!("L1 chain config is not provided in derivation request");
                    None
                }
                Some(l1_chain_config) => serde_json::to_vec(l1_chain_config).ok(),
            },
            DEPENDENCY_SET_KEY => match &self.cfg.config.dependency_set {
                None => {
                    tracing::error!("Dependency set is not provided in derivation request");
                    None
                }
                Some(dependency_set) => serde_json::to_vec(dependency_set).ok(),
            },
            _ => None,
        }
    }

    fn set(&mut self, _: B256, _: Vec<u8>) -> Result<(), HostError> {
        unreachable!("LocalKeyValueStore is read-only")
    }
}

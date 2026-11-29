//! [InteropHost]'s host orchestration, driving the same derivation the light client runs.

use crate::derivation::host::interop::config::Config;
use crate::derivation::host::interop::local_kv::LocalKeyValueStore;
use crate::derivation::host::trace::{encode_to_bytes, TracingKeyValueStore};
use alloy_primitives::{keccak256, Bytes, B256};
use alloy_provider::Provider;
use anyhow::{anyhow, Context, Result};
use kona_genesis::{L1ChainConfig, RollupConfig};
use kona_host::eth::rpc_provider;
use kona_host::interop::{InteropHintHandler, InteropHost, InteropProviders};
use kona_host::{MemoryKeyValueStore, OnlineHostBackend, PreimageServer, SplitKeyValueStore};
use kona_interop::{DependencySet, SuperRoot};
use kona_preimage::{
    BidirectionalChannel, HintReader, HintWriter, NativeChannel, OracleReader, OracleServer,
    PreimageKey, DEPENDENCY_SET_KEY, L1_CONFIG_KEY, L2_ROLLUP_CONFIG_KEY,
};
use kona_proof::CachingOracle;
use kona_providers_alloy::{OnlineBeaconClient, OnlineBlobProvider};
use op_alloy_network::Optimism;
use optimism_derivation::interop::{resolve_target_header, InteropDerivation};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;

const ORACLE_LRU_SIZE: usize = 1024;

#[derive(Debug, Clone, Default)]
pub struct DerivationConfig {
    pub config: Config,
    /// Rollup configs keyed by chain ID, only required in devnet
    pub rollup_configs: Option<HashMap<u64, RollupConfig>>,
    /// L1 chain config, only required in devnet
    pub l1_chain_config: Option<L1ChainConfig>,
    /// Dependency set, only required in devnet
    pub dependency_set: Option<DependencySet>,
    /// The same devnet configs on disk, where the kona host hint handler reads them from.
    pub rollup_config_paths: Vec<PathBuf>,
    pub l1_config_path: Option<PathBuf>,
    pub dependency_set_path: Option<PathBuf>,
}

impl DerivationConfig {
    /// Writes the devnet configs the kona host hint handler reads from disk, and records their
    /// paths. A no-op when the superchain registry already has them.
    pub fn write_devnet_configs(&mut self) -> Result<()> {
        let Some(rollup_configs) = &self.rollup_configs else {
            return Ok(());
        };
        let dir = PathBuf::from(&self.config.interop_config_dir);
        std::fs::create_dir_all(&dir)?;

        for (chain_id, rollup_config) in rollup_configs {
            let path = dir.join(format!("rollup-{chain_id}.json"));
            std::fs::write(&path, serde_json::to_vec(rollup_config)?)?;
            self.rollup_config_paths.push(path);
        }
        if let Some(l1_chain_config) = &self.l1_chain_config {
            let path = dir.join("l1-config.json");
            std::fs::write(&path, serde_json::to_vec(l1_chain_config)?)?;
            self.l1_config_path = Some(path);
        }
        if let Some(dependency_set) = &self.dependency_set {
            let path = dir.join("depset.json");
            std::fs::write(&path, serde_json::to_vec(dependency_set)?)?;
            self.dependency_set_path = Some(path);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DerivationRequest {
    pub l1_head_hash: B256,
    /// The encoded super root the trusted ConsensusState commits to.
    pub agreed_pre_state: Bytes,
    pub claimed_post_state: B256,
    pub claimed_l2_timestamp: u64,
    /// The encoded super root at each timestamp in `(agreed, claimed]`, in order.
    ///
    /// The kona host answers an output root lookup against the agreed pre-state it was
    /// configured with, so it can only serve one super root timestamp per run. The derivation
    /// is therefore driven one step at a time, with a fresh host config per step.
    pub steps: Vec<Bytes>,
}

#[derive(Debug, Clone)]
pub struct Derivation {
    pub config: Arc<DerivationConfig>,
    pub request: DerivationRequest,
}

impl Derivation {
    fn create_key_value_store(&self) -> Result<Arc<RwLock<TracingKeyValueStore>>> {
        // Only memory store is traceable
        // Using disk causes insufficient blob preimages in ELC because the already stored data is not traceable
        let local_kv_store = LocalKeyValueStore::new(self.clone());
        let mem_kv_store = MemoryKeyValueStore::new();
        let split_kv_store = SplitKeyValueStore::new(local_kv_store, mem_kv_store);
        Ok(Arc::new(RwLock::new(TracingKeyValueStore::new(Box::new(
            split_kv_store,
        )))))
    }

    /// Mirrors `InteropHost::create_providers`, which upstream keeps private while the single
    /// chain counterpart is public.
    async fn create_providers(&self) -> Result<InteropProviders> {
        let l1 = rpc_provider(&self.config.config.l1_node_address).await;
        let blobs = OnlineBlobProvider::init(OnlineBeaconClient::new_http(
            self.config.config.l1_beacon_address.clone(),
        ))
        .await?;

        let mut l2s = HashMap::new();
        for l2_node_address in &self.config.config.l2_node_addresses {
            let l2_provider = rpc_provider::<Optimism>(l2_node_address).await;
            let chain_id = l2_provider.get_chain_id().await?;
            l2s.insert(chain_id, l2_provider);
        }

        Ok(InteropProviders { l1, blobs, l2s })
    }

    fn host_config(&self, agreed_pre_state: Bytes, claimed_l2_timestamp: u64) -> InteropHost {
        InteropHost {
            l1_node_address: Some(self.config.config.l1_node_address.clone()),
            l2_node_addresses: Some(self.config.config.l2_node_addresses.clone()),
            l1_beacon_address: Some(self.config.config.l1_beacon_address.clone()),
            l1_head: self.request.l1_head_hash,
            agreed_l2_pre_state: agreed_pre_state,
            claimed_l2_post_state: self.request.claimed_post_state,
            claimed_l2_timestamp,
            rollup_config_paths: (!self.config.rollup_config_paths.is_empty())
                .then(|| self.config.rollup_config_paths.clone()),
            l1_config_path: self.config.l1_config_path.clone(),
            dependency_set_path: self.config.dependency_set_path.clone(),
            ..Default::default()
        }
    }

    /// Serves one host session, tracing whatever `client` asks for into the shared store.
    async fn trace<Fut>(
        &self,
        kv_store: Arc<RwLock<TracingKeyValueStore>>,
        providers: InteropProviders,
        cfg: InteropHost,
        client: impl FnOnce(
            CachingOracle<OracleReader<NativeChannel>, HintWriter<NativeChannel>>,
        ) -> Fut,
    ) -> Result<()>
    where
        Fut: std::future::Future<Output = Result<()>>,
    {
        let hint = BidirectionalChannel::new()?;
        let preimage = BidirectionalChannel::new()?;
        let backend = OnlineHostBackend::new(cfg, kv_store, providers, InteropHintHandler);

        let server_task = async {
            PreimageServer::new(
                OracleServer::new(preimage.host),
                HintReader::new(hint.host),
                Arc::new(backend),
            )
            .start()
            .await
            .map_err(|e| anyhow!("{e}"))
        };
        let client_task = client(CachingOracle::new(
            ORACLE_LRU_SIZE,
            OracleReader::new(preimage.client),
            HintWriter::new(hint.client),
        ));

        tokio::try_join!(server_task, client_task).map(|_| ())
    }

    pub async fn start(&self) -> Result<Vec<u8>> {
        let kv_store = self.create_key_value_store()?;
        let providers = self.create_providers().await?;
        let target_chain_id = self.config.config.target_chain_id;

        let mut agreed = self.request.agreed_pre_state.clone();
        for step in &self.request.steps {
            let post_state = decode_super_root(step)?;
            let cfg = self.host_config(agreed.clone(), post_state.timestamp);
            let derivation = InteropDerivation::new(
                self.request.l1_head_hash,
                keccak256(agreed.as_ref()),
                post_state.hash(),
                post_state.timestamp,
            );
            self.trace(
                kv_store.clone(),
                providers.clone(),
                cfg,
                |oracle| async move {
                    derivation
                        .run_transitions(target_chain_id, oracle)
                        .await
                        .map(|_| ())
                        .map_err(|e| anyhow!("{e:?}"))
                },
            )
            .await
            .with_context(|| format!("step to {}", post_state.timestamp))?;
            agreed = step.clone();
        }

        // The head lookup follows the last transition, so it needs a host at the claimed
        // timestamp rather than at the last step's pre-state.
        let claimed = decode_super_root(&agreed)?;
        let cfg = self.host_config(agreed, claimed.timestamp);
        self.trace(kv_store.clone(), providers, cfg, |oracle| async move {
            resolve_target_header(oracle, &claimed, target_chain_id)
                .await
                .map(|_| ())
                .map_err(|e| anyhow!("{e:?}"))
        })
        .await
        .context("target header lookup")?;

        // Collect preimages from the kv store
        let mut used = {
            let mut lock = kv_store.write().await;
            std::mem::take(&mut lock.used)
        };

        // Local keys are served by the local store rather than written to it, so the tracer
        // never sees them. In devnet the client has no registry entry to fall back on.
        if let Some(rollup_configs) = &self.config.rollup_configs {
            let local_key = PreimageKey::new_local(L2_ROLLUP_CONFIG_KEY.to());
            used.insert(local_key, serde_json::to_vec(rollup_configs)?);
        }
        if let Some(l1_chain_config) = &self.config.l1_chain_config {
            let local_key = PreimageKey::new_local(L1_CONFIG_KEY.to());
            used.insert(local_key, serde_json::to_vec(l1_chain_config)?);
        }
        if let Some(dependency_set) = &self.config.dependency_set {
            let local_key = PreimageKey::new_local(DEPENDENCY_SET_KEY.to());
            used.insert(local_key, serde_json::to_vec(dependency_set)?);
        }

        let entry_size = used.len();
        let preimage = encode_to_bytes(used);
        let preimage_bytes: Vec<u8> = preimage.into_vec().unwrap();
        tracing::info!(
            "Preimage entry: {}, size: {}",
            entry_size,
            preimage_bytes.len()
        );
        Ok(preimage_bytes)
    }
}

fn decode_super_root(encoded: &Bytes) -> Result<SuperRoot> {
    SuperRoot::decode(&mut encoded.as_ref()).map_err(|e| anyhow!("decode super root: {e}"))
}

#![allow(dead_code)]
use crate::client::beacon_client::HttpBeaconClient;
use crate::client::l1_client::HttpL1Client;
use crate::client::l2_client::HttpL2Client;
use crate::client::l2_client::L2Client;
use crate::client::supernode_client::HttpSupernodeClient;
use crate::data::file_finalized_l1_repository::FileFinalizedL1Repository;
use crate::data::file_preimage_repository::FilePreimageRepository;
use crate::derivation::host::interop::config::Config;
use crate::derivation::host::interop::handler::DerivationConfig;
use crate::interop_collector::{InteropPreimageCollector, RealInteropDerivationDriver};
use crate::purger::PreimagePurger;
use crate::web::start_http_server_task;
use crate::web::SharedState;
use anyhow::Context;
use base64::Engine;
use clap::Parser;
use kona_registry::ROLLUP_CONFIGS;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::select;
use tracing::info;
use tracing_subscriber::filter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

mod client;
mod collector;
mod data;
mod derivation;
mod interop_collector;
mod purger;
mod web;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config = Config::parse();

    // start tracing
    let filter = filter::EnvFilter::from_default_env()
        .add_directive("optimism_preimage_maker=info".parse()?);
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer())
        .with(filter)
        .init();
    #[cfg(feature = "minimal")]
    info!("start optimism-preimage-maker for minimal ");
    #[cfg(not(feature = "minimal"))]
    info!("start optimism-preimage-maker");

    let http_client_timeout = Duration::from_secs(config.http_client_timeout_seconds);
    let beacon_client =
        HttpBeaconClient::new(config.l1_beacon_address.to_string(), http_client_timeout);
    let l1_client = HttpL1Client::new(config.l1_node_address.to_string(), http_client_timeout);
    let supernode_client =
        HttpSupernodeClient::new(config.supernode_address.to_string(), http_client_timeout);

    if config.l2_rollup_addresses.len() != config.l2_node_addresses.len() {
        anyhow::bail!(
            "l2_rollup_addresses ({}) and l2_node_addresses ({}) must line up",
            config.l2_rollup_addresses.len(),
            config.l2_node_addresses.len()
        );
    }
    let mut rollup_configs = HashMap::new();
    let mut devnet = false;
    for (rollup_address, node_address) in config
        .l2_rollup_addresses
        .iter()
        .zip(config.l2_node_addresses.iter())
    {
        let l2_client = HttpL2Client::new(
            rollup_address.to_string(),
            node_address.to_string(),
            http_client_timeout,
        );
        let chain_id = l2_client.chain_id().await?;
        if ROLLUP_CONFIGS.get(&chain_id).is_some() {
            continue;
        }
        info!(
            "fetching rollup config because chain id {} is devnet",
            chain_id
        );
        devnet = true;
        rollup_configs.insert(chain_id, l2_client.rollup_config().await?);
    }

    let (rollup_configs, l1_chain_config, dependency_set) = if devnet {
        let l1_chain_config = config
            .l1_chain_config
            .as_ref()
            .context("l1 chain config is required")?;
        let decoded = base64::engine::general_purpose::STANDARD.decode(l1_chain_config)?;
        let l1_chain_config: kona_genesis::L1ChainConfig = serde_json::from_slice(&decoded)?;

        let dependency_set = config
            .dependency_set
            .as_ref()
            .context("dependency set is required")?;
        let decoded = base64::engine::general_purpose::STANDARD.decode(dependency_set)?;
        let dependency_set: kona_interop::DependencySet = serde_json::from_slice(&decoded)?;

        (
            Some(rollup_configs),
            Some(l1_chain_config),
            Some(dependency_set),
        )
    } else {
        (None, None, None)
    };

    let mut derivation_config = DerivationConfig {
        rollup_configs,
        l1_chain_config,
        dependency_set,
        config: config.clone(),
        ..Default::default()
    };
    derivation_config.write_devnet_configs()?;

    // Start preimage collector
    info!("purging ttl = {} sec", config.ttl);
    let ttl = Duration::from_secs(config.ttl);
    let preimage_repository =
        Arc::new(FilePreimageRepository::new(&config.preimage_dir, ttl).await?);
    let finalized_l1_repository = Arc::new(FileFinalizedL1Repository::new(
        &config.finalized_l1_dir,
        ttl,
    )?);
    let collector = InteropPreimageCollector {
        supernode_client: Arc::new(supernode_client),
        beacon_client: Arc::new(beacon_client),
        l1_client: Arc::new(l1_client),
        derivation_driver: Arc::new(RealInteropDerivationDriver),
        config: Arc::new(derivation_config),
        distance: config.preimage_distance,
        initial_claimed: config.initial_claimed_l2_timestamp,
        interval_seconds: config.collector_interval_seconds,
        preimage_repository: preimage_repository.clone(),
        finalized_l1_repository: finalized_l1_repository.clone(),
        max_concurrency: config.max_collect_concurrency as usize,
    };
    let collector_task = tokio::spawn(async move {
        collector.start().await;
    });

    let purger = PreimagePurger {
        preimage_repository: preimage_repository.clone(),
        finalized_l1_repository: finalized_l1_repository.clone(),
        interval_seconds: config.purger_interval_seconds,
    };
    let purger_task = tokio::spawn(async move {
        purger.start().await;
    });

    // Start HTTP server
    let http_server_task = start_http_server_task(
        config.http_server_addr.as_str(),
        SharedState {
            preimage_repository,
            finalized_l1_repository,
        },
    );

    // Wait for signal
    select! {
        result = http_server_task => {
            info!("stop http server: {:?}", result);
        }
        result = collector_task => {
            info!("stop collector : {:?}", result);
        }
        result = purger_task => {
            info!("stop purger : {:?}", result);
        }
    }
    info!("shutdown complete");
    Ok(())
}

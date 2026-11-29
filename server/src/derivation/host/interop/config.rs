//! This module contains all CLI-specific code for the interop entrypoint.

use clap::Parser;
use serde::Serialize;

/// The host binary CLI application arguments.
#[derive(Default, Parser, Serialize, Clone, Debug)]
pub struct Config {
    /// Addresses of the L2 JSON-RPC endpoints of every chain in the dependency set
    /// (eth and debug namespace required). Chain IDs are resolved from the endpoints.
    #[clap(long, visible_alias = "l2s", value_delimiter = ',')]
    pub l2_node_addresses: Vec<String>,
    /// Addresses of the op-node JSON-RPC endpoints, in the same order as `l2_node_addresses`.
    /// Only used to read the rollup configs on a devnet, where the superchain registry has none.
    #[clap(long, visible_alias = "rollups", value_delimiter = ',')]
    pub l2_rollup_addresses: Vec<String>,
    /// Address of L1 JSON-RPC endpoint to use (eth and debug namespace required)
    #[clap(long, visible_alias = "l1")]
    pub l1_node_address: String,
    /// Address of the L1 Beacon API endpoint to use.
    #[clap(long, visible_alias = "beacon")]
    pub l1_beacon_address: String,
    /// Address of the op-supernode JSON-RPC endpoint serving `superroot_atTimestamp`.
    #[clap(long, visible_alias = "supernode")]
    pub supernode_address: String,
    /// The chain the light client tracks. Its IBC storage root is the one proven.
    #[clap(long)]
    pub target_chain_id: u64,

    #[clap(long, default_value = "0.0.0.0:10080")]
    pub http_server_addr: String,

    /// Optional L1 chain config base64 json string. (this is only required for devnet)
    #[clap(long)]
    pub l1_chain_config: Option<String>,

    /// Optional dependency set base64 json string. (this is only required for devnet)
    #[clap(long)]
    pub dependency_set: Option<String>,

    /// preimage directory if specified. (ex. .preimage)
    #[clap(long, default_value = ".preimage")]
    pub preimage_dir: String,

    /// Directory the devnet rollup / l1 / dependency set configs are written to. The kona host
    /// hint handler reads them from disk, so they cannot stay in memory.
    #[clap(long, default_value = ".interop-config")]
    pub interop_config_dir: String,

    /// finalized l1 directory if specified. (ex. .finalized_l1)
    #[clap(long, default_value = ".finalized_l1")]
    pub finalized_l1_dir: String,

    /// Preimage distance in super root timestamps (from agreed to claimed) per one derivation.
    #[clap(long, default_value = "100")]
    pub preimage_distance: u64,

    /// Max concurrency of preimage collector.
    #[clap(long, default_value = "10")]
    pub max_collect_concurrency: u64,

    /// Initial claimed super root timestamp that is used when no preimage is created.
    #[clap(long)]
    pub initial_claimed_l2_timestamp: u64,

    /// Interval seconds between preimage collection.
    #[clap(long, default_value = "60")]
    pub collector_interval_seconds: u64,

    #[clap(long, default_value = "86400")]
    pub purger_interval_seconds: u64,

    /// TTL in seconds. default 7 days
    #[clap(long, default_value = "604800")]
    pub ttl: u64,

    /// HTTP client timeout in seconds.
    #[clap(long, default_value = "30")]
    pub http_client_timeout_seconds: u64,
}

use crate::client::beacon_client::BeaconClient;
use crate::client::l1_client::L1Client;
use crate::client::supernode_client::SupernodeClient;
use crate::collector::{build_batch, get_l1_head_and_finalized_data};
use crate::data::finalized_l1_repository::FinalizedL1Repository;
use crate::data::preimage_repository::{PreimageMetadata, PreimageRepository};
use crate::derivation::host::interop::handler::{Derivation, DerivationConfig, DerivationRequest};
use alloy_primitives::{keccak256, B256};
use anyhow::Context;
use axum::async_trait;
use std::sync::Arc;
use tokio::time;
use tracing::{error, info};

/// The superchain state transition runs once per second, so `latest`, `distance` and the
/// metadata bounds are super root timestamps rather than per chain block numbers.
#[async_trait]
pub trait InteropDerivationDriver: Send + Sync + 'static {
    async fn drive(
        &self,
        config: Arc<DerivationConfig>,
        request: DerivationRequest,
    ) -> anyhow::Result<Vec<u8>>;
}

pub struct RealInteropDerivationDriver;

#[async_trait]
impl InteropDerivationDriver for RealInteropDerivationDriver {
    async fn drive(
        &self,
        config: Arc<DerivationConfig>,
        request: DerivationRequest,
    ) -> anyhow::Result<Vec<u8>> {
        let derivation = Derivation { config, request };
        derivation.start().await
    }
}

pub struct InteropPreimageCollector<T, F, S, B, D, E>
where
    T: PreimageRepository,
    F: FinalizedL1Repository,
    S: SupernodeClient,
    B: BeaconClient,
    D: InteropDerivationDriver,
    E: L1Client,
{
    pub supernode_client: Arc<S>,
    pub beacon_client: Arc<B>,
    pub l1_client: Arc<E>,
    pub derivation_driver: Arc<D>,
    pub config: Arc<DerivationConfig>,
    pub preimage_repository: Arc<T>,
    pub finalized_l1_repository: Arc<F>,
    pub distance: u64,
    pub max_concurrency: usize,
    pub initial_claimed: u64,
    pub interval_seconds: u64,
}

impl<T, F, S, B, D, E> InteropPreimageCollector<T, F, S, B, D, E>
where
    T: PreimageRepository,
    F: FinalizedL1Repository,
    S: SupernodeClient,
    B: BeaconClient,
    D: InteropDerivationDriver,
    E: L1Client,
{
    pub async fn start(&self) {
        let mut latest: u64 = match self.preimage_repository.latest_metadata().await {
            Some(metadata) => metadata.claimed,
            None => self.initial_claimed,
        };
        loop {
            if let Some(claimed) = self.collect(latest).await {
                latest = claimed;
            }
            tokio::time::sleep(time::Duration::from_secs(self.interval_seconds)).await;
        }
    }

    async fn collect(&self, latest: u64) -> Option<u64> {
        // The supernode reports the dependency set's finalized timestamp for any requested
        // timestamp, so an out-of-range probe is the cheapest way to read it.
        let status = match self.supernode_client.super_root_at(u64::MAX).await {
            Ok(status) => {
                info!(
                    "super root status: claimed={}, finalized={}, current_l1={}",
                    latest, status.finalized_timestamp, status.current_l1.number
                );
                if status.finalized_timestamp <= latest {
                    return None;
                }
                status
            }
            Err(e) => {
                error!("Failed to get super root status {:?}", e);
                return None;
            }
        };

        let batch = build_batch(
            latest,
            status.finalized_timestamp,
            self.distance,
            self.max_concurrency,
        );

        info!("derivation batch={:?}", batch);

        if batch.is_empty() {
            return None;
        }

        let (l1_head_hash, finalized_l1_data) = get_l1_head_and_finalized_data(
            self.beacon_client.as_ref(),
            self.l1_client.as_ref(),
            status.current_l1.number,
        )
        .await?;

        if let Err(e) = self
            .finalized_l1_repository
            .upsert(&l1_head_hash, finalized_l1_data)
            .await
        {
            error!(
                "Failed to save finalized l1 data to db l1_head={}, {:?}",
                l1_head_hash, e
            );
        }

        self.parallel_collect(l1_head_hash, batch)
            .await
            .unwrap_or_else(|e| {
                error!("Failed to collect preimages {:?}", e);
                None
            })
    }

    async fn parallel_collect(
        &self,
        l1_head_hash: B256,
        batch: Vec<(u64, u64)>,
    ) -> anyhow::Result<Option<u64>> {
        let mut tasks = vec![];

        for (start, end) in batch {
            let supernode_client = self.supernode_client.clone();
            let config = self.config.clone();
            let derivation_driver = self.derivation_driver.clone();
            tasks.push(tokio::spawn(async move {
                collect(
                    supernode_client,
                    config,
                    derivation_driver,
                    l1_head_hash,
                    start,
                    end,
                )
                .await
            }));
        }

        let mut results = vec![];
        for task in tasks {
            results.push(task.await??);
        }

        Ok(self.commit_batch(results).await)
    }

    async fn commit_batch(&self, mut successes: Vec<(PreimageMetadata, Vec<u8>)>) -> Option<u64> {
        successes.sort_by_key(|a| a.0.claimed);

        let mut latest = None;
        for (metadata, preimage) in successes {
            let claimed = metadata.claimed;
            if let Err(e) = self.preimage_repository.upsert(metadata, preimage).await {
                error!("Failed to upsert preimage: {:?}", e);
                return latest;
            }
            latest = Some(claimed);
        }
        latest
    }
}

/// Collect preimage for the super root timestamp range [start, end]
async fn collect<S: SupernodeClient, D: InteropDerivationDriver>(
    supernode_client: Arc<S>,
    config: Arc<DerivationConfig>,
    derivation_driver: Arc<D>,
    l1_head_hash: B256,
    start: u64,
    end: u64,
) -> anyhow::Result<(PreimageMetadata, Vec<u8>)> {
    let agreed = supernode_client
        .super_root_at(start)
        .await?
        .data
        .with_context(|| format!("no super root at agreed timestamp {start}"))?;

    // The host serves output root lookups for one super root timestamp per run, so every
    // intermediate super root is needed to step it through the range.
    let mut steps = Vec::with_capacity((end - start) as usize);
    for timestamp in (start + 1)..=end {
        let step = supernode_client
            .super_root_at(timestamp)
            .await?
            .data
            .with_context(|| format!("no super root at timestamp {timestamp}"))?;
        steps.push(step.encoded()?);
    }
    let claimed_post_state = keccak256(
        steps
            .last()
            .with_context(|| format!("empty range {start}..{end}"))?
            .as_ref(),
    );

    let request = DerivationRequest {
        l1_head_hash,
        agreed_pre_state: agreed.encoded()?,
        claimed_post_state,
        claimed_l2_timestamp: end,
        steps,
    };

    info!(
        "derivation start : l1_head={:?}, agreed={}, claimed={}",
        l1_head_hash, start, end
    );
    let metadata = PreimageMetadata {
        agreed: start,
        claimed: end,
        l1_head: l1_head_hash,
    };
    let result = derivation_driver.drive(config, request).await;
    match result {
        Ok(preimage) => {
            info!("derivation success : {metadata:?}");
            Ok((metadata, preimage))
        }
        Err(e) => {
            error!("derivation failed : {metadata:?}, error={}", e);
            Err(e)
        }
    }
}

use crate::client::l2_client::{RpcRequest, RpcResult};
use alloy_primitives::{keccak256, Bytes, B256};
use anyhow::{anyhow, Result};
use axum::async_trait;
use kona_interop::{OutputRootWithChain, SuperRoot};
use reqwest::Response;
use serde_json::Value;

#[derive(Debug, Clone, serde::Deserialize)]
pub struct L1BlockRef {
    pub hash: B256,
    pub number: u64,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct ChainOutput {
    #[serde(rename = "ChainID", deserialize_with = "de_u64_from_str")]
    pub chain_id: u64,
    #[serde(rename = "Output")]
    pub output: B256,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SuperV1 {
    #[serde(deserialize_with = "de_u64_from_hex")]
    pub timestamp: u64,
    pub chains: Vec<ChainOutput>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SuperRootData {
    pub verified_required_l1: L1BlockRef,
    #[serde(rename = "super")]
    pub super_v1: SuperV1,
    pub super_root: B256,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SuperRootAtTimestamp {
    pub current_l1: L1BlockRef,
    pub safe_timestamp: u64,
    pub local_safe_timestamp: u64,
    pub finalized_timestamp: u64,
    #[serde(deserialize_with = "de_u64_vec_from_str")]
    pub chain_ids: Vec<u64>,
    pub data: Option<SuperRootData>,
}

impl SuperRootData {
    /// Re-encodes the super root the way the proof reads it, checking the result against the
    /// commitment the node reported.
    pub fn encoded(&self) -> Result<Bytes> {
        let output_roots = self
            .super_v1
            .chains
            .iter()
            .map(|chain| OutputRootWithChain::new(chain.chain_id, chain.output))
            .collect();
        let super_root = SuperRoot::new(self.super_v1.timestamp, output_roots);

        let mut encoded = Vec::with_capacity(super_root.encoded_length());
        super_root.encode(&mut encoded);
        if keccak256(&encoded) != self.super_root {
            return Err(anyhow!(
                "super root mismatch: computed={:?} reported={:?}",
                keccak256(&encoded),
                self.super_root
            ));
        }
        Ok(Bytes::from(encoded))
    }
}

#[async_trait]
pub trait SupernodeClient: Send + Sync + 'static {
    async fn super_root_at(&self, timestamp: u64) -> Result<SuperRootAtTimestamp>;
}

#[derive(Debug, Clone)]
pub struct HttpSupernodeClient {
    addr: String,
    client: reqwest::Client,
}

impl HttpSupernodeClient {
    pub fn new(addr: String, timeout: std::time::Duration) -> Self {
        Self {
            addr,
            client: reqwest::Client::builder()
                .timeout(timeout)
                .build()
                .expect("failed to build reqwest client"),
        }
    }

    async fn check_response(&self, response: Response) -> Result<Response> {
        if response.status().is_success() {
            Ok(response)
        } else {
            Err(anyhow!(
                "Request failed with status: {} body={:?}",
                response.status(),
                response.text().await
            ))
        }
    }
}

#[async_trait]
impl SupernodeClient for HttpSupernodeClient {
    async fn super_root_at(&self, timestamp: u64) -> Result<SuperRootAtTimestamp> {
        let body = RpcRequest {
            method: "superroot_atTimestamp".into(),
            params: vec![Value::String(format!("0x{timestamp:x}"))],
            ..Default::default()
        };
        let response = self
            .client
            .post(&self.addr)
            .json(&body)
            .send()
            .await
            .map_err(|e| anyhow!("superroot_atTimestamp request failed: {e}"))?;
        let response = self.check_response(response).await?;
        let result: RpcResult<SuperRootAtTimestamp> = response.json().await?;
        Ok(result.result)
    }
}

fn de_u64_from_str<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = <&str as serde::Deserialize>::deserialize(deserializer)?;
    raw.parse().map_err(serde::de::Error::custom)
}

fn de_u64_vec_from_str<'de, D>(deserializer: D) -> Result<Vec<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = <Vec<&str> as serde::Deserialize>::deserialize(deserializer)?;
    raw.into_iter()
        .map(|id| id.parse().map_err(serde::de::Error::custom))
        .collect()
}

fn de_u64_from_hex<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = <&str as serde::Deserialize>::deserialize(deserializer)?;
    let stripped = raw.strip_prefix("0x").unwrap_or(raw);
    u64::from_str_radix(stripped, 16).map_err(serde::de::Error::custom)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESPONSE: &str = r#"{
      "current_l1": {"hash":"0x6959725e68ebd11ede07be39e3f5f4fd7f9278980caaa6774b3ac1a9dd855d04","number":3899},
      "safe_timestamp": 1795880575,
      "local_safe_timestamp": 1795880575,
      "finalized_timestamp": 1795880453,
      "chain_ids": ["2151908","2151909"],
      "data": {
        "verified_required_l1": {"hash":"0x6959725e68ebd11ede07be39e3f5f4fd7f9278980caaa6774b3ac1a9dd855d04","number":3899},
        "super": {
          "timestamp": "0x6b0af67f",
          "chains": [
            {"ChainID":"2151908","Output":"0x50e9c38b8c8038be7a1c8b01b2db94e789e2dd310a30c4c50c5e9d34c51fded3"},
            {"ChainID":"2151909","Output":"0x946b36e8fc06b1b78e540cddb9f612c00b066295b972163ed4d3f867d0f56dd4"}
          ]
        },
        "super_root": "0xac10f07a5e917e39d6e2d9cd37e83b1494f1deb6e00098933e1b481de215bed9"
      }
    }"#;

    #[test]
    fn test_deserialize_super_root_at_timestamp() {
        let parsed: SuperRootAtTimestamp = serde_json::from_str(RESPONSE).unwrap();
        assert_eq!(parsed.chain_ids, vec![2151908, 2151909]);
        assert_eq!(parsed.safe_timestamp, 1795880575);
        let data = parsed.data.unwrap();
        assert_eq!(data.super_v1.timestamp, 0x6b0af67f);
        assert_eq!(data.super_v1.chains[0].chain_id, 2151908);
    }

    #[test]
    fn test_encoded_matches_reported_super_root() {
        let parsed: SuperRootAtTimestamp = serde_json::from_str(RESPONSE).unwrap();
        let data = parsed.data.unwrap();
        let encoded = data.encoded().unwrap();
        assert_eq!(keccak256(&encoded), data.super_root);
    }
}

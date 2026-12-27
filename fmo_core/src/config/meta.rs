use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::{anyhow, bail, ensure, Context};
use axum::extract::{Path, State};
use axum::Json;
use fedimint_api_client::api::DynGlobalApi;
use fedimint_core::config::{FederationId, JsonClientConfig};
use fedimint_core::invite_code::InviteCode;
use fedimint_meta_client::api::MetaFederationApi;
use fedimint_meta_client::common::MetaKey;
use serde::de::DeserializeOwned;
use tokio::sync::RwLock;
use tracing::warn;

use crate::federation::observer::FederationObserver;
use crate::meta::federation_meta;
use crate::util::make_room;
use crate::AppState;

pub type MetaFields = BTreeMap<String, serde_json::Value>;

const REFRESH_INTERVAL: Duration = Duration::from_secs(60 * 60);
const MAX_CACHED_METAS: usize = 256;
const MAX_META_OVERRIDE_BYTES: usize = 1024 * 1024;
const CONSENSUS_META_TIMEOUT: Duration = Duration::from_secs(20);

pub async fn fetch_federation_meta(
    Path(invite): Path<InviteCode>,
    State(state): State<AppState>,
) -> crate::error::Result<Json<MetaFields>> {
    let config = state
        .federation_config_cache
        .fetch_config_cached(&invite, &state.federation_observer)
        .await?;

    federation_meta(&config, &state).await
}

type OverrideFiles = HashMap<String, (Arc<[u8]>, SystemTime)>;

/// Cache compact wire documents so federations sharing a URL share one
/// download.
#[derive(Debug, Clone, Default)]
pub struct MetaOverrideCache {
    override_files: Arc<RwLock<OverrideFiles>>,
}

const OVERRIDE_FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_OVERRIDE_FILES: usize = 16;
const MAX_OVERRIDE_URL_BYTES: usize = 8192;

type OverrideEntries<'a> = HashMap<String, &'a serde_json::value::RawValue>;

fn select_override(
    entries: OverrideEntries<'_>,
    federation_id: FederationId,
) -> anyhow::Result<MetaFields> {
    let value = entries
        .get(&federation_id.to_string())
        .context("No override for this federation")?;
    Ok(parse_meta_lenient(serde_json::from_str::<MetaFields>(
        value.get(),
    )?))
}

impl MetaOverrideCache {
    /// Read one federation's fields, retaining at most 16 MiB of shared file
    /// contents.
    pub async fn fetch_meta_cached(
        &self,
        url: &str,
        federation_id: FederationId,
    ) -> anyhow::Result<MetaFields> {
        ensure!(
            url.len() <= MAX_OVERRIDE_URL_BYTES,
            "Meta override URL is too long"
        );
        let cached = self.override_files.read().await.get(url).cloned();
        if let Some((body, updated)) = cached {
            if updated.elapsed().unwrap_or_default() <= REFRESH_INTERVAL {
                return select_override(serde_json::from_slice(&body)?, federation_id);
            }
        }
        let body = download_override(async {
            Ok(crate::public_http::request(
                reqwest::Method::GET,
                url.parse()?,
                OVERRIDE_FETCH_TIMEOUT,
            )
            .await?
            .send()
            .await?)
        })
        .await?;
        self.cache_document(url, body, federation_id).await
    }

    async fn cache_document(
        &self,
        url: &str,
        body: Vec<u8>,
        federation_id: FederationId,
    ) -> anyhow::Result<MetaFields> {
        let meta = select_override(serde_json::from_slice(&body)?, federation_id);
        let mut cache = self.override_files.write().await;
        if !cache.contains_key(url) {
            make_room(&mut cache, MAX_OVERRIDE_FILES);
        }
        cache.insert(url.to_owned(), (body.into(), SystemTime::now()));
        meta
    }
}

/// Give DNS, connection setup and the final response chunk one shared deadline.
async fn download_override(
    response: impl std::future::Future<Output = anyhow::Result<reqwest::Response>>,
) -> anyhow::Result<Vec<u8>> {
    tokio::time::timeout(OVERRIDE_FETCH_TIMEOUT, async {
        let mut response = response.await?;
        ensure!(
            response.status().is_success(),
            "Meta override returned {}",
            response.status()
        );
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                chunk.len() <= MAX_META_OVERRIDE_BYTES - body.len(),
                "Meta override file is larger than {MAX_META_OVERRIDE_BYTES} bytes"
            );
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    })
    .await
    .context("Meta override download timed out")?
}

type ConsensusMetaCacheInner = Arc<RwLock<HashMap<FederationId, (Option<MetaFields>, SystemTime)>>>;

#[derive(Default, Debug, Clone)]
pub struct ConsensusMetaCache {
    metas: ConsensusMetaCacheInner,
}

impl ConsensusMetaCache {
    pub async fn fetch_meta_cached(
        &self,
        config: &JsonClientConfig,
        observer: &FederationObserver,
    ) -> Option<MetaFields> {
        let federation_id = config.global.calculate_federation_id();
        let current_meta_cache_entry = {
            let metas = self.metas.read().await;
            metas.get(&federation_id).cloned()
        };

        match current_meta_cache_entry {
            Some((meta, last_update_started)) => {
                let now = SystemTime::now();
                if now.duration_since(last_update_started).unwrap_or_default() > REFRESH_INTERVAL {
                    {
                        let mut metas = self.metas.write().await;

                        if metas.get(&federation_id).is_some_and(|(_, started)| {
                            now.duration_since(*started).unwrap_or_default() <= REFRESH_INTERVAL
                        }) {
                            return meta;
                        }

                        metas
                            .entry(federation_id)
                            .and_modify(|(_val, timestamp)| *timestamp = SystemTime::now());
                    }

                    let self_inner = self.metas.clone();
                    let config_inner = config.clone();
                    let observer = observer.clone();
                    tokio::task::spawn(async move {
                        Self::update_meta_cache(&self_inner, &config_inner, &observer).await;
                    });
                }
                meta
            }
            None => {
                // TODO: Coalesce concurrent cache misses for the same
                // federation.
                Self::update_meta_cache(&self.metas, config, observer).await
            }
        }
    }

    async fn update_meta_cache(
        inner: &ConsensusMetaCacheInner,
        config: &JsonClientConfig,
        observer: &FederationObserver,
    ) -> Option<MetaFields> {
        let federation_id = config.global.calculate_federation_id();
        let meta = tokio::time::timeout(CONSENSUS_META_TIMEOUT, async {
            // Unobserved federations use lookup capacity, separate from trusted
            // calls.
            let api = observer.lookup_api(&config.global, None)?;
            Self::try_fetch_meta_inner(config, &api).await
        })
        .await
        .unwrap_or_else(|_| Err(anyhow!("timed out")))
        .map_err(|e| {
            warn!("Failed to fetch consensus meta for federation {federation_id}: {e}");
        })
        .ok()
        .flatten();
        let mut metas = inner.write().await;
        if !metas.contains_key(&federation_id) {
            make_room(&mut metas, MAX_CACHED_METAS);
        }
        metas.insert(federation_id, (meta.clone(), SystemTime::now()));
        meta
    }

    pub(crate) async fn try_fetch_meta_inner(
        config: &JsonClientConfig,
        api_client: &DynGlobalApi,
    ) -> anyhow::Result<Option<MetaFields>> {
        Ok(Self::try_fetch_consensus_meta_raw(config, api_client)
            .await?
            .map(parse_meta_lenient))
    }

    /// Returns the original consensus field strings for seat-binding signature
    /// verification, before lenient parsing can change the signed bytes.
    pub(crate) async fn try_fetch_consensus_meta_raw(
        config: &JsonClientConfig,
        api_client: &DynGlobalApi,
    ) -> anyhow::Result<Option<serde_json::Map<String, serde_json::Value>>> {
        let Some((meta_instance_id, _)) = config
            .modules
            .iter()
            .find(|(_, module)| module.kind().as_str() == "meta")
        else {
            bail!("No meta module found in federation");
        };

        let module_api = api_client.with_module(*meta_instance_id);

        let Some(raw_consensus_meta) =
            MetaFederationApi::get_consensus(&*module_api, MetaKey(0)).await?
        else {
            return Ok(None);
        };

        let consensus_meta_object = raw_consensus_meta.value.to_json_lossy()?;
        let consensus_meta_map = consensus_meta_object
            .as_object()
            .context("Failed to parse consensus meta as JSON object")?;

        Ok(Some(consensus_meta_map.clone()))
    }
}

pub fn parse_meta_lenient(
    meta: impl IntoIterator<Item = (String, serde_json::Value)>,
) -> MetaFields {
    meta.into_iter()
        .filter_map(|(key, value)| {
            let value_string = value.as_str()?.to_owned();
            let value = serde_json::from_str(&value_string).unwrap_or_else(|_| value_string.into());
            Some((key, value))
        })
        .collect()
}

pub trait MetaFieldsExt {
    fn get_as<T: DeserializeOwned>(&self, key: &str) -> Option<T>;
}

impl MetaFieldsExt for MetaFields {
    fn get_as<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        serde_json::from_value(self.get(key).cloned()?)
            .inspect_err(|error| warn!(?error, "Could not decode meta field {key}"))
            .ok()
    }
}

#[cfg(test)]
mod tests;

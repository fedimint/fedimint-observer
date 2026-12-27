//! Collection: consensus meta and override documents, stored as observations.

use std::time::Duration;

use fedimint_core::config::FederationId;
use futures::{stream, StreamExt};
use serde_json::Value;

use crate::config::meta::{parse_meta_lenient, ConsensusMetaCache, MetaFields, MetaOverrideCache};
use crate::federation::observer::FederationObserver;
use crate::module::Services;

impl Services {
    /// Keep the persisted override and its original timestamp when a refresh
    /// fails.
    pub(crate) async fn refresh_meta_override(
        &self,
        cache: &MetaOverrideCache,
        federation_id: FederationId,
        url: &str,
    ) -> anyhow::Result<()> {
        match cache.fetch_meta_cached(url, federation_id).await {
            Ok(meta) => {
                self.save_observation(federation_id, "meta-override", &serde_json::to_value(meta)?)
                    .await?
            }
            Err(_) => {
                tracing::warn!(%federation_id, "Metadata override refresh failed; retaining last successful observation if available")
            }
        }
        Ok(())
    }
}

impl FederationObserver {
    pub(crate) async fn refresh_metadata(self) -> anyhow::Result<()> {
        let services = Services::new(self.clone());
        let overrides = MetaOverrideCache::default();
        loop {
            stream::iter(self.list_federations().await?)
                .for_each_concurrent(4, |federation| {
                    let services = services.clone();
                    let observer = self.clone();
                    let overrides = overrides.clone();
                    async move {
                        let config = federation.config.to_json();
                        let configured = parse_meta_lenient(
                            config
                                .global
                                .meta
                                .iter()
                                .map(|(key, value)| (key.clone(), value.clone().into())),
                        );
                        let result = async {
                            let _permit = services.external_io_permit().await?;
                            if let Ok(Ok(raw)) =
                                tokio::time::timeout(Duration::from_secs(20), async {
                                    let api = observer.federation_api(&config.global)?;
                                    ConsensusMetaCache::try_fetch_consensus_meta_raw(&config, &api)
                                        .await
                                })
                                .await
                            {
                                crate::manifold::save_seat_bindings_observation(
                                    &services,
                                    &federation,
                                    raw.as_ref(),
                                )
                                .await;
                                services
                                    .save_observation(
                                        federation.federation_id,
                                        "meta-consensus",
                                        &serde_json::to_value(
                                            raw.map(parse_meta_lenient).unwrap_or_default(),
                                        )?,
                                    )
                                    .await?;
                            }
                            if let Some(url) = configured
                                .get("meta_override_url")
                                .or_else(|| configured.get("meta_external_url"))
                                .and_then(Value::as_str)
                            {
                                services
                                    .refresh_meta_override(
                                        &overrides,
                                        federation.federation_id,
                                        url,
                                    )
                                    .await?;
                            }
                            let mut sources = Vec::new();
                            for kind in ["meta-consensus", "meta-override"] {
                                sources.push(
                                    services
                                        .observation(federation.federation_id, kind)
                                        .await?
                                        .map(|(value, _)| {
                                            serde_json::from_value::<MetaFields>(value)
                                        })
                                        .transpose()?
                                        .unwrap_or_default(),
                                );
                            }
                            sources.push(configured);
                            services
                                .save_observation(
                                    federation.federation_id,
                                    "meta",
                                    &serde_json::to_value(crate::util::merge_metas(&sources))?,
                                )
                                .await
                        }
                        .await;
                        if let Err(error) = result {
                            tracing::warn!(%error, "Could not persist federation metadata");
                        }
                    }
                })
                .await;
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
    }
}

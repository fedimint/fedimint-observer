use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use clap::Parser;
use tracing::{info, warn};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

use crate::config::meta::{ConsensusMetaCache, MetaOverrideCache};
use crate::config::FederationConfigCache;
use crate::federation::activity::ActivityCache;
use crate::federation::observer::FederationObserver;
use crate::module::{ModuleRegistry, ObserverModule, Services};
use crate::source::{ObservationSource, SourceRegistry};

mod admin;
mod api;
mod config;
mod error;
mod federation;
mod guardian_api;
mod http;
mod link_preview;
mod manifold;
mod meta;
pub mod module;
mod pagination;
pub mod public_address;
pub mod public_http;
mod recommend;
mod runtime;
pub mod source;
mod store;
mod task;
mod util;
mod work;

#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
struct Args {
    #[arg(long, env = "FO_BIND", default_value = "127.0.0.1:3000")]
    bind: String,

    #[arg(long, env = "FO_DATABASE")]
    database: String,

    /// Bearer token with owner rights, for scripts
    #[arg(long, env = "FO_ADMIN_AUTH", hide_env_values = true)]
    admin_auth: String,

    /// Nostr public keys of the owners, `npub1…` or hex, separated by commas.
    /// Needs `FO_PUBLIC_API_URL`.
    #[arg(long, env = "FO_ADMIN_NPUBS")]
    admin_npubs: Option<String>,

    /// The base URL browsers reach this API at, such as
    /// `https://observer.example.com/api`. Setting it lets admins sign in
    /// with a Nostr key: their signed requests are checked against it.
    #[arg(long, env = "FO_PUBLIC_API_URL")]
    public_api_url: Option<String>,

    #[arg(
        long,
        env = "FO_MEMPOOL_URL",
        default_value = "https://mempool.space/api"
    )]
    mempool_url: String,

    #[arg(long, env = "FO_PUBLIC_URL")]
    public_url: Option<String>,

    /// JSON file declaring the sources that push observations over HTTP
    #[arg(long, env = "FO_SOURCES_FILE")]
    sources_file: Option<PathBuf>,

    #[command(flatten)]
    runtime: runtime::RuntimeOptions,
}

#[derive(Debug, Clone)]
struct AppState {
    federation_config_cache: FederationConfigCache,
    meta_override_cache: MetaOverrideCache,
    consensus_meta_cache: ConsensusMetaCache,
    federation_observer: FederationObserver,
    http_metrics: Arc<http::HttpMetrics>,
    activity_cache: Arc<ActivityCache>,
    link_preview_cache: Arc<link_preview::LinkPreviewCache>,
    public_origin: Option<Arc<str>>,
    admin: Arc<admin::AdminAuth>,
}

pub struct FedimintObserver;

impl FedimintObserver {
    pub fn builder() -> FedimintObserverBuilder {
        FedimintObserverBuilder::default()
    }
}

#[derive(Default)]
pub struct FedimintObserverBuilder {
    modules: Vec<Arc<dyn ObserverModule>>,
    sources: Vec<Arc<dyn ObservationSource>>,
}

impl FedimintObserverBuilder {
    pub fn with_module(mut self, module: impl ObserverModule) -> Self {
        self.modules.push(Arc::new(module));
        self
    }

    pub fn with_source(mut self, source: impl ObservationSource) -> Self {
        self.sources.push(Arc::new(source));
        self
    }

    /// Parses the command line and environment.
    pub async fn run(self) -> anyhow::Result<()> {
        run(ModuleRegistry::new(self.modules)?, self.sources).await
    }
}

async fn run(
    modules: ModuleRegistry,
    mut sources: Vec<Arc<dyn ObservationSource>>,
) -> anyhow::Result<()> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let args = Args::parse();
    args.runtime.validate()?;
    let public_origin = args
        .public_url
        .as_deref()
        .map(link_preview::public_origin)
        .transpose()?
        .map(Arc::<str>::from);

    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer())
        .with(
            EnvFilter::builder()
                .with_default_directive("info".parse().unwrap())
                .from_env()
                .unwrap(),
        )
        .init();

    if let Some(path) = &args.sources_file {
        sources.extend(
            source::load_push_sources(path, |name| std::env::var(name).ok())?
                .into_iter()
                .map(|source| Arc::new(source) as Arc<dyn ObservationSource>),
        );
    }
    let sources = SourceRegistry::new(sources)?;

    info!(
        "Observing modules {:?}",
        modules.kinds().collect::<Vec<_>>()
    );
    info!("Data sources {:?}", sources.ids().collect::<Vec<_>>());
    if args.admin_auth.len() < 16 {
        warn!("FO_ADMIN_AUTH is shorter than 16 characters; use a long random secret");
    }
    let admin = Arc::new(admin::AdminAuth::new(
        &args.admin_auth,
        args.admin_npubs.as_deref(),
        args.public_api_url.as_deref(),
    )?);
    info!(
        owners = admin.owners().count(),
        nostr_sign_in = args.public_api_url.is_some(),
        "Admin access configured"
    );
    info!("Starting API server on {}", args.bind);

    let federation_observer = FederationObserver::new(
        &args.database,
        &args.mempool_url,
        modules.clone(),
        sources,
        &args.runtime,
    )
    .await?;
    if !args.runtime.api_only {
        admin::warn_about_owner_grants(&federation_observer, &admin).await?;
    }
    let services = Services::new(federation_observer.clone());
    let shutdown_observer = federation_observer.clone();
    let http_metrics = Arc::new(http::HttpMetrics::new(args.runtime.http_concurrency));
    let link_preview_cache = Arc::new(link_preview::LinkPreviewCache::default());
    let preview_observer = federation_observer.clone();
    let preview_cache = link_preview_cache.clone();
    federation_observer.task_group().spawn_cancellable(
        "refresh link previews",
        task::supervise("Link preview refresher", move || {
            link_preview::refresh_loop(preview_observer.clone(), preview_cache.clone())
        }),
    );

    let app = api::router(
        &modules,
        services,
        http_metrics.clone(),
        AppState {
            federation_config_cache: federation_observer.federation_config_cache().clone(),
            meta_override_cache: Default::default(),
            consensus_meta_cache: Default::default(),
            federation_observer,
            http_metrics,
            activity_cache: Default::default(),
            link_preview_cache,
            public_origin,
            admin,
        },
    );

    let listener = tokio::net::TcpListener::bind(&args.bind)
        .await
        .context("Binding to port")?;

    axum::serve(listener, app)
        .with_graceful_shutdown(http::shutdown_signal(shutdown_observer))
        .await
        .context("Starting axum server")?;

    anyhow::ensure!(
        !runtime::worker_lease_lost(),
        "Lost the worker lease and stopped the collectors"
    );
    Ok(())
}

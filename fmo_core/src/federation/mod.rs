pub(crate) mod activity;
mod activity_metadata;
pub(crate) mod api_clients;
mod custody;
pub mod endpoints;
mod guardians;
mod ingest;
pub(crate) mod list;
mod meta;
mod metadata;
pub mod observer;
mod projector;
mod session;
mod summary;
mod transaction;

use axum::extract::{Path, State};
use axum::middleware::map_response;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use fedimint_core::config::{ClientConfig, FederationId, JsonClientConfig};
use fedimint_core::core::ModuleInstanceId;
use fedimint_core::invite_code::InviteCode;
use fmo_api_types::{FederationOverview, FederationSummary, FedimintTotals};
use serde::Deserialize;
use serde_json::json;

use crate::admin::{self, audited, Action, AdminJson};
use crate::error::ClientError;
use crate::federation::guardians::{
    get_federation_health, get_guardian_health_history, get_guardian_live_health,
};
use crate::federation::meta::get_federation_meta;
use crate::federation::observer::FederationObserver;
use crate::federation::session::{count_sessions, list_sessions};
use crate::federation::transaction::{
    count_transactions, list_transactions, transaction, transaction_histogram,
};
use crate::util::config_to_json;
use crate::{federation, AppState};

pub fn get_federations_routes() -> Router<AppState> {
    Router::new()
        .merge(crate::recommend::federations_routes())
        .merge(crate::source::federations_routes())
        .route("/", get(list_observed_federations))
        .route(
            "/",
            put(add_observed_federation).layer(map_response(admin::no_store)),
        )
        .route("/totals", get(get_federation_totals))
        .route("/activity", get(activity::series))
        .route("/activity/sources", get(activity::sources))
        .route("/page", get(list::list_federation_page))
        .route("/:federation_id", get(get_federation_overview))
        .route("/:federation_id/summary", get(list::get_federation_summary))
        .route(
            "/:federation_id/config",
            get(federation::get_federation_config),
        )
        .route("/:federation_id/meta", get(get_federation_meta))
        .route("/:federation_id/health", get(get_federation_health))
        .route(
            "/:federation_id/health/history",
            get(get_guardian_health_history),
        )
        .route("/:federation_id/health/live", get(get_guardian_live_health))
        .route(
            "/:federation_id/manifold/seat-bindings",
            get(crate::manifold::get_seat_bindings),
        )
        .route(
            "/:federation_id/manifold/seat-movements",
            get(crate::manifold::get_seat_movements),
        )
        .route("/:federation_id/transactions", get(list_transactions))
        .route(
            "/:federation_id/transactions/:transaction_id",
            get(transaction),
        )
        .route(
            "/:federation_id/transactions/count",
            get(count_transactions),
        )
        .route(
            "/:federation_id/transactions/histogram",
            get(transaction_histogram),
        )
        .route("/:federation_id/sessions", get(list_sessions))
        .route("/:federation_id/sessions/count", get(count_sessions))
        .route(
            "/:federation_id/backfill",
            post(backfill_federation).layer(map_response(admin::no_store)),
        )
        .route(
            "/:federation_id/modules/:kind/reset",
            post(reset_module_cursor).layer(map_response(admin::no_store)),
        )
}

pub async fn list_observed_federations(
    State(state): State<AppState>,
) -> crate::error::Result<Json<Vec<FederationSummary>>> {
    Ok(state
        .federation_observer
        .list_federation_summaries()
        .await?
        .into())
}

/// Admin: starts observing the federation of an invite code. Owners and
/// delegates may; a delegate only so many per day (`crate::admin`).
pub async fn add_observed_federation(
    State(state): State<AppState>,
    AdminJson(admin, body): AdminJson<serde_json::Value>,
) -> crate::error::Result<Json<FederationId>> {
    let invite = body
        .get("invite")
        .ok_or_else(|| ClientError::bad_request("Request did not contain invite field"))?;
    let invite = serde_json::from_value::<InviteCode>(invite.clone())
        .map_err(|_| ClientError::bad_request("Invalid invite code"))?;
    let observer = &state.federation_observer;
    // The invite itself is never recorded: it can carry an API secret
    let federation_id = invite.federation_id();
    Ok(audited(
        observer,
        &admin,
        Action::FederationAdd,
        &federation_id.to_string(),
        json!({}),
        observer.add_federation(&invite),
    )
    .await?
    .into())
}

pub(crate) async fn get_federation_config(
    Path(federation_id): Path<FederationId>,
    State(state): State<AppState>,
) -> crate::error::Result<Json<JsonClientConfig>> {
    Ok(
        observed_config_json(&state.federation_observer, federation_id)
            .await?
            .into(),
    )
}

/// The canonical config of an observed federation.
pub(crate) async fn observed_config_json(
    observer: &FederationObserver,
    federation_id: FederationId,
) -> anyhow::Result<JsonClientConfig> {
    let config = observer.observed_federation(federation_id).await?.config;
    config_to_json(config, observer.modules())
}

async fn get_federation_overview(
    Path(federation_id): Path<FederationId>,
    State(state): State<AppState>,
) -> crate::error::Result<Json<FederationOverview>> {
    let observer = &state.federation_observer;
    observer.ensure_observed(federation_id).await?;
    Ok(FederationOverview {
        session_count: observer.federation_session_count(federation_id).await?,
        total_assets_msat: observer.get_federation_assets(federation_id).await?,
        module_sessions: observer.module_positions(federation_id).await?,
    }
    .into())
}

async fn get_federation_totals(
    State(state): State<AppState>,
) -> crate::error::Result<Json<FedimintTotals>> {
    Ok(state.federation_observer.totals().await?.into())
}

#[derive(Deserialize, Debug)]
struct BackfillParams {
    session_start: Option<i32>,
    session_end: Option<i32>,
}

/// Owners: reprocesses stored sessions in the background.
async fn backfill_federation(
    Path(federation_id): Path<FederationId>,
    State(state): State<AppState>,
    AdminJson(admin, params): AdminJson<BackfillParams>,
) -> crate::error::Result<(axum::http::StatusCode, Json<serde_json::Value>)> {
    admin.require_owner()?;

    let observer = &state.federation_observer;
    let (session_start, session_end) = audited(
        observer,
        &admin,
        Action::FederationBackfill,
        &federation_id.to_string(),
        json!({ "session_start": params.session_start, "session_end": params.session_end }),
        observer.start_backfill(federation_id, params.session_start, params.session_end),
    )
    .await?;
    Ok((
        axum::http::StatusCode::ACCEPTED,
        Json(json!({ "session_start": session_start, "session_end": session_end })),
    ))
}

#[derive(Deserialize, Debug)]
struct ResetModuleParams {
    #[serde(default)]
    session_start: u64,
    #[serde(default)]
    clean: bool,
}

async fn reset_module_cursor(
    Path((federation_id, kind)): Path<(FederationId, String)>,
    State(state): State<AppState>,
    AdminJson(admin, params): AdminJson<ResetModuleParams>,
) -> crate::error::Result<()> {
    admin.require_owner()?;

    let worker = state.federation_observer.worker();
    Ok(audited(
        &state.federation_observer,
        &admin,
        Action::ModuleReset,
        &federation_id.to_string(),
        // The path is the caller's: record the kind only if it is a module's
        json!({
            "kind": worker.modules().get(&kind).map(|_| kind.as_str()),
            "session_start": params.session_start,
            "clean": params.clean,
        }),
        worker.reset_module_cursor(federation_id, &kind, params.session_start, params.clean),
    )
    .await?)
}

fn instance_to_kind(config: &ClientConfig, module_instance_id: ModuleInstanceId) -> String {
    config
        .modules
        .get(&module_instance_id)
        .map(|module_config| module_config.kind.to_string())
        .unwrap_or_else(|| "not-in-config".to_owned())
}

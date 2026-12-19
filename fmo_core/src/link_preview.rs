//! Open Graph tags for shared links, which the reverse proxy puts into
//! `index.html`

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use deadpool_postgres::GenericClient;
use fedimint_core::config::FederationId;
use fedimint_core::encoding::Encodable;
use fedimint_core::util::SafeUrl;
use fedimint_core::Amount;
use fmo_api_types::{FederationActivity, FederationHealth};
use postgres_from_row::FromRow;
use serde::Deserialize;
use tokio::sync::Notify;
use tracing::{debug, warn};

use crate::federation::list::ActiveAssets;
use crate::federation::observer::FederationObserver;
use crate::util::query_opt;
use crate::AppState;

#[cfg(test)]
mod tests;

const PREVIEW_DEADLINE: Duration = Duration::from_secs(2);
const ASSET_DEADLINE: Duration = Duration::from_secs(1);
const REFRESH_INTERVAL: Duration = Duration::from_secs(60);
const ERROR_RETRY_INTERVAL: Duration = Duration::from_secs(10);
const MAX_FEDERATION_ENTRIES: usize = 512;
const MAX_MISS_ENTRIES: usize = 1024;
const MAX_PENDING_REFRESHES: usize = 64;
const MAX_NAME_CHARS: usize = 80;
const SITE_TITLE: &str = "Fedimint Observer";
const SITE_IMAGE: &str = "/og-image.png";
const SITE_IMAGE_ALT: &str = "Fedimint Observer, public federation monitor";
const MSAT_PER_TEN_THOUSANDTH_BTC: u64 = 10_000_000;
const TEN_THOUSANDTHS_PER_BTC: u64 = 10_000;
const FEDERATION_PREFIX: &str = "/federations/";

/// Child routes matching `App.tsx` under `/federations/:id`
const FEDERATION_CHILD_ROUTES: [&str; 8] = [
    "guardians",
    "reliability",
    "gateways",
    "gateways/v2",
    "activity",
    "utxos",
    "assets",
    "config",
];

#[derive(Debug, Deserialize)]
pub(crate) struct PreviewParams {
    path: Option<String>,
}

/// Only the fields needed to render the home page preview
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HomePreviewData {
    pub observed_federations: u64,
    pub active_federations: u64,
    pub offline_federations: u64,
    pub shut_down_federations: u64,
    pub active_assets: Option<ActiveAssets>,
    pub tx_count: u64,
    pub tx_volume: Amount,
}

/// Only the fields needed to render a federation page preview
#[derive(Debug, Clone)]
pub(crate) struct FederationPreviewData {
    pub id: FederationId,
    pub name: Option<String>,
    pub health: FederationHealth,
    pub shut_down: bool,
    pub presumed_shut_down: bool,
    pub guardians: usize,
    pub deposits: Option<Amount>,
    pub lifetime: FederationActivity,
}

#[derive(Debug, PartialEq, Eq)]
struct Section {
    path: &'static str,
    title: &'static str,
    description: &'static str,
}

const SECTIONS: [Section; 4] = [
    Section {
        path: "/activity",
        title: "Public federation activity",
        description: "Transactions, volume and reported BTC over time across the public Fedimint federations on this Observer.",
    },
    Section {
        path: "/nostr",
        title: "Fedimint federations on Nostr",
        description: "Federations announced on Nostr: which are online, which are offline, and which are not monitored here.",
    },
    Section {
        path: "/manifold/guardians",
        title: "Manifold Guardian directory",
        description: "Manifold Guardians that announce themselves on Nostr as available to operate federation seats.",
    },
    Section {
        path: "/manifold/flip",
        title: "FLIP liquidity providers",
        description: "Liquidity providers announced on Nostr. None is confirmed to serve a federation yet.",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Section(&'static Section),
    Federation(FederationId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Preview {
    title: String,
    description: String,
    canonical_path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    Home,
    Federation(FederationId),
    Wait(Duration),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Miss {
    NotFound,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Ready(Preview),
    NotFound,
    Pending,
    Failed { retrying: bool },
}

#[derive(Debug)]
struct Cached<T> {
    value: T,
    next_at: Instant,
    touched: Instant,
}

#[derive(Debug, Default)]
struct CacheState {
    home: Option<Preview>,
    home_failed: bool,
    home_next_at: Option<Instant>,
    observed: Vec<FederationId>,
    federations: HashMap<FederationId, Cached<Preview>>,
    misses: HashMap<FederationId, Cached<Miss>>,
    pending: VecDeque<FederationId>,
    in_flight: Option<FederationId>,
}

impl CacheState {
    fn enqueue(&mut self, id: FederationId) -> bool {
        if self.in_flight == Some(id)
            || self.pending.contains(&id)
            || self.pending.len() >= MAX_PENDING_REFRESHES
        {
            return false;
        }
        self.pending.push_back(id);
        true
    }

    fn next_observed(&self, now: Instant) -> Option<FederationId> {
        self.observed.iter().copied().find(|id| {
            if self.in_flight == Some(*id) || self.pending.contains(id) {
                return false;
            }
            self.federations
                .get(id)
                .map(|entry| entry.next_at)
                .or_else(|| self.misses.get(id).map(|entry| entry.next_at))
                .is_none_or(|next_at| now >= next_at)
        })
    }
}

/// Bounded in-memory previews refreshed by one background task, so HTML
/// navigation never waits on database queries
#[derive(Debug, Default)]
pub(crate) struct LinkPreviewCache {
    state: Mutex<CacheState>,
    notify: Notify,
}

impl LinkPreviewCache {
    fn state(&self) -> std::sync::MutexGuard<'_, CacheState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lookup_home(&self, now: Instant) -> Outcome {
        let state = self.state();
        if let Some(preview) = state.home.clone() {
            Outcome::Ready(preview)
        } else if state.home_failed {
            Outcome::Failed {
                retrying: state.home_next_at.is_none_or(|at| now >= at),
            }
        } else {
            Outcome::Pending
        }
    }

    fn lookup_federation(&self, id: FederationId, now: Instant) -> Outcome {
        let (outcome, wake) = {
            let mut state = self.state();
            if let Some(entry) = state.federations.get_mut(&id) {
                entry.touched = now;
                let preview = entry.value.clone();
                let wake = now >= entry.next_at && state.enqueue(id);
                (Outcome::Ready(preview), wake)
            } else if let Some(entry) = state.misses.get_mut(&id) {
                entry.touched = now;
                let retrying = now >= entry.next_at;
                let kind = entry.value;
                let wake = retrying && state.enqueue(id);
                let outcome = match kind {
                    Miss::NotFound => Outcome::NotFound,
                    Miss::Failed => Outcome::Failed { retrying },
                };
                (outcome, wake)
            } else {
                (Outcome::Pending, state.enqueue(id))
            }
        };
        if wake {
            self.notify.notify_one();
        }
        outcome
    }

    fn take_next(&self, now: Instant) -> Next {
        let mut state = self.state();
        if state.home_next_at.is_none_or(|at| now >= at) {
            return Next::Home;
        }
        if let Some(id) = state.pending.pop_front() {
            state.in_flight = Some(id);
            return Next::Federation(id);
        }
        if !state.home_failed {
            if let Some(id) = state.next_observed(now) {
                state.in_flight = Some(id);
                return Next::Federation(id);
            }
        }
        let next_at = state
            .home_next_at
            .into_iter()
            .chain(
                (!state.home_failed)
                    .then_some(state.observed.iter())
                    .into_iter()
                    .flatten()
                    .filter_map(|id| {
                        state
                            .federations
                            .get(id)
                            .map(|entry| entry.next_at)
                            .or_else(|| state.misses.get(id).map(|entry| entry.next_at))
                    }),
            )
            .min();
        let wait = next_at.map_or(Duration::ZERO, |at| at.saturating_duration_since(now));
        Next::Wait(wait)
    }

    fn finish_home(&self, result: anyhow::Result<(Preview, Vec<FederationId>)>, now: Instant) {
        let mut state = self.state();
        match result {
            Ok((preview, observed)) => {
                state.home = Some(preview);
                state.home_failed = false;
                state.home_next_at = Some(now + REFRESH_INTERVAL);
                state.observed = observed.into_iter().take(MAX_FEDERATION_ENTRIES).collect();
            }
            Err(error) => {
                warn!(page = ?Page::Home, ?error, "Link preview refresh failed");
                state.home_failed = true;
                state.home_next_at = Some(now + ERROR_RETRY_INTERVAL);
            }
        }
    }

    fn finish_federation(
        &self,
        id: FederationId,
        result: anyhow::Result<Option<Preview>>,
        now: Instant,
    ) {
        let mut state = self.state();
        state.in_flight = None;
        match result {
            Ok(Some(preview)) => {
                state.misses.remove(&id);
                insert_lru(
                    &mut state.federations,
                    id,
                    preview,
                    now + REFRESH_INTERVAL,
                    now,
                    MAX_FEDERATION_ENTRIES,
                );
            }
            Ok(None) => {
                state.federations.remove(&id);
                insert_lru(
                    &mut state.misses,
                    id,
                    Miss::NotFound,
                    now + REFRESH_INTERVAL,
                    now,
                    MAX_MISS_ENTRIES,
                );
            }
            Err(error) => {
                warn!(page = ?Page::Federation(id), ?error, "Link preview refresh failed");
                let retry_at = now + ERROR_RETRY_INTERVAL;
                if let Some(entry) = state.federations.get_mut(&id) {
                    entry.next_at = retry_at;
                } else if let Some(entry) = state.misses.get_mut(&id) {
                    entry.next_at = retry_at;
                } else {
                    insert_lru(
                        &mut state.misses,
                        id,
                        Miss::Failed,
                        retry_at,
                        now,
                        MAX_MISS_ENTRIES,
                    );
                }
            }
        }
    }
}

fn insert_lru<T>(
    map: &mut HashMap<FederationId, Cached<T>>,
    id: FederationId,
    value: T,
    next_at: Instant,
    touched: Instant,
    max: usize,
) {
    if !map.contains_key(&id) && map.len() >= max {
        if let Some(oldest) = map.iter().min_by_key(|(_, e)| e.touched).map(|(&k, _)| k) {
            map.remove(&oldest);
        }
    }
    map.insert(
        id,
        Cached {
            value,
            next_at,
            touched,
        },
    );
}

/// Runs the single background refresher that warms and updates link previews
pub(crate) async fn refresh_loop(
    observer: FederationObserver,
    cache: Arc<LinkPreviewCache>,
) -> anyhow::Result<()> {
    cache.state().in_flight = None;
    loop {
        match cache.take_next(Instant::now()) {
            Next::Home => {
                let result = tokio::time::timeout(
                    PREVIEW_DEADLINE,
                    observer.home_preview_data(ASSET_DEADLINE),
                )
                .await
                .context("The link preview took too long")
                .and_then(|data| data)
                .map(|(data, ids)| (home_preview(&data), ids));
                cache.finish_home(result, Instant::now());
            }
            Next::Federation(id) => {
                let result =
                    tokio::time::timeout(PREVIEW_DEADLINE, observer.federation_preview_data(id))
                        .await
                        .context("The link preview took too long")
                        .and_then(|data| data)
                        .map(|data| data.map(|data| federation_preview(&data)));
                cache.finish_federation(id, result, Instant::now());
            }
            Next::Wait(wait) => {
                tokio::select! {
                    _ = cache.notify.notified() => {}
                    _ = tokio::time::sleep(wait) => {}
                }
            }
        }
    }
}

/// The page's tags as an HTML fragment, served from memory without waiting on
/// database queries
pub(crate) async fn link_preview(
    State(state): State<AppState>,
    params: Result<Query<PreviewParams>, QueryRejection>,
) -> Response {
    let path = match params {
        Ok(Query(params)) => params.path,
        Err(rejection) => {
            debug!(status = %rejection.status(), "Unreadable link preview query");
            return fragment(StatusCode::BAD_REQUEST, String::new(), false);
        }
    };
    let Some(page) = path.as_deref().and_then(page) else {
        return fragment(StatusCode::OK, String::new(), false);
    };
    let now = Instant::now();
    let outcome = match page {
        Page::Home => state.link_preview_cache.lookup_home(now),
        Page::Section(section) => Outcome::Ready(Preview {
            title: section.title.to_owned(),
            description: section.description.to_owned(),
            canonical_path: section.path.to_owned(),
        }),
        Page::Federation(id) => state.link_preview_cache.lookup_federation(id, now),
    };
    respond(outcome, state.public_origin.as_deref())
}

/// Failures and empty fallbacks get an empty body, since Nginx would put any
/// text in the page
fn respond(outcome: Outcome, public_origin: Option<&str>) -> Response {
    match outcome {
        Outcome::Ready(preview) => fragment(StatusCode::OK, render(&preview, public_origin), false),
        Outcome::NotFound => fragment(StatusCode::OK, String::new(), false),
        Outcome::Pending => fragment(StatusCode::OK, String::new(), true),
        Outcome::Failed { retrying } => {
            fragment(StatusCode::SERVICE_UNAVAILABLE, String::new(), retrying)
        }
    }
}

fn fragment(status: StatusCode, tags: String, no_store: bool) -> Response {
    let mut response = (
        status,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        tags,
    )
        .into_response();
    if no_store {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

/// One federation's lifetime transaction count and volume, from its read model
pub(crate) async fn lifetime_activity(
    client: &impl GenericClient,
    federation_id: FederationId,
) -> anyhow::Result<FederationActivity> {
    #[derive(FromRow)]
    struct Lifetime {
        tx_count: i64,
        tx_volume_msat: i64,
    }

    let lifetime = query_opt::<Lifetime>(
        client,
        "SELECT tx_count, tx_volume_msat FROM federation_totals WHERE federation_id = $1",
        &[&federation_id.consensus_encode_to_vec()],
    )
    .await?
    .unwrap_or(Lifetime {
        tx_count: 0,
        tx_volume_msat: 0,
    });
    Ok(FederationActivity {
        num_transactions: u64::try_from(lifetime.tx_count)
            .context("Negative lifetime transaction count")?,
        amount_transferred: Amount::from_msats(
            u64::try_from(lifetime.tx_volume_msat).context("Negative lifetime volume")?,
        ),
    })
}

/// The page a request path shows, matching the routes in `App.tsx`
fn page(request_path: &str) -> Option<Page> {
    let path = request_path
        .find(['?', '#'])
        .map_or(request_path, |end| &request_path[..end]);
    if path == "/" {
        return Some(Page::Home);
    }
    let normalized = path.strip_suffix('/').unwrap_or(path);
    if let Some(section) = SECTIONS
        .iter()
        .find(|section| section.path.eq_ignore_ascii_case(normalized))
    {
        return Some(Page::Section(section));
    }
    if !normalized
        .get(..FEDERATION_PREFIX.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(FEDERATION_PREFIX))
    {
        return None;
    }
    let rest = &normalized[FEDERATION_PREFIX.len()..];
    let (id, child) = match rest.split_once('/') {
        Some((id, child)) => (id, Some(child)),
        None => (rest, None),
    };
    if child.is_some_and(|child| {
        !FEDERATION_CHILD_ROUTES
            .iter()
            .any(|route| route.eq_ignore_ascii_case(child))
    }) {
        return None;
    }
    match id.parse() {
        Ok(id) => Some(Page::Federation(id)),
        Err(error) => {
            debug!(%error, "Link preview path has no valid federation ID");
            None
        }
    }
}

fn home_preview(data: &HomePreviewData) -> Preview {
    let federations = if data.observed_federations == 0 {
        "0 observed public federations".to_owned()
    } else if data.shut_down_federations > 0 {
        format!(
            "{} ({} active, {} offline, {} shut down)",
            count(data.observed_federations, "observed public federation"),
            grouped(data.active_federations),
            grouped(data.offline_federations),
            grouped(data.shut_down_federations),
        )
    } else {
        format!(
            "{} ({} active, {} offline)",
            count(data.observed_federations, "observed public federation"),
            grouped(data.active_federations),
            grouped(data.offline_federations),
        )
    };
    let mut parts = vec![federations];
    if let Some((assets, held)) = data
        .active_assets
        .and_then(|a| a.known_held().map(|h| (a, h)))
    {
        parts.push(if assets.unknown > 0 {
            format!(
                "{} reported ({} of {} active)",
                btc(held),
                grouped(assets.reporting),
                grouped(assets.reporting + assets.unknown),
            )
        } else if data.active_federations == 0 {
            format!("{} reported", btc(held))
        } else {
            format!("{} reported by active federations", btc(held))
        });
    }
    parts.push(if data.tx_count == 0 {
        "No lifetime transactions yet".to_owned()
    } else {
        format!(
            "{} worth {}",
            count(data.tx_count, "lifetime transaction"),
            btc(data.tx_volume),
        )
    });
    Preview {
        title: SITE_TITLE.to_owned(),
        description: parts.join(" · "),
        canonical_path: "/".to_owned(),
    }
}

fn federation_preview(data: &FederationPreviewData) -> Preview {
    let status = if data.presumed_shut_down {
        "Presumed shut down"
    } else if data.shut_down {
        "Shut down"
    } else {
        match data.health {
            FederationHealth::Online => "Online",
            FederationHealth::Degraded => "Degraded",
            FederationHealth::Offline => "Offline",
        }
    };
    let mut parts = vec![
        status.to_owned(),
        count(
            u64::try_from(data.guardians).unwrap_or(u64::MAX),
            "guardian",
        ),
    ];
    if let Some(assets) = data.deposits.filter(|_| !data.shut_down) {
        parts.push(format!("{} reported", btc(assets)));
    }
    parts.push(if data.lifetime.num_transactions == 0 {
        "No recorded transactions yet".to_owned()
    } else {
        format!(
            "{} worth {} (all recorded, unfiltered)",
            count(data.lifetime.num_transactions, "lifetime transaction"),
            btc(data.lifetime.amount_transferred),
        )
    });
    Preview {
        title: data.name.as_deref().and_then(display_name).map_or_else(
            || "Unnamed Fedimint federation".to_owned(),
            |name| format!("{name} · Fedimint federation"),
        ),
        description: parts.join(" · "),
        canonical_path: format!("/federations/{}", data.id),
    }
}

/// A federation name from its untrusted metadata, on one line and shortened
fn display_name(name: &str) -> Option<String> {
    let words = name
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if words.is_empty() {
        return None;
    }
    if words.chars().count() <= MAX_NAME_CHARS {
        return Some(words);
    }
    let shortened = words.chars().take(MAX_NAME_CHARS - 1).collect::<String>();
    Some(format!("{}…", shortened.trim_end()))
}

/// An amount the way the site shows it: up to four decimals, rounded half up
fn btc(amount: Amount) -> String {
    let units =
        amount.msats.saturating_add(MSAT_PER_TEN_THOUSANDTH_BTC / 2) / MSAT_PER_TEN_THOUSANDTH_BTC;
    if units == 0 && amount.msats > 0 {
        return "<0.0001 BTC".to_owned();
    }
    let whole = grouped(units / TEN_THOUSANDTHS_PER_BTC);
    match units % TEN_THOUSANDTHS_PER_BTC {
        0 => format!("{whole} BTC"),
        fraction => format!(
            "{whole}.{} BTC",
            format!("{fraction:04}").trim_end_matches('0')
        ),
    }
}

fn count(value: u64, noun: &str) -> String {
    format!(
        "{} {noun}{}",
        grouped(value),
        if value == 1 { "" } else { "s" }
    )
}

fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// The preview's tags, with absolute URLs once the origin is known
fn render(preview: &Preview, public_origin: Option<&str>) -> String {
    let mut tags = vec![
        meta_tag("og:title", &preview.title),
        meta_tag("og:description", &preview.description),
    ];
    if let Some(origin) = public_origin {
        tags.push(meta_tag(
            "og:url",
            &format!("{origin}{}", preview.canonical_path),
        ));
        tags.push(meta_tag("og:image", &format!("{origin}{SITE_IMAGE}")));
        tags.push(meta_tag("og:image:width", "1200"));
        tags.push(meta_tag("og:image:height", "630"));
        tags.push(meta_tag("og:image:alt", SITE_IMAGE_ALT));
    }
    tags.concat()
}

fn meta_tag(property: &str, content: &str) -> String {
    format!(
        "<meta property=\"{property}\" content=\"{}\" />\n",
        escape_html(content)
    )
}

/// Escapes text for HTML content and quoted attribute values
fn escape_html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// The site's origin from `FO_PUBLIC_URL`, without a trailing slash
pub(crate) fn public_origin(url: &str) -> anyhow::Result<String> {
    let parsed = SafeUrl::parse(url)
        .context("FO_PUBLIC_URL is not a URL")?
        .to_unsafe();
    anyhow::ensure!(
        matches!(parsed.scheme(), "https" | "http") && parsed.host_str().is_some(),
        "FO_PUBLIC_URL must be an http or https URL"
    );
    anyhow::ensure!(
        parsed.path() == "/"
            && parsed.query().is_none()
            && parsed.fragment().is_none()
            && parsed.username().is_empty()
            && parsed.password().is_none(),
        "FO_PUBLIC_URL must be the site's origin only, such as https://observer.example.com"
    );
    Ok(parsed.as_str().trim_end_matches('/').to_owned())
}

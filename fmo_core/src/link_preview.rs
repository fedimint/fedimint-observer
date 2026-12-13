//! Open Graph tags for shared links, which the reverse proxy puts into
//! `index.html`

use std::time::Duration;

use anyhow::Context;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use deadpool_postgres::GenericClient;
use fedimint_core::config::FederationId;
use fedimint_core::encoding::Encodable;
use fedimint_core::util::SafeUrl;
use fedimint_core::Amount;
use fmo_api_types::{FederationActivity, FederationHealth, FederationSummary, FedimintTotals};
use postgres_from_row::FromRow;
use serde::Deserialize;
use tracing::{debug, warn};

use crate::federation::list::{self, FederationGroup};
use crate::util::query_opt;
use crate::AppState;

#[cfg(test)]
mod tests;

const PREVIEW_DEADLINE: Duration = Duration::from_secs(2);
const ASSET_DEADLINE: Duration = Duration::from_secs(1);
const MAX_NAME_CHARS: usize = 80;
const SITE_TITLE: &str = "Fedimint Observer";
const FEDERATION_SUFFIX: &str = "Fedimint federation";
const UNNAMED_FEDERATION: &str = "Unnamed Fedimint federation";
const SITE_IMAGE: &str = "/og-image.png";
const SITE_IMAGE_WIDTH: &str = "1200";
const SITE_IMAGE_HEIGHT: &str = "630";
const SITE_IMAGE_ALT: &str = "Fedimint Observer, public federation monitor";
const MSAT_PER_TEN_THOUSANDTH_BTC: u64 = 10_000_000;
const TEN_THOUSANDTHS_PER_BTC: u64 = 10_000;

#[derive(Debug, Deserialize)]
pub(crate) struct PreviewParams {
    path: Option<String>,
}

/// A page whose preview needs no figures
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

#[derive(Debug, PartialEq, Eq)]
struct Preview {
    title: String,
    description: String,
    canonical_path: String,
}

/// The page's tags as an HTML fragment, empty when the generic ones fit
pub(crate) async fn link_preview(
    State(state): State<AppState>,
    params: Result<Query<PreviewParams>, QueryRejection>,
) -> Response {
    let path = match params {
        Ok(Query(params)) => params.path,
        Err(rejection) => {
            debug!(status = %rejection.status(), "Unreadable link preview query");
            return fragment(StatusCode::BAD_REQUEST, String::new());
        }
    };
    let Some(page) = path.as_deref().and_then(page) else {
        return fragment(StatusCode::OK, String::new());
    };
    let preview = tokio::time::timeout(PREVIEW_DEADLINE, describe(&state, page))
        .await
        .context("The link preview took too long")
        .and_then(|preview| preview);
    respond(page, preview, state.public_origin.as_deref())
}

/// Failures get an empty body, since Nginx would put any text in the page
fn respond(
    page: Page,
    preview: anyhow::Result<Option<Preview>>,
    public_origin: Option<&str>,
) -> Response {
    match preview {
        Ok(preview) => fragment(
            StatusCode::OK,
            preview
                .map(|preview| render(&preview, public_origin))
                .unwrap_or_default(),
        ),
        Err(error) => {
            warn!(?page, ?error, "Link preview failed");
            fragment(StatusCode::SERVICE_UNAVAILABLE, String::new())
        }
    }
}

fn fragment(status: StatusCode, tags: String) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        tags,
    )
        .into_response()
}

async fn describe(state: &AppState, page: Page) -> anyhow::Result<Option<Preview>> {
    let observer = &state.federation_observer;
    match page {
        Page::Home => Ok(Some(home_preview(
            &observer.totals_within(ASSET_DEADLINE).await?,
        ))),
        Page::Section(section) => Ok(Some(Preview {
            title: section.title.to_owned(),
            description: section.description.to_owned(),
            canonical_path: section.path.to_owned(),
        })),
        Page::Federation(federation_id) => {
            let Some(federation) = observer.get_federation(federation_id).await? else {
                return Ok(None);
            };
            let (summary, lifetime) =
                tokio::try_join!(observer.federation_summary(federation_id), async {
                    lifetime_activity(&observer.connection().await?, federation_id).await
                },)?;
            Ok(summary.map(|summary| {
                federation_preview(
                    &summary,
                    federation.config.global.api_endpoints.len(),
                    lifetime,
                    list::unix_now(),
                )
            }))
        }
    }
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

/// The page a request path shows, if that page has a preview of its own
fn page(request_path: &str) -> Option<Page> {
    let path = request_path
        .find(['?', '#'])
        .map_or(request_path, |end| &request_path[..end]);
    if path == "/" {
        return Some(Page::Home);
    }
    if let Some(section) = SECTIONS.iter().find(|section| section.path == path) {
        return Some(Page::Section(section));
    }
    let federation = path.strip_prefix("/federations/")?;
    let id = federation.split('/').next()?;
    match id.parse() {
        Ok(id) => Some(Page::Federation(id)),
        Err(error) => {
            debug!(%error, "Link preview path has no valid federation ID");
            None
        }
    }
}

fn home_preview(totals: &FedimintTotals) -> Preview {
    let federations = match totals.active_federations {
        Some(active) => count(active, "active public federation"),
        None => count(
            totals.observed_federations.unwrap_or(totals.federations),
            "public federation",
        ),
    };
    let mut parts = vec![federations];
    if let Some(assets) = totals.active_assets {
        parts.push(format!("{} reported", btc(assets)));
    }
    parts.push(transactions(totals.tx_count, totals.tx_volume));
    Preview {
        title: SITE_TITLE.to_owned(),
        description: parts.join(" · "),
        canonical_path: "/".to_owned(),
    }
}

fn federation_preview(
    summary: &FederationSummary,
    guardians: usize,
    lifetime: FederationActivity,
    now: u64,
) -> Preview {
    let shut_down = list::group_of(summary, now) == FederationGroup::ShutDown;
    let status = if summary.presumed_shut_down_since.is_some() {
        "Presumed shut down"
    } else if shut_down {
        "Shut down"
    } else {
        match summary.health {
            FederationHealth::Online => "Online",
            FederationHealth::Degraded => "Degraded",
            FederationHealth::Offline => "Offline",
        }
    };
    let mut parts = vec![
        status.to_owned(),
        count(u64::try_from(guardians).unwrap_or(u64::MAX), "guardian"),
    ];
    if let Some(assets) = summary.deposits.filter(|_| !shut_down) {
        parts.push(format!("{} reported", btc(assets)));
    }
    parts.push(transactions(
        lifetime.num_transactions,
        lifetime.amount_transferred,
    ));
    Preview {
        title: summary.name.as_deref().and_then(display_name).map_or_else(
            || UNNAMED_FEDERATION.to_owned(),
            |name| format!("{name} · {FEDERATION_SUFFIX}"),
        ),
        description: parts.join(" · "),
        canonical_path: format!("/federations/{}", summary.id),
    }
}

/// A federation name from its untrusted metadata, on one line and shortened
fn display_name(name: &str) -> Option<String> {
    let words = name
        .split(|character: char| character.is_whitespace() || character.is_control())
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
        fraction => {
            let digits = format!("{fraction:04}");
            format!("{whole}.{} BTC", digits.trim_end_matches('0'))
        }
    }
}

fn transactions(number: u64, volume: Amount) -> String {
    if number == 0 {
        return "No transactions yet".to_owned();
    }
    format!("{} worth {}", count(number, "transaction"), btc(volume))
}

fn count(value: u64, noun: &str) -> String {
    let plural = if value == 1 { "" } else { "s" };
    format!("{} {noun}{plural}", grouped(value))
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
        tags.push(meta_tag("og:image:width", SITE_IMAGE_WIDTH));
        tags.push(meta_tag("og:image:height", SITE_IMAGE_HEIGHT));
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

//! Recommendations: Nostr federation announcements and ratings.

pub(crate) mod nostr;

use axum::routing::{get, put};
use axum::Router;

use crate::AppState;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/nostr/federations",
            get(nostr::get_nostr_federations).put(nostr::publish_federation_event),
        )
        .route(
            "/nostr/federations/page",
            get(crate::federation::list::list_nostr_federation_page),
        )
}

pub(crate) fn federations_routes() -> Router<AppState> {
    Router::new().route("/nostr/rating", put(nostr::publish_rating_event))
}

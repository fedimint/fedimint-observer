use std::time::Duration;

use chrono::{NaiveDateTime, TimeDelta};
use futures::FutureExt;
use tokio::time::Instant;

use super::{is_silent, GuardianPace, GuardianSilence, SILENT_POLL_INTERVAL};

const FIVE_MINUTES: Duration = Duration::from_secs(5 * 60);

fn pace() -> GuardianPace {
    GuardianSilence::default().pace(format!("{:064x}", 1).parse().expect("valid id"))
}

fn days_ago(days: i64) -> Option<NaiveDateTime> {
    Some(chrono::Utc::now().naive_utc() - TimeDelta::days(days))
}

#[test]
fn silence_starts_after_thirty_unanswered_days() {
    let now = chrono::Utc::now().naive_utc();
    assert!(!is_silent(None, now));
    assert!(!is_silent(Some(now + TimeDelta::hours(1)), now));
    assert!(!is_silent(
        Some(now - TimeDelta::days(30) + TimeDelta::seconds(1)),
        now
    ));
    assert!(is_silent(Some(now - TimeDelta::days(30)), now));
}

#[tokio::test(start_paused = true)]
async fn loops_keep_their_interval_until_the_federation_is_silent() {
    let mut pace = pace();
    for offline_since in [None, days_ago(29)] {
        pace.publish(offline_since);
        let started = Instant::now();
        pace.rest(started, FIVE_MINUTES).await;
        assert_eq!(started.elapsed(), FIVE_MINUTES);
        pace.rest(Instant::now(), Duration::ZERO).await;
        assert_eq!(started.elapsed(), FIVE_MINUTES);
    }

    pace.publish(days_ago(31));
    let started = Instant::now();
    pace.rest(started, FIVE_MINUTES).await;
    assert_eq!(started.elapsed(), SILENT_POLL_INTERVAL);

    let started = Instant::now();
    pace.rest(started, Duration::ZERO).await;
    assert_eq!(started.elapsed(), SILENT_POLL_INTERVAL);
}

#[tokio::test(start_paused = true)]
async fn the_first_answer_ends_a_silent_rest_at_once() {
    let mut pace = pace();
    let health = pace.clone();
    health.publish(days_ago(31));
    let started = Instant::now();

    let mut rest = Box::pin(pace.rest(started, FIVE_MINUTES));
    assert!((&mut rest).now_or_never().is_none());
    tokio::time::advance(Duration::from_secs(3600)).await;
    health.publish(days_ago(32));
    assert!(
        (&mut rest).now_or_never().is_none(),
        "an earlier start of the silence is no answer"
    );
    health.publish(None);
    rest.await;
    assert_eq!(started.elapsed(), Duration::from_secs(3600));
}

#[tokio::test]
async fn only_a_silent_federation_asks_for_a_recheck() {
    let pace = pace();
    pace.report_answer();
    assert!(pace.answer_reported().now_or_never().is_none());

    pace.publish(days_ago(31));
    pace.report_answer();
    assert!(pace.answer_reported().now_or_never().is_some());
}

#[tokio::test]
async fn every_loop_of_a_federation_shares_one_signal() {
    let silence = GuardianSilence::default();
    let id = |n: u8| format!("{n:064x}").parse().expect("valid id");
    let health = silence.pace(id(1));
    health.publish(days_ago(31));

    assert!(silence.pace(id(1)).is_silent());
    assert!(!silence.pace(id(2)).is_silent());
}

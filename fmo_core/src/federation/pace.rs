use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::NaiveDateTime;
use fedimint_core::config::FederationId;
use tokio::sync::{watch, Notify};
use tokio::time::Instant;

use crate::federation::list::PRESUMED_SHUT_DOWN_AFTER;

/// Poll interval once no guardian has answered for 30 days
pub const SILENT_POLL_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Debug)]
struct Signal {
    offline_since: watch::Sender<Option<NaiveDateTime>>,
    answered: Notify,
}

#[derive(Clone, Default, Debug)]
pub(crate) struct GuardianSilence(Arc<Mutex<HashMap<FederationId, Arc<Signal>>>>);

impl GuardianSilence {
    pub(crate) fn pace(&self, federation_id: FederationId) -> GuardianPace {
        let signal = self
            .0
            .lock()
            .expect("not poisoned")
            .entry(federation_id)
            .or_insert_with(|| {
                Arc::new(Signal {
                    offline_since: watch::channel(None).0,
                    answered: Notify::new(),
                })
            })
            .clone();
        GuardianPace {
            offline_since: signal.offline_since.subscribe(),
            signal,
        }
    }
}

pub(crate) fn is_silent(offline_since: Option<NaiveDateTime>, now: NaiveDateTime) -> bool {
    offline_since.is_some_and(|since| {
        (now - since)
            .to_std()
            .is_ok_and(|unanswered| unanswered >= PRESUMED_SHUT_DOWN_AFTER)
    })
}

/// Paces a polling loop by how long the federation's guardians are silent
#[derive(Clone, Debug)]
pub struct GuardianPace {
    signal: Arc<Signal>,
    offline_since: watch::Receiver<Option<NaiveDateTime>>,
}

impl GuardianPace {
    pub fn is_silent(&self) -> bool {
        is_silent(*self.offline_since.borrow(), chrono::Utc::now().naive_utc())
    }

    /// Rests `interval`, or 6 hours while silent until a guardian answers
    pub async fn rest(&mut self, started: Instant, interval: Duration) {
        loop {
            let silent = is_silent(
                *self.offline_since.borrow_and_update(),
                chrono::Utc::now().naive_utc(),
            );
            let wake = started
                + if silent {
                    interval.max(SILENT_POLL_INTERVAL)
                } else {
                    interval
                };
            tokio::select! {
                () = tokio::time::sleep_until(wake) => return,
                changed = self.offline_since.changed() => {
                    if changed.is_err() {
                        tokio::time::sleep_until(wake).await;
                        return;
                    }
                    if silent && !self.is_silent() {
                        return;
                    }
                }
            }
        }
    }

    /// Makes the health monitor recheck a silent federation at once
    pub fn report_answer(&self) {
        if self.is_silent() {
            self.signal.answered.notify_one();
        }
    }

    pub(crate) fn publish(&self, offline_since: Option<NaiveDateTime>) {
        self.signal.offline_since.send_if_modified(|current| {
            let changed = *current != offline_since;
            *current = offline_since;
            changed
        });
    }

    pub(crate) async fn answer_reported(&self) {
        self.signal.answered.notified().await;
    }
}

#[cfg(test)]
mod tests;

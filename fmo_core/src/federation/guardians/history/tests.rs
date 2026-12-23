use chrono::TimeZone;

use super::*;

#[test]
fn windows_parse_align_and_weigh_latency() {
    let now = Utc.with_ymd_and_hms(2026, 11, 11, 15, 42, 7).unwrap();
    assert_eq!(
        window_start(now, GuardianHealthWindow::Day),
        Utc.with_ymd_and_hms(2026, 11, 10, 16, 0, 0).unwrap()
    );
    assert_eq!(
        window_start(now, GuardianHealthWindow::Week),
        Utc.with_ymd_and_hms(2026, 11, 4, 16, 0, 0).unwrap()
    );
    assert_eq!(
        window_start(now, GuardianHealthWindow::Month),
        Utc.with_ymd_and_hms(2026, 10, 13, 0, 0, 0).unwrap()
    );

    assert_eq!(window_latency_ms([(1000, 1), (900, 9)]), Some(190.0));
    assert_eq!(window_latency_ms([(0, 0), (300, 3)]), Some(100.0));
    assert_eq!(window_latency_ms([(0, 0)]), None);
    assert_eq!(window_latency_ms([]), None);

    let parse = |text: &str| serde_json::from_value::<GuardianHealthWindow>(Value::from(text));
    assert_eq!(parse("24h").unwrap(), GuardianHealthWindow::Day);
    assert_eq!(parse("7d").unwrap(), GuardianHealthWindow::Week);
    assert_eq!(parse("30d").unwrap(), GuardianHealthWindow::Month);
    assert!(parse("90d").is_err());
}

#[test]
fn a_six_hourly_poll_fills_the_hours_until_the_next_one() {
    let hour = |h: u32| Utc.with_ymd_and_hms(2026, 11, 11, h, 0, 0).unwrap();
    let sampled = |h: u32, samples: u32, polled_s: u64, online_s: u64| GuardianHealthBucket {
        start: hour(h),
        samples,
        online_samples: u32::from(online_s > 0) * samples,
        polled_s,
        online_s,
        avg_latency_ms: None,
    };
    let spread = spread_polls(
        vec![
            sampled(0, 1, 21_600, 0),
            sampled(6, 1, 21_600, 0),
            sampled(8, 60, 3_600, 3_600),
            sampled(9, 61, 3_660, 3_660),
        ],
        TimeDelta::hours(1),
        hour(3),
        hour(11),
    );
    let seen = spread
        .iter()
        .map(|b| (b.start, b.samples, b.polled_s, b.online_s))
        .collect::<Vec<_>>();
    assert_eq!(
        seen,
        [
            (hour(3), 0, 3_600, 0),
            (hour(4), 0, 3_600, 0),
            (hour(5), 0, 3_600, 0),
            (hour(6), 1, 3_600, 0),
            (hour(7), 0, 3_600, 0),
            (hour(8), 60, 3_600, 3_600),
            (hour(9), 61, 3_660, 3_660),
        ]
    );

    let drifted = spread_polls(
        vec![sampled(5, 1, 21_600, 0), sampled(12, 1, 21_600, 0)],
        TimeDelta::hours(1),
        hour(5),
        hour(14),
    );
    assert_eq!(
        drifted.iter().map(|b| b.start).collect::<Vec<_>>(),
        (5..14).map(hour).collect::<Vec<_>>(),
        "a poll that ends just past the hour leaves no gap"
    );
    assert!(drifted.iter().all(|b| b.polled_s == 3_600));

    let day = |d: u32| Utc.with_ymd_and_hms(2026, 11, d, 0, 0, 0).unwrap();
    let daily = spread_polls(
        vec![GuardianHealthBucket {
            start: day(11),
            samples: 4,
            online_samples: 0,
            polled_s: 86_400,
            online_s: 0,
            avg_latency_ms: None,
        }],
        TimeDelta::days(1),
        day(1),
        day(13),
    );
    assert_eq!(daily.len(), 1);
    assert_eq!(daily[0].polled_s, 86_400);
}

#[test]
fn peer_views_are_read_leniently() {
    let status = serde_json::json!({
        "server": "consensus_running",
        "federation": {
            "session_count": 4021,
            "status_by_peer": {
                "2": { "last_contribution": 4020, "connection_status": "disconnected", "flagged": true },
                "1": { "last_contribution": 4021, "connection_status": "connected", "flagged": false },
                "x": { "connection_status": "connected" },
                "3": { "flagged": false }
            },
            "peers_online": 1,
            "peers_offline": 1,
            "peers_flagged": 1,
            "scheduled_shutdown": null
        }
    });
    let reported = reported_status(&status);
    assert_eq!(reported.session_count, Some(4021));
    assert_eq!(reported.peers_flagged, Some(1));
    assert_eq!(reported.scheduled_shutdown, None);
    let peers: Vec<_> = reported
        .peers
        .iter()
        .map(|p| (p.peer_id, p.connected, p.flagged, p.last_contribution))
        .collect();
    assert_eq!(
        peers,
        vec![(1, true, false, Some(4021)), (2, false, true, Some(4020))]
    );

    let setup =
        reported_status(&serde_json::json!({ "server": "awaiting_password", "federation": null }));
    assert!(setup.peers.is_empty());
    assert_eq!(setup.session_count, None);
}

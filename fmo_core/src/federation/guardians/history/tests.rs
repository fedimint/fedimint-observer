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

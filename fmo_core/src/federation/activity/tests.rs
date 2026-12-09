use super::*;

#[test]
fn bounds_dates_guardian_counts_and_selection() {
    let today = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
    let (from, to) = SeriesQuery::default().range(today).unwrap();
    assert_eq!(to, today);
    assert_eq!((to - from).num_days(), 89);
    assert!(SeriesQuery {
        from: Some(today - Days::new(366)),
        ..Default::default()
    }
    .range(today)
    .is_err());

    let id = "ab".repeat(32);
    let selected = SeriesQuery {
        ids: Some(format!("{id},{}", id.to_uppercase())),
        scope: Scope::Selected,
        ..Default::default()
    };
    assert_eq!(
        selected.selection().unwrap(),
        Selection::Federations(vec![vec![0xab; 32]])
    );
    assert!(SeriesQuery {
        scope: Scope::All,
        ..selected
    }
    .selection()
    .is_err());
    assert!(SeriesQuery {
        min_guardians: Some(4),
        max_guardians: Some(2),
        ..Default::default()
    }
    .check_guardian_range()
    .is_err());
}

#[test]
fn reads_activity_query_parameters_from_http() {
    let uri = "/federations/activity/sources?search=Alpha&limit=12&after=cursor"
        .parse()
        .unwrap();
    let Query(params) = Query::<SourcesQuery>::try_from_uri(&uri).unwrap();
    assert_eq!(params.search.as_deref(), Some("Alpha"));
    assert_eq!(params.limit, Some(12));
    assert_eq!(params.after.as_deref(), Some("cursor"));

    let uri = "/federations/activity?from=2026-11-01&to=2026-11-30&scope=selected&interval=weekday&min_guardians=4"
        .parse()
        .unwrap();
    let Query(params) = Query::<SeriesQuery>::try_from_uri(&uri).unwrap();
    assert_eq!(params.interval, ActivityInterval::Weekday);
    assert_eq!(
        params.selection().unwrap(),
        Selection::Federations(Vec::new())
    );
    assert_eq!(params.min_guardians, Some(4));
}

#[tokio::test]
#[ignore = "requires an isolated FMO_WORK_TEST_DATABASE"]
async fn postgres_activity_api_filters_groups_and_pages_rollups() -> anyhow::Result<()> {
    let pool = crate::runtime::pool(&std::env::var("FMO_WORK_TEST_DATABASE")?, 1, false)?;
    let mut connection = pool.get().await?;
    let tx = connection.transaction().await?;
    tx.batch_execute(
        "CREATE TEMP TABLE federations(federation_id BYTEA PRIMARY KEY);
         CREATE TEMP TABLE federation_activity_sources(federation_id BYTEA PRIMARY KEY, config_name TEXT, guardians INTEGER);
         CREATE TEMP TABLE federation_observations(federation_id BYTEA, kind TEXT, data JSONB);
         CREATE TEMP TABLE session_time_repairs(federation_id BYTEA, block_height INTEGER, attempted_at TIMESTAMPTZ);
         CREATE TEMP TABLE federation_module_activity(
             federation_id BYTEA, day DATE, module TEXT, federation_count BIGINT, federation_volume_msat BIGINT,
             user_count BIGINT, user_volume_msat BIGINT);",
    )
    .await?;
    let alpha = vec![0xaa_u8; 32];
    let bravo = vec![0xbb_u8; 32];
    tx.execute(
        "INSERT INTO federations VALUES ($1), ($2)",
        &[&alpha, &bravo],
    )
    .await?;
    tx.execute(
        "INSERT INTO federation_activity_sources VALUES ($1, 'Alpha Mint', 4), ($2, 'Bravo Mint', 2)",
        &[&alpha, &bravo],
    )
    .await?;
    tx.execute(
        "INSERT INTO federation_observations
         VALUES ($1, 'manifold-seat-bindings', '{\"currently_verified\":true,\"verified_pubkeys\":{\"0\":\"key\"}}'),
                ($2, 'meta', '{\"federation_name\":\"Bravo Community\"}')",
        &[&alpha, &bravo],
    )
    .await?;
    tx.execute(
        "INSERT INTO federation_module_activity VALUES
             ($1, '2026-12-01', 'ln', 3, 1200, 1, 700),
             ($1, '2026-12-02', 'ln', 1, 150, 0, 0),
             ($2, '2026-12-01', 'mint', 2, 900, 2, 900)",
        &[&alpha, &bravo],
    )
    .await?;
    tx.execute(
        "INSERT INTO session_time_repairs VALUES ($1, -1, NULL)",
        &[&bravo],
    )
    .await?;

    let from = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
    let to = from + Days::new(3);
    let week = SeriesQuery {
        interval: ActivityInterval::Week,
        ..Default::default()
    };
    let result = load_series(&tx, &week, &Selection::All, from, to).await?;
    assert_eq!((result.federations, result.pending_federations), (2, 1));
    assert_eq!(result.buckets.len(), 1);
    let bucket = &result.buckets[0];
    assert_eq!(bucket.bucket, "2026-11-30");
    assert_eq!(bucket.module, "ln");
    assert_eq!(
        (
            bucket.federation_count,
            bucket.federation_volume_msat,
            bucket.user_count,
            bucket.user_volume_msat
        ),
        (4, 1350, 1, 700),
    );

    let manifold = SeriesQuery {
        scope: Scope::Manifold,
        interval: ActivityInterval::Weekday,
        ..Default::default()
    };
    let result = load_series(&tx, &manifold, &Selection::Manifold, from, to).await?;
    assert_eq!((result.federations, result.pending_federations), (1, 0));
    let buckets = result
        .buckets
        .iter()
        .map(|b| b.bucket.as_str())
        .collect::<Vec<_>>();
    assert_eq!(buckets, ["2", "3"]);

    tx.execute(
        "UPDATE federation_observations
         SET data = data || '{\"currently_verified\":false,\"value\":null}'::jsonb
         WHERE federation_id = $1 AND kind = 'manifold-seat-bindings'",
        &[&alpha],
    )
    .await?;
    let result = load_series(&tx, &manifold, &Selection::Manifold, from, to).await?;
    assert_eq!(result.federations, 0, "Historical bindings do not qualify");
    assert!(result.buckets.is_empty());

    let selected = SeriesQuery {
        scope: Scope::Selected,
        min_guardians: Some(4),
        max_guardians: Some(4),
        ..Default::default()
    };
    let result = load_series(
        &tx,
        &selected,
        &Selection::Federations(vec![alpha.clone(), bravo.clone()]),
        from,
        to,
    )
    .await?;
    assert_eq!(result.federations, 1);
    assert_eq!(
        result.selected.len(),
        2,
        "Picker labels survive guardian filters"
    );
    let result = load_series(
        &tx,
        &selected,
        &Selection::Federations(Vec::new()),
        from,
        to,
    )
    .await?;
    assert_eq!(result.federations, 0);
    assert!(result.buckets.is_empty());

    let guardians = SeriesQuery {
        max_guardians: Some(2),
        ..Default::default()
    };
    let result = load_series(&tx, &guardians, &Selection::All, from, to).await?;
    assert_eq!((result.federations, result.pending_federations), (1, 1));

    let first = read_source_page(&tx, "", None, 1).await?;
    assert_eq!(first.page.total, 2);
    assert_eq!(first.federations[0].name.as_deref(), Some("Alpha Mint"));
    assert_eq!(first.federations[0].guardians, 4);
    let cursor = decode_cursor(first.page.next_after.as_deref().unwrap())?;
    let second = read_source_page(&tx, "", Some(cursor), 1).await?;
    assert_eq!(
        second.federations[0].name.as_deref(),
        Some("Bravo Community")
    );
    assert!(second.page.next_after.is_none());
    let filtered = read_source_page(&tx, "COMMUNITY", None, 1).await?;
    assert_eq!(filtered.page.total, 1);
    let by_id = read_source_page(&tx, "BBb", None, 1).await?;
    assert_eq!(by_id.federations[0].id, federation_id_from_db(&bravo)?);
    assert_eq!(read_source_page(&tx, "%", None, 1).await?.page.total, 0);
    let end = (false, "bravo community".to_owned(), by_id.federations[0].id);
    let past_end = read_source_page(&tx, "", Some(end), 1).await?;
    assert!(past_end.federations.is_empty());
    assert_eq!(past_end.page.total, 2);

    tx.rollback().await?;
    Ok(())
}

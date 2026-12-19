use super::is_lock_timeout;

#[tokio::test]
#[ignore = "requires an empty isolated FMO_TEST_DATABASE"]
async fn postgres_lock_timeouts_are_recognized() -> anyhow::Result<()> {
    let database = std::env::var("FMO_TEST_DATABASE")?;
    let connect = || async {
        let (client, driver) = tokio_postgres::connect(&database, tokio_postgres::NoTls).await?;
        tokio::spawn(driver);
        anyhow::Ok(client)
    };
    let (mut holder, mut waiter) = (connect().await?, connect().await?);
    let schema = format!("fmo_lock_test_{}", std::process::id());
    holder
        .batch_execute(&format!(
            "CREATE SCHEMA {schema}; CREATE TABLE {schema}.cursor (id INTEGER); INSERT INTO {schema}.cursor VALUES (1)"
        ))
        .await?;
    let held = holder.transaction().await?;
    held.execute(&format!("SELECT * FROM {schema}.cursor FOR UPDATE"), &[])
        .await?;
    let waiting = waiter.transaction().await?;
    waiting
        .batch_execute("SET LOCAL lock_timeout = '50ms'")
        .await?;
    let error = waiting
        .execute(&format!("UPDATE {schema}.cursor SET id = 2"), &[])
        .await
        .expect_err("the row is locked");
    assert!(is_lock_timeout(
        &anyhow::Error::from(error).context("resetting")
    ));
    assert!(!is_lock_timeout(&anyhow::anyhow!("other")));
    drop(waiting);
    held.rollback().await?;
    holder
        .batch_execute(&format!("DROP SCHEMA {schema} CASCADE"))
        .await?;
    Ok(())
}

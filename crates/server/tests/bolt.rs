mod support;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn official_driver_bolt_and_neo4j_read_queries() {
    let world = support::start_world().await;
    support::python_driver_smoke(&world, "bolt").await;
    support::python_driver_smoke(&world, "neo4j").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejects_write_unknown_database_and_row_limit() {
    let mut world = support::start_world_with_max_rows(1).await;
    let err =
        support::python_expect_error(&world, "CREATE (n:Customer) RETURN n.customer_id", None)
            .await;
    assert!(
        err.to_lowercase().contains("write")
            || err.to_lowercase().contains("reject")
            || err.to_lowercase().contains("syntax"),
        "{err}"
    );

    let unknown = support::python_expect_error(
        &world,
        "MATCH (c:Customer)-[r:BOUGHT]->(p:Product) RETURN c.customer_id",
        Some("missing"),
    )
    .await;
    assert!(
        unknown.to_lowercase().contains("missing")
            || unknown.to_lowercase().contains("database")
            || unknown.to_lowercase().contains("target"),
        "{unknown}"
    );

    let limited = support::python_expect_error(
        &world,
        "MATCH (c:Customer)-[r:BOUGHT]->(p:Product) RETURN r.sale_id",
        Some("dw"),
    )
    .await;
    assert!(
        limited.to_lowercase().contains("row") || limited.to_lowercase().contains("limit"),
        "{limited}"
    );
    let second = support::python_second_run_error(&world).await;
    assert!(
        second.to_lowercase().contains("single")
            || second.to_lowercase().contains("statement")
            || second.to_lowercase().contains("transaction"),
        "{second}"
    );
    let _ = &mut world;
}

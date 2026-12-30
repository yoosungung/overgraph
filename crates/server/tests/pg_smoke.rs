mod support;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_official_driver_smoke() {
    let Some(url) = support::pg_url() else {
        eprintln!("skip postgres smoke: set OVERGRAPH_TEST_PG_URL");
        return;
    };
    if sqlx::PgPool::connect(&url).await.is_err() {
        eprintln!("skip postgres smoke: postgres unavailable");
        return;
    }
    let world = support::start_pg_world(&url).await;
    support::python_driver_smoke(&world, "bolt").await;
}

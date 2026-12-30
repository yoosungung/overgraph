//! OpenCypher TCK·Neo4j Cypher 매뉴얼에서 고른 읽기 시나리오를
//! Overgraph 매핑 그래프에 맞춰 실행한다.
//!
//! 출처:
//! - https://github.com/opencypher/opencypher/blob/main/tck/index.adoc
//! - Match1–7, MatchWhere1/5, ReturnSkipLimit3, ReturnOrderBy, Null1, Aggregation1
//! - https://neo4j.com/docs/cypher-manual/current/clauses/match/
//! - https://neo4j.com/docs/cypher-manual/current/values-and-types/working-with-null/

use std::collections::HashMap;

use overgraph_engine::{parse, Cell, Engine, QueryOutput};
use overgraph_indexer::{build, BuildRequest};
use overgraph_mapping::links::example_docs;
use overgraph_mapping::CatalogStore;
use overgraph_target::{TargetPool, TargetValue};
use serde_json::json;
use sqlx::sqlite::SqlitePoolOptions;

fn extra_docs() -> Vec<serde_json::Value> {
    vec![
        json!({
            "kind": "table", "name": "category", "target": "dw", "db": "dw", "schema": "main", "table": "category",
            "columns": [{"name": "category_id", "type": "integer", "nullable": false}, {"name": "category_name", "type": "text", "nullable": false}],
            "pk": ["category_id"], "fk": [], "scope_filter": null, "default_filter": null
        }),
        json!({
            "kind": "table", "name": "product_category", "target": "dw", "db": "dw", "schema": "main", "table": "product_category",
            "columns": [{"name": "product_id", "type": "integer", "nullable": false}, {"name": "category_id", "type": "integer", "nullable": false}],
            "pk": ["product_id"], "fk": [], "scope_filter": null, "default_filter": null
        }),
        json!({
            "kind": "table", "name": "knows", "target": "dw", "db": "dw", "schema": "main", "table": "knows",
            "columns": [{"name": "src_id", "type": "integer", "nullable": false}, {"name": "dst_id", "type": "integer", "nullable": false}],
            "pk": [], "fk": [], "scope_filter": null, "default_filter": null
        }),
        json!({
            "kind": "view", "name": "category", "target": "dw", "combine": "join",
            "sources": [{"kind": "table", "table": "category"}], "joins": [],
            "columns": [
                {"name": "category_id", "mappings": [{"source": "category", "column": "category_id"}]},
                {"name": "category_name", "mappings": [{"source": "category", "column": "category_name"}]}
            ]
        }),
        json!({
            "kind": "view", "name": "product_category", "target": "dw", "combine": "join",
            "sources": [{"kind": "table", "table": "product_category"}], "joins": [],
            "columns": [
                {"name": "product_id", "mappings": [{"source": "product_category", "column": "product_id"}]},
                {"name": "category_id", "mappings": [{"source": "product_category", "column": "category_id"}]}
            ]
        }),
        json!({
            "kind": "view", "name": "knows", "target": "dw", "combine": "join",
            "sources": [{"kind": "table", "table": "knows"}], "joins": [],
            "columns": [
                {"name": "src_id", "mappings": [{"source": "knows", "column": "src_id"}]},
                {"name": "dst_id", "mappings": [{"source": "knows", "column": "dst_id"}]}
            ]
        }),
        json!({"kind": "node", "name": "Category", "target": "dw", "view": "category", "key": ["category_id"], "properties": ["category_name"]}),
        json!({"kind": "edge", "name": "IN_CATEGORY", "target": "dw", "view": "product_category", "from": "Product", "to": "Category", "from_key": ["product_id"], "to_key": ["category_id"]}),
        json!({"kind": "edge", "name": "KNOWS", "target": "dw", "view": "knows", "from": "Customer", "to": "Customer", "from_key": ["src_id"], "to_key": ["dst_id"]}),
    ]
}

async fn world() -> (tempfile::TempDir, Engine) {
    let dir = tempfile::tempdir().unwrap();
    let catalog_path = dir.path().join("catalog.db");
    let dw = dir.path().join("dw.db");
    let index_root = dir.path().join("index");
    let store = CatalogStore::open(&catalog_path).await.unwrap();
    for mut doc in example_docs().into_iter().chain(extra_docs()) {
        if doc["kind"] == "table" {
            doc["schema"] = json!("main");
        }
        store.create(doc).await.unwrap();
    }
    let url = format!("sqlite://{}?mode=rwc", dw.display());
    let pool = SqlitePoolOptions::new().connect(&url).await.unwrap();
    for stmt in [
        "CREATE TABLE customer (customer_id INTEGER PRIMARY KEY, region_code TEXT NOT NULL, status_code TEXT NOT NULL)",
        "CREATE TABLE region (region_code TEXT PRIMARY KEY, region_name TEXT NOT NULL)",
        "CREATE TABLE product (product_id INTEGER PRIMARY KEY, product_name TEXT NOT NULL)",
        "CREATE TABLE sales_history (sale_id INTEGER PRIMARY KEY, customer_id INTEGER NOT NULL, product_id INTEGER NOT NULL, amount TEXT NOT NULL)",
        "CREATE TABLE category (category_id INTEGER PRIMARY KEY, category_name TEXT NOT NULL)",
        "CREATE TABLE product_category (product_id INTEGER NOT NULL, category_id INTEGER NOT NULL)",
        "CREATE TABLE knows (src_id INTEGER NOT NULL, dst_id INTEGER NOT NULL)",
        "INSERT INTO region VALUES ('KR', 'Korea'), ('US', 'USA')",
        "INSERT INTO customer VALUES (1, 'KR', 'ACTIVE'), (2, 'KR', 'ACTIVE'), (3, 'KR', 'INACTIVE'), (4, 'US', 'ACTIVE'), (5, 'KR', 'ACTIVE')",
        "INSERT INTO product VALUES (10, 'Pen'), (11, 'Notebook')",
        "INSERT INTO sales_history VALUES (100, 1, 10, '12.50'), (101, 1, 10, '3.00'), (102, 4, 11, '9.00'), (103, 5, 10, '4.00')",
        "INSERT INTO category VALUES (7, 'Office'), (8, 'Paper')",
        "INSERT INTO product_category VALUES (10, 7), (11, 8)",
        "INSERT INTO knows VALUES (1, 2), (2, 5), (2, 1), (5, 5)",
    ] {
        sqlx::query(stmt).execute(&pool).await.unwrap();
    }
    pool.close().await;
    let tpool = TargetPool::connect_sqlite_readonly(&dw).await.unwrap();
    build(BuildRequest {
        catalog: &catalog_path,
        index_root: &index_root,
        target: "dw",
        pool: &tpool,
        retain: 2,
        dry_run: false,
    })
    .await
    .unwrap();
    (
        dir,
        Engine {
            index_root,
            pool: tpool,
            limits: overgraph_engine::Limits::default(),
        },
    )
}

fn ids(out: &QueryOutput) -> Vec<i64> {
    out.rows
        .iter()
        .map(|r| match r[0] {
            Cell::Int(n) => n,
            ref other => panic!("expected int, got {other:?} in {out:?}"),
        })
        .collect()
}

fn sorted_ids(out: &QueryOutput) -> Vec<i64> {
    let mut v = ids(out);
    v.sort();
    v
}

fn strings(out: &QueryOutput, col: usize) -> Vec<String> {
    out.rows
        .iter()
        .map(|r| match &r[col] {
            Cell::String(s) => s.clone(),
            Cell::Null => "null".into(),
            other => panic!("expected string/null, got {other:?} in {out:?}"),
        })
        .collect()
}

async fn q(engine: &Engine, cypher: &str) -> QueryOutput {
    engine
        .execute("dw", cypher, HashMap::new())
        .await
        .unwrap_or_else(|e| panic!("{cypher}: {e}"))
}

async fn q_params(
    engine: &Engine,
    cypher: &str,
    params: HashMap<String, TargetValue>,
) -> QueryOutput {
    engine
        .execute("dw", cypher, params)
        .await
        .unwrap_or_else(|e| panic!("{cypher}: {e}"))
}

#[test]
fn rejects_unsupported_and_write_syntax() {
    let rejected = [
        "CREATE (n:Customer) RETURN n.customer_id",
        "MERGE (n:Customer {customer_id: 1}) RETURN n.customer_id",
        "MATCH (c:Customer) SET c.status_code = 'X' RETURN c.customer_id",
        "MATCH (c:Customer) DELETE c RETURN c.customer_id",
        "MATCH (c:Customer) REMOVE c.status_code RETURN c.customer_id",
        "MATCH (c:Customer) RETURN *",
        "MATCH (c:Customer) RETURN c",
        "MATCH (c:Customer)-[:BOUGHT]-(p:Product) RETURN c.customer_id",
        "MATCH (c:Customer)-[:BOUGHT|KNOWS]->(p:Product) RETURN c.customer_id",
        "MATCH (a:Customer)-[:KNOWS*]->(b:Customer) RETURN b.customer_id",
        "MATCH (a:Customer)-[:KNOWS*1..]->(b:Customer) RETURN b.customer_id",
        "OPTIONAL MATCH (c:Customer) RETURN c.customer_id",
        "MATCH (c:Customer) WITH * RETURN c.customer_id",
        "CALL db.labels() YIELD label RETURN label",
        "MATCH (c:Customer) RETURN c.customer_id; MATCH (c:Customer) RETURN c.customer_id",
        "MATCH p = (c:Customer)-[:BOUGHT]->(p:Product) RETURN c.customer_id",
        "MATCH (c:Customer {customer_id: 2}) OPTIONAL MATCH (c)-[:BOUGHT]->(p:Product) RETURN p.product_name IS NULL AS missing",
    ];
    for cypher in rejected {
        assert!(parse(cypher).is_err(), "should reject: {cypher}");
    }
}

#[test]
fn accepts_documented_read_subset() {
    let accepted = [
        "MATCH (c:Customer) RETURN c.customer_id",
        "MATCH (c:Customer {customer_id: 1}) RETURN c.status_code",
        "MATCH (c:Customer)-[r:BOUGHT]->(p:Product) RETURN c.customer_id, p.product_name, r.sale_id",
        "MATCH (p:Product)<-[:BOUGHT]-(c:Customer) RETURN p.product_name",
        "MATCH (:Customer)-[:BOUGHT]->(:Product) RETURN count(*)",
        "MATCH (c:Customer)-[:BOUGHT]->(p:Product)-[:IN_CATEGORY]->(g:Category) RETURN g.category_name",
        "MATCH (a:Customer)-[:KNOWS*1..2]->(b:Customer) RETURN b.customer_id",
        "MATCH (a:Customer)-[:KNOWS*0..1]->(b:Customer) RETURN b.customer_id",
        "MATCH (a:Customer)-[:KNOWS*2]->(b:Customer) RETURN b.customer_id",
        "MATCH (a:Customer)-[:KNOWS*..2]->(b:Customer) RETURN b.customer_id",
        "MATCH (c:Customer) OPTIONAL MATCH (c)-[:BOUGHT]->(p:Product) RETURN c.customer_id, p.product_name",
        "UNWIND $bindings AS b MATCH (c:Customer {customer_id: b.customer_id}) RETURN c.customer_id",
        "MATCH (c:Customer)-[:BOUGHT]->(p:Product) WITH p.product_name AS name RETURN name",
        "MATCH (c:Customer) WHERE c.customer_id = $id RETURN c.region_name",
        "match (c:Customer) where c.region_name STARTS WITH 'Ko' return c.customer_id",
        "MATCH (c:Customer) WHERE c.customer_id IN [1, 4] RETURN c.customer_id",
        "MATCH (c:Customer) WHERE c.status_code IS NOT NULL RETURN c.customer_id",
        "MATCH (c:Customer) RETURN DISTINCT c.region_name ORDER BY c.region_name SKIP 0 LIMIT 2",
        "MATCH (c:Customer) WITH c.customer_id AS id WHERE id = 1 RETURN id",
        "MATCH (c:Customer)-[:BOUGHT]->(p:Product) WITH DISTINCT p.product_name AS name WHERE name = 'Pen' RETURN name",
        "MATCH (c:Customer) RETURN c.region_name, count(*) AS n",
        "MATCH (c:Customer) RETURN c.customer_id AS id UNION MATCH (p:Product) RETURN p.product_id AS id",
        "MATCH (c:Customer) RETURN c.customer_id AS id UNION ALL MATCH (p:Product) RETURN p.product_id AS id",
        "MATCH (c:Customer) RETURN count(DISTINCT c.region_name) AS n",
        "MATCH (c:Customer) RETURN min(c.customer_id) AS lo, max(c.customer_id) AS hi",
        "MATCH (c:Customer) WHERE c.region_name CONTAINS 'ore' RETURN c.customer_id",
        "MATCH (c:Customer) WHERE c.region_name ENDS WITH 'ea' RETURN c.customer_id",
        "MATCH (c:Customer) WHERE c.created_at IS NULL RETURN c.customer_id",
    ];
    for cypher in accepted {
        parse(cypher).unwrap_or_else(|e| panic!("should parse: {cypher}: {e}"));
    }
}

#[tokio::test]
async fn match_nodes_and_mapping_filters() {
    let (_dir, engine) = world().await;
    let all = q(
        &engine,
        "MATCH (c:Customer) RETURN c.customer_id ORDER BY c.customer_id",
    )
    .await;
    assert_eq!(
        ids(&all),
        vec![1, 2, 4, 5],
        "INACTIVE is excluded by default_filter: {all:?}"
    );

    let one = q(
        &engine,
        "MATCH (c:Customer {customer_id: 1}) RETURN c.region_name, c.status_code",
    )
    .await;
    assert_eq!(
        one.rows,
        vec![vec![
            Cell::String("Korea".into()),
            Cell::String("ACTIVE".into())
        ]],
        "{one:?}"
    );

    let missing = q(
        &engine,
        "MATCH (c:Customer {customer_id: 99}) RETURN c.customer_id",
    )
    .await;
    assert!(missing.rows.is_empty(), "{missing:?}");
}

#[tokio::test]
async fn match_relationships_direction_and_multiedge() {
    let (_dir, engine) = world().await;
    let fwd = q(
        &engine,
        "MATCH (c:Customer)-[r:BOUGHT]->(p:Product) RETURN r.sale_id ORDER BY r.sale_id",
    )
    .await;
    assert_eq!(ids(&fwd), vec![100, 101, 102, 103], "{fwd:?}");

    let rev = q(
        &engine,
        "MATCH (p:Product)<-[r:BOUGHT]-(c:Customer) WHERE p.product_id = 10 RETURN c.customer_id ORDER BY c.customer_id, r.sale_id",
    )
    .await;
    assert_eq!(ids(&rev), vec![1, 1, 5], "multi-edge cardinality: {rev:?}");

    let inferred = q(
        &engine,
        "MATCH (c)-[:BOUGHT]->(p) RETURN c.customer_id, p.product_name ORDER BY c.customer_id, p.product_name",
    )
    .await;
    assert_eq!(inferred.rows.len(), 4, "label inference: {inferred:?}");

    let rel_prop = q(
        &engine,
        "MATCH (c:Customer)-[r:BOUGHT {sale_id: 102}]->(p:Product) RETURN c.customer_id, p.product_name, r.amount",
    )
    .await;
    assert_eq!(rel_prop.rows.len(), 1, "{rel_prop:?}");
    assert_eq!(rel_prop.rows[0][0], Cell::Int(4));
    assert_eq!(rel_prop.rows[0][1], Cell::String("Notebook".into()));
}

#[tokio::test]
async fn match_where_predicates_and_three_valued_logic() {
    let (_dir, engine) = world().await;

    let eq = q(
        &engine,
        "MATCH (c:Customer) WHERE c.region_name = 'USA' RETURN c.customer_id",
    )
    .await;
    assert_eq!(sorted_ids(&eq), vec![4], "{eq:?}");

    let range = q(
        &engine,
        "MATCH (c:Customer) WHERE c.customer_id >= 4 AND c.customer_id < 6 RETURN c.customer_id ORDER BY c.customer_id",
    )
    .await;
    assert_eq!(ids(&range), vec![4, 5], "{range:?}");

    let or = q(
        &engine,
        "MATCH (c:Customer) WHERE c.customer_id = 1 OR c.customer_id = 4 RETURN c.customer_id ORDER BY c.customer_id",
    )
    .await;
    assert_eq!(ids(&or), vec![1, 4], "{or:?}");

    let not = q(
        &engine,
        "MATCH (c:Customer) WHERE NOT c.region_name = 'Korea' RETURN c.customer_id",
    )
    .await;
    assert_eq!(sorted_ids(&not), vec![4], "{not:?}");

    let starts = q(
        &engine,
        "MATCH (c:Customer) WHERE c.region_name STARTS WITH 'Ko' RETURN c.customer_id ORDER BY c.customer_id",
    )
    .await;
    assert_eq!(ids(&starts), vec![1, 2, 5], "{starts:?}");

    let inn = q(
        &engine,
        "MATCH (c:Customer) WHERE c.customer_id IN [1, 4, 99] RETURN c.customer_id ORDER BY c.customer_id",
    )
    .await;
    assert_eq!(ids(&inn), vec![1, 4], "{inn:?}");

    let not_null = q(
        &engine,
        "MATCH (c:Customer) WHERE c.status_code IS NOT NULL RETURN count(*) AS n",
    )
    .await;
    assert_eq!(not_null.rows[0][0], Cell::Int(4), "{not_null:?}");

    let null_eq = q(
        &engine,
        "MATCH (c:Customer) WHERE c.status_code = null RETURN c.customer_id",
    )
    .await;
    assert!(
        null_eq.rows.is_empty(),
        "null = null is unknown, WHERE drops the row: {null_eq:?}"
    );

    let starts_null = q(
        &engine,
        "MATCH (c:Customer) WHERE c.region_name STARTS WITH null RETURN c.customer_id",
    )
    .await;
    assert!(starts_null.rows.is_empty(), "{starts_null:?}");

    let end_filter = q(
        &engine,
        "MATCH (c:Customer)-[:BOUGHT]->(p:Product) WHERE p.product_name = 'Notebook' RETURN c.customer_id",
    )
    .await;
    assert_eq!(sorted_ids(&end_filter), vec![4], "{end_filter:?}");
}

#[tokio::test]
async fn parameters_aliases_distinct_order_skip_limit() {
    let (_dir, engine) = world().await;
    let mut params = HashMap::new();
    params.insert("id".into(), TargetValue::Int(4));
    let param = q_params(
        &engine,
        "MATCH (c:Customer) WHERE c.customer_id = $id RETURN c.region_name AS region",
        params,
    )
    .await;
    assert_eq!(param.columns, vec!["region".to_string()]);
    assert_eq!(
        param.rows,
        vec![vec![Cell::String("USA".into())]],
        "{param:?}"
    );

    let distinct = q(
        &engine,
        "MATCH (c:Customer)-[:BOUGHT]->(p:Product) RETURN DISTINCT p.product_name ORDER BY p.product_name",
    )
    .await;
    assert_eq!(
        strings(&distinct, 0),
        vec!["Notebook".to_string(), "Pen".to_string()],
        "{distinct:?}"
    );

    let page = q(
        &engine,
        "MATCH (c:Customer) RETURN c.customer_id ORDER BY c.customer_id ASC SKIP 1 LIMIT 2",
    )
    .await;
    assert_eq!(ids(&page), vec![2, 4], "{page:?}");

    let desc = q(
        &engine,
        "MATCH (c:Customer) RETURN c.customer_id ORDER BY c.customer_id DESC LIMIT 2",
    )
    .await;
    assert_eq!(ids(&desc), vec![5, 4], "{desc:?}");

    let multi = q(
        &engine,
        "MATCH (c:Customer) RETURN c.region_name, c.customer_id ORDER BY c.region_name, c.customer_id DESC",
    )
    .await;
    assert_eq!(
        multi.rows,
        vec![
            vec![Cell::String("Korea".into()), Cell::Int(5)],
            vec![Cell::String("Korea".into()), Cell::Int(2)],
            vec![Cell::String("Korea".into()), Cell::Int(1)],
            vec![Cell::String("USA".into()), Cell::Int(4)],
        ],
        "{multi:?}"
    );
}

#[tokio::test]
async fn aggregation_count_sum_avg_collect() {
    let (_dir, engine) = world().await;
    let count = q(
        &engine,
        "MATCH (c:Customer)-[r:BOUGHT]->(p:Product) RETURN count(*) AS n",
    )
    .await;
    assert_eq!(count.rows[0][0], Cell::Int(4), "{count:?}");

    let count_prop = q(
        &engine,
        "MATCH (c:Customer)-[r:BOUGHT]->(p:Product) RETURN count(r.sale_id) AS n",
    )
    .await;
    assert_eq!(count_prop.rows[0][0], Cell::Int(4), "{count_prop:?}");

    let avg = q(&engine, "MATCH (c:Customer) RETURN avg(c.customer_id) AS a").await;
    match avg.rows[0][0] {
        Cell::Float(v) => assert!((v - 3.0).abs() < 1e-9, "{avg:?}"),
        ref other => panic!("avg should be float, got {other:?}"),
    }

    let collect = q(
        &engine,
        "MATCH (c:Customer) WHERE c.customer_id IN [1, 4] RETURN collect(c.customer_id) AS ids",
    )
    .await;
    assert_eq!(collect.rows.len(), 1, "{collect:?}");
    match &collect.rows[0][0] {
        Cell::List(items) => {
            let mut ids: Vec<i64> = items
                .iter()
                .map(|c| match c {
                    Cell::Int(n) => *n as i64,
                    other => panic!("collect item {other:?}"),
                })
                .collect();
            ids.sort();
            assert_eq!(ids, vec![1, 4], "{collect:?}");
        }
        other => panic!("collect must return a list, got {other:?} in {collect:?}"),
    }
}

#[tokio::test]
async fn chain_match_and_bounded_varlen() {
    let (_dir, engine) = world().await;
    let chain = q(
        &engine,
        "MATCH (c:Customer)-[:BOUGHT]->(p:Product)-[:IN_CATEGORY]->(g:Category) RETURN c.customer_id, g.category_name ORDER BY c.customer_id, g.category_name",
    )
    .await;
    assert_eq!(
        chain.rows.len(),
        4,
        "multi-edge chain keeps cardinality: {chain:?}"
    );

    let reverse_chain = q(
        &engine,
        "MATCH (g:Category)<-[:IN_CATEGORY]-(p:Product)<-[:BOUGHT]-(c:Customer) WHERE g.category_id = 8 RETURN c.customer_id",
    )
    .await;
    assert_eq!(sorted_ids(&reverse_chain), vec![4], "{reverse_chain:?}");

    let reach = q(
        &engine,
        "MATCH (a:Customer)-[:KNOWS*1..2]->(b:Customer) WHERE a.customer_id = 1 RETURN b.customer_id ORDER BY b.customer_id",
    )
    .await;
    assert_eq!(
        ids(&reach),
        vec![1, 2, 5],
        "reachability unique vertices, cycle returns start: {reach:?}"
    );

    let exact = q(
        &engine,
        "MATCH (a:Customer)-[:KNOWS*2]->(b:Customer) WHERE a.customer_id = 1 RETURN b.customer_id ORDER BY b.customer_id",
    )
    .await;
    assert_eq!(
        ids(&exact),
        vec![1, 5],
        "*2 includes cycle back to 1: {exact:?}"
    );

    let zero = q(
        &engine,
        "MATCH (a:Customer)-[:KNOWS*0..1]->(b:Customer) WHERE a.customer_id = 1 RETURN b.customer_id ORDER BY b.customer_id",
    )
    .await;
    assert_eq!(ids(&zero), vec![1, 2], "*0..n includes start: {zero:?}");

    let rev = q(
        &engine,
        "MATCH (a:Customer)<-[:KNOWS*1..2]-(b:Customer) WHERE a.customer_id = 5 RETURN b.customer_id ORDER BY b.customer_id",
    )
    .await;
    assert_eq!(ids(&rev), vec![1, 2, 5], "{rev:?}");

    let err = engine
        .execute(
            "dw",
            "MATCH (c:Customer)-[:BOUGHT*1..2]->(p:Product) RETURN p.product_id",
            HashMap::new(),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("from != to"), "{err}");
}

#[tokio::test]
async fn optional_match_unwind_and_with() {
    let (_dir, engine) = world().await;
    let hit = q(
        &engine,
        "MATCH (c:Customer {customer_id: 1}) OPTIONAL MATCH (c)-[:BOUGHT]->(p:Product) RETURN c.customer_id, p.product_name ORDER BY p.product_name",
    )
    .await;
    assert_eq!(hit.rows.len(), 2, "{hit:?}");

    let miss = q(
        &engine,
        "MATCH (c:Customer {customer_id: 2}) OPTIONAL MATCH (c)-[:BOUGHT]->(p:Product) RETURN c.customer_id, p.product_name",
    )
    .await;
    assert_eq!(miss.rows, vec![vec![Cell::Int(2), Cell::Null]], "{miss:?}");

    let opt_where = q(
        &engine,
        "MATCH (c:Customer {customer_id: 2}) OPTIONAL MATCH (c)-[:BOUGHT]->(p:Product) WHERE p.product_name = 'Pen' RETURN c.customer_id, p.product_name",
    )
    .await;
    assert!(
        opt_where.rows.is_empty(),
        "WHERE after OPTIONAL MATCH drops unknown/null predicates: {opt_where:?}"
    );

    let opt_is_null = q(
        &engine,
        "MATCH (c:Customer {customer_id: 2}) OPTIONAL MATCH (c)-[:BOUGHT]->(p:Product) WHERE p.product_name IS NULL RETURN c.customer_id",
    )
    .await;
    assert_eq!(
        opt_is_null.rows,
        vec![vec![Cell::Int(2)]],
        "{opt_is_null:?}"
    );

    let mut params = HashMap::new();
    params.insert(
        "bindings".into(),
        TargetValue::List(vec![
            TargetValue::Map(HashMap::from([("customer_id".into(), TargetValue::Int(5))])),
            TargetValue::Map(HashMap::from([("customer_id".into(), TargetValue::Int(4))])),
        ]),
    );
    let unwind = q_params(
        &engine,
        "UNWIND $bindings AS b MATCH (c:Customer {customer_id: b.customer_id}) RETURN c.customer_id ORDER BY c.customer_id",
        params,
    )
    .await;
    assert_eq!(ids(&unwind), vec![4, 5], "{unwind:?}");

    let mut empty = HashMap::new();
    empty.insert("bindings".into(), TargetValue::List(vec![]));
    let none = q_params(
        &engine,
        "UNWIND $bindings AS b MATCH (c:Customer {customer_id: b.customer_id}) RETURN c.customer_id",
        empty,
    )
    .await;
    assert!(none.rows.is_empty(), "{none:?}");

    let with = q(
        &engine,
        "MATCH (c:Customer)-[:BOUGHT]->(p:Product) WITH DISTINCT p.product_name AS name RETURN name ORDER BY name",
    )
    .await;
    assert_eq!(
        strings(&with, 0),
        vec!["Notebook".to_string(), "Pen".to_string()],
        "{with:?}"
    );

    let with_where = q(
        &engine,
        "MATCH (c:Customer) WITH c.customer_id AS id WHERE id = 1 RETURN id",
    )
    .await;
    assert_eq!(with_where.rows, vec![vec![Cell::Int(1)]], "{with_where:?}");

    let with_distinct_where = q(
        &engine,
        "MATCH (c:Customer)-[:BOUGHT]->(p:Product) WITH DISTINCT p.product_name AS name WHERE name = 'Pen' RETURN name",
    )
    .await;
    assert_eq!(
        with_distinct_where.rows,
        vec![vec![Cell::String("Pen".into())]],
        "{with_distinct_where:?}"
    );
}

#[tokio::test]
async fn bind_errors_and_missing_parameter() {
    let (_dir, engine) = world().await;
    let unknown = engine
        .execute("dw", "MATCH (n:NoSuchLabel) RETURN n.id", HashMap::new())
        .await
        .unwrap_err();
    assert!(
        unknown.to_string().contains("unknown") || unknown.to_string().contains("NoSuch"),
        "{unknown}"
    );

    let missing = engine
        .execute(
            "dw",
            "MATCH (c:Customer) WHERE c.customer_id = $id RETURN c.customer_id",
            HashMap::new(),
        )
        .await
        .unwrap_err();
    assert!(
        missing.to_string().contains("parameter") || missing.to_string().contains("$id"),
        "{missing}"
    );
}

#[tokio::test]
async fn tck_adapted_null_optional_and_limit_edge() {
    let (_dir, engine) = world().await;
    let skip_all = q(
        &engine,
        "MATCH (c:Customer) RETURN c.customer_id ORDER BY c.customer_id SKIP 10 LIMIT 3",
    )
    .await;
    assert!(skip_all.rows.is_empty(), "{skip_all:?}");

    let limit_more = q(
        &engine,
        "MATCH (c:Customer) RETURN c.customer_id ORDER BY c.customer_id SKIP 3 LIMIT 10",
    )
    .await;
    assert_eq!(ids(&limit_more), vec![5], "{limit_more:?}");
}

#[tokio::test]
async fn relationship_where_sum_and_empty_aggregation() {
    let (_dir, engine) = world().await;
    let rel = q(
        &engine,
        "MATCH (c:Customer)-[r:BOUGHT]->(p:Product) WHERE r.sale_id = 100 RETURN c.customer_id, p.product_name",
    )
    .await;
    assert_eq!(
        rel.rows,
        vec![vec![Cell::Int(1), Cell::String("Pen".into())]],
        "{rel:?}"
    );

    let sum = q(
        &engine,
        "MATCH (c:Customer) RETURN sum(c.customer_id) AS total",
    )
    .await;
    assert_eq!(sum.rows[0][0], Cell::Int(12), "{sum:?}");

    let empty = q(
        &engine,
        "MATCH (c:Customer {customer_id: 99}) RETURN count(*) AS n",
    )
    .await;
    assert_eq!(empty.rows[0][0], Cell::Int(0), "{empty:?}");

    let alias_order = q(
        &engine,
        "MATCH (c:Customer) RETURN c.customer_id AS id ORDER BY id DESC LIMIT 1",
    )
    .await;
    assert_eq!(alias_order.columns, vec!["id".to_string()]);
    assert_eq!(
        alias_order.rows,
        vec![vec![Cell::Int(5)]],
        "{alias_order:?}"
    );
}

#[tokio::test]
async fn implicit_grouping_counts_per_region() {
    let (_dir, engine) = world().await;
    let grouped = q(
        &engine,
        "MATCH (c:Customer) RETURN c.region_name, count(*) AS n ORDER BY c.region_name",
    )
    .await;
    assert_eq!(
        grouped.rows,
        vec![
            vec![Cell::String("Korea".into()), Cell::Int(3)],
            vec![Cell::String("USA".into()), Cell::Int(1)],
        ],
        "{grouped:?}"
    );
}

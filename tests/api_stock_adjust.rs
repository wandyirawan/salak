//! Test route `POST /stock-adjust` (tiket #15) terhadap Postgres nyata.
//!
//! Acceptance: delta 0 = 400; naik tercatat `adjust` + reference;
//! turun tercatat `out`/opname dengan magnitude sama; turun melebihi
//! stok ditolak dan rollback meninggalkan nol movement + nol outbox;
//! SKU asing warning-only (#13) tetap jalan.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

use salak::catalog_consumer::{TOPIC_VARIANT_CREATED, handle_catalog};
use salak::startup::build_app;

fn state(pool: sqlx::PgPool) -> salak::state::AppState {
    let cfg = salak::config::Config::from_reader(|key| match key {
        "DATABASE_URL" => Some("postgres://salak:salak@localhost:5435/salak_dev".into()),
        _ => None,
    })
    .expect("config test");
    salak::state::AppState {
        cfg,
        pool,
        auth: None,
    }
}

async fn send(
    pool: &sqlx::PgPool,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let app = build_app(state(pool.clone()));
    let builder = Request::builder().method(method).uri(uri);
    let request = match body {
        Some(b) => builder
            .header("content-type", "application/json")
            .body(Body::from(b.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    (status, value)
}

async fn seed_stock(pool: &sqlx::PgPool, sku: &str, qty: i64) {
    let (status, body) = send(
        pool,
        "POST",
        "/stock-in",
        Some(json!({
            "sku": sku,
            "quantity": qty,
            "warehouse_id": 1,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "seed: {body}");
}

async fn qty(pool: &sqlx::PgPool, sku: &str) -> i64 {
    salak::db::stock::get(pool, sku, "1")
        .await
        .unwrap()
        .map(|s| s.qty)
        .unwrap_or(0)
}

async fn hitung(pool: &sqlx::PgPool, tabel: &str) -> i64 {
    // Hanya literal test sendiri yang boleh sampai ke sini.
    match tabel {
        "movement" => sqlx::query_scalar!("SELECT count(*) FROM movement")
            .fetch_one(pool)
            .await
            .unwrap(),
        "event_outbox" => sqlx::query_scalar!("SELECT count(*) FROM event_outbox")
            .fetch_one(pool)
            .await
            .unwrap(),
        other => panic!("tabel test tak dikenal: {other}"),
    }
    .expect("count(*) selalu ada")
}

#[sqlx::test]
async fn adjust_naik_tercatat_adjust_dengan_reference(pool: sqlx::PgPool) {
    seed_stock(&pool, "kaos-01", 10).await;

    let (status, body) = send(
        &pool,
        "POST",
        "/stock-adjust",
        Some(json!({
            "sku": "kaos-01",
            "delta": 5,
            "location": "1",
            "reference": "OPN-1",
            "notes": "hasil opname",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["direction"], "adjust");
    assert_eq!(body["qty"], 5);
    assert_eq!(body["location_to"], "1");
    assert_eq!(body["reference"], "OPN-1");
    assert_eq!(body["reason"], "hasil opname");
    assert_eq!(qty(&pool, "kaos-01").await, 15);

    // Jejak di transactions: delta_qty adjust positif.
    let (status, body) = send(&pool, "GET", "/inventory/transactions?limit=50", None).await;
    assert_eq!(status, StatusCode::OK);
    let rows = body.as_array().unwrap();
    assert_eq!(rows[0]["direction"], "adjust");
    assert_eq!(rows[0]["delta_qty"], 5);
    assert_eq!(rows[0]["reference_id"], "OPN-1");
}

#[sqlx::test]
async fn adjust_turun_tercatat_out_opname(pool: sqlx::PgPool) {
    seed_stock(&pool, "kaos-01", 10).await;

    let (status, body) = send(
        &pool,
        "POST",
        "/stock-adjust",
        Some(json!({
            "sku": "kaos-01",
            "delta": -3,
            "warehouse_id": 1,
            "reference": "OPN-2",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["direction"], "out");
    assert_eq!(body["qty"], 3); // magnitude, selalu > 0
    assert_eq!(body["location_from"], "1");
    assert_eq!(body["location_to"], Value::Null);
    assert_eq!(body["reference"], "OPN-2");
    assert_eq!(body["reason"], "opname"); // tanpa notes → reason opname
    assert_eq!(qty(&pool, "kaos-01").await, 7);
}

#[sqlx::test]
async fn adjust_turun_dengan_notes_memakai_notes(pool: sqlx::PgPool) {
    seed_stock(&pool, "kaos-01", 10).await;

    let (status, body) = send(
        &pool,
        "POST",
        "/stock-adjust",
        Some(json!({
            "sku": "kaos-01",
            "delta": -2,
            "warehouse_id": 1,
            "notes": "barang rusak",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["direction"], "out");
    assert_eq!(body["reason"], "barang rusak");
    assert_eq!(qty(&pool, "kaos-01").await, 8);
}

#[sqlx::test]
async fn adjust_reference_id_alias_diterima(pool: sqlx::PgPool) {
    let (status, body) = send(
        &pool,
        "POST",
        "/stock-adjust",
        Some(json!({
            "sku": "kaos-01",
            "delta": 2,
            "warehouse_id": 1,
            "reference_id": "OPN-9",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["reference"], "OPN-9");
}

#[sqlx::test]
async fn adjust_delta_nol_400_tanpa_movement(pool: sqlx::PgPool) {
    seed_stock(&pool, "kaos-01", 4).await;
    let movements_before = hitung(&pool, "movement").await;

    let (status, body) = send(
        &pool,
        "POST",
        "/stock-adjust",
        Some(json!({
            "sku": "kaos-01",
            "delta": 0,
            "warehouse_id": 1,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["detail"], "delta must not be zero");
    assert_eq!(qty(&pool, "kaos-01").await, 4);
    assert_eq!(hitung(&pool, "movement").await, movements_before);
}

#[sqlx::test]
async fn adjust_turun_melebihi_stok_ditolak_tanpa_outbox(pool: sqlx::PgPool) {
    seed_stock(&pool, "kaos-01", 2).await;
    let movements_before = hitung(&pool, "movement").await;
    let outbox_before = hitung(&pool, "event_outbox").await;

    let (status, body) = send(
        &pool,
        "POST",
        "/stock-adjust",
        Some(json!({
            "sku": "kaos-01",
            "delta": -5,
            "warehouse_id": 1,
            "reference": "OPN-3",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    assert_eq!(body, json!({ "detail": "Insufficient stock" }));

    // Rollback utuh: stok, movement, dan outbox tidak berubah.
    assert_eq!(qty(&pool, "kaos-01").await, 2);
    assert_eq!(hitung(&pool, "movement").await, movements_before);
    assert_eq!(hitung(&pool, "event_outbox").await, outbox_before);
}

#[sqlx::test]
async fn adjust_sku_asing_warning_only_tetap_berhasil(pool: sqlx::PgPool) {
    // Cache katalog terisi SKU lain; adjust SKU asing tetap jalan (#13).
    let variant = json!({
        "event_id": Uuid::now_v7(),
        "occurred_at": "2026-12-28T08:00:00Z",
        "producer": "lengkeng",
        "data": {
            "variant_id": Uuid::now_v7(),
            "product_id": Uuid::now_v7(),
            "sku": "dikenal-01",
            "status": "active",
            "option_values": {},
            "base_unit_id": null
        }
    })
    .to_string()
    .into_bytes();
    handle_catalog(&pool, TOPIC_VARIANT_CREATED, &variant)
        .await
        .unwrap();

    let (status, body) = send(
        &pool,
        "POST",
        "/stock-adjust",
        Some(json!({
            "sku": "asing-01",
            "delta": 3,
            "warehouse_id": 1,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["direction"], "adjust");
    assert_eq!(qty(&pool, "asing-01").await, 3);
}

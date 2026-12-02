//! Test integrasi route API parity duwet (tiket #6) terhadap Postgres
//! nyata. `#[sqlx::test]` membuat database sementara + migrasi penuh.
//!
//! Acceptance inti: parser ketat `TransactionRow` duwet harus bisa
//! makan respons `/inventory/transactions` — struct `DuwetTxn` di bawah
//! adalah replika persis dari duwet/src/main.rs.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;

use salak::db::stock;
use salak::startup::build_app;

/// Parser persis seperti duwet `TransactionRow` — field wajib tanpa
/// default, id/product_id/warehouse_id harus angka.
#[derive(Debug, serde::Deserialize)]
#[allow(dead_code)]
struct DuwetTxn {
    id: i32,
    product_id: i32,
    warehouse_id: i32,
    delta_qty: serde_json::Number,
    reference_id: Option<String>,
    notes: Option<String>,
    created_at: String,
    product_name: Option<String>,
    sku: Option<String>,
}

/// Parser persis seperti duwet `InventoryResult` (tab Check): ia membaca
/// elemen pertama array `/inventory`.
#[derive(Debug, serde::Deserialize)]
#[allow(dead_code)]
struct DuwetCheck {
    product_id: Option<i64>,
    sku: Option<String>,
    name: Option<String>,
    real_qty: Option<i64>,
}

fn state(pool: sqlx::PgPool) -> salak::state::AppState {
    // State utuh di atas pool milik #[sqlx::test] — database terisolasi
    // per test; jangan baca env DATABASE_URL (bukan URL db per-test).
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

// ---------------------------------------------------------------- stock-in

#[sqlx::test]
async fn stock_in_duwet_compat_menaikkan_stok(pool: sqlx::PgPool) {
    let (status, body) = send(
        &pool,
        "POST",
        "/stock-in",
        Some(json!({
            "sku": "Kaos-Polo-01",
            "quantity": 10,
            "warehouse_id": 1,
            "reference_id": "PO-1",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    // Respons baris movement ala totem (RETURNING *).
    assert_eq!(body["direction"], "in");
    assert_eq!(body["sku"], "kaos-polo-01"); // dinormalisasi domain
    assert_eq!(body["qty"], 10);
    assert_eq!(body["location_to"], "1"); // warehouse_id angka → lokasi teks
    assert_eq!(body["reference"], "PO-1");

    // Stock benar-benar naik lewat trigger.
    let s = stock::get(&pool, "kaos-polo-01", "1")
        .await
        .unwrap()
        .expect("stock harus ada");
    assert_eq!(s.qty, 10);
}

#[sqlx::test]
async fn stock_in_tanpa_warehouse_ditolak_bentuk_detail(pool: sqlx::PgPool) {
    let (status, body) = send(
        &pool,
        "POST",
        "/stock-in",
        Some(json!({ "sku": "kaos-01", "quantity": 3 })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["detail"], "warehouse_id is required");
}

#[sqlx::test]
async fn stock_in_qty_nol_ditolak(pool: sqlx::PgPool) {
    let (status, body) = send(
        &pool,
        "POST",
        "/stock-in",
        Some(json!({ "sku": "kaos-01", "quantity": 0, "warehouse_id": 1 })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["detail"], "quantity must be a positive integer");
}

#[sqlx::test]
async fn stock_in_sku_kotor_ditolak(pool: sqlx::PgPool) {
    let (status, body) = send(
        &pool,
        "POST",
        "/stock-in",
        Some(json!({ "sku": "kaos merah", "quantity": 1, "warehouse_id": 1 })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["detail"].as_str().unwrap().contains("invalid sku"));
}

// ---------------------------------------------------------------- stock-out

#[sqlx::test]
async fn stock_out_melebihi_stok_bentuk_error_persis_duwet(pool: sqlx::PgPool) {
    // Belum ada stok sama sekali → trigger SL001 → 400.
    let (status, body) = send(
        &pool,
        "POST",
        "/stock-out",
        Some(json!({
            "sku": "kaos-01",
            "quantity": 5,
            "warehouse_id": 1,
            "reference_id": "SO-1",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    // Teks persis totem — duwet menampilkan body mentah di status bar.
    assert_eq!(body, json!({ "detail": "Insufficient stock" }));
}

#[sqlx::test]
async fn stock_out_happy_path_menurunkan_stok(pool: sqlx::PgPool) {
    send(
        &pool,
        "POST",
        "/stock-in",
        Some(json!({ "sku": "kaos-01", "quantity": 10, "warehouse_id": 1 })),
    )
    .await;
    let (status, body) = send(
        &pool,
        "POST",
        "/stock-out",
        Some(json!({
            "sku": "kaos-01",
            "quantity": 4,
            "warehouse_id": 1,
            "reference_id": "SO-9",
            "notes": "jual",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["direction"], "out");
    assert_eq!(body["location_from"], "1");
    assert_eq!(body["reason"], "jual");

    let s = stock::get(&pool, "kaos-01", "1").await.unwrap().unwrap();
    assert_eq!(s.qty, 6);
}

// ---------------------------------------------------------------- inventory

#[sqlx::test]
async fn inventory_check_duwet_bentuk_array_real_qty(pool: sqlx::PgPool) {
    send(
        &pool,
        "POST",
        "/stock-in",
        Some(json!({ "sku": "kaos-01", "quantity": 7, "warehouse_id": 1 })),
    )
    .await;
    send(
        &pool,
        "POST",
        "/stock-in",
        Some(json!({ "sku": "kaos-01", "quantity": 3, "warehouse_id": 2 })),
    )
    .await;

    let (status, body) = send(&pool, "GET", "/inventory?sku=kaos-01", None).await;
    assert_eq!(status, StatusCode::OK);
    let items = body.as_array().expect("harus array");
    assert_eq!(items.len(), 2);
    // Parser tab Check duwet: real_qty harus terbaca.
    let first: DuwetCheck = serde_json::from_value(items[0].clone()).unwrap();
    assert_eq!(first.real_qty, Some(7)); // lokasi "1" dulu (urut lokasi)
    assert_eq!(first.sku.as_deref(), Some("kaos-01"));
}

#[sqlx::test]
async fn inventory_sku_tak_dikenal_404_persis_totem(pool: sqlx::PgPool) {
    let (status, body) = send(&pool, "GET", "/inventory?sku=tak-ada", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["detail"], "SKU not found");
}

#[sqlx::test]
async fn inventory_tanpa_sku_daftar_semua(pool: sqlx::PgPool) {
    send(
        &pool,
        "POST",
        "/stock-in",
        Some(json!({ "sku": "kaos-01", "quantity": 1, "warehouse_id": 1 })),
    )
    .await;
    send(
        &pool,
        "POST",
        "/stock-in",
        Some(json!({ "sku": "jaket-01", "quantity": 2, "warehouse_id": 1 })),
    )
    .await;
    let (status, body) = send(&pool, "GET", "/inventory", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_array().unwrap().len(), 2);
}

// ------------------------------------------------------- transactions

#[sqlx::test]
async fn transactions_bisa_dimakan_parser_ketat_duwet(pool: sqlx::PgPool) {
    send(
        &pool,
        "POST",
        "/stock-in",
        Some(json!({
            "sku": "kaos-01",
            "quantity": 5,
            "warehouse_id": 1,
            "reference_id": "PO-1",
            "notes": " Pembelian ",
        })),
    )
    .await;
    send(
        &pool,
        "POST",
        "/stock-out",
        Some(json!({
            "sku": "kaos-01",
            "quantity": 2,
            "warehouse_id": 1,
            "reference_id": "SO-1",
        })),
    )
    .await;

    let (status, body) = send(&pool, "GET", "/inventory/transactions?limit=50", None).await;
    assert_eq!(status, StatusCode::OK);
    // INI acceptance utama: parser duwet harus lolos.
    let rows: Vec<DuwetTxn> = serde_json::from_value(body.clone())
        .unwrap_or_else(|e| panic!("parser duwet gagal: {e}\n{body}"));
    assert_eq!(rows.len(), 2);
    // created_at cukup panjang untuk truncation [..19] duwet.
    for row in &rows {
        assert!(row.created_at.len() >= 19, "created_at: {}", row.created_at);
    }
    // out paling atas (terbaru) → delta negatif.
    assert!(rows[0].delta_qty.as_i64() == Some(-2));
    assert_eq!(rows[0].reference_id.as_deref(), Some("SO-1"));
    // in → delta positif.
    assert!(rows[1].delta_qty.as_i64() == Some(5));
    assert_eq!(rows[1].notes.as_deref(), Some(" Pembelian "));
}

#[sqlx::test]
async fn transactions_limit_dihormati(pool: sqlx::PgPool) {
    for i in 0..3 {
        send(
            &pool,
            "POST",
            "/stock-in",
            Some(json!({
                "sku": format!("kaos-0{i}"),
                "quantity": 1,
                "warehouse_id": 1,
            })),
        )
        .await;
    }
    let (status, body) = send(&pool, "GET", "/inventory/transactions?limit=2", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_array().unwrap().len(), 2);
}

#[sqlx::test]
async fn transactions_kosong_tetap_array(pool: sqlx::PgPool) {
    let (status, body) = send(&pool, "GET", "/inventory/transactions", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!([]));
}

// ---------------------------------------------------------------- routing

#[sqlx::test]
async fn route_tak_kenal_404(pool: sqlx::PgPool) {
    let (status, _) = send(&pool, "GET", "/categories", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

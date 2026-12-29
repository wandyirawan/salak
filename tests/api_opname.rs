//! Test opname-lite (tiket #16) terhadap Postgres nyata: sheet
//! memuat SKU qty-0, apply campur naik/turun dalam satu tx, replay
//! `opname_id` aman, gagal validasi = nol movement (+ klaim rollback
//! sehingga retry terkoreksi bisa jalan), outbox per movement.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

use salak::catalog_consumer::{
    TOPIC_PRODUCT_ARCHIVED, TOPIC_PRODUCT_CREATED, TOPIC_VARIANT_CREATED, handle_catalog,
};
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

fn envelope(data: Value) -> Vec<u8> {
    json!({
        "event_id": Uuid::now_v7(),
        "occurred_at": "2026-12-28T08:00:00Z",
        "producer": "lengkeng",
        "data": data,
    })
    .to_string()
    .into_bytes()
}

/// Isi cache katalog: satu produk + satu varian. Kembalikan product_id.
async fn seed_known(pool: &sqlx::PgPool, name: &str, sku: &str, opsi: Value) -> Uuid {
    let product_id = Uuid::now_v7();
    handle_catalog(
        pool,
        TOPIC_PRODUCT_CREATED,
        &envelope(json!({
            "product_id": product_id, "slug": "p", "name": name,
            "status": "active", "category_id": null
        })),
    )
    .await
    .unwrap();
    handle_catalog(
        pool,
        TOPIC_VARIANT_CREATED,
        &envelope(json!({
            "variant_id": Uuid::now_v7(), "product_id": product_id,
            "sku": sku, "status": "active",
            "option_values": opsi, "base_unit_id": null
        })),
    )
    .await
    .unwrap();
    product_id
}

async fn seed_stock(pool: &sqlx::PgPool, sku: &str, qty: i64) {
    let (status, body) = send(
        pool,
        "POST",
        "/stock-in",
        Some(json!({ "sku": sku, "quantity": qty, "warehouse_id": 1 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "seed: {body}");
}

async fn qty(pool: &sqlx::PgPool, sku: &str, location: &str) -> i64 {
    salak::db::stock::get(pool, sku, location)
        .await
        .unwrap()
        .map(|s| s.qty)
        .unwrap_or(0)
}

async fn hitung(pool: &sqlx::PgPool, tabel: &str) -> i64 {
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
async fn sheet_memuat_qty_nol_dan_menyaring_arsip(pool: sqlx::PgPool) {
    seed_known(&pool, "Kaos Polo", "kaos-01", json!({"ukuran": "L"})).await;
    let jaket = seed_known(&pool, "Jaket", "jaket-01", json!({})).await;
    seed_stock(&pool, "kaos-01", 5).await;

    let (status, body) = send(&pool, "GET", "/opname-sheet?location=1", None).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    // Urut sku: jaket-01 dulu, qty 0 tetap muncul.
    assert_eq!(rows[0]["sku"], "jaket-01");
    assert_eq!(rows[0]["qty_system"], 0);
    assert_eq!(rows[0]["product_name"], "Jaket");
    assert_eq!(rows[1]["sku"], "kaos-01");
    assert_eq!(rows[1]["qty_system"], 5);
    assert_eq!(rows[1]["variant_label"], "ukuran: L");
    assert_eq!(rows[1]["location"], "1");

    // Paging terbatas bekerja.
    let (status, body) = send(&pool, "GET", "/opname-sheet?location=1&limit=1", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_array().unwrap().len(), 1);

    // Lokasi wajib.
    let (status, body) = send(&pool, "GET", "/opname-sheet", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["detail"], "location is required");

    // Produk archived tersaring dari sheet.
    handle_catalog(
        &pool,
        TOPIC_PRODUCT_ARCHIVED,
        &envelope(json!({
            "product_id": jaket, "slug": "jaket", "name": "Jaket",
            "status": "archived", "category_id": null
        })),
    )
    .await
    .unwrap();
    let (status, body) = send(&pool, "GET", "/opname-sheet?location=1", None).await;
    assert_eq!(status, StatusCode::OK);
    let rows = body.as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["sku"], "kaos-01");
}

#[sqlx::test]
async fn apply_campur_naik_turun_nol_satu_tx(pool: sqlx::PgPool) {
    seed_known(&pool, "Kaos", "kaos-01", json!({})).await;
    seed_known(&pool, "Jaket", "jaket-01", json!({})).await;
    seed_known(&pool, "Topi", "topi-01", json!({})).await;
    seed_stock(&pool, "kaos-01", 10).await;
    seed_stock(&pool, "jaket-01", 3).await;
    let outbox_before = hitung(&pool, "event_outbox").await;

    let (status, body) = send(
        &pool,
        "POST",
        "/opname",
        Some(json!({
            "opname_id": "OPN-100",
            "location": "1",
            "counts": [
                {"sku": "kaos-01", "qty_physical": 7},
                {"sku": "jaket-01", "qty_physical": 5},
                {"sku": "topi-01", "qty_physical": 0},
            ]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["duplicate"], false);
    assert_eq!(body["movements_applied"], 2);
    let applied = body["applied"].as_array().unwrap();
    assert_eq!(applied[0]["sku"], "kaos-01");
    assert_eq!(applied[0]["qty_system"], 10);
    assert_eq!(applied[0]["delta"], -3);
    assert!(applied[0]["movement_id"].is_string());
    assert_eq!(applied[1]["delta"], 2);
    assert!(applied[1]["movement_id"].is_string());
    assert_eq!(applied[2]["delta"], 0);
    assert_eq!(applied[2]["movement_id"], Value::Null);

    assert_eq!(qty(&pool, "kaos-01", "1").await, 7);
    assert_eq!(qty(&pool, "jaket-01", "1").await, 5);
    assert_eq!(qty(&pool, "topi-01", "1").await, 0);

    // Outbox terbit persis per movement terapply (2), bukan per baris (3).
    assert_eq!(hitung(&pool, "event_outbox").await, outbox_before + 2);

    // Jejak audit: reference default = opname_id, type/id opname.
    let rows = sqlx::query!(
        r#"
        SELECT direction::text AS dir, sku, qty, reference, reason, reference_type
        FROM movement WHERE reference_id = 'OPN-100' ORDER BY sku
        "#
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].sku, "jaket-01");
    assert_eq!(rows[0].dir.as_deref(), Some("adjust"));
    assert_eq!(rows[0].qty, 2);
    assert_eq!(rows[0].reference.as_deref(), Some("OPN-100"));
    assert_eq!(rows[0].reference_type.as_deref(), Some("opname"));
    assert_eq!(rows[1].sku, "kaos-01");
    assert_eq!(rows[1].dir.as_deref(), Some("out"));
    assert_eq!(rows[1].qty, 3);
    assert_eq!(rows[1].reason.as_deref(), Some("opname"));
}

#[sqlx::test]
async fn replay_opname_id_aman_tanpa_movement_ganda(pool: sqlx::PgPool) {
    seed_known(&pool, "Kaos", "kaos-01", json!({})).await;
    seed_stock(&pool, "kaos-01", 10).await;

    let body_req = json!({
        "opname_id": "OPN-200",
        "location": "1",
        "counts": [{"sku": "kaos-01", "qty_physical": 8}]
    });
    let (status, body) = send(&pool, "POST", "/opname", Some(body_req.clone())).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(qty(&pool, "kaos-01", "1").await, 8);

    let movements = hitung(&pool, "movement").await;
    let outbox = hitung(&pool, "event_outbox").await;

    // Replay persis sama.
    let (status, body) = send(&pool, "POST", "/opname", Some(body_req)).await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["duplicate"], true);
    assert_eq!(body["movements_applied"], 0);
    assert_eq!(body["applied"], json!([]));

    // Replay opname_id sama dengan body berbeda pun tidak menerapkan
    // apa pun (klaim menang) — lokasi tercatat yang dikembalikan.
    let (status, body) = send(
        &pool,
        "POST",
        "/opname",
        Some(json!({
            "opname_id": "OPN-200",
            "location": "2",
            "counts": [{"sku": "kaos-01", "qty_physical": 99}]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["duplicate"], true);
    assert_eq!(body["location"], "1");

    assert_eq!(qty(&pool, "kaos-01", "1").await, 8);
    assert_eq!(qty(&pool, "kaos-01", "2").await, 0);
    assert_eq!(hitung(&pool, "movement").await, movements);
    assert_eq!(hitung(&pool, "event_outbox").await, outbox);
}

#[sqlx::test]
async fn gagal_validasi_nol_movement_dan_retry_bisa(pool: sqlx::PgPool) {
    seed_known(&pool, "Kaos", "kaos-01", json!({})).await;
    let jaket = seed_known(&pool, "Jaket", "jaket-01", json!({})).await;
    seed_stock(&pool, "kaos-01", 4).await;
    let movements = hitung(&pool, "movement").await;
    let outbox = hitung(&pool, "event_outbox").await;

    // SKU di luar known_skus: error per baris yang jelas, tx utuh gagal.
    let (status, body) = send(
        &pool,
        "POST",
        "/opname",
        Some(json!({
            "opname_id": "OPN-BAD",
            "location": "1",
            "counts": [{"sku": "tak-dikenal", "qty_physical": 1}]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    assert_eq!(body["detail"], "unknown sku: tak-dikenal");

    // Klaim ikut rollback: retry opname_id sama dengan hitungan
    // terkoreksi jalan normal.
    let (status, body) = send(
        &pool,
        "POST",
        "/opname",
        Some(json!({
            "opname_id": "OPN-BAD",
            "location": "1",
            "counts": [{"sku": "kaos-01", "qty_physical": 6}]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");
    assert_eq!(body["duplicate"], false);
    assert_eq!(qty(&pool, "kaos-01", "1").await, 6);

    // qty_physical negatif ditolak sebelum movement apa pun.
    let before = hitung(&pool, "movement").await;
    let (status, body) = send(
        &pool,
        "POST",
        "/opname",
        Some(json!({
            "opname_id": "OPN-NEG",
            "location": "1",
            "counts": [{"sku": "kaos-01", "qty_physical": -1}]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    assert!(body["detail"].as_str().unwrap().contains("qty_physical"));
    assert_eq!(hitung(&pool, "movement").await, before);

    // SKU ganda dalam satu POST (setelah normalisasi) ditolak.
    let (status, body) = send(
        &pool,
        "POST",
        "/opname",
        Some(json!({
            "opname_id": "OPN-DUP",
            "location": "1",
            "counts": [
                {"sku": "kaos-01", "qty_physical": 1},
                {"sku": "KAOS-01", "qty_physical": 2}
            ]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    assert_eq!(body["detail"], "duplicate sku in counts: kaos-01");
    assert_eq!(hitung(&pool, "movement").await, before);

    // SKU archived bukan kandidat opname.
    handle_catalog(
        &pool,
        TOPIC_PRODUCT_ARCHIVED,
        &envelope(json!({
            "product_id": jaket, "slug": "jaket", "name": "Jaket",
            "status": "archived", "category_id": null
        })),
    )
    .await
    .unwrap();
    let (status, body) = send(
        &pool,
        "POST",
        "/opname",
        Some(json!({
            "opname_id": "OPN-ARC",
            "location": "1",
            "counts": [{"sku": "jaket-01", "qty_physical": 1}]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    assert_eq!(body["detail"], "archived sku: jaket-01");

    // Total movement/outbox hanya bertambah dari retry sukses di atas
    // (+1 adjustment kaos 4→6).
    assert_eq!(hitung(&pool, "movement").await, movements + 1);
    assert_eq!(hitung(&pool, "event_outbox").await, outbox + 1);
    assert_eq!(qty(&pool, "kaos-01", "1").await, 6);
}

//! Test parity tiket #9: respons salak-rs harus semantically-identik dengan
//! sampel respons asli dari stack lama totem (Python/FastAPI, branch
//! `totem`) yang DIREKAM LIVE — bukan hasil bacaan kode.
//!
//! Sumber fixture: `tests/fixtures/totem/*.json` — capture asli 2026-12-02:
//! totem dijalankan lokal (granian :8100, postgres sendiri di :5434, auth
//! JWKS tiruan) dan salak-rs `make dev` (:4002), keduanya dijalani urutan
//! movement yang SAMA: stock-in 10 → stock-out 3 → stock-out 2 (stok akhir
//! 5), plus jalur error (overdraw, sku tak dikenal). Detail di
//! `tests/parity.md`.
//!
//! Yang sengaja TIDAK dianggap beda (diizinkan tiket #9): urutan kunci JSON,
//! format timestamp selama parser-compatible (ISO-8601), `id` ordinal vs
//! serial DB (shim #6). Peta field yang disengaja di dokumentasikan di
//! `parity.md` §tabel — test di sini membandingkan NILAI yang dipetakan.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;

use salak::startup::build_app;

const SKU: &str = "parity-parity-w1";

/// Fixture capture asli totem (`tests/fixtures/totem/<name>`) — envelope
/// `{endpoint, request, status, response}`.
macro_rules! fixture {
    ($name:literal) => {
        serde_json::from_str::<Value>(include_str!(concat!("fixtures/totem/", $name)))
            .unwrap_or_else(|e| panic!("fixture {} rusak: {e}", $name))
    };
}

async fn send(
    pool: &sqlx::PgPool,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let cfg = salak::config::Config::from_reader(|key| match key {
        "DATABASE_URL" => Some("postgres://salak:salak@localhost:5435/salak_dev".into()),
        _ => None,
    })
    .expect("config test");
    let app = build_app(salak::state::AppState {
        cfg,
        pool: pool.clone(),
        auth: None,
    });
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
    let value = serde_json::from_slice(&bytes)
        .unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, value)
}

/// Baris mutasi totem: kembalian mentah `inventory_transactions RETURNING *`.
/// Salak mengembalikan baris movement (desain #6) — bandingkan NILAI lewat
/// peta: delta_qty ↔ ±qty, reference_id ↔ reference, notes ↔ reason.
fn assert_movement_parity(totem: &Value, salak: &Value, expect_direction: &str) {
    // delta totem (bertanda) ↔ qty salak (selalu positif) + arah.
    assert_eq!(
        salak["qty"].as_i64(),
        totem["delta_qty"].as_f64().map(|d| d.abs() as i64),
        "qty salak != |delta_qty| totem: {totem} vs {salak}"
    );
    assert_eq!(salak["direction"], expect_direction);
    // identitas sku: product_id totem → sku salak (join via SKU, #2).
    assert_eq!(salak["sku"], SKU);
    // referensi & catatan lolos utuh.
    assert_eq!(salak["reference"], totem["reference_id"]);
    assert_eq!(salak["reason"], totem["notes"]);
    // warehouse_id angka totem → lokasi teks salak (shim #6, 1:1).
    let location = totem["warehouse_id"].as_i64().unwrap().to_string();
    if expect_direction == "in" {
        assert_eq!(salak["location_to"], location);
    } else {
        assert_eq!(salak["location_from"], location);
    }
}

#[sqlx::test]
async fn rekon_totem_urutan_sama_akhirnya_sama(pool: sqlx::PgPool) {
    // --- urutan movement yang sama persis dengan capture totem ---
    let (st_in, in10) = send(
        &pool,
        "POST",
        "/stock-in",
        Some(json!({
            "sku": SKU, "quantity": 10, "warehouse_id": 1,
            "reference_id": "PO-PARITY-1", "notes": "in 10",
        })),
    )
    .await;
    assert_eq!(st_in, StatusCode::OK, "body: {in10}");
    let (st_out3, out3) = send(
        &pool,
        "POST",
        "/stock-out",
        Some(json!({
            "sku": SKU, "quantity": 3, "warehouse_id": 1,
            "reference_id": "SO-PARITY-1", "notes": "out 3",
        })),
    )
    .await;
    assert_eq!(st_out3, StatusCode::OK, "body: {out3}");
    let (st_out2, out2) = send(
        &pool,
        "POST",
        "/stock-out",
        Some(json!({
            "sku": SKU, "quantity": 2, "warehouse_id": 1,
            "reference_id": "SO-PARITY-2", "notes": "out 2",
        })),
    )
    .await;
    assert_eq!(st_out2, StatusCode::OK, "body: {out2}");

    // --- respons mutasi vs capture asli totem ---
    assert_movement_parity(&fixture!("stock-in-10.json")["response"], &in10, "in");
    assert_movement_parity(&fixture!("stock-out-3.json")["response"], &out3, "out");
    assert_movement_parity(&fixture!("stock-out-2.json")["response"], &out2, "out");

    // --- REKONSILIASI: stok akhir harus identik (urutan sama → 5) ---
    let (_, salak_inv) = send(&pool, "GET", &format!("/inventory?sku={SKU}"), None).await;
    let totem_inv = &fixture!("inventory-by-sku.json")["response"];
    assert_eq!(totem_inv.as_array().unwrap().len(), 1);
    assert_eq!(salak_inv.as_array().unwrap().len(), 1);
    // nilai akhir: real_qty totem = 5.0, qty salak = 5.
    let totem_final = totem_inv[0]["real_qty"].as_f64().unwrap();
    let salak_final = salak_inv[0]["qty"].as_i64().unwrap();
    assert_eq!(
        salak_final as f64, totem_final,
        "rekon gagal: totem {totem_final} vs salak {salak_final}"
    );
    assert_eq!(salak_inv[0]["real_qty"], salak_inv[0]["qty"]);
    // peta kunci: warehouse_id totem → location salak (shim 1:1).
    assert_eq!(
        salak_inv[0]["location"],
        totem_inv[0]["warehouse_id"].as_i64().unwrap().to_string()
    );

    // --- daftar semua: satu baris, sama seperti totem ---
    let (_, salak_all) = send(&pool, "GET", "/inventory", None).await;
    let totem_all = &fixture!("inventory-all.json")["response"];
    assert_eq!(
        salak_all.as_array().unwrap().len(),
        totem_all.as_array().unwrap().len()
    );

    // --- riwayat: urutan terbaru dulu + nilai per baris identik ---
    let (_, salak_txn) = send(&pool, "GET", "/inventory/transactions?limit=50", None).await;
    let totem_txn = &fixture!("transactions.json")["response"];
    let salak_rows = salak_txn.as_array().unwrap();
    let totem_rows = totem_txn.as_array().unwrap();
    assert_eq!(salak_rows.len(), totem_rows.len(), "jumlah baris beda");
    for (totem_row, salak_row) in totem_rows.iter().zip(salak_rows) {
        // delta bertanda identik (10, -3, -2 pada capture).
        assert_eq!(
            salak_row["delta_qty"].as_i64().map(|v| v as f64),
            totem_row["delta_qty"].as_f64(),
            "delta_qty beda: {totem_row} vs {salak_row}"
        );
        assert_eq!(salak_row["reference_id"], totem_row["reference_id"]);
        assert_eq!(salak_row["notes"], totem_row["notes"]);
        assert_eq!(salak_row["sku"], totem_row["sku"]);
        // Shim compat #6: id salak ordinal (bukan serial), product_id/
        // warehouse_id = 0 — parser ketat duwet wajib angka.
        assert!(salak_row["id"].is_i64());
        assert_eq!(salak_row["product_id"], 0);
        assert_eq!(salak_row["warehouse_id"], 0);
        // Identitas/kaki salak yang totem tidak punya.
        assert!(salak_row["movement_id"].is_string());
        assert!(salak_row["direction"].is_string());
        // created_at parser-compatible: cukup panjang untuk [..19] duwet.
        assert!(salak_row["created_at"].as_str().unwrap().len() >= 19);
    }
    // Urutan terbaru dulu di kedua stack: baris pertama = out terakhir.
    assert_eq!(salak_rows[0]["reference_id"], "SO-PARITY-2");
    assert_eq!(totem_rows[0]["reference_id"], "SO-PARITY-2");
    assert_eq!(salak_rows[0]["delta_qty"], -2);
    assert_eq!(salak_rows[2]["delta_qty"], 10);

    // --- error shape: byte-for-byte sama dengan capture totem ---
    let (st_err, err) = send(
        &pool,
        "POST",
        "/stock-out",
        Some(json!({ "sku": SKU, "quantity": 99, "warehouse_id": 1 })),
    )
    .await;
    assert_eq!(
        st_err.as_u16(),
        fixture!("stock-out-overdraw.json")["status"]
            .as_u64()
            .unwrap() as u16
    );
    assert_eq!(err, fixture!("stock-out-overdraw.json")["response"]);

    let (st_unk, unk) = send(&pool, "GET", "/inventory?sku=sku-tidak-ada", None).await;
    assert_eq!(
        st_unk.as_u16(),
        fixture!("inventory-unknown-sku.json")["status"]
            .as_u64()
            .unwrap() as u16
    );
    assert_eq!(unk, fixture!("inventory-unknown-sku.json")["response"]);
}

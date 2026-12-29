//! Test tampilan manusiawi `known_skus` (tiket #14): event katalog →
//! cache → API (`/inventory`, `/inventory/transactions`, `/known-skus`).
//!
//! Fokus: nama produk sampai ke API apa pun urutan event produk vs
//! variannya, label varian terbaca, paging `/known-skus` terbatas, dan
//! produk `archived` tidak muncul sebagai kandidat aktif.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

use salak::catalog_consumer::{
    TOPIC_PRODUCT_ARCHIVED, TOPIC_PRODUCT_CREATED, TOPIC_PRODUCT_UPDATED, TOPIC_VARIANT_CREATED,
    handle_catalog,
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

fn envelope(event_id: Uuid, data: Value) -> Vec<u8> {
    json!({
        "event_id": event_id,
        "occurred_at": "2026-12-28T08:00:00Z",
        "producer": "lengkeng",
        "data": data,
    })
    .to_string()
    .into_bytes()
}

fn product_event(product_id: Uuid, name: &str) -> Vec<u8> {
    envelope(
        Uuid::now_v7(),
        json!({
            "product_id": product_id,
            "slug": "kaos-polo",
            "name": name,
            "status": "active",
            "category_id": null
        }),
    )
}

fn variant_event(product_id: Uuid, sku: &str, option_values: Value) -> Vec<u8> {
    envelope(
        Uuid::now_v7(),
        json!({
            "variant_id": Uuid::now_v7(),
            "product_id": product_id,
            "sku": sku,
            "status": "active",
            "option_values": option_values,
            "base_unit_id": null
        }),
    )
}

#[sqlx::test]
async fn event_ke_cache_ke_api_nama_dan_label_tampil(pool: sqlx::PgPool) {
    // Urutan nyata lengkeng: produk dulu, baru varian. Nama produk
    // harus sampai ke baris known_skus lewat staging.
    let product_id = Uuid::now_v7();
    handle_catalog(
        &pool,
        TOPIC_PRODUCT_CREATED,
        &product_event(product_id, "Kaos Polo"),
    )
    .await
    .unwrap();
    handle_catalog(
        &pool,
        TOPIC_VARIANT_CREATED,
        &variant_event(
            product_id,
            "kaos-polo-merah-l",
            json!({"warna": "merah", "ukuran": "L"}),
        ),
    )
    .await
    .unwrap();

    let (status, _) = send(
        &pool,
        "POST",
        "/stock-in",
        Some(json!({
            "sku": "kaos-polo-merah-l",
            "quantity": 4,
            "warehouse_id": 1,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = send(&pool, "GET", "/inventory?sku=kaos-polo-merah-l", None).await;
    assert_eq!(status, StatusCode::OK);
    let items = body.as_array().expect("array");
    assert_eq!(items[0]["product_name"], "Kaos Polo");
    assert_eq!(items[0]["variant_label"], "ukuran: L · warna: merah");

    let (status, body) = send(&pool, "GET", "/inventory/transactions", None).await;
    assert_eq!(status, StatusCode::OK);
    let rows = body.as_array().expect("array");
    assert_eq!(rows[0]["product_name"], "Kaos Polo");
    assert_eq!(rows[0]["variant_label"], "ukuran: L · warna: merah");

    let (status, body) = send(&pool, "GET", "/known-skus", None).await;
    assert_eq!(status, StatusCode::OK);
    let items = body.as_array().expect("array");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["sku"], "kaos-polo-merah-l");
    assert_eq!(items[0]["product_name"], "Kaos Polo");
    assert_eq!(items[0]["variant_label"], "ukuran: L · warna: merah");
}

#[sqlx::test]
async fn nama_produk_menyusul_varian_tetap_terlihat(pool: sqlx::PgPool) {
    // Urutan terbalik: varian dulu (tanpa nama), lalu
    // product.created/updated membawa nama — baris lama ikut terupdate.
    let product_id = Uuid::now_v7();
    handle_catalog(
        &pool,
        TOPIC_VARIANT_CREATED,
        &variant_event(product_id, "kaos-polo-merah-l", json!({})),
    )
    .await
    .unwrap();
    handle_catalog(
        &pool,
        TOPIC_PRODUCT_CREATED,
        &product_event(product_id, "Kaos Polo"),
    )
    .await
    .unwrap();
    handle_catalog(
        &pool,
        TOPIC_PRODUCT_UPDATED,
        &product_event(product_id, "Kaos Polo Premium"),
    )
    .await
    .unwrap();

    let (status, body) = send(&pool, "GET", "/known-skus", None).await;
    assert_eq!(status, StatusCode::OK);
    let items = body.as_array().expect("array");
    assert_eq!(items[0]["product_name"], "Kaos Polo Premium");
    // option_values kosong = label null, bukan string kosong.
    assert_eq!(items[0]["variant_label"], Value::Null);
}

#[sqlx::test]
async fn known_skus_paging_dan_produk_arsip_tersaring(pool: sqlx::PgPool) {
    let p1 = Uuid::now_v7();
    let p2 = Uuid::now_v7();
    for (pid, sku) in [(p1, "jaket-01"), (p2, "kaos-01")] {
        handle_catalog(&pool, TOPIC_PRODUCT_CREATED, &product_event(pid, "Produk"))
            .await
            .unwrap();
        handle_catalog(
            &pool,
            TOPIC_VARIANT_CREATED,
            &variant_event(pid, sku, json!({})),
        )
        .await
        .unwrap();
    }

    // Paging terbatas: limit=1 halaman pertama (urut sku), offset=1 kedua.
    let (status, body) = send(&pool, "GET", "/known-skus?limit=1", None).await;
    assert_eq!(status, StatusCode::OK);
    let page1 = body.as_array().unwrap();
    assert_eq!(page1.len(), 1);
    assert_eq!(page1[0]["sku"], "jaket-01");

    let (status, body) = send(&pool, "GET", "/known-skus?limit=1&offset=1", None).await;
    assert_eq!(status, StatusCode::OK);
    let page2 = body.as_array().unwrap();
    assert_eq!(page2.len(), 1);
    assert_eq!(page2[0]["sku"], "kaos-01");

    // Produk arsip: tidak muncul sebagai kandidat aktif.
    let archived = envelope(
        Uuid::now_v7(),
        json!({
            "product_id": p1,
            "slug": "jaket",
            "name": "Produk",
            "status": "archived",
            "category_id": null
        }),
    );
    handle_catalog(&pool, TOPIC_PRODUCT_ARCHIVED, &archived)
        .await
        .unwrap();

    let (status, body) = send(&pool, "GET", "/known-skus", None).await;
    assert_eq!(status, StatusCode::OK);
    let items = body.as_array().expect("array");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["sku"], "kaos-01");
}

#[sqlx::test]
async fn sku_asing_tetap_null_di_api(pool: sqlx::PgPool) {
    // Standalone tanpa cache katalog: field baru null, bentuk lama utuh.
    let (status, _) = send(
        &pool,
        "POST",
        "/stock-in",
        Some(json!({
            "sku": "bebas-01",
            "quantity": 2,
            "warehouse_id": 1,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = send(&pool, "GET", "/inventory?sku=bebas-01", None).await;
    assert_eq!(status, StatusCode::OK);
    let items = body.as_array().expect("array");
    assert_eq!(items[0]["product_name"], Value::Null);
    assert_eq!(items[0]["variant_label"], Value::Null);
    assert_eq!(items[0]["real_qty"], 2);
}

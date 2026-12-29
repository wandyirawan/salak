//! Test konsumen katalog `rumman.catalog.*` (tiket #13).
//!
//! Fokus: `variant.created` mengisi cache `known_skus`, idempotency per
//! `event_id`, dead letter untuk payload tidak sah/topik asing,
//! `product.archived` membalik status cache, dan movement SKU asing tetap
//! berhasil (peringatan saja, bukan penolakan).

use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use salak::catalog_consumer::{
    HandleOutcome, TOPIC_PRODUCT_ARCHIVED, TOPIC_PRODUCT_CREATED, TOPIC_VARIANT_CREATED,
    handle_catalog,
};

fn variant_payload(event_id: Uuid, variant_id: Uuid, product_id: Uuid, sku: &str) -> Vec<u8> {
    json!({
        "event_id": event_id,
        "occurred_at": "2026-12-28T08:00:00Z",
        "producer": "lengkeng",
        "data": {
            "variant_id": variant_id,
            "product_id": product_id,
            "sku": sku,
            "status": "active",
            "option_values": {"ukuran": "L"},
            "base_unit_id": null
        }
    })
    .to_string()
    .into_bytes()
}

fn product_payload(event_id: Uuid, product_id: Uuid, status: &str) -> Vec<u8> {
    json!({
        "event_id": event_id,
        "occurred_at": "2026-12-28T08:00:00Z",
        "producer": "lengkeng",
        "data": {
            "product_id": product_id,
            "slug": "kaos-polo",
            "name": "Kaos Polo",
            "status": status,
            "category_id": null
        }
    })
    .to_string()
    .into_bytes()
}

async fn cache_status(pool: &PgPool, sku: &str) -> Option<String> {
    sqlx::query_scalar!("SELECT status FROM known_skus WHERE sku = $1", sku)
        .fetch_optional(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn variant_created_mengisi_cache(pool: PgPool) {
    let product_id = Uuid::now_v7();
    let body = variant_payload(
        Uuid::now_v7(),
        Uuid::now_v7(),
        product_id,
        "kaos-polo-merah",
    );

    let outcome = handle_catalog(&pool, TOPIC_VARIANT_CREATED, &body)
        .await
        .unwrap();
    assert_eq!(outcome, HandleOutcome::Applied);
    assert_eq!(
        cache_status(&pool, "kaos-polo-merah").await.as_deref(),
        Some("active")
    );

    let row = sqlx::query!(r#"SELECT product_id FROM known_skus WHERE sku = 'kaos-polo-merah'"#)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row.product_id, product_id);
}

#[sqlx::test]
async fn event_id_sama_idempotent(pool: PgPool) {
    let body = variant_payload(
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        "kaos-polo-merah",
    );

    let first = handle_catalog(&pool, TOPIC_VARIANT_CREATED, &body)
        .await
        .unwrap();
    assert_eq!(first, HandleOutcome::Applied);
    let second = handle_catalog(&pool, TOPIC_VARIANT_CREATED, &body)
        .await
        .unwrap();
    assert_eq!(second, HandleOutcome::Duplicate);

    let n: i64 = sqlx::query_scalar!("SELECT count(*) FROM known_skus")
        .fetch_one(&pool)
        .await
        .unwrap()
        .expect("count(*) selalu ada");
    assert_eq!(n, 1);
}

#[sqlx::test]
async fn sku_tidak_sah_masuk_dead_letter(pool: PgPool) {
    let event_id = Uuid::now_v7();
    let body = variant_payload(event_id, Uuid::now_v7(), Uuid::now_v7(), "Bukan Slug!");

    let outcome = handle_catalog(&pool, TOPIC_VARIANT_CREATED, &body)
        .await
        .unwrap();
    assert!(matches!(outcome, HandleOutcome::DeadLettered(_)));

    assert_eq!(cache_status(&pool, "Bukan Slug!").await, None);
    let dlq = sqlx::query!(
        "SELECT event_id, topic, error FROM consumer_dead_letter ORDER BY created_at LIMIT 1"
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(dlq.event_id, Some(event_id));
    assert_eq!(dlq.topic, TOPIC_VARIANT_CREATED);
    assert!(dlq.error.contains("sku"));
}

#[sqlx::test]
async fn topik_tidak_dikenal_masuk_dead_letter(pool: PgPool) {
    let event_id = Uuid::now_v7();
    let body = product_payload(event_id, Uuid::now_v7(), "active");

    let outcome = handle_catalog(&pool, "rumman.catalog.product.deleted", &body)
        .await
        .unwrap();
    assert!(matches!(outcome, HandleOutcome::DeadLettered(_)));

    let topic: String =
        sqlx::query_scalar!("SELECT topic FROM consumer_dead_letter ORDER BY created_at LIMIT 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(topic, "rumman.catalog.product.deleted");
}

#[sqlx::test]
async fn product_archived_membalik_status_cache(pool: PgPool) {
    let product_id = Uuid::now_v7();
    let variant = variant_payload(
        Uuid::now_v7(),
        Uuid::now_v7(),
        product_id,
        "kaos-polo-merah",
    );
    handle_catalog(&pool, TOPIC_VARIANT_CREATED, &variant)
        .await
        .unwrap();
    assert_eq!(
        cache_status(&pool, "kaos-polo-merah").await.as_deref(),
        Some("active")
    );

    let archived = product_payload(Uuid::now_v7(), product_id, "archived");
    let outcome = handle_catalog(&pool, TOPIC_PRODUCT_ARCHIVED, &archived)
        .await
        .unwrap();
    assert_eq!(outcome, HandleOutcome::Applied);
    assert_eq!(
        cache_status(&pool, "kaos-polo-merah").await.as_deref(),
        Some("archived")
    );
}

#[sqlx::test]
async fn product_created_tanpa_sku_tidak_menulis_cache(pool: PgPool) {
    let body = product_payload(Uuid::now_v7(), Uuid::now_v7(), "active");
    let outcome = handle_catalog(&pool, TOPIC_PRODUCT_CREATED, &body)
        .await
        .unwrap();
    assert_eq!(outcome, HandleOutcome::Applied);

    let n: i64 = sqlx::query_scalar!("SELECT count(*) FROM known_skus")
        .fetch_one(&pool)
        .await
        .unwrap()
        .expect("count(*) selalu ada");
    assert_eq!(n, 0);
}

#[sqlx::test]
async fn variant_label_dari_option_values_terurut(pool: PgPool) {
    // Tiket #14: label varian disimpan di cache, terurut kunci.
    let body = json!({
        "event_id": Uuid::now_v7(),
        "occurred_at": "2026-12-28T08:00:00Z",
        "producer": "lengkeng",
        "data": {
            "variant_id": Uuid::now_v7(),
            "product_id": Uuid::now_v7(),
            "sku": "kaos-polo-merah",
            "status": "active",
            "option_values": {"warna": "merah", "ukuran": "L"},
            "base_unit_id": null
        }
    })
    .to_string()
    .into_bytes();

    let outcome = handle_catalog(&pool, TOPIC_VARIANT_CREATED, &body)
        .await
        .unwrap();
    assert_eq!(outcome, HandleOutcome::Applied);

    let label: String =
        sqlx::query_scalar!("SELECT variant_label FROM known_skus WHERE sku = 'kaos-polo-merah'")
            .fetch_one(&pool)
            .await
            .unwrap()
            .expect("label terisi");
    assert_eq!(label, "ukuran: L · warna: merah");
}

#[sqlx::test]
async fn option_values_bukan_object_masuk_dead_letter(pool: PgPool) {
    let body = json!({
        "event_id": Uuid::now_v7(),
        "occurred_at": "2026-12-28T08:00:00Z",
        "producer": "lengkeng",
        "data": {
            "variant_id": Uuid::now_v7(),
            "product_id": Uuid::now_v7(),
            "sku": "kaos-polo-merah",
            "status": "active",
            "option_values": ["merah"],
            "base_unit_id": null
        }
    })
    .to_string()
    .into_bytes();

    let outcome = handle_catalog(&pool, TOPIC_VARIANT_CREATED, &body)
        .await
        .unwrap();
    assert!(matches!(outcome, HandleOutcome::DeadLettered(_)));
    assert_eq!(cache_status(&pool, "kaos-polo-merah").await, None);
}

#[sqlx::test]
async fn movement_sku_asing_tetap_berhasil(pool: PgPool) {
    // Cache terisi katalog, lalu movement SKU yang tidak dikenal katalog:
    // peringatan saja — movement commit persis seperti sebelumnya.
    let variant = variant_payload(
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        "kaos-polo-merah",
    );
    handle_catalog(&pool, TOPIC_VARIANT_CREATED, &variant)
        .await
        .unwrap();

    let id =
        salak::domain::stock::stock_in(&pool, "sku-asing", "gudang-jkt", 3, "user:uji", None, None)
            .await
            .unwrap();

    let movement = salak::domain::stock::movement_by_id(&pool, id)
        .await
        .unwrap()
        .expect("movement tertulis");
    assert_eq!(movement.sku, "sku-asing");
    let qty: i64 = sqlx::query_scalar!(
        "SELECT qty FROM stock WHERE sku = 'sku-asing' AND location = 'gudang-jkt'"
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(qty, 3);
}

#[sqlx::test]
async fn movement_tanpa_cache_tetap_berhasil(pool: PgPool) {
    // Cache kosong (standalone) = tanpa peringatan, tanpa penolakan.
    let id =
        salak::domain::stock::stock_in(&pool, "kaos-polo", "gudang-jkt", 2, "user:uji", None, None)
            .await
            .unwrap();
    assert!(
        salak::domain::stock::movement_by_id(&pool, id)
            .await
            .unwrap()
            .is_some()
    );
}

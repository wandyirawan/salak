//! Test konsumen `rumman.procurement.goods_received` (tiket #11).
//!
//! Fokus: idempotency per `event_id`, akumulasi GR parsial, jejak dokumen
//! (`reference_type`/`reference_id`), dan dead letter untuk dokumen tidak sah.

use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use salak::consumer::{HandleOutcome, handle_goods_received};

fn payload(event_id: Uuid, gr_id: Uuid, number: &str, lines: serde_json::Value) -> Vec<u8> {
    json!({
        "event_id": event_id,
        "occurred_at": "2026-12-07T08:00:00Z",
        "producer": "belimbing",
        "data": {
            "id": gr_id,
            "number": number,
            "po_id": Uuid::now_v7(),
            "po_number": "PO-20261207-AAAAAA",
            "supplier": { "id": Uuid::now_v7(), "name": "PT Sumber Kain" },
            "received_at": "2026-12-07T08:00:00Z",
            "received_by": "user:gudang",
            "lines": lines
        }
    })
    .to_string()
    .into_bytes()
}

async fn stock_qty(pool: &PgPool, sku: &str, location: &str) -> i64 {
    sqlx::query_scalar!(
        "SELECT qty FROM stock WHERE sku = $1 AND location = $2",
        sku,
        location
    )
    .fetch_optional(pool)
    .await
    .unwrap()
    .unwrap_or(0)
}

#[sqlx::test]
async fn event_sama_hanya_diproses_sekali(pool: PgPool) {
    let event_id = Uuid::now_v7();
    let gr_id = Uuid::now_v7();
    let body = payload(
        event_id,
        gr_id,
        "GR-1",
        json!([{ "sku": "kaos-polo", "qty": 10, "unit_cost": "12500", "location": "gudang-jkt" }]),
    );

    let first = handle_goods_received(&pool, &body).await.unwrap();
    assert_eq!(first, HandleOutcome::Applied { movements: 1 });

    let second = handle_goods_received(&pool, &body).await.unwrap();
    assert_eq!(second, HandleOutcome::Duplicate);

    assert_eq!(stock_qty(&pool, "kaos-polo", "gudang-jkt").await, 10);

    let movement = sqlx::query!(
        "SELECT reference_type, reference_id, reference, reason, who
           FROM movement WHERE sku = 'kaos-polo'"
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(movement.reference_type.as_deref(), Some("goods_receipt"));
    assert_eq!(movement.reference_id, Some(gr_id.to_string()));
    assert_eq!(movement.reference.as_deref(), Some("GR-1"));
    assert_eq!(movement.reason.as_deref(), Some("goods_receipt"));
    assert_eq!(movement.who, "user:gudang");
}

#[sqlx::test]
async fn dua_gr_parsial_akumulasi(pool: PgPool) {
    let sku = "kain-uji";
    for (number, qty) in [("GR-A", 4_i64), ("GR-B", 6_i64)] {
        let body = payload(
            Uuid::now_v7(),
            Uuid::now_v7(),
            number,
            json!([{ "sku": sku, "qty": qty, "unit_cost": "9000", "location": "gudang-jkt" }]),
        );
        let outcome = handle_goods_received(&pool, &body).await.unwrap();
        assert_eq!(outcome, HandleOutcome::Applied { movements: 1 });
    }
    assert_eq!(stock_qty(&pool, sku, "gudang-jkt").await, 10);
}

#[sqlx::test]
async fn beberapa_baris_jadi_beberapa_movement(pool: PgPool) {
    let body = payload(
        Uuid::now_v7(),
        Uuid::now_v7(),
        "GR-2",
        json!([
            { "sku": "kaos-polo", "qty": 2, "unit_cost": "1000", "location": "gudang-jkt" },
            { "sku": "kaos-polo", "qty": 3, "unit_cost": "1000", "location": "gudang-bdg" }
        ]),
    );

    let outcome = handle_goods_received(&pool, &body).await.unwrap();
    assert_eq!(outcome, HandleOutcome::Applied { movements: 2 });
    assert_eq!(stock_qty(&pool, "kaos-polo", "gudang-jkt").await, 2);
    assert_eq!(stock_qty(&pool, "kaos-polo", "gudang-bdg").await, 3);
}

#[sqlx::test]
async fn sku_tidak_sah_masuk_dead_letter_tanpa_movement(pool: PgPool) {
    let event_id = Uuid::now_v7();
    let body = payload(
        event_id,
        Uuid::now_v7(),
        "GR-3",
        json!([{ "sku": "Bukan Slug!", "qty": 1, "unit_cost": "1000", "location": "gudang-jkt" }]),
    );

    let outcome = handle_goods_received(&pool, &body).await.unwrap();
    assert!(matches!(outcome, HandleOutcome::DeadLettered(_)));

    let movements: i64 = sqlx::query_scalar!("SELECT count(*) FROM movement")
        .fetch_one(&pool)
        .await
        .unwrap()
        .expect("count(*) selalu ada");
    assert_eq!(movements, 0);

    let dlq = sqlx::query!(
        "SELECT event_id, topic, error FROM consumer_dead_letter ORDER BY created_at LIMIT 1"
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(dlq.event_id, Some(event_id));
    assert_eq!(dlq.topic, "rumman.procurement.goods_received");
    assert!(dlq.error.contains("sku"));
}

#[sqlx::test]
async fn received_by_hilang_pakai_fallback(pool: PgPool) {
    let mut value: serde_json::Value = serde_json::from_slice(&payload(
        Uuid::now_v7(),
        Uuid::now_v7(),
        "GR-4",
        json!([{ "sku": "kaos-polo", "qty": 1, "unit_cost": "1000", "location": "gudang-jkt" }]),
    ))
    .unwrap();
    value["data"].as_object_mut().unwrap().remove("received_by");

    let body = serde_json::to_vec(&value).unwrap();
    handle_goods_received(&pool, &body).await.unwrap();

    let who: String = sqlx::query_scalar!("SELECT who FROM movement LIMIT 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(who, "system:belimbing");
}

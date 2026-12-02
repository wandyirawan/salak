//! Test integrasi outbox (tiket #8) terhadap Postgres nyata: baris
//! `event_outbox` HARUS ditulis di transaksi yang sama dengan movement —
//! commit = event ada, rollback (movement gagal) = tidak ada keduanya.
//! Envelope dicek terhadap kontrak v0 pomace AGENTS.md §3.

use serde_json::Value;
use sqlx::PgPool;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use salak::db::movement::Direction;
use salak::db::outbox;
use salak::domain::stock::{self as dom, DomainError};
use salak::events::{PRODUCER, TOPIC_STOCK_CHANGED};

/// Semua baris outbox saat ini (uuid, event_id, topic, payload, published).
type OutboxTuple = (Uuid, Uuid, String, Value, Option<time::OffsetDateTime>);

async fn all_outbox_rows(pool: &PgPool) -> sqlx::Result<Vec<OutboxTuple>> {
    sqlx::query_as(
        "SELECT id, event_id, topic, payload, published_at FROM event_outbox ORDER BY created_at",
    )
    .fetch_all(pool)
    .await
}

#[sqlx::test]
async fn movement_commit_menulis_outbox_row_di_tx_sama(pool: PgPool) {
    let id = dom::stock_in(
        &pool,
        "Kaos-Polo-01 ",
        "gudang-jkt",
        10,
        "user:faiz",
        Some("PO-1"),
        Some("terima barang"),
    )
    .await
    .expect("stock_in harus sukses");

    let rows = all_outbox_rows(&pool).await.expect("query outbox");
    assert_eq!(rows.len(), 1, "satu movement = satu event outbox");
    let (_, event_id, topic, payload, published_at) = &rows[0];

    // event_id = id movement (uuid v7) — juga nilai header Nats-Msg-Id.
    assert_eq!(*event_id, id);
    assert_eq!(topic, TOPIC_STOCK_CHANGED);
    assert!(
        published_at.is_none(),
        "baris baru: belum terbit (worker belum lewat)"
    );

    // Envelope kontrak v0: {event_id, occurred_at, producer, data}.
    assert_eq!(payload["event_id"], id.to_string());
    assert_eq!(payload["producer"], PRODUCER);
    let occurred = payload["occurred_at"].as_str().expect("occurred_at str");
    assert!(
        time::OffsetDateTime::parse(occurred, &Rfc3339).is_ok(),
        "occurred_at harus RFC3339: {occurred}"
    );

    // data: kaki lokasi + metadata mutasi, persis movement-nya.
    let data = &payload["data"];
    assert_eq!(data["sku"], "kaos-polo-01"); // sku dinormalisasi
    assert_eq!(data["direction"], Direction::In.as_str());
    assert_eq!(data["qty"], 10);
    assert_eq!(data["location_to"], "gudang-jkt");
    assert!(data["location_from"].is_null());
    assert_eq!(data["reference"], "PO-1");
    assert_eq!(data["reason"], "terima barang");
    assert_eq!(data["who"], "user:faiz");
}

#[sqlx::test]
async fn transfer_menulis_outbox_dengan_kedua_lokasi(pool: PgPool) {
    dom::stock_in(
        &pool,
        "kaos-polo-01",
        "gudang-jkt",
        10,
        "user:faiz",
        None,
        None,
    )
    .await
    .expect("stock_in awal");
    dom::transfer(
        &pool,
        "kaos-polo-01",
        "gudang-jkt",
        "toko-bandung",
        4,
        "user:faiz",
        Some("TRF-9"),
        None,
    )
    .await
    .expect("transfer harus sukses");

    let rows = all_outbox_rows(&pool).await.expect("query outbox");
    // Dua movement (in + transfer) = dua event.
    assert_eq!(rows.len(), 2);
    let (_, _, topic, payload, _) = &rows[1];
    assert_eq!(topic, TOPIC_STOCK_CHANGED);
    assert_eq!(payload["data"]["direction"], "transfer");
    assert_eq!(payload["data"]["location_from"], "gudang-jkt");
    assert_eq!(payload["data"]["location_to"], "toko-bandung");
    assert_eq!(payload["data"]["qty"], 4);
}

#[sqlx::test]
async fn movement_gagal_menggelindingkan_outbox_juga(pool: PgPool) {
    // stock_out tanpa stok ditolak trigger DB (SL001) — movement dan
    // outbox harus ikut rollback (satu tx).
    let err = dom::stock_out(
        &pool,
        "kaos-polo-01",
        "gudang-jkt",
        5,
        "user:faiz",
        None,
        None,
    )
    .await
    .expect_err("stok kurang harus ditolak");
    assert!(matches!(err, DomainError::InsufficientStock { .. }));

    let rows = all_outbox_rows(&pool).await.expect("query outbox");
    assert!(rows.is_empty(), "movement gagal = tidak ada event");
    assert_eq!(outbox::count_unpublished(&pool).await.unwrap(), 0);
}

#[sqlx::test]
async fn qty_nol_ditolak_sebelum_menyentuh_db(pool: PgPool) {
    let err = dom::stock_in(
        &pool,
        "kaos-polo-01",
        "gudang-jkt",
        0,
        "user:faiz",
        None,
        None,
    )
    .await
    .expect_err("qty 0 harus ditolak domain");
    assert!(matches!(err, DomainError::QtyMustBePositive));
    assert_eq!(outbox::count_unpublished(&pool).await.unwrap(), 0);
}

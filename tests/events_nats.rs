//! Test worker outbox → NATS (tiket #8) terhadap nats server nyata.
//!
//! Gate: `NATS_TEST_URL` diset = test jalan; tidak diset = test SKIP
//! (dev tanpa NATS tetap hijau). CI memasang service nats dan set
//! `NATS_TEST_URL=nats://localhost:4222`; lokal: `make nats` (compose,
//! port 4225) lalu `NATS_TEST_URL=nats://localhost:4225 cargo test`.

use futures_util::StreamExt;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use salak::db::outbox;
use salak::domain::stock::{self as dom};
use salak::events::{self, PRODUCER, TOPIC_STOCK_CHANGED};

/// URL nats server untuk test; kosong/tidak diset = skip.
fn nats_url() -> Option<String> {
    match std::env::var("NATS_TEST_URL") {
        Ok(u) if !u.trim().is_empty() => Some(u),
        _ => None,
    }
}

/// Menunggu event dengan `event_id` tertentu (maks 10 detik). Test
/// berjalan paralel di server NATS yang sama dan subscriber wildcard
/// menerima SEMUA pesan rumman.inventory — pesan test lain dilewati,
/// bukan dianggap punya sendiri.
async fn tunggu_event(
    sub: &mut async_nats::Subscriber,
    event_id: Uuid,
) -> (String, Value, async_nats::message::Message) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let sisa = deadline
            .checked_duration_since(tokio::time::Instant::now())
            .unwrap_or_default();
        assert!(
            sisa > std::time::Duration::ZERO,
            "event {event_id} tidak tiba dalam 10 detik"
        );
        let msg = tokio::time::timeout(sisa, sub.next())
            .await
            .expect("event harus tiba dalam 10 detik")
            .expect("subscription masih hidup");
        let payload: Value = serde_json::from_slice(&msg.payload).expect("payload envelope JSON");
        if payload["event_id"] == event_id.to_string() {
            return (msg.subject.to_string(), payload, msg);
        }
    }
}

#[sqlx::test]
async fn worker_publishes_envelope_ke_subscriber(pool: PgPool) {
    let Some(url) = nats_url() else {
        eprintln!("skip: NATS_TEST_URL tidak diset");
        return;
    };
    let client = async_nats::connect(&url).await.expect("konek nats test");
    let mut sub = client
        .subscribe("rumman.inventory.>")
        .await
        .expect("subscribe wildcard");

    // Movement → baris outbox unpublished.
    let id = dom::stock_in(
        &pool,
        "kaos-polo-01",
        "gudang-jkt",
        10,
        "user:faiz",
        Some("PO-1"),
        None,
    )
    .await
    .expect("stock_in");
    assert_eq!(outbox::count_unpublished(&pool).await.unwrap(), 1);

    // Satu putaran worker: poll → publish → mark published.
    let n = events::publish_pending(&pool, &client)
        .await
        .expect("publish_pending harus sukses");
    assert_eq!(n, 1);
    assert_eq!(outbox::count_unpublished(&pool).await.unwrap(), 0);

    let (subject, payload, msg) = tunggu_event(&mut sub, id).await;
    assert_eq!(subject, TOPIC_STOCK_CHANGED);
    assert_eq!(payload["event_id"], id.to_string());
    assert_eq!(payload["producer"], PRODUCER);
    assert!(payload["occurred_at"].is_string());
    assert_eq!(payload["data"]["sku"], "kaos-polo-01");
    assert_eq!(payload["data"]["direction"], "in");
    assert_eq!(payload["data"]["location_to"], "gudang-jkt");
    assert_eq!(payload["data"]["qty"], 10);
    assert_eq!(payload["data"]["who"], "user:faiz");
    // Header dedupe kontrak jambu: Nats-Msg-Id = event_id.
    let msg_id = payload["event_id"].as_str().unwrap();
    let header = msg.headers.as_ref().and_then(|h| h.get("Nats-Msg-Id"));
    assert_eq!(header.map(|v| v.as_str()), Some(msg_id));
}

#[sqlx::test]
async fn nats_mati_movement_tetap_commit_dan_event_tertahan(pool: PgPool) {
    // Konek ke port yang pasti ditolak — gagal cepat.
    let gagal = async_nats::connect("nats://127.0.0.1:1").await;
    assert!(gagal.is_err(), "konek ke port mati harus gagal");

    // Movement TIDAK menyentuh NATS: commit tx tetap sukses, event cuma
    // tertahan di outbox.
    let id = dom::stock_in(
        &pool,
        "kaos-polo-01",
        "gudang-jkt",
        3,
        "user:faiz",
        None,
        None,
    )
    .await
    .expect("movement harus sukses tanpa NATS");
    assert_eq!(outbox::count_unpublished(&pool).await.unwrap(), 1);
    assert_eq!(id.to_string().len(), 36, "movement uuid v7 valid");
}

#[sqlx::test]
async fn event_tertahan_terbit_setelah_nats_pulih(pool: PgPool) {
    let Some(url) = nats_url() else {
        eprintln!("skip: NATS_TEST_URL tidak diset");
        return;
    };

    // "Down": dua movement terbit-akanan — rows menumpuk di outbox.
    let id1 = dom::stock_in(
        &pool,
        "kaos-polo-01",
        "gudang-jkt",
        3,
        "user:faiz",
        None,
        None,
    )
    .await
    .expect("movement 1");
    let id2 = dom::stock_out(
        &pool,
        "kaos-polo-01",
        "gudang-jkt",
        1,
        "user:faiz",
        None,
        None,
    )
    .await
    .expect("movement 2");
    assert_eq!(outbox::count_unpublished(&pool).await.unwrap(), 2);

    // "Recovery": NATS hidup, worker lewat lagi — backlog habis.
    let client = async_nats::connect(&url).await.expect("konek nats");
    let mut sub = client
        .subscribe("rumman.inventory.>")
        .await
        .expect("subscribe");
    let n = events::publish_pending(&pool, &client)
        .await
        .expect("publish");
    assert_eq!(n, 2);
    assert_eq!(outbox::count_unpublished(&pool).await.unwrap(), 0);

    // Kedua event tiba, urut movement lama → baru, event_id sesuai.
    // Dilewati dulu pesan test lain (paralel di server yang sama).
    let (_, e1, _) = tunggu_event(&mut sub, id1).await;
    let (_, e2, _) = tunggu_event(&mut sub, id2).await;
    assert_eq!(e1["data"]["direction"], "in");
    assert_eq!(e2["event_id"], id2.to_string());
    assert_eq!(e2["data"]["direction"], "out");
}

#[sqlx::test]
async fn worker_spawn_publish_dan_shutdown_rapi(pool: PgPool) {
    let Some(url) = nats_url() else {
        eprintln!("skip: NATS_TEST_URL tidak diset");
        return;
    };
    let client = async_nats::connect(&url).await.expect("konek nats");
    let mut sub = client
        .subscribe("rumman.inventory.>")
        .await
        .expect("subscribe");

    // Worker asli yang sama dengan startup: spawn + interval poll.
    let handle = events::spawn(pool.clone(), url);
    let id = dom::stock_in(
        &pool,
        "kaos-polo-01",
        "gudang-jkt",
        7,
        "user:faiz",
        None,
        None,
    )
    .await
    .expect("stock_in");

    let (_, payload, _) = tunggu_event(&mut sub, id).await;
    assert_eq!(payload["data"]["sku"], "kaos-polo-01");

    // Shutdown rapi: stop → worker selesai di batas iterasi terdekat.
    handle.stop();
    let join = tokio::time::timeout(std::time::Duration::from_secs(5), handle.join());
    join.await
        .expect("worker harus selesai dalam 5 detik setelah stop");

    // Semua baris yang terpublish tertandai.
    assert_eq!(outbox::count_unpublished(&pool).await.unwrap(), 0);
}

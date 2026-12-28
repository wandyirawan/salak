//! Event emission salak (tiket #8) — kontrak v0 `pomace/AGENTS.md §3`:
//! topik `rumman.<domain>.<event>`, envelope
//! `{event_id, occurred_at, producer, data}`. Salak producer untuk domain
//! `inventory`.
//!
//! Mekanisme: **transactional outbox**. Baris `event_outbox` ditulis di
//! TRANSAKSI YANG SAMA dengan movement (`db::outbox::enqueue` dipanggil
//! `domain::stock::record`); worker di modul ini mem-poll baris unpublished
//! dan mem-publish-nya ke NATS lalu menandai `published_at`. Kalau NATS
//! down, movement tetap commit dan event tertahan di tabel sampai NATS
//! hidup lagi — tidak ada event yang hilang. Pengiriman at-least-once:
//! publish dan penandaan tidak atomik, tapi retry memakai `event_id` yang
//! sama sebagai header `Nats-Msg-Id` — JetStream mendedupe (jambu, 2 menit).
//!
//! Helper envelope versi generik akan naik ke kit pomace nanti (tiket
//! terpisah); untuk sekarang tipe envelope hidup di sini.

use sqlx::PgExecutor;
use uuid::Uuid;

use crate::db::movement::Movement;
use crate::db::outbox;

/// Topik perubahan stock — dikunci di AGENTS.md §7 sejak tiket #5.
pub const TOPIC_STOCK_CHANGED: &str = "rumman.inventory.stock.changed";

/// Producer = app slug salak (kontrak v0).
pub const PRODUCER: &str = "salak";

/// Isi `data` event `stock.changed`: kaki lokasi + metadata mutasi.
/// Field mengikuti tiket #8 — `location_from`/`location_to`/`reason`/
/// `reference` boleh null (bergantung arah), sisanya wajib.
#[derive(Debug, serde::Serialize)]
pub struct StockChanged {
    pub sku: String,
    pub location_from: Option<String>,
    pub location_to: Option<String>,
    /// "in" | "out" | "transfer" | "adjust" | "return" (serde lowercase).
    pub direction: crate::db::movement::Direction,
    pub qty: i64,
    pub reason: Option<String>,
    pub reference: Option<String>,
    pub who: String,
}

/// Envelope kontrak v0 — bentuk TIDAK pernah berubah; isi `data` bebas
/// milik domain.
#[derive(Debug, serde::Serialize)]
pub struct Envelope {
    /// Id movement yang menimbulkan event (uuid v7) — sekaligus nilai
    /// header `Nats-Msg-Id` untuk dedupe.
    pub event_id: Uuid,
    /// RFC3339 — diambil dari `movement.occurred_at`, bukan now().
    #[serde(with = "time::serde::rfc3339")]
    pub occurred_at: time::OffsetDateTime,
    pub producer: &'static str,
    pub data: StockChanged,
}

impl Envelope {
    /// Envelope `stock.changed` dari satu baris movement.
    pub fn stock_changed(m: &Movement) -> Self {
        Self {
            event_id: m.id,
            occurred_at: m.occurred_at,
            producer: PRODUCER,
            data: StockChanged {
                sku: m.sku.clone(),
                location_from: m.location_from.clone(),
                location_to: m.location_to.clone(),
                direction: m.direction,
                qty: m.qty,
                reason: m.reason.clone(),
                reference: m.reference.clone(),
                who: m.who.clone(),
            },
        }
    }
}

/// Enqueue event `stock.changed` untuk satu movement — wajib dipanggil
/// dengan executor transaksi yang sama dengan insert movement.
pub async fn enqueue_stock_changed(
    exec: impl PgExecutor<'_>,
    m: &Movement,
) -> Result<Uuid, sqlx::Error> {
    let envelope = Envelope::stock_changed(m);
    let payload =
        serde_json::to_value(&envelope).expect("envelope stock.changed selalu bisa diserialisasi");
    outbox::enqueue(exec, TOPIC_STOCK_CHANGED, m.id, &payload).await
}

// ---------------------------------------------------------------- worker

use async_nats::client::Client;

/// Ambil batch outbox unpublished (tertua dulu) lalu publish satu per satu
/// ke NATS dengan header `Nats-Msg-Id: <event_id>`; kalau semua publish
/// sukses, tandai baris published. Bila sebagian gagal di tengah batch,
/// baris yang sudah terbit TIDAK ditandai — nanti terbit ulang, dedupe
/// server yang menangani. Kembalian: jumlah event yang terpublish.
pub async fn publish_pending(pool: &sqlx::PgPool, client: &Client) -> anyhow::Result<usize> {
    let rows = outbox::poll(pool, 100).await?;
    if rows.is_empty() {
        return Ok(0);
    }
    let mut done = Vec::with_capacity(rows.len());
    for row in &rows {
        let mut headers = async_nats::HeaderMap::new();
        headers.insert("Nats-Msg-Id", row.event_id.to_string());
        let bytes = serde_json::to_vec(&row.payload)?;
        let topic = row.topic.clone();
        client
            .publish_with_headers(topic, headers, bytes.into())
            .await?;
        done.push(row.id);
    }
    // Flush dulu supaya payload benar-benar keluar sebelum baris ditandai
    // published — tidak ada event yang hilang di buffer saat crash.
    client.flush().await?;
    outbox::mark_published(pool, &done).await?;
    Ok(rows.len())
}

/// Tidur selama `dur`, tapi bangun lebih awal (kembalian `false`) kalau
/// shutdown diterima — supaya stop tidak menunggu sisa interval.
async fn sleep_or_shutdown(
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
    dur: std::time::Duration,
) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(dur) => true,
        _ = shutdown.changed() => false,
    }
}

fn is_shutdown(shutdown: &tokio::sync::watch::Receiver<bool>) -> bool {
    *shutdown.borrow()
}

/// Satu koneksi NATS: poll terus sampai publish gagal (koneksi putus) atau
/// shutdown. Client async-nats auto-reconnect, jadi error publish = sinyal
/// untuk mundur dulu, bukan mati.
async fn connected_loop(
    pool: &sqlx::PgPool,
    client: &Client,
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
) {
    let interval = std::time::Duration::from_secs(1);
    loop {
        if is_shutdown(shutdown) {
            return;
        }
        match publish_pending(pool, client).await {
            Ok(n) => {
                if n > 0 {
                    tracing::debug!(terkirim = n, "event outbox terpublish");
                    continue; // backlog habis? pass berikutnya yang memutuskan idle
                }
            }
            Err(e) => {
                // Koneksi NATS putus / publish ditolak: jangan panik, event
                // tetap aman di outbox; coba lagi setelah jeda.
                tracing::warn!(error = %e, "publish outbox gagal, event tetap di outbox");
            }
        }
        if !sleep_or_shutdown(shutdown, interval).await {
            return;
        }
    }
}

/// Loop utama worker: konek → poll → publish, sampai shutdown. Gagal
/// konek saat NATS belum hidup bukan fatal — ulang tiap 2 detik; event
/// teraman di outbox.
pub async fn run_worker(
    pool: sqlx::PgPool,
    nats_url: String,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let reconnect = std::time::Duration::from_secs(2);
    loop {
        if is_shutdown(&shutdown) {
            break;
        }
        match async_nats::connect(&nats_url).await {
            Ok(client) => {
                tracing::info!(nats_url = %nats_url, "outbox worker terhubung ke NATS");
                connected_loop(&pool, &client, &mut shutdown).await;
                tracing::warn!("koneksi NATS hilang, outbox worker reconnect");
            }
            Err(e) => {
                tracing::warn!(error = %e, %nats_url, "gagal konek NATS, ulang nanti");
            }
        }
        if !sleep_or_shutdown(&mut shutdown, reconnect).await {
            break;
        }
    }
    tracing::info!("outbox worker berhenti");
}

/// Handle worker yang di-spawn startup — `stop()` + `join()` untuk
/// graceful shutdown setelah server turun.
pub struct WorkerHandle {
    shutdown: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl WorkerHandle {
    /// Kirim sinyal stop; worker berhenti di batas iterasi terdekat.
    pub fn stop(&self) {
        let _ = self.shutdown.send(true);
    }

    /// Tunggu task worker benar-benar selesai.
    pub async fn join(self) {
        let _ = self.task.await;
    }
}

/// Spawn worker outbox → NATS. Dipanggil startup setelah pool siap dan
/// hanya kalau `NATS_URL` diset (tidak diset = worker mati + warn boot).
pub fn spawn(pool: sqlx::PgPool, nats_url: String) -> WorkerHandle {
    let (tx, rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(run_worker(pool, nats_url, rx));
    WorkerHandle { shutdown: tx, task }
}

/// Konsumen `rumman.procurement.goods_received` (tiket #11). Handle-nya
/// mengikuti pola worker outbox: stop + join saat shutdown.
pub fn spawn_consumer(pool: sqlx::PgPool, nats_url: String) -> WorkerHandle {
    let (tx, rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(crate::consumer::run(pool, nats_url, rx));
    WorkerHandle { shutdown: tx, task }
}

/// Konsumen `rumman.catalog.*` (tiket #13). Handle-nya mengikuti pola
/// worker outbox: stop + join saat shutdown.
pub fn spawn_catalog_consumer(pool: sqlx::PgPool, nats_url: String) -> WorkerHandle {
    let (tx, rx) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(crate::catalog_consumer::run(pool, nats_url, rx));
    WorkerHandle { shutdown: tx, task }
}

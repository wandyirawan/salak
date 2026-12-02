//! Query tabel `event_outbox` (tiket #8) — transactional outbox. `enqueue`
//! dipanggil domain DI TRANSAKSI YANG SAMA dengan insert movement; `poll`
//! dan `mark_published` dipakai worker (src/events.rs). Tidak ada logika
//! domain di sini. SQL bertipe lewat macro `query_as!` (cache `.sqlx/`
//! di-commit).

use serde_json::Value;
use sqlx::PgExecutor;
use uuid::Uuid;

/// Satu baris outbox siap diterbitkan.
#[derive(Debug)]
pub struct OutboxRow {
    pub id: Uuid,
    /// event_id envelope + header `Nats-Msg-Id` (id movement).
    pub event_id: Uuid,
    pub topic: String,
    /// Envelope JSON lengkap per pomace AGENTS.md §3.
    pub payload: Value,
}

/// Sisipkan satu event outbox. Wajib dipanggil dengan executor transaksi
/// yang sama dengan movement — commit = event dijamin masuk outbox,
/// rollback = tidak ada keduanya.
pub async fn enqueue(
    exec: impl PgExecutor<'_>,
    topic: &str,
    event_id: Uuid,
    payload: &Value,
) -> Result<Uuid, sqlx::Error> {
    let row = sqlx::query!(
        r#"
        INSERT INTO event_outbox (topic, event_id, payload)
        VALUES ($1, $2, $3)
        RETURNING id
        "#,
        topic,
        event_id,
        payload,
    )
    .fetch_one(exec)
    .await?;
    Ok(row.id)
}

/// Ambil batch baris unpublished, tertua dulu — feed worker `poll`.
/// Tanpa `FOR UPDATE SKIP LOCKED`: worker tunggal per proses; kalau nanti
/// multi-replika, ganti ke pemilihan terkunci (tiket terpisah).
pub async fn poll(pool: &sqlx::PgPool, limit: i64) -> Result<Vec<OutboxRow>, sqlx::Error> {
    sqlx::query_as!(
        OutboxRow,
        r#"
        SELECT id, event_id, topic, payload AS "payload: serde_json::Value"
        FROM event_outbox
        WHERE published_at IS NULL
        ORDER BY created_at, id
        LIMIT $1
        "#,
        limit,
    )
    .fetch_all(pool)
    .await
}

/// Tandai baris sudah terbit setelah publish sukses. Kalau worker mati di
/// antara publish dan update ini, publish berikutnya mengulang event yang
/// sama dengan `Nats-Msg-Id` yang sama — JetStream mendedupe (at-least-once).
pub async fn mark_published(pool: &sqlx::PgPool, ids: &[Uuid]) -> Result<u64, sqlx::Error> {
    let res = sqlx::query!(
        r#"
        UPDATE event_outbox
        SET published_at = now()
        WHERE id = ANY($1) AND published_at IS NULL
        "#,
        ids as &[Uuid],
    )
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Hitung event yang belum terbit — dipakai test + observability.
pub async fn count_unpublished(pool: &sqlx::PgPool) -> Result<i64, sqlx::Error> {
    let (n,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM event_outbox WHERE published_at IS NULL")
            .fetch_one(pool)
            .await?;
    Ok(n)
}

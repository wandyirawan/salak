//! Konsumen event procurement: `rumman.procurement.goods_received` → movement
//! `in` (tiket #11).
//!
//! Transport: NATS JetStream, stream `RUMMAN_PROCUREMENT` (milik jambu),
//! durable consumer `salak-goods-received`. Pengiriman at-least-once, jadi
//! idempotency ada di `domain::goods_receipt::apply` (dedupe `event_id`).
//!
//! Kebijakan error:
//! - payload/dokumen tidak sah → `consumer_dead_letter` + ACK (tidak
//!   menghalangi antrean, tapi tidak hilang diam-diam);
//! - error DB sementara → TIDAK di-ACK; JetStream mengirim ulang.

use std::time::Duration;

use futures_util::StreamExt;
use serde::Deserialize;
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::domain::goods_receipt::{
    self, ApplyError, ApplyOutcome, GoodsReceived, GoodsReceivedLine,
};

/// Topik yang dikonsumsi (kontrak belimbing#1).
pub const TOPIC_GOODS_RECEIVED: &str = "rumman.procurement.goods_received";
/// Stream milik jambu.
pub const STREAM: &str = "RUMMAN_PROCUREMENT";
/// Durable consumer — satu per service+topik.
pub const DURABLE: &str = "salak-goods-received";

const RECONNECT_DELAY: Duration = Duration::from_secs(2);

/// Envelope kontrak v0 (bentuk sama dengan producer, `data` bebas).
#[derive(Debug, Deserialize)]
struct IncomingEnvelope<T> {
    event_id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    #[allow(dead_code)]
    occurred_at: OffsetDateTime,
    #[allow(dead_code)]
    producer: String,
    data: T,
}

/// `data` event `goods_received` dari belimbing.
#[derive(Debug, Deserialize)]
struct GoodsReceivedPayload {
    id: Uuid,
    number: String,
    po_number: String,
    #[serde(default)]
    received_by: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    received_at: OffsetDateTime,
    lines: Vec<GoodsReceivedLinePayload>,
}

#[derive(Debug, Deserialize)]
struct GoodsReceivedLinePayload {
    sku: String,
    qty: i64,
    location: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum HandleOutcome {
    Applied {
        movements: usize,
    },
    Duplicate,
    /// Event tidak bisa diterapkan; sudah dicatat di dead letter.
    DeadLettered(String),
}

/// Proses satu payload event. Mengembalikan error hanya untuk kegagalan
/// sementara (DB), supaya pemanggil bisa memilih tidak ACK.
pub async fn handle_goods_received(
    pool: &PgPool,
    payload: &[u8],
) -> Result<HandleOutcome, anyhow::Error> {
    let value: serde_json::Value = match serde_json::from_slice(payload) {
        Ok(v) => v,
        Err(e) => {
            let err = format!("payload bukan JSON: {e}");
            goods_receipt::dead_letter(
                pool,
                None,
                TOPIC_GOODS_RECEIVED,
                &err,
                &serde_json::json!({}),
            )
            .await?;
            return Ok(HandleOutcome::DeadLettered(err));
        }
    };

    let event_id = value
        .get("event_id")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok());

    let envelope: IncomingEnvelope<GoodsReceivedPayload> =
        match serde_json::from_value(value.clone()) {
            Ok(env) => env,
            Err(e) => {
                let err = format!("envelope/payload tidak sesuai kontrak: {e}");
                goods_receipt::dead_letter(pool, event_id, TOPIC_GOODS_RECEIVED, &err, &value)
                    .await?;
                return Ok(HandleOutcome::DeadLettered(err));
            }
        };

    let data = envelope.data;
    let doc = GoodsReceived {
        gr_id: data.id,
        number: data.number,
        po_number: Some(data.po_number),
        received_by: data
            .received_by
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "system:belimbing".to_string()),
        received_at: Some(data.received_at),
        lines: data
            .lines
            .into_iter()
            .map(|l| GoodsReceivedLine {
                sku: l.sku,
                qty: l.qty,
                location: l.location,
            })
            .collect(),
    };

    match goods_receipt::apply(pool, envelope.event_id, TOPIC_GOODS_RECEIVED, &doc).await {
        Ok(ApplyOutcome::Applied { movements }) => Ok(HandleOutcome::Applied { movements }),
        Ok(ApplyOutcome::Duplicate) => Ok(HandleOutcome::Duplicate),
        Err(ApplyError::Invalid(msg)) => {
            goods_receipt::dead_letter(
                pool,
                Some(envelope.event_id),
                TOPIC_GOODS_RECEIVED,
                &msg,
                &value,
            )
            .await?;
            Ok(HandleOutcome::DeadLettered(msg))
        }
        // Error DB = sementara (koneksi, lock). Biarkan JetStream retry.
        Err(ApplyError::Database(e)) => Err(anyhow::Error::new(e)),
    }
}

// ---------------------------------------------------------------- worker

/// Jalankan loop konsumen; reconnect + retry kalau NATS/stream belum siap.
pub async fn run(pool: PgPool, nats_url: String, mut shutdown: tokio::sync::watch::Receiver<bool>) {
    loop {
        if *shutdown.borrow() {
            return;
        }
        match consume(&pool, &nats_url, &mut shutdown).await {
            Ok(()) => {}
            Err(e) => tracing::warn!(error = %e, "konsumen goods_received berhenti, retry"),
        }
        tokio::select! {
            _ = tokio::time::sleep(RECONNECT_DELAY) => {}
            _ = shutdown.changed() => return,
        }
    }
}

async fn consume(
    pool: &PgPool,
    nats_url: &str,
    shutdown: &mut tokio::sync::watch::Receiver<bool>,
) -> anyhow::Result<()> {
    use async_nats::jetstream::consumer::{AckPolicy, PullConsumer, pull::Config};

    let client = async_nats::connect(nats_url).await?;
    let js = async_nats::jetstream::new(client);

    let stream = js.get_stream(STREAM).await?;
    let consumer: PullConsumer = stream
        .get_or_create_consumer(
            DURABLE,
            Config {
                durable_name: Some(DURABLE.to_string()),
                filter_subject: TOPIC_GOODS_RECEIVED.to_string(),
                ack_policy: AckPolicy::Explicit,
                ..Default::default()
            },
        )
        .await?;

    tracing::info!(
        stream = STREAM,
        durable = DURABLE,
        "konsumen goods_received siap"
    );
    let mut messages = consumer.messages().await?;

    loop {
        tokio::select! {
            _ = shutdown.changed() => return Ok(()),
            next = messages.next() => {
                let Some(message) = next else { return Ok(()) };
                let message =
                    message.map_err(|e| anyhow::anyhow!("baca pesan JetStream: {e}"))?;
                match handle_goods_received(pool, &message.payload).await {
                    Ok(outcome) => {
                        tracing::debug!(?outcome, "event goods_received diproses");
                        message
                            .ack()
                            .await
                            .map_err(|e| anyhow::anyhow!("ack JetStream: {e}"))?;
                    }
                    Err(e) => {
                        // Tidak ACK: JetStream kirim ulang setelah ack_wait.
                        tracing::warn!(error = %e, "gagal memproses goods_received, biarkan retry");
                    }
                }
            }
        }
    }
}

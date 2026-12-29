//! Konsumen event katalog: `rumman.catalog.*` → cache `known_skus`
//! (tiket #13).
//!
//! Transport: NATS JetStream, stream `RUMMAN_CATALOG` (milik jambu),
//! durable consumer `salak-catalog`, filter `rumman.catalog.>`. Pengiriman
//! at-least-once, jadi idempotency ada di `domain::catalog` (dedupe
//! `event_id` di `processed_events`, pola GR #11).
//!
//! Kebijakan error sama dengan konsumen GR:
//! - payload tidak sah / topik tidak dikenal → `consumer_dead_letter`
//!   disimpan utuh + ACK (tidak hilang diam-diam, tidak menghalangi antrean);
//! - error DB sementara → TIDAK di-ACK; JetStream mengirim ulang.

use std::time::Duration;

use futures_util::StreamExt;
use serde::Deserialize;
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::domain::catalog::{self, ApplyError, ApplyOutcome, VariantCreated};

pub const TOPIC_PRODUCT_CREATED: &str = "rumman.catalog.product.created";
pub const TOPIC_PRODUCT_UPDATED: &str = "rumman.catalog.product.updated";
pub const TOPIC_PRODUCT_ARCHIVED: &str = "rumman.catalog.product.archived";
pub const TOPIC_VARIANT_CREATED: &str = "rumman.catalog.variant.created";
/// Stream milik jambu.
pub const STREAM: &str = "RUMMAN_CATALOG";
/// Durable consumer — satu per service.
pub const DURABLE: &str = "salak-catalog";
/// Filter durable: semua topik domain katalog.
pub const FILTER_SUBJECT: &str = "rumman.catalog.>";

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

/// `data` event produk. `name` dipakai cache tampilan (tiket #14);
/// field lain (`slug`, `status`, `category_id`) tidak dipakai cache —
/// sengaja tidak dideklarasikan. `name` opsional di salak: producer
/// lengkeng selalu mengirimnya, tapi event lama tanpa nama tidak boleh
/// jadi dead letter hanya karena itu.
#[derive(Debug, Deserialize)]
struct ProductPayload {
    product_id: Uuid,
    #[serde(default)]
    name: Option<String>,
}

/// `data` event `variant.created`. `option_values` jadi label varian
/// (tiket #14); `base_unit_id` milik katalog, tidak dipakai cache salak.
#[derive(Debug, Deserialize)]
struct VariantPayload {
    variant_id: Uuid,
    product_id: Uuid,
    sku: String,
    status: String,
    #[serde(default)]
    option_values: Option<serde_json::Value>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum HandleOutcome {
    Applied,
    Duplicate,
    /// Event tidak bisa diterapkan; sudah dicatat di dead letter.
    DeadLettered(String),
}

/// Proses satu payload event katalog berdasarkan topiknya. Mengembalikan
/// error hanya untuk kegagalan sementara (DB), supaya pemanggil bisa
/// memilih tidak ACK.
pub async fn handle_catalog(
    pool: &PgPool,
    topic: &str,
    payload: &[u8],
) -> Result<HandleOutcome, anyhow::Error> {
    let value: serde_json::Value = match serde_json::from_slice(payload) {
        Ok(v) => v,
        Err(e) => {
            let err = format!("payload bukan JSON: {e}");
            catalog::dead_letter(pool, None, topic, &err, &serde_json::json!({})).await?;
            return Ok(HandleOutcome::DeadLettered(err));
        }
    };

    let event_id = value
        .get("event_id")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok());

    // Topik tak dikenal = tidak sah apa pun isinya: dead letter, jangan skip.
    if !matches!(
        topic,
        TOPIC_PRODUCT_CREATED
            | TOPIC_PRODUCT_UPDATED
            | TOPIC_PRODUCT_ARCHIVED
            | TOPIC_VARIANT_CREATED
    ) {
        let err = format!("topik katalog tidak dikenal: {topic}");
        catalog::dead_letter(pool, event_id, topic, &err, &value).await?;
        return Ok(HandleOutcome::DeadLettered(err));
    }

    let outcome = match topic {
        TOPIC_VARIANT_CREATED => {
            let envelope = parse_envelope::<VariantPayload>(pool, topic, event_id, &value).await?;
            match envelope {
                Ok(env) => {
                    // Label dari `option_values` (tiket #14): bukan
                    // object = payload rusak → dead letter, pola sama
                    // dengan `ApplyError::Invalid` domain.
                    let variant_label = match env.data.option_values.as_ref() {
                        Some(v) => match catalog::variant_label(v) {
                            Ok(label) => label,
                            Err(ApplyError::Invalid(msg)) => {
                                catalog::dead_letter(pool, event_id, topic, &msg, &value).await?;
                                return Ok(HandleOutcome::DeadLettered(msg));
                            }
                            Err(ApplyError::Database(e)) => return Err(anyhow::Error::new(e)),
                        },
                        None => None,
                    };
                    let variant = VariantCreated {
                        variant_id: env.data.variant_id,
                        product_id: env.data.product_id,
                        sku: env.data.sku,
                        status: env.data.status,
                        variant_label,
                    };
                    catalog::apply_variant_created(pool, env.event_id, topic, &variant).await
                }
                Err(outcome) => return Ok(outcome),
            }
        }
        TOPIC_PRODUCT_ARCHIVED => {
            let envelope = parse_envelope::<ProductPayload>(pool, topic, event_id, &value).await?;
            match envelope {
                Ok(env) => {
                    catalog::apply_product_archived(pool, env.event_id, topic, env.data.product_id)
                        .await
                }
                Err(outcome) => return Ok(outcome),
            }
        }
        // product.created / product.updated: simpan nama produk
        // (tiket #14, lihat domain::catalog).
        _ => {
            let envelope = parse_envelope::<ProductPayload>(pool, topic, event_id, &value).await?;
            match envelope {
                Ok(env) => {
                    catalog::apply_product_seen(
                        pool,
                        env.event_id,
                        topic,
                        env.data.product_id,
                        env.data.name.as_deref(),
                    )
                    .await
                }
                Err(outcome) => return Ok(outcome),
            }
        }
    };

    match outcome {
        Ok(ApplyOutcome::Applied) => Ok(HandleOutcome::Applied),
        Ok(ApplyOutcome::Duplicate) => Ok(HandleOutcome::Duplicate),
        Err(ApplyError::Invalid(msg)) => {
            catalog::dead_letter(pool, event_id, topic, &msg, &value).await?;
            Ok(HandleOutcome::DeadLettered(msg))
        }
        // Error DB = sementara (koneksi, lock). Biarkan JetStream retry.
        Err(ApplyError::Database(e)) => Err(anyhow::Error::new(e)),
    }
}

/// Parse envelope. Gagal parse = dead letter dicatat (gagal tulisnya
/// diteruskan sebagai error sementara, supaya pesan tidak di-ACK dan
/// JetStream mengirim ulang); sukses catat = `Err(DeadLettered(..))`
/// untuk dipinjam pemanggil sebagai outcome.
async fn parse_envelope<T: serde::de::DeserializeOwned>(
    pool: &PgPool,
    topic: &str,
    event_id: Option<Uuid>,
    value: &serde_json::Value,
) -> anyhow::Result<Result<IncomingEnvelope<T>, HandleOutcome>> {
    match serde_json::from_value(value.clone()) {
        Ok(env) => Ok(Ok(env)),
        Err(e) => {
            let err = format!("envelope/payload tidak sesuai kontrak: {e}");
            catalog::dead_letter(pool, event_id, topic, &err, value).await?;
            Ok(Err(HandleOutcome::DeadLettered(err)))
        }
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
            Err(e) => tracing::warn!(error = %e, "konsumen katalog berhenti, retry"),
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
                filter_subject: FILTER_SUBJECT.to_string(),
                ack_policy: AckPolicy::Explicit,
                ..Default::default()
            },
        )
        .await?;

    tracing::info!(stream = STREAM, durable = DURABLE, "konsumen katalog siap");
    let mut messages = consumer.messages().await?;

    loop {
        tokio::select! {
            _ = shutdown.changed() => return Ok(()),
            next = messages.next() => {
                let Some(message) = next else { return Ok(()) };
                let message =
                    message.map_err(|e| anyhow::anyhow!("baca pesan JetStream: {e}"))?;
                let topic = message.subject.to_string();
                match handle_catalog(pool, &topic, &message.payload).await {
                    Ok(outcome) => {
                        tracing::debug!(?outcome, topic = %topic, "event katalog diproses");
                        message
                            .ack()
                            .await
                            .map_err(|e| anyhow::anyhow!("ack JetStream: {e}"))?;
                    }
                    Err(e) => {
                        // Tidak ACK: JetStream kirim ulang setelah ack_wait.
                        tracing::warn!(error = %e, topic = %topic, "gagal memproses katalog, biarkan retry");
                    }
                }
            }
        }
    }
}

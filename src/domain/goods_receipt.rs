//! Use-case penerimaan barang dari event `rumman.procurement.goods_received`.
//!
//! Salak tidak menyimpan PO dan tidak memvalidasi sisa PO — itu milik
//! belimbing. Tugas salak: menerjemahkan dokumen GR menjadi movement `in`
//! yang idempotent, dengan identitas dokumen (`reference_type` +
//! `reference_id`) supaya bisa dilacak.
//!
//! Semua baris satu GR diterapkan dalam SATU transaksi bersama baris
//! `processed_events`: commit = seluruh GR masuk (atau tidak sama sekali).

use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::db::movement::{self, Direction, NewMovement};
use crate::domain::stock::normalize_sku;

/// Satu baris penerimaan.
#[derive(Debug, Clone)]
pub struct GoodsReceivedLine {
    pub sku: String,
    pub qty: i64,
    /// Lokasi tujuan; kalau kosong, pemanggil wajib mengisi dari PO.
    pub location: String,
}

/// Dokumen GR yang sudah dinormalisasi.
#[derive(Debug, Clone)]
pub struct GoodsReceived {
    /// Id dokumen GR di belimbing — jadi `reference_id` movement.
    pub gr_id: Uuid,
    /// Nomor dokumen manusia (mis. `GR-20261207-AB12CD`).
    pub number: String,
    /// Nomor PO rujukan (opsional, untuk jejak).
    pub po_number: Option<String>,
    /// Aktor penerima (klaim `sub` atau `system:belimbing`).
    pub received_by: String,
    /// Waktu penerimaan dari dokumen; `None` = now() DB.
    pub received_at: Option<OffsetDateTime>,
    pub lines: Vec<GoodsReceivedLine>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// Baru diterapkan; jumlah movement yang dibuat.
    Applied { movements: usize },
    /// `event_id` sudah pernah diproses — tidak ada yang ditulis.
    Duplicate,
}

#[derive(Debug)]
pub enum ApplyError {
    /// Payload/dokumen tidak sah (sku, qty, lokasi, aktor kosong).
    Invalid(String),
    Database(sqlx::Error),
}

impl std::fmt::Display for ApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(msg) => write!(f, "dokumen GR tidak valid: {msg}"),
            Self::Database(e) => write!(f, "db: {e}"),
        }
    }
}

impl std::error::Error for ApplyError {}

impl From<sqlx::Error> for ApplyError {
    fn from(e: sqlx::Error) -> Self {
        Self::Database(e)
    }
}

/// Terapkan satu dokumen GR. Idempotent per `event_id`.
pub async fn apply(
    pool: &PgPool,
    event_id: Uuid,
    topic: &str,
    doc: &GoodsReceived,
) -> Result<ApplyOutcome, ApplyError> {
    if doc.lines.is_empty() {
        return Err(ApplyError::Invalid("GR tanpa baris".into()));
    }
    let who = doc.received_by.trim();
    if who.is_empty() {
        return Err(ApplyError::Invalid("received_by kosong".into()));
    }
    let number = doc.number.trim();
    if number.is_empty() {
        return Err(ApplyError::Invalid("nomor GR kosong".into()));
    }
    if doc.gr_id.is_nil() {
        return Err(ApplyError::Invalid("id GR kosong".into()));
    }

    // Validasi seluruh baris SEBELUM menulis apa pun.
    let mut prepared = Vec::with_capacity(doc.lines.len());
    for (index, line) in doc.lines.iter().enumerate() {
        let sku = normalize_sku(&line.sku)
            .map_err(|e| ApplyError::Invalid(format!("baris {index}: {e}")))?;
        if line.qty <= 0 {
            return Err(ApplyError::Invalid(format!(
                "baris {index}: qty harus > 0 (dapat {})",
                line.qty
            )));
        }
        let location = line.location.trim();
        if location.is_empty() {
            return Err(ApplyError::Invalid(format!(
                "baris {index}: lokasi tujuan kosong"
            )));
        }
        prepared.push((sku, line.qty, location.to_string()));
    }

    let mut tx = pool.begin().await?;

    // Dedupe: event yang sama hanya diproses sekali. ON CONFLICT + RETURNING
    // memastikan keputusan ini atomik dengan penulisan movement di bawah.
    let inserted = sqlx::query_scalar!(
        r#"
        INSERT INTO processed_events (event_id, topic)
        VALUES ($1, $2)
        ON CONFLICT (event_id) DO NOTHING
        RETURNING event_id
        "#,
        event_id,
        topic,
    )
    .fetch_optional(&mut *tx)
    .await?;

    if inserted.is_none() {
        tx.commit().await?;
        return Ok(ApplyOutcome::Duplicate);
    }

    let reference_id = doc.gr_id.to_string();
    let mut movements = 0usize;
    for (sku, qty, location) in prepared {
        let id = movement::insert(
            &mut *tx,
            &NewMovement {
                direction: Direction::In,
                sku,
                location_from: None,
                location_to: Some(location),
                qty,
                reference: Some(number.to_string()),
                reason: Some("goods_receipt".to_string()),
                who: who.to_string(),
                reference_type: Some("goods_receipt".to_string()),
                reference_id: Some(reference_id.clone()),
                occurred_at: doc.received_at,
            },
        )
        .await?;

        // Event stock.changed untuk tiap movement (pola tiket #8): dibaca
        // balik dalam tx yang sama supaya occurred_at = baris nyata.
        let mv = movement::by_id(&mut *tx, id)
            .await?
            .ok_or(sqlx::Error::RowNotFound)?;
        crate::events::enqueue_stock_changed(&mut *tx, &mv).await?;
        movements += 1;
    }

    tx.commit().await?;
    Ok(ApplyOutcome::Applied { movements })
}

/// Catat event yang gagal diterapkan (payload rusak / dokumen tidak sah)
/// supaya tidak hilang dan bisa di-replay setelah diperbaiki.
pub async fn dead_letter(
    pool: &PgPool,
    event_id: Option<Uuid>,
    topic: &str,
    error: &str,
    payload: &serde_json::Value,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        INSERT INTO consumer_dead_letter (event_id, topic, error, payload)
        VALUES ($1, $2, $3, $4)
        "#,
        event_id,
        topic,
        error,
        payload,
    )
    .execute(pool)
    .await?;
    Ok(())
}

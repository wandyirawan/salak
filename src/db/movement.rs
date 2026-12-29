//! Query tabel `movement` — satu-satunya pintu masuk perubahan stock.
//! Trigger Postgres (migrations/0002) yang menerapkan kaki in/out/transfer
//! ke tabel `stock`; modul ini hanya menyisipkan baris dan membaca log.

use sqlx::PgExecutor;
use uuid::Uuid;

/// Arah mutasi. Dipetakan ke enum Postgres `movement_direction`
/// (migrations/0001) lewat `sqlx::Type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type, serde::Serialize)]
#[sqlx(type_name = "movement_direction", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    In,
    Out,
    Transfer,
    Adjust,
    Return,
}

impl Direction {
    /// Nama enum persis seperti di Postgres — dipakai api/ untuk JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::In => "in",
            Self::Out => "out",
            Self::Transfer => "transfer",
            Self::Adjust => "adjust",
            Self::Return => "return",
        }
    }
}

/// Satu baris movement siap disisipkan.
#[derive(Debug, Clone)]
pub struct NewMovement {
    pub direction: Direction,
    pub sku: String,
    /// Sisi asal (out/transfer); NULL untuk in/adjust/return.
    pub location_from: Option<String>,
    /// Sisi tujuan (in/adjust/return/transfer); NULL untuk out.
    pub location_to: Option<String>,
    pub qty: i64,
    /// PO/SO id, nomor dokumen, dsb — boleh kosong.
    pub reference: Option<String>,
    pub reason: Option<String>,
    /// User sub IAM atau aktor sistem; wajib.
    pub who: String,
    /// Jenis dokumen sumber (mis. `goods_receipt`); NULL untuk input manual.
    pub reference_type: Option<String>,
    /// Id dokumen sumber (mis. id GR di belimbing).
    pub reference_id: Option<String>,
    /// Waktu kejadian dari dokumen; `None` = now() DB.
    pub occurred_at: Option<time::OffsetDateTime>,
}

/// Satu baris riwayat movement. Serialize dipakai api (#6) untuk respons
/// JSON — direction lowercase, `occurred_at` RFC3339 string.
/// `product_name`/`variant_label` (tiket #14) dari LEFT JOIN cache
/// `known_skus` pada query baca — NULL bila SKU tidak dikenal katalog.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Movement {
    pub id: Uuid,
    pub direction: Direction,
    pub sku: String,
    pub location_from: Option<String>,
    pub location_to: Option<String>,
    pub qty: i64,
    pub reference: Option<String>,
    pub reason: Option<String>,
    pub who: String,
    /// RFC3339 saat diserialisasi (api #6) — bukan tuple time default.
    #[serde(with = "time::serde::rfc3339")]
    pub occurred_at: time::OffsetDateTime,
    pub product_name: Option<String>,
    pub variant_label: Option<String>,
}

/// Sisipkan satu movement. Trigger DB langsung menerapkannya ke stock di
/// statement yang sama — kalau kaki ditolak (stok kurang, dll.) insert ini
/// ikut gagal dan tidak ada kenaikan parsial.
pub async fn insert(exec: impl PgExecutor<'_>, m: &NewMovement) -> Result<Uuid, sqlx::Error> {
    let row = sqlx::query!(
        r#"
        INSERT INTO movement (direction, sku, location_from, location_to, qty, reference, reason, who,
                              reference_type, reference_id, occurred_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, COALESCE($11, now()))
        RETURNING id
        "#,
        m.direction as Direction,
        m.sku,
        m.location_from,
        m.location_to,
        m.qty,
        m.reference,
        m.reason,
        m.who,
        m.reference_type,
        m.reference_id,
        m.occurred_at,
    )
    .fetch_one(exec)
    .await?;
    Ok(row.id)
}

/// Riwayat movement satu sku, terbaru dulu. `limit` membantu api/ (#6)
/// halaman; pakai angka wajar (mis. 50–200).
pub async fn history(
    exec: impl PgExecutor<'_>,
    sku: &str,
    limit: i64,
) -> Result<Vec<Movement>, sqlx::Error> {
    sqlx::query_as!(
        Movement,
        r#"
        SELECT m.id, m.direction AS "direction: Direction", m.sku, m.location_from, m.location_to,
               m.qty, m.reference, m.reason, m.who, m.occurred_at,
               ks.product_name, ks.variant_label
        FROM movement m
        LEFT JOIN known_skus ks ON ks.sku = m.sku
        WHERE m.sku = $1
        ORDER BY m.occurred_at DESC, m.id DESC
        LIMIT $2
        "#,
        sku,
        limit,
    )
    .fetch_all(exec)
    .await
}

/// Riwayat movement semua sku — feed `/inventory/transactions` di api/ (#6).
/// Terbaru dulu; `sku` opsional untuk filter satu sku.
pub async fn list(
    exec: impl PgExecutor<'_>,
    sku: Option<&str>,
    limit: i64,
) -> Result<Vec<Movement>, sqlx::Error> {
    sqlx::query_as!(
        Movement,
        r#"
        SELECT m.id, m.direction AS "direction: Direction", m.sku, m.location_from, m.location_to,
               m.qty, m.reference, m.reason, m.who, m.occurred_at,
               ks.product_name, ks.variant_label
        FROM movement m
        LEFT JOIN known_skus ks ON ks.sku = m.sku
        WHERE ($1::text IS NULL OR m.sku = $1)
        ORDER BY m.occurred_at DESC, m.id DESC
        LIMIT $2
        "#,
        sku,
        limit,
    )
    .fetch_all(exec)
    .await
}

/// Satu movement berdasar id — untuk respons route mutasi (tiket #6).
pub async fn by_id(exec: impl PgExecutor<'_>, id: Uuid) -> Result<Option<Movement>, sqlx::Error> {
    sqlx::query_as!(
        Movement,
        r#"
        SELECT m.id, m.direction AS "direction: Direction", m.sku, m.location_from, m.location_to,
               m.qty, m.reference, m.reason, m.who, m.occurred_at,
               ks.product_name, ks.variant_label
        FROM movement m
        LEFT JOIN known_skus ks ON ks.sku = m.sku
        WHERE m.id = $1
        "#,
        id,
    )
    .fetch_optional(exec)
    .await
}

/// Semua movement untuk satu dokumen referensi (PO/SO), lama → baru.
pub async fn by_reference(
    exec: impl PgExecutor<'_>,
    reference: &str,
) -> Result<Vec<Movement>, sqlx::Error> {
    sqlx::query_as!(
        Movement,
        r#"
        SELECT m.id, m.direction AS "direction: Direction", m.sku, m.location_from, m.location_to,
               m.qty, m.reference, m.reason, m.who, m.occurred_at,
               ks.product_name, ks.variant_label
        FROM movement m
        LEFT JOIN known_skus ks ON ks.sku = m.sku
        WHERE m.reference = $1
        ORDER BY m.occurred_at ASC, m.id ASC
        "#,
        reference,
    )
    .fetch_all(exec)
    .await
}

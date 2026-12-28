//! Use-case cache SKU katalog dari event `rumman.catalog.*` (tiket #13).
//!
//! Salak hanya menyimpan daftar SKU yang diberitahukan lengkeng
//! (`known_skus`) — master produk tetap milik katalog. Cache ini tidak
//! pernah menolak movement: SKU asing hanya diperingatkan (keputusan
//! terkunci, lihat [`warn_if_unknown`]).
//!
//! Pilihan cakupan cache:
//! - `variant.created` → upsert satu baris `known_skus` (satu-satunya
//!   event yang membawa SKU).
//! - `product.archived` → semua SKU produk itu ditandai `archived`.
//! - `product.created` / `product.updated` → hanya dicatat dedupe-nya di
//!   `processed_events`, tanpa baris cache: payload produk tidak membawa
//!   SKU, dan "produk dikenal" tanpa SKU tidak bisa dipakai cek movement.
//!   SKU-nya menyusul lewat `variant.created` masing-masing.

use sqlx::PgPool;
use uuid::Uuid;

use crate::db::known_sku;
use crate::domain::stock::normalize_sku;

/// Varian katalog yang sudah dinormalisasi dari `variant.created`.
#[derive(Debug, Clone)]
pub struct VariantCreated {
    pub variant_id: Uuid,
    pub product_id: Uuid,
    pub sku: String,
    pub status: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ApplyOutcome {
    Applied,
    /// `event_id` sudah pernah diproses — tidak ada yang ditulis.
    Duplicate,
}

#[derive(Debug)]
pub enum ApplyError {
    /// Payload tidak sah (sku buruk, id kosong, status kosong).
    Invalid(String),
    Database(sqlx::Error),
}

impl std::fmt::Display for ApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(msg) => write!(f, "event katalog tidak valid: {msg}"),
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

/// Klaim `event_id` di `processed_events` dalam tx pemanggil — pola sama
/// dengan GR (#11). `true` = baru, `false` = duplikat.
async fn claim(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    event_id: Uuid,
    topic: &str,
) -> Result<bool, ApplyError> {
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
    .fetch_optional(&mut **tx)
    .await?;
    Ok(inserted.is_some())
}

fn ensure_id(id: Uuid, label: &str) -> Result<(), ApplyError> {
    if id.is_nil() {
        return Err(ApplyError::Invalid(format!("{label} kosong")));
    }
    Ok(())
}

/// `variant.created` → upsert cache. Idempotent per `event_id`.
pub async fn apply_variant_created(
    pool: &PgPool,
    event_id: Uuid,
    topic: &str,
    variant: &VariantCreated,
) -> Result<ApplyOutcome, ApplyError> {
    ensure_id(variant.variant_id, "variant_id")?;
    ensure_id(variant.product_id, "product_id")?;
    let sku =
        normalize_sku(&variant.sku).map_err(|e| ApplyError::Invalid(format!("sku varian: {e}")))?;
    let status = variant.status.trim();
    if status.is_empty() {
        return Err(ApplyError::Invalid("status varian kosong".into()));
    }

    let mut tx = pool.begin().await?;
    if !claim(&mut tx, event_id, topic).await? {
        tx.commit().await?;
        return Ok(ApplyOutcome::Duplicate);
    }
    known_sku::upsert(
        &mut *tx,
        &sku,
        variant.product_id,
        variant.variant_id,
        status,
    )
    .await?;
    tx.commit().await?;
    Ok(ApplyOutcome::Applied)
}

/// `product.archived` → semua SKU produk itu di-cache sebagai `archived`.
/// Produk yang belum punya SKU di cache tetap sukses (0 baris) — event-nya
/// sah, cache-nya saja yang belum terisi.
pub async fn apply_product_archived(
    pool: &PgPool,
    event_id: Uuid,
    topic: &str,
    product_id: Uuid,
) -> Result<ApplyOutcome, ApplyError> {
    ensure_id(product_id, "product_id")?;

    let mut tx = pool.begin().await?;
    if !claim(&mut tx, event_id, topic).await? {
        tx.commit().await?;
        return Ok(ApplyOutcome::Duplicate);
    }
    known_sku::mark_product_archived(&mut *tx, product_id).await?;
    tx.commit().await?;
    Ok(ApplyOutcome::Applied)
}

/// `product.created` / `product.updated` → dedupe saja, tanpa baris cache
/// (alasan di doc modul). Tetap dicatat supaya event yang sama tidak
/// diproses dua kali dan payload rusak terlihat di validasi id.
pub async fn apply_product_seen(
    pool: &PgPool,
    event_id: Uuid,
    topic: &str,
    product_id: Uuid,
) -> Result<ApplyOutcome, ApplyError> {
    ensure_id(product_id, "product_id")?;

    let mut tx = pool.begin().await?;
    if !claim(&mut tx, event_id, topic).await? {
        tx.commit().await?;
        return Ok(ApplyOutcome::Duplicate);
    }
    tx.commit().await?;
    Ok(ApplyOutcome::Applied)
}

/// Peringatan SKU asing — WARNING ONLY, tidak pernah menggagalkan movement.
///
/// - cache kosong (salak standalone tanpa lengkeng) → diam, tidak ada spam;
/// - SKU tidak ada di cache → warn;
/// - SKU ada tapi `archived` → warn;
/// - error lookup DB → debug saja, movement tetap jalan.
pub async fn warn_if_unknown(pool: &PgPool, sku: &str) {
    match known_sku::is_empty(pool).await {
        Ok(true) => return,
        Ok(false) => {}
        Err(e) => {
            tracing::debug!(error = %e, sku, "cek known_skus gagal, movement lanjut tanpa peringatan");
            return;
        }
    }
    match known_sku::status(pool, sku).await {
        Ok(None) => {
            tracing::warn!(sku, "sku tidak dikenal katalog (tidak ada di known_skus)");
        }
        Ok(Some(status)) if status == "archived" => {
            tracing::warn!(
                sku,
                "sku sudah diarsipkan katalog (known_skus status archived)"
            );
        }
        Ok(Some(_)) => {}
        Err(e) => {
            tracing::debug!(error = %e, sku, "cek known_skus gagal, movement lanjut tanpa peringatan");
        }
    }
}

/// Catat event yang gagal diterapkan (payload rusak / tidak dikenal),
/// pola sama dengan dead letter GR (#11): disimpan utuh, tidak di-skip.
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

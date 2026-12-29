//! Use-case cache SKU katalog dari event `rumman.catalog.*` (tiket #13;
//! tampilan manusiawi tiket #14).
//!
//! Salak hanya menyimpan daftar SKU yang diberitahukan lengkeng
//! (`known_skus`) — master produk tetap milik katalog. Cache ini tidak
//! pernah menolak movement: SKU asing hanya diperingatkan (keputusan
//! terkunci, lihat [`warn_if_unknown`]).
//!
//! Pilihan cakupan cache:
//! - `variant.created` → upsert satu baris `known_skus` (satu-satunya
//!   event yang membawa SKU) + label varian dari `option_values` dan
//!   nama produk dari staging (payload varian tidak membawa nama).
//! - `product.archived` → semua SKU produk itu ditandai `archived`.
//! - `product.created` / `product.updated` → simpan nama produk ke
//!   staging `known_products` dan salin ke baris `known_skus` yang
//!   sudah ada (tiket #14). Tanpa SKU tetap tidak menulis `known_skus`:
//!   "produk dikenal" tanpa SKU tidak bisa dipakai cek movement —
//!   SKU-nya menyusul lewat `variant.created`, yang membaca staging.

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
    /// Label manusiawi dari `option_values` (tiket #14); `None` bila
    /// varian tidak punya opsi.
    pub variant_label: Option<String>,
}

/// Label varian ringkas dari `option_values` (tiket #14): pasangan
/// `kunci: nilai` terurut kunci, digabung ` · ` — mis.
/// `{"warna": "merah", "ukuran": "L"}` → `"ukuran: L · warna: merah"`.
/// Object kosong = `None`. Bukan object = `Invalid` (lengkeng menjamin
/// object; nilai di luar itu payload rusak → dead letter di konsumen).
pub fn variant_label(option_values: &serde_json::Value) -> Result<Option<String>, ApplyError> {
    let Some(obj) = option_values.as_object() else {
        return Err(ApplyError::Invalid(
            "option_values varian harus JSON object".into(),
        ));
    };
    if obj.is_empty() {
        return Ok(None);
    }
    let mut pairs: Vec<(&String, String)> = obj
        .iter()
        .map(|(k, v)| {
            let rendered = match v {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            (k, rendered)
        })
        .collect();
    pairs.sort_by(|a, b| a.0.cmp(b.0));
    let label = pairs
        .into_iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect::<Vec<_>>()
        .join(" · ");
    Ok(Some(label))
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
    // Nama produk dari staging (tiket #14): `product.created` bisa
    // datang sebelum varian pertama; tanpa staging nama itu hilang.
    let product_name = known_sku::staged_product_name(&mut *tx, variant.product_id).await?;
    known_sku::upsert(
        &mut *tx,
        &sku,
        variant.product_id,
        variant.variant_id,
        status,
        product_name.as_deref(),
        variant.variant_label.as_deref(),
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

/// `product.created` / `product.updated` → simpan nama produk
/// (tiket #14): staging `known_products` selalu, baris `known_skus`
/// produk itu bila sudah ada. Nama kosong/hilang diabaikan (nama lama
/// tidak ditimpa null) — dedupe tetap dicatat seperti sebelumnya.
/// Bukan `product.archived`: arsip hanya mengubah status, nama dibiarkan.
pub async fn apply_product_seen(
    pool: &PgPool,
    event_id: Uuid,
    topic: &str,
    product_id: Uuid,
    product_name: Option<&str>,
) -> Result<ApplyOutcome, ApplyError> {
    ensure_id(product_id, "product_id")?;
    let name = product_name.map(str::trim).filter(|n| !n.is_empty());

    let mut tx = pool.begin().await?;
    if !claim(&mut tx, event_id, topic).await? {
        tx.commit().await?;
        return Ok(ApplyOutcome::Duplicate);
    }
    if let Some(name) = name {
        known_sku::set_product_name(&mut *tx, product_id, name).await?;
    }
    tx.commit().await?;
    Ok(ApplyOutcome::Applied)
}

/// Tipe baca dari db — dipakai api/ lewat re-export ini (api → domain,
/// bukan api → db, lihat AGENTS.md §3).
pub use crate::db::known_sku::KnownSku;

/// Daftar SKU dikenal yang masih aktif — kandidat sheet opname &
/// autocomplete UI (tiket #14). Produk `archived` tidak muncul.
/// `limit`/`offset` dibatasi pemanggil.
pub async fn list_known_skus(
    pool: &PgPool,
    limit: i64,
    offset: i64,
) -> Result<Vec<KnownSku>, sqlx::Error> {
    known_sku::list_active(pool, limit, offset).await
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn label_dari_option_values_terurut_kunci() {
        let label = variant_label(&json!({"warna": "merah", "ukuran": "L"}))
            .unwrap()
            .unwrap();
        assert_eq!(label, "ukuran: L · warna: merah");
    }

    #[test]
    fn label_object_kosong_tanpa_label() {
        assert_eq!(variant_label(&json!({})).unwrap(), None);
    }

    #[test]
    fn label_bukan_object_ditolak() {
        assert!(variant_label(&json!(["merah"])).is_err());
        assert!(variant_label(&json!("merah")).is_err());
    }

    #[test]
    fn label_nilai_non_string_dirender_json() {
        let label = variant_label(&json!({"stok": 3})).unwrap().unwrap();
        assert_eq!(label, "stok: 3");
    }
}

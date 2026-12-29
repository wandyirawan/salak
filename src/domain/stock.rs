//! Use-case perubahan stok. Setiap fungsi menyisipkan SATU baris movement
//! di dalam transaksi; trigger Postgres (migrations/0002) menerapkan kaki
//! ke stock. Karena itu: tidak ada jalur perubahan stock yang melewati
//! movement, dan transfer benar-benar atomik (satu statement, satu tx).
//!
//! Nggak ada field produk di sini — master produk milik katalog (#2 salak).
//! Route API menyusul di tiket #6.

use sqlx::PgPool;
use uuid::Uuid;

use crate::db::movement::{self, NewMovement};

/// Error domain stok. kode SQLSTATE `SL00x` berasal dari trigger DB
/// (migrations/0002) — domain menerjemahkannya jadi kasus bisnis.
#[derive(Debug)]
pub enum DomainError {
    /// qty <= 0 ditolak sebelum menyentuh DB.
    QtyMustBePositive,
    /// SKU bukan slug lowercase `[a-z0-9]` yang valid.
    InvalidSku(String),
    /// Transfer ke lokasi yang sama tidak ada artinya di buku kas.
    SameLocation,
    /// Stok kurang di lokasi asal (trigger SL001; sudah diverifikasi DB).
    InsufficientStock {
        sku: String,
        location: String,
        requested: i64,
    },
    /// Delta adjust nol tidak punya makna di buku kas (tiket #15).
    DeltaMustBeNonZero,
    /// Delta di luar rentang `i64` magnitudonya (hanya `i64::MIN`).
    DeltaOutOfRange,
    /// Error DB lain diteruskan apa adanya.
    Database(sqlx::Error),
}

impl std::fmt::Display for DomainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::QtyMustBePositive => write!(f, "qty harus > 0"),
            Self::InvalidSku(s) => write!(f, "sku bukan slug lowercase valid: {s:?}"),
            Self::SameLocation => write!(f, "lokasi asal dan tujuan transfer sama"),
            Self::InsufficientStock {
                sku,
                location,
                requested,
            } => {
                write!(f, "stok tidak cukup: {sku} di {location} minta {requested}")
            }
            Self::DeltaMustBeNonZero => write!(f, "delta adjust tidak boleh nol"),
            Self::DeltaOutOfRange => write!(f, "delta adjust di luar rentang i64"),
            Self::Database(e) => write!(f, "db: {e}"),
        }
    }
}

impl std::error::Error for DomainError {}

impl From<sqlx::Error> for DomainError {
    fn from(e: sqlx::Error) -> Self {
        Self::Database(e)
    }
}

/// Normalisasi + validasi sku: trim, lowercase, slug `[a-z0-9]` dengan
/// pemisah `-` tunggal. CHECK tabel DB menegakkan yang sama — domain
/// hanya menolak lebih dulu supaya errornya enak dibaca. `pub` juga untuk
/// api/ (#6): route baca `/inventory` menormalkan query sku yang sama.
pub fn normalize_sku(sku: &str) -> Result<String, DomainError> {
    let sku = sku.trim().to_lowercase();
    let sah = !sku.is_empty()
        && !sku.starts_with('-')
        && !sku.ends_with('-')
        && sku
            .split('-')
            .all(|segmen| !segmen.is_empty() && segmen.bytes().all(|b| b.is_ascii_alphanumeric()));
    if sah {
        Ok(sku)
    } else {
        Err(DomainError::InvalidSku(sku.trim().to_string()))
    }
}

fn ensure_qty(qty: i64) -> Result<(), DomainError> {
    if qty > 0 {
        Ok(())
    } else {
        Err(DomainError::QtyMustBePositive)
    }
}

/// Terjemahkan error insert movement: SL001 (stok kurang dari trigger) jadi
/// kasus bisnis; sisanya diteruskan.
fn classify(err: sqlx::Error, sku: &str, location_from: &str, qty: i64) -> DomainError {
    if err
        .as_database_error()
        .is_some_and(|db| db.code().is_some_and(|c| c == "SL001"))
    {
        return DomainError::InsufficientStock {
            sku: sku.to_string(),
            location: location_from.to_string(),
            requested: qty,
        };
    }
    DomainError::Database(err)
}

/// Sisipkan satu movement di transaksinya sendiri (pola "movement insert
/// (transactional)"). Gagal = tx rollback, stock tak tersentuh.
///
/// Event emission (tiket #8): baris outbox ditulis DI TRANSAKSI YANG SAMA
/// dengan movement — commit berarti event dijamin ada di outbox; rollback
/// berarti tidak ada movement dan tidak ada event. Worker
/// (src/events.rs) yang menerbitkannya ke NATS belakangan.
async fn record(pool: &PgPool, m: &NewMovement) -> Result<Uuid, DomainError> {
    // Peringatan SKU asing hanya (tiket #13): cache known_skus diisi
    // konsumen katalog; kosong = standalone tanpa peringatan. Tidak
    // pernah menggagalkan movement — ceknya best-effort di katalog.
    crate::domain::catalog::warn_if_unknown(pool, &m.sku).await;
    let mut tx = pool.begin().await?;
    let id = record_in_tx(&mut tx, m).await?;
    tx.commit().await?;
    Ok(id)
}

/// Sisipkan movement + outbox-nya di dalam tx pemanggil (tanpa commit —
/// urusan pemanggil). Dipakai [`record`] untuk satu movement dan
/// `domain::opname` untuk banyak movement dalam SATU tx (tiket #16).
pub(crate) async fn record_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    m: &NewMovement,
) -> Result<Uuid, DomainError> {
    let id = movement::insert(&mut **tx, m)
        .await
        .map_err(|e| classify(e, &m.sku, m.location_from.as_deref().unwrap_or(""), m.qty))?;
    // Baca balik dalam tx yang sama supaya envelope memakai baris nyata
    // (occurred_at default DB, bukan tebakan aplikasi).
    let mv = movement::by_id(&mut **tx, id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    crate::events::enqueue_stock_changed(&mut **tx, &mv).await?;
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
async fn record_movement(
    pool: &PgPool,
    direction: Direction,
    sku: &str,
    location_from: Option<String>,
    location_to: Option<String>,
    qty: i64,
    who: &str,
    reference: Option<&str>,
    reason: Option<&str>,
) -> Result<Uuid, DomainError> {
    let sku = normalize_sku(sku)?;
    ensure_qty(qty)?;
    record(
        pool,
        &NewMovement {
            direction,
            sku,
            location_from,
            location_to,
            qty,
            reference: reference.map(str::to_string),
            reason: reason.map(str::to_string),
            who: who.trim().to_string(),
            reference_type: None,
            reference_id: None,
            occurred_at: None,
        },
    )
    .await
}

/// Terima barang: `in` — stok naik di `location_to`.
#[allow(clippy::too_many_arguments)]
pub async fn stock_in(
    pool: &PgPool,
    sku: &str,
    location_to: &str,
    qty: i64,
    who: &str,
    reference: Option<&str>,
    reason: Option<&str>,
) -> Result<Uuid, DomainError> {
    record_movement(
        pool,
        Direction::In,
        sku,
        None,
        Some(location_to.to_string()),
        qty,
        who,
        reference,
        reason,
    )
    .await
}

/// Barang kembali dari pembeli/pelanggan: `return` — stok naik di `location_to`.
#[allow(clippy::too_many_arguments)]
pub async fn stock_return(
    pool: &PgPool,
    sku: &str,
    location_to: &str,
    qty: i64,
    who: &str,
    reference: Option<&str>,
    reason: Option<&str>,
) -> Result<Uuid, DomainError> {
    record_movement(
        pool,
        Direction::Return,
        sku,
        None,
        Some(location_to.to_string()),
        qty,
        who,
        reference,
        reason,
    )
    .await
}

/// Koreksi stok naik (mis. hasil opname lebih dari catatan): `adjust`.
/// Koreksi turun = `stock_out` dengan reason opname — qty selalu > 0.
#[allow(clippy::too_many_arguments)]
pub async fn adjust(
    pool: &PgPool,
    sku: &str,
    location: &str,
    qty: i64,
    who: &str,
    reference: Option<&str>,
    reason: Option<&str>,
) -> Result<Uuid, DomainError> {
    record_movement(
        pool,
        Direction::Adjust,
        sku,
        None,
        Some(location.to_string()),
        qty,
        who,
        reference,
        reason,
    )
    .await
}

/// Koreksi stok bertanda (tiket #15, route `POST /stock-adjust`): delta
/// positif → movement `adjust`; delta negatif → movement `out` dengan
/// magnitude sama dan reason opname (notes pemanggil bila diisi,
/// selain itu persis `"opname"`). Qty per movement selalu > 0.
/// Delta 0 ditolak sebelum menyentuh DB; stok kurang ditolak trigger
/// (SL001) seperti `stock_out`. Satu movement = satu tx + outbox,
/// pola [`record`]; SKU asing tetap warning-only (#13).
#[allow(clippy::too_many_arguments)]
pub async fn stock_adjust(
    pool: &PgPool,
    sku: &str,
    location: &str,
    delta: i64,
    who: &str,
    reference: Option<&str>,
    reason: Option<&str>,
) -> Result<Uuid, DomainError> {
    if delta == 0 {
        return Err(DomainError::DeltaMustBeNonZero);
    }
    if delta < 0 {
        let magnitude = delta.checked_neg().ok_or(DomainError::DeltaOutOfRange)?;
        let effective_reason = match reason {
            Some(r) if !r.trim().is_empty() => Some(r),
            _ => Some("opname"),
        };
        record_movement(
            pool,
            Direction::Out,
            sku,
            Some(location.to_string()),
            None,
            magnitude,
            who,
            reference,
            effective_reason,
        )
        .await
    } else {
        adjust(pool, sku, location, delta, who, reference, reason).await
    }
}

/// Jual/keluar: `out` — stok turun di `location_from`; trigger menolak
/// kalau stok jadi negatif.
#[allow(clippy::too_many_arguments)]
pub async fn stock_out(
    pool: &PgPool,
    sku: &str,
    location_from: &str,
    qty: i64,
    who: &str,
    reference: Option<&str>,
    reason: Option<&str>,
) -> Result<Uuid, DomainError> {
    record_movement(
        pool,
        Direction::Out,
        sku,
        Some(location_from.to_string()),
        None,
        qty,
        who,
        reference,
        reason,
    )
    .await
}

/// Mutasi antar lokasi: `transfer` — satu baris movement, satu transaksi,
/// dua kaki (dari −qty, ke +qty) oleh trigger DB. Ditolak kalau lokasi sama
/// atau stok di asal kurang; tidak ada keadaan di mana satu sisi pindah dan
/// yang lain tidak.
#[allow(clippy::too_many_arguments)]
pub async fn transfer(
    pool: &PgPool,
    sku: &str,
    location_from: &str,
    location_to: &str,
    qty: i64,
    who: &str,
    reference: Option<&str>,
    reason: Option<&str>,
) -> Result<Uuid, DomainError> {
    let sku_normal = normalize_sku(sku)?;
    ensure_qty(qty)?;
    if location_from
        .trim()
        .eq_ignore_ascii_case(location_to.trim())
    {
        return Err(DomainError::SameLocation);
    }
    record(
        pool,
        &NewMovement {
            direction: Direction::Transfer,
            sku: sku_normal,
            location_from: Some(location_from.trim().to_string()),
            location_to: Some(location_to.trim().to_string()),
            qty,
            reference: reference.map(str::to_string),
            reason: reason.map(str::to_string),
            who: who.trim().to_string(),
            reference_type: None,
            reference_id: None,
            occurred_at: None,
        },
    )
    .await
}

/// Tipe baca dari db — dipakai api/ lewat re-export ini (api → domain,
/// bukan api → db, lihat AGENTS.md §3).
pub use crate::db::movement::{Direction, Movement};
pub use crate::db::stock::Stock;

/// Baca sisa stok satu sku, filter lokasi opsional — use-case baca
/// `/inventory` (tiket #6). Tidak ada baris = sku belum pernah bergerak.
pub async fn stock_read(
    pool: &PgPool,
    sku: &str,
    location: Option<&str>,
) -> Result<Vec<Stock>, DomainError> {
    let rows = match location {
        Some(loc) => crate::db::stock::get(pool, sku, loc)
            .await?
            .into_iter()
            .collect(),
        None => crate::db::stock::list_by_sku(pool, sku).await?,
    };
    Ok(rows)
}

/// Baca semua baris stock, filter lokasi opsional — `/inventory` tanpa sku.
pub async fn stock_list(pool: &PgPool, location: Option<&str>) -> Result<Vec<Stock>, DomainError> {
    let rows = match location {
        Some(loc) => crate::db::stock::list_by_location(pool, loc).await?,
        None => crate::db::stock::list_all(pool).await?,
    };
    Ok(rows)
}

/// Riwayat movement, terbaru dulu — `/inventory/transactions` (tiket #6).
/// `sku` opsional untuk filter satu sku; `limit` dibatasi pemanggil.
pub async fn history(
    pool: &PgPool,
    sku: Option<&str>,
    limit: i64,
) -> Result<Vec<Movement>, DomainError> {
    Ok(movement::list(pool, sku, limit).await?)
}

/// Satu movement berdasar id — respons route mutasi (tiket #6).
pub async fn movement_by_id(pool: &PgPool, id: Uuid) -> Result<Option<Movement>, DomainError> {
    Ok(movement::by_id(pool, id).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sku_dinormalisasi_ke_slug_lowercase() {
        assert_eq!(normalize_sku(" Kaos-Polo-01 ").unwrap(), "kaos-polo-01");
        assert!(normalize_sku("kaos merah").is_err());
        assert!(normalize_sku("-pimpinan").is_err());
        assert!(normalize_sku("").is_err());
    }
}

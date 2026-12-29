//! Use-case opname-lite UMKM (tiket #16).
//!
//! Model terkunci: TANPA sesi/draft/approve/freeze. Alurnya dua langkah:
//! 1. `GET /opname-sheet` (lihat [`sheet`]) — semua SKU dikenal katalog
//!    termasuk qty 0 di satu lokasi, untuk dicetak/dihitung fisik.
//! 2. `POST /opname` (lihat [`apply_opname`]) — klien mengirim hitungan
//!    fisik dengan `opname_id` sebagai idempotency key; hanya varians
//!    (fisik − sistem) diterapkan sebagai movement `adjust`/`out`
//!    reason opname dalam SATU transaksi bersama klaim idempotency dan
//!    outbox-nya. Replay `opname_id` sama = sukses tanpa movement
//!    ganda; gagal validasi = rollback utuh, nol movement.
//!
//! Beda dari jalur movement biasa: SKU di luar `known_skus` (atau yang
//! sudah `archived`) di sini BUKAN warning-only — hitungan opname
//! menyebut SKU yang tidak dikenal katalog adalah error per baris
//! (tiket #16), supaya salah ketik SKU tidak diam-diam jadi stock baru.

use sqlx::PgPool;
use uuid::Uuid;

use crate::db::known_sku::{self, OpnameSheetRow};
use crate::db::movement::{Direction, NewMovement};
use crate::db::opname as db_opname;
use crate::db::stock as db_stock;
use crate::domain::stock::{DomainError, normalize_sku, record_in_tx};

/// Panjang maksimum `opname_id` — sama dengan CHECK tabel (0007).
const MAX_OPNAME_ID_LEN: usize = 128;

/// Satu hitungan fisik dari klien: SKU apa adanya (dinormalisasi
/// domain) + qty hasil hitung.
#[derive(Debug, Clone)]
pub struct OpnameCount {
    pub sku: String,
    pub qty_physical: i64,
}

/// Satu baris hasil apply: varians satu SKU dan movement yang tercipta
/// (`None` bila varians nol — tidak ada movement).
#[derive(Debug, Clone)]
pub struct AppliedCount {
    pub sku: String,
    pub qty_system: i64,
    pub qty_physical: i64,
    pub delta: i64,
    pub movement_id: Option<Uuid>,
}

/// Hasil [`apply_opname`].
#[derive(Debug)]
pub enum OpnameOutcome {
    /// Baru diterapkan; `applied` sejajar urutan counts dari klien.
    Applied { applied: Vec<AppliedCount> },
    /// `opname_id` sudah pernah diproses — replay sukses tanpa
    /// movement ganda. `location` = lokasi opname pertama tercatat.
    Duplicate { location: String },
}

#[derive(Debug)]
pub enum OpnameError {
    /// Bentuk tidak sah: opname_id/lokasi kosong, qty_physical
    /// negatif, sku bukan slug. Pesan adalah detail per baris yang
    /// jelas untuk klien (diteruskan apa adanya oleh api).
    Invalid(String),
    /// SKU tidak ada di `known_skus`.
    UnknownSku(String),
    /// SKU ada di cache tapi statusnya `archived` — bukan kandidat
    /// opname aktif (konsisten sheet yang menyaring archived).
    ArchivedSku(String),
    /// SKU yang sama muncul dua kali dalam satu POST.
    DuplicateSku(String),
    /// Varians di luar rentang i64 (qty_physical ekstrem).
    DeltaOutOfRange,
    /// Stok kurang saat menerapkan varians turun (trigger SL001 —
    /// hanya bisa terjadi bila stok berubah di antara baca dan
    /// insert dalam tx yang sama; dipertahankan sebagai penolakan).
    InsufficientStock {
        sku: String,
        location: String,
        requested: i64,
    },
    /// Error DB lain diteruskan apa adanya.
    Database(sqlx::Error),
}

impl std::fmt::Display for OpnameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(msg) => write!(f, "{msg}"),
            Self::UnknownSku(sku) => write!(f, "unknown sku: {sku}"),
            Self::ArchivedSku(sku) => write!(f, "archived sku: {sku}"),
            Self::DuplicateSku(sku) => write!(f, "duplicate sku in counts: {sku}"),
            Self::DeltaOutOfRange => write!(f, "varians opname di luar rentang i64"),
            Self::InsufficientStock {
                sku,
                location,
                requested,
            } => write!(f, "stok tidak cukup: {sku} di {location} minta {requested}"),
            Self::Database(e) => write!(f, "db: {e}"),
        }
    }
}

impl std::error::Error for OpnameError {}

impl From<sqlx::Error> for OpnameError {
    fn from(e: sqlx::Error) -> Self {
        Self::Database(e)
    }
}

impl From<DomainError> for OpnameError {
    fn from(e: DomainError) -> Self {
        match e {
            DomainError::InsufficientStock {
                sku,
                location,
                requested,
            } => Self::InsufficientStock {
                sku,
                location,
                requested,
            },
            DomainError::Database(db) => Self::Database(db),
            // record_in_tx hanya menghasilkan InsufficientStock/Database;
            // sisanya tidak seharusnya sampai sini — jadikan Invalid
            // defensif alih-alih panic.
            other => Self::Invalid(format!("movement opname ditolak: {other}")),
        }
    }
}

/// Satu baris sheet untuk api — qty sistem selalu angka (0 bila SKU
/// belum punya stock di lokasi itu).
#[derive(Debug, Clone)]
pub struct SheetRow {
    pub sku: String,
    pub product_name: Option<String>,
    pub variant_label: Option<String>,
    pub qty_system: i64,
}

/// Sheet opname satu lokasi: semua SKU dikenal yang aktif × qty
/// sistem (0 bila belum ada stock). `limit`/`offset` dibatasi pemanggil.
pub async fn sheet(
    pool: &PgPool,
    location: &str,
    limit: i64,
    offset: i64,
) -> Result<Vec<SheetRow>, OpnameError> {
    let rows: Vec<OpnameSheetRow> = known_sku::opname_sheet(pool, location, limit, offset).await?;
    Ok(rows
        .into_iter()
        .map(|r| SheetRow {
            sku: r.sku,
            product_name: r.product_name,
            variant_label: r.variant_label,
            qty_system: r.qty_system.unwrap_or(0),
        })
        .collect())
}

/// Terapkan hitungan fisik opname (tiket #16) — lihat doc modul.
/// `reference`/`reason` opsional dari klien: reference movement =
/// reference klien bila diisi, selain itu `opname_id`; reason movement
/// turun = reason klien bila diisi, selain itu persis `"opname"`.
/// Movement juga selalu membawa `reference_type = "opname"` +
/// `reference_id = opname_id` untuk jejak audit.
pub async fn apply_opname(
    pool: &PgPool,
    opname_id: &str,
    location: &str,
    counts: &[OpnameCount],
    reference: Option<&str>,
    reason: Option<&str>,
    who: &str,
) -> Result<OpnameOutcome, OpnameError> {
    let opname_id = opname_id.trim();
    if opname_id.is_empty() {
        return Err(OpnameError::Invalid("opname_id is required".into()));
    }
    if opname_id.chars().count() > MAX_OPNAME_ID_LEN {
        return Err(OpnameError::Invalid(format!(
            "opname_id exceeds {MAX_OPNAME_ID_LEN} characters"
        )));
    }
    let location = location.trim();
    if location.is_empty() {
        return Err(OpnameError::Invalid("location is required".into()));
    }
    let who = who.trim();

    // Validasi bentuk semua baris dulu (sebelum tx): sku slug sah,
    // qty_physical >= 0, tidak ada sku ganda. Error menyebut barisnya.
    let mut normalized: Vec<(String, i64)> = Vec::with_capacity(counts.len());
    for c in counts {
        let sku = normalize_sku(&c.sku)
            .map_err(|_| OpnameError::Invalid(format!("invalid sku: {}", c.sku.trim())))?;
        if c.qty_physical < 0 {
            return Err(OpnameError::Invalid(format!(
                "qty_physical must not be negative: {sku}={}",
                c.qty_physical
            )));
        }
        if normalized.iter().any(|(s, _)| *s == sku) {
            return Err(OpnameError::DuplicateSku(sku));
        }
        normalized.push((sku, c.qty_physical));
    }

    let effective_reference = match reference {
        Some(r) if !r.trim().is_empty() => r.to_string(),
        _ => opname_id.to_string(),
    };
    let effective_reason_down = match reason {
        Some(r) if !r.trim().is_empty() => r.to_string(),
        _ => "opname".to_string(),
    };

    let mut tx = pool.begin().await?;

    // 1) Klaim idempotency PERTAMA dalam tx yang sama. Replay berhenti
    //    di sini: tx di-rollback tanpa movement apa pun.
    if !db_opname::claim(&mut *tx, opname_id, location, who).await? {
        let stored_location = db_opname::processed_location(&mut *tx, opname_id)
            .await?
            .unwrap_or_else(|| location.to_string());
        drop(tx);
        return Ok(OpnameOutcome::Duplicate {
            location: stored_location,
        });
    }

    // 2) Semua SKU harus dikenal katalog & aktif — sebelum movement
    //    pertama ditulis, supaya error = nol movement (rollback klaim
    //    pun ikut, retry terkoreksi dengan opname_id sama bisa jalan).
    //    Baris `known_skus` juga DIKUNCI (urut SKU — bebas deadlock)
    //    supaya opname konkuren per SKU terserialisasi: yang kedua
    //    membaca qty sistem setelah varians pertama commit.
    let mut lock_order: Vec<&str> = normalized.iter().map(|(s, _)| s.as_str()).collect();
    lock_order.sort_unstable();
    for sku in lock_order {
        match known_sku::lock_status_by_sku(&mut *tx, sku).await? {
            None => return Err(OpnameError::UnknownSku(sku.to_string())),
            Some(status) if status == "archived" => {
                return Err(OpnameError::ArchivedSku(sku.to_string()));
            }
            Some(_) => {}
        }
    }

    // 3) Terapkan hanya varians, qty per movement selalu > 0.
    let mut applied = Vec::with_capacity(normalized.len());
    for (sku, qty_physical) in &normalized {
        let qty_system = db_stock::get(&mut *tx, sku, location)
            .await?
            .map(|s| s.qty)
            .unwrap_or(0);
        let delta = qty_physical
            .checked_sub(qty_system)
            .ok_or(OpnameError::DeltaOutOfRange)?;
        let movement_id = if delta > 0 {
            Some(
                record_in_tx(
                    &mut tx,
                    &NewMovement {
                        direction: Direction::Adjust,
                        sku: sku.clone(),
                        location_from: None,
                        location_to: Some(location.to_string()),
                        qty: delta,
                        reference: Some(effective_reference.clone()),
                        reason: reason.map(str::to_string),
                        who: who.to_string(),
                        reference_type: Some("opname".to_string()),
                        reference_id: Some(opname_id.to_string()),
                        occurred_at: None,
                    },
                )
                .await?,
            )
        } else if delta < 0 {
            let magnitude = delta.checked_neg().ok_or(OpnameError::DeltaOutOfRange)?;
            Some(
                record_in_tx(
                    &mut tx,
                    &NewMovement {
                        direction: Direction::Out,
                        sku: sku.clone(),
                        location_from: Some(location.to_string()),
                        location_to: None,
                        qty: magnitude,
                        reference: Some(effective_reference.clone()),
                        reason: Some(effective_reason_down.clone()),
                        who: who.to_string(),
                        reference_type: Some("opname".to_string()),
                        reference_id: Some(opname_id.to_string()),
                        occurred_at: None,
                    },
                )
                .await?,
            )
        } else {
            None
        };
        applied.push(AppliedCount {
            sku: sku.clone(),
            qty_system,
            qty_physical: *qty_physical,
            delta,
            movement_id,
        });
    }

    tx.commit().await?;
    Ok(OpnameOutcome::Applied { applied })
}

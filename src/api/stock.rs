//! Route stok — parity API duwet TUI (tiket #6). Bentuk request/response
//! diporting dari totem (branch `totem`) sejauh duwet memakainya:
//!
//! | Route | Duwet | Catatan parity |
//! |---|---|---|
//! | `POST /stock-in` | ✅ | request `{sku, quantity, warehouse_id, reference_id}` |
//! | `POST /stock-out` | ✅ | idem; error `{"detail":"Insufficient stock"}` 400 |
//! | `POST /stock-adjust` | — | delta bertanda (#15): >0 `adjust`, <0 `out` opname |
//! | `GET /inventory?sku=` | ✅ | array of `{sku, location, qty, real_qty}` |
//! | `GET /inventory/transactions?limit=` | ✅ | array baris compat duwet |
//!
//! Product master (products/categories/warehouses) TIDAK di sini — milik
//! katalog (tiket #2, granate). Tab Products/Categories/Warehouses duwet
//! harus menunjuk katalog, bukan salak.
//!
//! Shim compat yang disengaja (lihat komentar `compat` di bawah):
//! * `warehouse_id` (angka duwet) dipetakan 1:1 ke `location` teks salak.
//! * Baris transactions menyertakan `id`/`product_id`/`warehouse_id`
//!   numerik agar parser ketat duwet (`TransactionRow`) lolos; identitas
//!   nyata ada di `movement_id`, kaki lokasi di `location_from`/`to`.
//!
//! Aturan dependency: handler hanya memanggil `domain/` — tidak ada SQL
//! langsung dan tidak ada penulisan stock di luar movement.

use axum::extract::{Extension, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use pomace::auth::Claims;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::ApiError;
use crate::domain::stock::{self, DomainError};
use crate::state::AppState;

/// Aktor cadangan saat middleware auth tidak terpasang (dev tanpa env
/// IAM_*). Saat token valid, `who` = klaim `sub` — `exp`/`sub` wajib di
/// validasi pomace, jadi fallback ini hanya menyala di mode dev terbuka.
const FALLBACK_WHO: &str = "system:duwet";

/// Route yang mengubah kas: butuh token (saat auth terpasang) + role di
/// `MUTATING_ROLES`. Gate dipasang di `api::routes`.
pub fn mutating_routes() -> Router<AppState> {
    Router::new()
        .route("/stock-in", post(stock_in))
        .route("/stock-out", post(stock_out))
        .route("/stock-adjust", post(stock_adjust))
}

/// Route baca: tetap terbuka (duwet TUI masih kirim token kosong sampai
/// TODO tokennya di-wire; lihat AGENTS.md §3.1).
pub fn read_routes() -> Router<AppState> {
    Router::new()
        .route("/inventory", get(inventory))
        .route("/inventory/transactions", get(transactions))
        .route("/known-skus", get(known_skus))
}

/// `who` untuk baris movement: klaim `sub` dari token terverifikasi,
/// fallback `system:duwet` hanya kalau middleware auth tidak terpasang.
pub(crate) fn who(claims: Option<&Claims>) -> String {
    claims
        .and_then(|c| (!c.sub.is_empty()).then(|| c.sub.clone()))
        .unwrap_or_else(|| FALLBACK_WHO.to_string())
}

impl From<DomainError> for ApiError {
    fn from(e: DomainError) -> Self {
        let (status, detail) = match &e {
            // Teks persis totem: duwet menampilkan body mentah.
            DomainError::InsufficientStock { .. } => {
                (StatusCode::BAD_REQUEST, "Insufficient stock".into())
            }
            DomainError::QtyMustBePositive => (
                StatusCode::BAD_REQUEST,
                "quantity must be a positive integer".into(),
            ),
            DomainError::DeltaMustBeNonZero => {
                (StatusCode::BAD_REQUEST, "delta must not be zero".into())
            }
            DomainError::DeltaOutOfRange => (StatusCode::BAD_REQUEST, "delta out of range".into()),
            DomainError::InvalidSku(s) => (StatusCode::BAD_REQUEST, format!("invalid sku: {s}")),
            DomainError::SameLocation => (
                StatusCode::BAD_REQUEST,
                "source and destination location are the same".into(),
            ),
            // Jangan bocorkan detail DB ke klien; biarkan tracing yang bicara.
            DomainError::Database(e) => {
                tracing::error!(error = %e, "db error pada route stok");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal server error".into(),
                )
            }
        };
        Self(status, detail)
    }
}

/// Referensi lokasi dari klien. Duwet mengirim `warehouse_id` angka; api
/// salak menerima `location` teks sebagai jalur native (#2: lokasi salak
/// adalah teks, bukan tabel warehouses dengan id).
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum WarehouseRef {
    Id(serde_json::Number),
    Name(String),
}

/// Request `POST /stock-in` / `POST /stock-out` — field persis duwet
/// (`sku`, `quantity`, `warehouse_id`, `reference_id`) + `notes` warisan
/// totem + `location` teks (ekstensi salak, menang bila diisi).
#[derive(Debug, Deserialize)]
struct StockMove {
    sku: String,
    quantity: i64,
    #[serde(default)]
    warehouse_id: Option<WarehouseRef>,
    #[serde(default)]
    location: Option<String>,
    #[serde(default)]
    reference_id: Option<String>,
    #[serde(default)]
    notes: Option<String>,
}

/// Resolusi lokasi tunggal: `location` teks menang, lalu `warehouse_id`
/// dipetakan 1:1 ke string lokasi (`1` → lokasi `"1"`). Dipakai bersama
/// `StockMove` (#6) dan `StockAdjust` (#15).
fn resolve_location(
    location: &Option<String>,
    warehouse_id: &Option<WarehouseRef>,
) -> Result<String, ApiError> {
    if let Some(loc) = location.as_deref().map(str::trim)
        && !loc.is_empty()
    {
        return Ok(loc.to_string());
    }
    match warehouse_id {
        Some(WarehouseRef::Id(n)) => n.as_i64().map(|i| i.to_string()).ok_or_else(|| {
            ApiError(
                StatusCode::BAD_REQUEST,
                "warehouse_id must be an integer".into(),
            )
        }),
        Some(WarehouseRef::Name(s)) => {
            let s = s.trim();
            if s.is_empty() {
                Err(ApiError(
                    StatusCode::BAD_REQUEST,
                    "warehouse_id must not be empty".into(),
                ))
            } else {
                Ok(s.to_string())
            }
        }
        None => Err(ApiError(
            StatusCode::BAD_REQUEST,
            "warehouse_id is required".into(),
        )),
    }
}

impl StockMove {
    fn location(&self) -> Result<String, ApiError> {
        resolve_location(&self.location, &self.warehouse_id)
    }
}

/// Respons route mutasi: baris movement langsung (totem mengembalikan
/// baris transaksi; duwet tidak membaca isinya, konsumen lain yang akan).
async fn read_back(
    State(state): State<AppState>,
    id: Uuid,
) -> Result<Json<stock::Movement>, ApiError> {
    let m = stock::movement_by_id(&state.pool, id)
        .await?
        .ok_or_else(|| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "movement hilang".into()))?;
    Ok(Json(m))
}

/// `POST /stock-in` — terima barang ke satu lokasi. Kepala `who` datang
/// dari klaim `sub` token (`Extension<Claims>` diisi `jwt_middleware`);
/// tanpa auth (dev) jatuh ke `system:duwet`.
async fn stock_in(
    state: State<AppState>,
    claims: Option<Extension<Claims>>,
    Json(body): Json<StockMove>,
) -> Result<Json<stock::Movement>, ApiError> {
    let location = body.location()?;
    let id = stock::stock_in(
        &state.pool,
        &body.sku,
        &location,
        body.quantity,
        &who(claims.as_ref().map(|c| &c.0)),
        body.reference_id.as_deref(),
        body.notes.as_deref(),
    )
    .await?;
    read_back(state, id).await
}

/// `POST /stock-out` — keluar barang dari satu lokasi; stok kurang ditolak
/// trigger DB (SL001) dan diterjemahkan domain jadi `Insufficient stock`.
async fn stock_out(
    state: State<AppState>,
    claims: Option<Extension<Claims>>,
    Json(body): Json<StockMove>,
) -> Result<Json<stock::Movement>, ApiError> {
    let location = body.location()?;
    let id = stock::stock_out(
        &state.pool,
        &body.sku,
        &location,
        body.quantity,
        &who(claims.as_ref().map(|c| &c.0)),
        body.reference_id.as_deref(),
        body.notes.as_deref(),
    )
    .await?;
    read_back(state, id).await
}

/// Request `POST /stock-adjust` (tiket #15): koreksi bertanda.
/// `{sku, delta (non-nol), location|warehouse_id, reference|reference_id?,
/// notes|reason?}` — `reference`/`notes` menang atas alias lamanya
/// (`reference_id`/`reason` tetap diterima supaya gaya body duwet bisa
/// dipakai apa adanya). Delta > 0 dicatat `adjust`, < 0 dicatat `out`
/// reason opname (domain yang memecah, lihat `domain::stock::stock_adjust`).
#[derive(Debug, Deserialize)]
struct StockAdjust {
    sku: String,
    delta: i64,
    #[serde(default)]
    warehouse_id: Option<WarehouseRef>,
    #[serde(default)]
    location: Option<String>,
    #[serde(default)]
    reference: Option<String>,
    #[serde(default)]
    reference_id: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

impl StockAdjust {
    fn location(&self) -> Result<String, ApiError> {
        resolve_location(&self.location, &self.warehouse_id)
    }

    fn reference(&self) -> Option<&str> {
        self.reference.as_deref().or(self.reference_id.as_deref())
    }

    fn notes(&self) -> Option<&str> {
        self.notes.as_deref().or(self.reason.as_deref())
    }
}

/// `POST /stock-adjust` — koreksi stok bertanda (tiket #15). Gate sama
/// seperti stock-in/out (route mutasi di `api::routes`); `who` dari
/// klaim `sub`. Respons baris movement seperti route mutasi lain.
async fn stock_adjust(
    state: State<AppState>,
    claims: Option<Extension<Claims>>,
    Json(body): Json<StockAdjust>,
) -> Result<Json<stock::Movement>, ApiError> {
    let location = body.location()?;
    let id = stock::stock_adjust(
        &state.pool,
        &body.sku,
        &location,
        body.delta,
        &who(claims.as_ref().map(|c| &c.0)),
        body.reference(),
        body.notes(),
    )
    .await?;
    read_back(state, id).await
}

/// Query `GET /inventory` — duwet selalu kirim `sku`; `location` ekstensi
/// salak. sku kosong (mis. `?sku=`) berarti semua, perilaku Python totem.
#[derive(Debug, Deserialize)]
struct InventoryQuery {
    #[serde(default)]
    sku: Option<String>,
    #[serde(default)]
    location: Option<String>,
}

/// `GET /inventory` — sisa stok per (sku, lokasi). Array baris
/// `{sku, location, qty, real_qty}`; `real_qty` adalah nama field duwet.
/// sku tercantum tapi tak pernah punya movement → 404 `SKU not found`
/// (perilaku totem).
async fn inventory(
    State(state): State<AppState>,
    Query(q): Query<InventoryQuery>,
) -> Result<Json<Value>, ApiError> {
    let location = q
        .location
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string);

    let sku = match q.sku.as_deref().map(str::trim) {
        Some("") | None => None,
        Some(s) => Some(stock::normalize_sku(s)?),
    };

    let rows = match &sku {
        Some(sku) => stock::stock_read(&state.pool, sku, location.as_deref()).await?,
        None => stock::stock_list(&state.pool, location.as_deref()).await?,
    };

    if sku.is_some() && rows.is_empty() {
        return Err(ApiError(StatusCode::NOT_FOUND, "SKU not found".into()));
    }

    let items: Vec<Value> = rows
        .iter()
        .map(|s| {
            // `product_name`/`variant_label` (tiket #14) dari cache
            // `known_skus`; null bila SKU asing/standalone. Field lama
            // (`real_qty`) tidak berubah — parser duwet tetap lolos.
            json!({
                "sku": s.sku,
                "location": s.location,
                "qty": s.qty,
                "real_qty": s.qty,
                "product_name": s.product_name,
                "variant_label": s.variant_label,
            })
        })
        .collect();
    Ok(Json(Value::Array(items)))
}

/// Query `GET /known-skus` — paging terbatas (tiket #14): kandidat
/// sheet opname & autocomplete UI. `limit` default 100, maks 500;
/// `offset` default 0.
#[derive(Debug, Deserialize)]
struct KnownSkusQuery {
    limit: Option<i64>,
    offset: Option<i64>,
}

/// `GET /known-skus` — daftar SKU dikenal katalog yang masih aktif
/// (produk `archived` tidak muncul), urut SKU. Array baris
/// `{sku, product_id, variant_id, status, product_name, variant_label}`.
async fn known_skus(
    State(state): State<AppState>,
    Query(q): Query<KnownSkusQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let offset = q.offset.unwrap_or(0).max(0);
    let rows = crate::domain::catalog::list_known_skus(&state.pool, limit, offset)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "db error pada known-skus");
            ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal server error".into(),
            )
        })?;
    let items: Vec<Value> = rows
        .iter()
        .map(|k| {
            json!({
                "sku": k.sku,
                "product_id": k.product_id,
                "variant_id": k.variant_id,
                "status": k.status,
                "product_name": k.product_name,
                "variant_label": k.variant_label,
            })
        })
        .collect();
    Ok(Json(Value::Array(items)))
}

/// Query `GET /inventory/transactions` — duwet kirim `limit=50`; `sku`
/// ekstensi salak.
#[derive(Debug, Deserialize)]
struct TxnQuery {
    #[serde(default)]
    sku: Option<String>,
    limit: Option<i64>,
}

/// Timestamp RFC3339 untuk baris compat duwet (`created_at[..19]`).
fn iso(dt: &time::OffsetDateTime) -> String {
    use time::format_description::well_known::Rfc3339;
    dt.format(&Rfc3339).unwrap_or_default()
}

/// `GET /inventory/transactions` — feed riwayat. Baris kompat ketat duwet
/// (`TransactionRow`: `id`/`product_id`/`warehouse_id` wajib angka):
/// * `id` = nomor urut baris respons (duwet tidak memakai nilainya);
///   identitas movement = `movement_id` (uuid).
/// * `delta_qty` bertanda: `out` negatif, lainnya positif, `transfer` 0
///   (net dua kaki; kaki asli di `location_from`/`location_to`).
/// * `product_name`/`variant_label` dari cache `known_skus` (tiket #14);
///   null bila SKU tidak dikenal katalog.
async fn transactions(
    State(state): State<AppState>,
    Query(q): Query<TxnQuery>,
) -> Result<Json<Value>, ApiError> {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let sku = match q.sku.as_deref().map(str::trim) {
        Some("") | None => None,
        Some(s) => Some(stock::normalize_sku(s)?),
    };

    let rows = stock::history(&state.pool, sku.as_deref(), limit).await?;
    let items: Vec<Value> = rows
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let delta = match m.direction {
                stock::Direction::Out => -m.qty,
                stock::Direction::Transfer => 0,
                _ => m.qty,
            };
            // compat: field wajib parser duwet + identitas/kaki salak.
            json!({
                "id": i as i64 + 1,
                "movement_id": m.id,
                "product_id": 0,
                "warehouse_id": 0,
                "delta_qty": delta,
                "reference_id": m.reference,
                "notes": m.reason,
                "created_at": iso(&m.occurred_at),
                "product_name": m.product_name,
                "variant_label": m.variant_label,
                "sku": m.sku,
                "direction": m.direction.as_str(),
                "location_from": m.location_from,
                "location_to": m.location_to,
                "qty": m.qty,
                "who": m.who,
            })
        })
        .collect();
    Ok(Json(Value::Array(items)))
}

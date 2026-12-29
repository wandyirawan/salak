//! Route opname-lite (tiket #16) — TANPA sesi/draft/approve/freeze:
//!
//! | Route | Gate | Catatan |
//! |---|---|---|
//! | `GET /opname-sheet?location=&limit=&offset=` | baca (terbuka) | semua SKU dikenal × qty sistem |
//! | `POST /opname` | mutasi (JWT + role, sama seperti stock-adjust) | counts fisik → varians satu tx |
//!
//! Aturan dependency: handler hanya memanggil `domain/opname` — tidak
//! ada SQL langsung dan tidak ada penulisan stock di luar movement.

use axum::extract::{Extension, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use pomace::auth::Claims;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::api::ApiError;
use crate::api::stock::who;
use crate::domain::opname::{self, OpnameCount, OpnameError, OpnameOutcome};
use crate::state::AppState;

/// Route baca opname: terbuka, sama seperti route baca lain (§3.1).
pub fn read_routes() -> Router<AppState> {
    Router::new().route("/opname-sheet", get(opname_sheet))
}

/// Route mutasi opname: gate JWT+role dipasang di `api::routes`,
/// sama seperti `POST /stock-adjust` (#15).
pub fn mutating_routes() -> Router<AppState> {
    Router::new().route("/opname", post(opname_apply))
}

impl From<OpnameError> for ApiError {
    fn from(e: OpnameError) -> Self {
        let (status, detail) = match &e {
            // Pesan domain sudah per-baris & jelas (menyebut sku/nilai).
            OpnameError::Invalid(msg) => (StatusCode::BAD_REQUEST, msg.clone()),
            OpnameError::UnknownSku(sku) => {
                (StatusCode::BAD_REQUEST, format!("unknown sku: {sku}"))
            }
            OpnameError::ArchivedSku(sku) => {
                (StatusCode::BAD_REQUEST, format!("archived sku: {sku}"))
            }
            OpnameError::DuplicateSku(sku) => (
                StatusCode::BAD_REQUEST,
                format!("duplicate sku in counts: {sku}"),
            ),
            OpnameError::DeltaOutOfRange => (StatusCode::BAD_REQUEST, "delta out of range".into()),
            // Teks persis jalur stock-out.
            OpnameError::InsufficientStock { .. } => {
                (StatusCode::BAD_REQUEST, "Insufficient stock".into())
            }
            OpnameError::Database(db) => {
                tracing::error!(error = %db, "db error pada route opname");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal server error".into(),
                )
            }
        };
        Self(status, detail)
    }
}

/// Query `GET /opname-sheet` — `location` wajib (sheet selalu per
/// lokasi); paging terbatas: `limit` default 100, maks 500.
#[derive(Debug, Deserialize)]
struct SheetQuery {
    location: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

/// `GET /opname-sheet?location=...` — semua SKU dikenal katalog yang
/// masih aktif (termasuk qty 0) × qty sistem di lokasi itu, urut SKU.
/// Array `{sku, location, qty_system, product_name, variant_label}`.
async fn opname_sheet(
    State(state): State<AppState>,
    Query(q): Query<SheetQuery>,
) -> Result<Json<Value>, ApiError> {
    let location = q
        .location
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "location is required".into()))?
        .to_string();
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let offset = q.offset.unwrap_or(0).max(0);

    let rows = opname::sheet(&state.pool, &location, limit, offset).await?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "sku": r.sku,
                "location": location,
                "qty_system": r.qty_system,
                "product_name": r.product_name,
                "variant_label": r.variant_label,
            })
        })
        .collect();
    Ok(Json(Value::Array(items)))
}

/// Satu hitungan fisik dari klien.
#[derive(Debug, Deserialize)]
struct CountIn {
    sku: String,
    qty_physical: i64,
}

/// Request `POST /opname`: `{opname_id, location, counts: [{sku,
/// qty_physical}], reference?, notes|reason?}`. `opname_id` =
/// idempotency key dari klien (wajib; replay aman).
#[derive(Debug, Deserialize)]
struct OpnameRequest {
    opname_id: String,
    location: String,
    counts: Vec<CountIn>,
    #[serde(default)]
    reference: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

/// `POST /opname` — terapkan varians hitungan fisik dalam SATU tx
/// (domain). Respons: `{opname_id, location, duplicate, applied:
/// [{sku, qty_system, qty_physical, delta, movement_id}],
/// movements_applied}`; replay `opname_id` sama → `duplicate: true`
/// dengan `applied` kosong dan tanpa movement baru.
async fn opname_apply(
    state: State<AppState>,
    claims: Option<Extension<Claims>>,
    Json(body): Json<OpnameRequest>,
) -> Result<Json<Value>, ApiError> {
    let counts: Vec<OpnameCount> = body
        .counts
        .iter()
        .map(|c| OpnameCount {
            sku: c.sku.clone(),
            qty_physical: c.qty_physical,
        })
        .collect();
    let reason = body.notes.as_deref().or(body.reason.as_deref());
    let outcome = opname::apply_opname(
        &state.pool,
        &body.opname_id,
        &body.location,
        &counts,
        body.reference.as_deref(),
        reason,
        &who(claims.as_ref().map(|c| &c.0)),
    )
    .await?;

    Ok(Json(match outcome {
        OpnameOutcome::Applied { applied } => {
            let movements_applied = applied.iter().filter(|a| a.movement_id.is_some()).count();
            json!({
                "opname_id": body.opname_id.trim(),
                "location": body.location.trim(),
                "duplicate": false,
                "applied": applied.iter().map(|a| json!({
                    "sku": a.sku,
                    "qty_system": a.qty_system,
                    "qty_physical": a.qty_physical,
                    "delta": a.delta,
                    "movement_id": a.movement_id,
                })).collect::<Vec<_>>(),
                "movements_applied": movements_applied,
            })
        }
        OpnameOutcome::Duplicate { location } => json!({
            "opname_id": body.opname_id.trim(),
            "location": location,
            "duplicate": true,
            "applied": [],
            "movements_applied": 0,
        }),
    }))
}

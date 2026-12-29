//! Transport JSON — parse request, validasi bentuk, encode respons.
//!
//! Route domain (tiket #6): parity API duwet di `stock`; opname-lite
//! (#16) di `opname`. Auth sanca
//! (tiket #7): `pomace::auth::jwt_middleware` dipasang **khusus route
//! mutasi** (`POST /stock-in`, `POST /stock-out`, `POST /stock-adjust`,
//! `POST /opname`) — route baca tetap
//! terbuka (keputusan lihat AGENTS.md §3.1). `/auth/login` di `auth`
//! juga publik karena dipakai duwet sebelum pegang token.
//!
//! Aturan dependency: `api` tidak merender HTML dan hanya memanggil
//! `domain/` — lihat AGENTS.md §3.

use std::sync::Arc;

use axum::http::StatusCode;
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json, Router};
use pomace::auth::AuthState;
use serde_json::json;

use crate::state::AppState;

pub mod auth;
pub mod opname;
pub mod stock;

/// Router api salak. `auth` = `None` berarti env IAM_* tidak diset
/// (dev) — route mutasi tetap terbuka tanpa token; `Some` = route mutasi
/// dijaga JWT RS256. Tiap area baru tinggal `.merge(...)` di sini.
pub fn routes(auth: Option<Arc<AuthState>>) -> Router<AppState> {
    let router = stock::read_routes()
        .merge(opname::read_routes())
        .merge(auth::routes());
    let mutating = stock::mutating_routes().merge(opname::mutating_routes());

    match auth {
        // Gate mutasi: granate-style — middleware di bawah Extension, jadi
        // `Extension<Arc<AuthState>>` sudah terisi saat middleware jalan.
        Some(auth_state) => {
            let protected = mutating
                .layer(middleware::from_fn(pomace::auth::jwt_middleware))
                .layer(Extension(auth_state));
            router.merge(protected)
        }
        None => router.merge(mutating),
    }
}

/// Error api → JSON `{"detail": "..."}` — bentuk FastAPI totem yang duwet
/// tampilkan apa adanya di status bar.
pub(crate) struct ApiError(pub StatusCode, pub String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "detail": self.1 }))).into_response()
    }
}

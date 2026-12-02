//! Transport JSON — parse request, validasi bentuk, encode respons.
//!
//! Route domain (tiket #6): parity API duwet di `stock`. Router yang
//! di-merge lewat pomace `boot()` tetap membawa `/healthz` + `/readyz`.
//! Aturan dependency: `api` tidak merender HTML dan hanya memanggil
//! `domain/` — lihat AGENTS.md §3.

use axum::Router;

use crate::state::AppState;

pub mod stock;

/// Router api salak: route stok (parity duwet). Tiap area baru tinggal
/// `.merge(...)` di sini.
pub fn routes() -> Router<AppState> {
    stock::routes()
}

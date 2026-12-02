//! Proxy `/auth/login` → IAM sanca (tiket #7), bentuk mengikuti
//! `granate/src/api/auth.rs::login`.
//!
//! Kontrak duwet TUI (duwet-ref/src/main.rs): ia `POST /auth/login` dengan
//! body `{email, password}` (tanpa app_slug) dan membaca `access_token`
//! dari respons; setelah itu semua request membawa `Authorization: Bearer
//! <token>`. Karena itu salak menyuntikkan `app_slug` sendiri — slug app
//! salak di sanca (`IAM_APP_SLUG`, default `salak`) — sebelum meneruskan
//! credential ke `{IAM_URL}/api/auth/login`.
//!
//! Route ini publik: memperoleh token justru sebelum pegang token.
//! Register/profil tidak diproksi — duwet tidak memakainya, dan
//! registrasi user adalah urusan operator via sanca (lihat AGENTS.md §3.1).

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::api::ApiError;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().route("/auth/login", post(login))
}

/// Body login duwet — field persis yang dikirim TUI.
#[derive(Debug, Deserialize, Serialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

/// Respons token IAM — duwet membaca `access_token`; dua field sisanya
/// diteruskan apa adanya seperti granate.
#[derive(Debug, Deserialize, Serialize)]
pub struct LoginResponse {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: i64,
}

/// Body yang dikirim ke IAM. `app_slug` selalu diisi salak — IAM sanca
/// menuntut field itu, sedangkan duwet mengirim login tanpa slug.
#[derive(Debug, Serialize)]
struct LoginBody<'a> {
    email: &'a str,
    password: &'a str,
    app_slug: &'a str,
}

/// `POST /auth/login` — teruskan credential ke IAM, balikkan respons token.
///
/// Error mengikuti bentuk `{"detail": "..."}` agar status bar duwet tetap
/// terbaca: IAM tidak dikonfigurasi → 503, IAM gagal dihubungi / balasan
/// tidak valid → 502, IAM menolak (401 dst.) → status IAM diteruskan.
async fn login(
    State(state): State<AppState>,
    Json(payload): Json<LoginRequest>,
) -> Result<Json<LoginResponse>, ApiError> {
    let iam =
        state.cfg.iam.as_ref().ok_or_else(|| {
            ApiError(StatusCode::SERVICE_UNAVAILABLE, "IAM not configured".into())
        })?;

    let client = reqwest::Client::new();
    let login_url = format!("{}/api/auth/login", iam.iam_url);
    let body = LoginBody {
        email: &payload.email,
        password: &payload.password,
        app_slug: &iam.app_slug,
    };

    let response = client
        .post(&login_url)
        .json(&body)
        .send()
        .await
        .map_err(|e| {
            // Jangan bocorkan detail ke klien; password tidak masuk log
            // (redaksi pomace menyala default strict).
            tracing::error!("gagal memanggil IAM login: {e}");
            ApiError(StatusCode::BAD_GATEWAY, "IAM unreachable".into())
        })?;

    if !response.status().is_success() {
        let status =
            StatusCode::from_u16(response.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        tracing::warn!(status = status.as_u16(), "IAM menolak login");
        return Err(ApiError(status, "Login failed".into()));
    }

    let login_response: LoginResponse = response.json().await.map_err(|e| {
        tracing::error!("respons IAM login tidak bisa diparse: {e}");
        ApiError(StatusCode::BAD_GATEWAY, "IAM response invalid".into())
    })?;

    Ok(Json(login_response))
}

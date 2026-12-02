//! Wiring boot salak — urutan mengikuti pomace AGENTS.md §4:
//! config → telemetry (di dalam `boot`) → health → (auth di sini bila diset).
//!
//! `build_app` dipisah dari `run` supaya test integrasi bisa menyusun router
//! yang sama persis dengan yang diserve — pola `startup.rs` sanca.

use axum::Router;

use crate::config::Config;
use crate::{api, state::AppState};

/// Router utama salak: health pomace + route api. Auth gate mutasi ikut
/// `state.auth` (None = env IAM_* tidak diset, dev terbuka). Test smoke
/// memakai fungsi ini, jadi apa yang di-test = apa yang di-serve.
pub fn build_app(state: AppState) -> Router {
    let auth = state.auth.clone();
    pomace::boot(pomace::Boot::new("salak")).merge(api::routes(auth).with_state(state))
}

/// Jalankan server: config fail-fast, pool, IAM opsional, ready, serve.
pub async fn run() -> anyhow::Result<()> {
    let cfg = Config::from_env()?;
    let iam_missing = cfg.iam.is_none();

    let state = AppState::from_config(&cfg).await?;
    tracing::info!(bind = %cfg.bind, "pool siap, menandai ready");
    pomace::health::set_ready();

    let app = build_app(state);

    // Di sini telemetry sudah init (di dalam boot), jadi warning terekam.
    if iam_missing {
        tracing::warn!(
            "IAM_URL/IAM_JWKS_URL tidak diset — middleware auth tidak \
             dipasang; POST /stock-in dan /stock-out TERBUKA tanpa token \
             (dev only, jangan expose ke publik)"
        );
    }

    pomace::serve(&cfg.bind, app).await
}

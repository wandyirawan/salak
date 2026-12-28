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

/// Jalankan server: config fail-fast, pool, IAM opsional, worker event
/// opsional, ready, serve. Shutdown: server turun dulu (pomace `serve`
/// menangani sinyal), lalu worker outbox dihentikan dan di-join.
pub async fn run() -> anyhow::Result<()> {
    let cfg = Config::from_env()?;
    let iam_missing = cfg.iam.is_none();

    let state = AppState::from_config(&cfg).await?;
    tracing::info!(bind = %cfg.bind, "pool siap, menandai ready");
    pomace::health::set_ready();

    // Worker outbox → NATS (tiket #8): NATS_URL diset = spawn setelah pool
    // siap; tidak diset = worker mati + warning, event menunggu di tabel
    // event_outbox (pola "auth warn" tiket #7 — dev tanpa NATS tetap jalan).
    // Dua arah: producer (outbox → NATS) dan konsumen GR (NATS → movement).
    let (worker, consumer, catalog_consumer) = match &cfg.nats_url {
        Some(url) => {
            let handle = crate::events::spawn(state.pool.clone(), url.clone());
            let consumer = crate::events::spawn_consumer(state.pool.clone(), url.clone());
            let catalog_consumer =
                crate::events::spawn_catalog_consumer(state.pool.clone(), url.clone());
            tracing::info!(
                nats_url = %url,
                "outbox worker + konsumen goods_received + konsumen katalog menyala"
            );
            (Some(handle), Some(consumer), Some(catalog_consumer))
        }
        None => {
            tracing::warn!(
                "NATS_URL tidak diset — outbox worker dan konsumen \
                 goods_received/katalog tidak dijalankan (dev only)"
            );
            (None, None, None)
        }
    };

    let app = build_app(state);

    // Di sini telemetry sudah init (di dalam boot), jadi warning terekam.
    if iam_missing {
        tracing::warn!(
            "IAM_URL/IAM_JWKS_URL tidak diset — middleware auth tidak \
             dipasang; POST /stock-in dan /stock-out TERBUKA tanpa token \
             (dev only, jangan expose ke publik)"
        );
    }

    let result = pomace::serve(&cfg.bind, app).await;

    // Graceful shutdown: server sudah turun (atau gagal) — hentikan worker
    // dengan rapi sebelum proses keluar.
    if let Some(worker) = worker {
        worker.stop();
        worker.join().await;
    }
    if let Some(consumer) = consumer {
        consumer.stop();
        consumer.join().await;
    }
    if let Some(catalog_consumer) = catalog_consumer {
        catalog_consumer.stop();
        catalog_consumer.join().await;
    }
    result
}

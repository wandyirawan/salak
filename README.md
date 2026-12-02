# Salak — Inventory Core Rumman

Salak itu buku kas Rumman: satu sumber kebenaran soal **sku → stock** (per lokasi),
movement, dan mutasi gudang. Di-rewrite ke **Rust** di atas kit [pomace](https://github.com/wandyirawan/pomace) —
Python/FastAPI + Granian yang lama sudah dipensiunkan. Kontrak ekosistem,
struktur, dan status: lihat [AGENTS.md](AGENTS.md) (sumber kebenaran).

> 🗄️ Stack lama (Python/FastAPI + Granian) diarsipkan utuh di branch [`totem`](../../tree/totem)
> (tag `totem-v0`). Riwayat commit utuh — no rewrite, no orphan. Aktif: `main`.

## Status

**Scaffold Rust (tiket #4) ✅** — crate + wiring pomace `boot()`
(telemetry, `/healthz`, `/readyz`, graceful shutdown), config fail-fast,
pool sqlx, CLI `serve`/`migrate`, compose dev DB, Makefile, test wiring.
Skema DB & API mengikuti di tiket [#5](../../issues/5)/[#6](../../issues/6).

## Cara jalanin

```bash
make db         # postgres 18 dev di localhost:5435 (compose.yaml)
make migrate    # terapkan migrasi (kosong untuk sekarang — skema di #5)
make dev        # server + auto-reload, listen 127.0.0.1:4002
```

Butuh env `DATABASE_URL` (wajib, fail-fast) — salin `.env.example` ke `.env`
atau biarkan Makefile yang mengeksportnya. Tanpa `IAM_URL`/`IAM_JWKS_URL`,
middleware auth belum dipasang (tiket #7).

Cek kesehatan:

```bash
curl localhost:4002/healthz   # 200 {"status":"ok"}
curl localhost:4002/readyz    # 503 sampai set_ready dipanggil
```

## Test

```bash
make test       # cargo test — config fail-fast + smoke wiring boot
make clippy     # cargo clippy --all-targets -- -D warnings
make fmt        # cargo fmt --all
```

Smoke test (`tests/boot_smoke.rs`) menyusun router via `build_app` — router
yang di-test sama persis dengan yang diserve, tanpa perlu DB nyata (pool lazy).

## Tiket

- Parent epic: [#1](../../issues/1) — rewrite inventory core ke Rust
- Sub-tiket:
  - [#3](../../issues/3) — 3a totem: arsipkan stack lama (branch + tag totem) ✅
  - [#4](../../issues/4) — 3b scaffold Rust di atas pomace ✅
  - [#5](../../issues/5) — 3c skema stock per (sku, lokasi) + movement + trigger
  - [#6](../../issues/6) — 3d API parity duwet TUI
  - [#7](../../issues/7) — 3e auth sanca (aud `salak`) + redaction pomace
  - [#8](../../issues/8) — 3f emit `rumman.inventory.stock.changed`
  - [#9](../../issues/9) — 3g parity test vs totem (oracle)

## Lisensi

Apache-2.0. Lihat [LICENSE](LICENSE).

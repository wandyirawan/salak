# Salak — Inventory Core Rumman

Salak itu buku kas Rumman: satu sumber kebenaran soal **sku → stock** (per lokasi),
movement, dan mutasi gudang. Di-rewrite ke **Rust** di atas kit [pomace](https://github.com/wandyirawan/pomace) —
Python/FastAPI + Granian yang lama sudah dipensiunkan. Kontrak ekosistem,
struktur, dan status: lihat [AGENTS.md](AGENTS.md) (sumber kebenaran).

> 🗄️ Stack lama (Python/FastAPI + Granian) diarsipkan utuh di branch [`totem`](../../tree/totem)
> (tag `totem-v0`). Riwayat commit utuh — no rewrite, no orphan. Aktif: `main`.

## Status

**API parity duwet (tiket #6) ✅** — scaffold (tiket #4), skema stock +
movement + trigger (tiket #5), domain stok (tiket #5), dan route API:
`POST /stock-in`, `POST /stock-out`, `GET /inventory`, `GET
/inventory/transactions` — kontrak persis yang dipakai TUI duwet.
Belum: auth sanca (#7) — **route masih tanpa token, dev only** — dan event
emission (#8). Kontrak lengkap: [AGENTS.md §3.1](AGENTS.md).

## Cara jalanin

```bash
make db         # postgres 18 dev di localhost:5435 (compose.yaml)
make migrate    # terapkan migrasi (skema stock + movement)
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
make test       # cargo test — config + smoke boot + skema/trigger + route API
make clippy     # cargo clippy --all-targets -- -D warnings
make fmt        # cargo fmt --all
```

Test integrasi (`#[sqlx::test]`, butuh `make db`): `tests/db_stock.rs`
(skema + trigger + domain stok) dan `tests/api_stock.rs` (route parity duwet,
termasuk replika parser ketat `TransactionRow` duwet). Smoke test
(`tests/boot_smoke.rs`) menyusun router via `build_app` — router
yang di-test sama persis dengan yang diserve, tanpa perlu DB nyata (pool lazy).

Contoh hit API:

```bash
curl -X POST localhost:4002/stock-in -H 'content-type: application/json' \
  -d '{"sku":"kaos-polo-01","quantity":10,"warehouse_id":1,"reference_id":"PO-1"}'
curl 'localhost:4002/inventory?sku=kaos-polo-01'
curl 'localhost:4002/inventory/transactions?limit=50'
```

## Tiket

- Parent epic: [#1](../../issues/1) — rewrite inventory core ke Rust
- Sub-tiket:
  - [#3](../../issues/3) — 3a totem: arsipkan stack lama (branch + tag totem) ✅
  - [#4](../../issues/4) — 3b scaffold Rust di atas pomace ✅
  - [#5](../../issues/5) — 3c skema stock per (sku, lokasi) + movement + trigger ✅
  - [#6](../../issues/6) — 3d API parity duwet TUI ✅ (auth menyusul di #7)
  - [#7](../../issues/7) — 3e auth sanca (aud `salak`) + redaction pomace
  - [#8](../../issues/8) — 3f emit `rumman.inventory.stock.changed`
  - [#9](../../issues/9) — 3g parity test vs totem (oracle)

## Lisensi

Apache-2.0. Lihat [LICENSE](LICENSE).

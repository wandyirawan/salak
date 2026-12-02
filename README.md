# Salak — Inventory Core Rumman

Salak itu buku kas Rumman: satu sumber kebenaran soal **sku → stock** (per lokasi),
movement, dan mutasi gudang. Lagi di-rewrite total ke **Rust** di atas kit [pomace](https://github.com/wandyirawan/pomace) —
Python/FastAPI + Granian yang lama sudah dipensiunkan.

> 🗄️ Stack lama (Python/FastAPI + Granian) diarsipkan utuh di branch [`totem`](../../tree/totem)
> (tag `totem-v0`). Riwayat commit utuh — no rewrite, no orphan. Aktif: `main`.

## Kenapa rewrite

Stack lama kepikiran pas mau disambungin ke ekosistem: butuh event bus, auth sanca,
redaction, dan kontrak data yang bisa dipakai bareng orange/duwet/granate. Daripada
nambal, mending dibangun ulang dari fondasi yang sama dengan service lain —
axum + sqlx + tokio di atas pomace, Postgres tetap.

## Tiket

- Parent epic: [#1](../../issues/1) — rewrite inventory core ke Rust
- Sub-tiket:
  - [#3](../../issues/3) — 3a totem: arsipkan stack lama (branch + tag totem) ✅
  - [#4](../../issues/4) — 3b scaffold Rust di atas pomace
  - [#5](../../issues/5) — 3c skema stock per (sku, lokasi) + movement + trigger
  - [#6](../../issues/6) — 3d API parity duwet TUI
  - [#7](../../issues/7) — 3e auth sanca (aud `salak`) + redaction pomace
  - [#8](../../issues/8) — 3f emit `rumman.inventory.stock.changed`
  - [#9](../../issues/9) — 3g parity test vs totem (oracle)

## Lisensi

Apache-2.0. Lihat [LICENSE](LICENSE).

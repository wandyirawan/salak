# Parity vs totem (oracle) — tiket #9

Status: **diverifikasi live, bukan bacaan kode.** Stack lama totem (branch
`totem`, Python/FastAPI/Granian) DIREKAM responsnya 2026-12-02:

1. Worktree sementara `git worktree add /tmp/opencode/salak-totem totem`
   (branch `totem` tidak disentuh).
2. `uv sync` (uv 0.13.7) — semua dep Python terpasang.
3. Postgres sendiri untuk totem, port **5434** (beda dari salak-rs 5435/5436):
   `docker run postgres:17-alpine` user `salak` db `salak`, migrasi via
   `migrate.py` (001–004 apply).
4. Auth totem menuntut JWKS mangosteen (`MANGOSTEEN_JWKS_URL`) — mangosteen
   tidak dijalankan; JWKS tiruan + token RS256 dibuat lokal (script
   `parity-agent`, sub `parity-agent`, role `admin`), server JWKS di
   `127.0.0.1:4199/jwks.json`.
5. Granian di `127.0.0.1:8100` (`app.main:app`), salak-rs `cargo run` di
   `127.0.0.1:4002` (tanpa `IAM_*` → mode dev terbuka, `who` fallback).
6. Urutan request yang SAMA dijalankan di kedua stack; respons asli
   di-commit sebagai fixture: `tests/fixtures/totem/*.json` (envelope
   `{endpoint, request, status, response}` — nilai apa adanya, termasuk
   timestamp capture; field volatil tidak dipatok test).

## Urutan rekon (sama di kedua stack)

| # | Aksi | totem | salak-rs |
|---|---|---|---|
| 1 | stock-in 10 (`reference_id=PO-PARITY-1`, `notes="in 10"`) | 200 row | 200 movement |
| 2 | stock-out 3 (`SO-PARITY-1`) | 200 row | 200 movement |
| 3 | stock-out 2 (`SO-PARITY-2`) | 200 row | 200 movement |
| 4 | **stok akhir** | `real_qty = 5.0` (query DB-nya sendiri) | `/inventory` → `qty = 5` |

**Rekon: IDENTIK (5 == 5).** Dipatok test `tests/parity.rs::
rekon_totem_urutan_sama_akhirnya_sama`.

## Tabel parity per endpoint

| Endpoint (totem) | Identik? | Catatan |
|---|---|---|
| `POST /stock-in` | ✅ semantik | Nilai lolos utuh: qty ↔ delta_qty, `reference_id` ↔ `reference`, `notes` ↔ `reason`, `warehouse_id` angka → `location` teks 1:1. Bentuk respons sengaja beda (shim #6, lihat bawah). |
| `POST /stock-out` | ✅ semantik | Idem; overdraw → **400 `{"detail":"Insufficient stock"}` byte-for-byte sama**. |
| `GET /inventory?sku=` | ✅ semantik | 1 baris `{real_qty}` sama nilainya; kunci totem `product_id`/`warehouse_id` ↔ salak `sku`/`location` (desain #2: join via SKU, lokasi teks). sku tak dikenal → **404 `{"detail":"SKU not found"}` identik**. |
| `GET /inventory` (all) | ✅ | Jumlah baris sama (1). |
| `GET /inventory/transactions?limit=50` | ✅ semantik | Urutan terbaru-dulu sama; per baris `delta_qty` (10, −3, −2), `reference_id`, `notes`, `sku` identik. Field compat duwet (`id` angka, `product_id`, `warehouse_id`) ada di salak dengan nilai shim (lihat bawah). `created_at` ISO-8601 di keduanya (parser-compatible). |

## Divergensi yang DISENGGAJA (jangan "diperbaiki")

- **Respons mutasi**: totem mengembalikan baris mentah
  `inventory_transactions` (`id` serial, `product_id`, `warehouse_id`,
  `delta_qty`, …); salak mengembalikan baris movement (`id` uuid v7,
  `direction`, `sku`, `location_from`/`location_to`, `qty`, `reference`,
  `reason`, `who`, `occurred_at`). Keputusan tiket #6: duwet tidak membaca
  isi respons mutasi; identitas nyata salak = `movement_id`, arah = kaki
  lokasi eksplisit.
- **`id` transactions**: totem = serial DB (3, 2, 1 — ikut ORDER BY DESC);
  salak = nomor urut baris respons (1, 2, 3). Nilai tidak dipakai duwet;
  identitas nyata `movement_id`.
- **`product_id`/`warehouse_id` transactions**: totem = id nyata; salak = 0
  (shim agar parser ketat `TransactionRow` duwet lolos). Master produk/
  gudang milik katalog granate (tiket #2), bukan salak.
- **`product_name`**: totem = nama produk (join `products`); salak = `null`
  (katalog, bukan salak).
- **`delta_qty`/`real_qty` numerik**: totem `NUMERIC(15,2)` → JSON float
  (`10.0`); salak integer (`10`). JSON number, parser duwet
  (`serde_json::Number`) makan keduanya.
- **Error 500**: totem membocorkan `str(e)` DB; salak =
  `{"detail":"Internal server error"}` (jangan bocorkan detail DB).
- **401**: totem semua route dijaga → `{"detail":"Not authenticated"}`;
  salak route baca terbuka + mutasi dijaga JWT pomace (tiket #7; dev tanpa
  `IAM_*` = terbuka). Beda desain, bukan kelalaian.

## TIDAK dibandingkan (dan alasannya)

- `/products`, `/categories`, `/warehouses`, `/products/bulk-upload`,
  `/products/template`, `/auth/login` totem — master data & registrasi
  bukan scope salak (katalog granate, tiket #2); salak hanya menyimpan
  berapa isi produk, bukan apa itu produknya.
- `/health` totem — shape health salak diatur pomace (`/healthz`,
  `/readyz`), bukan kontrak duwet.
- Bulk upload/MinIO — tidak ada padanan di salak (media milik granate).
- Alur login end-to-end — butuh IAM sungguhan; di sini JWKS tiruan untuk
  memenuhi dependency totem, dan auth salak sudah diuji sendiri
  (`tests/api_auth.rs`, tiket #7).

## CI

totem **tidak pernah** berjalan di CI — hanya referensi manual. Semua test
salak-rs (termasuk `tests/parity.rs` yang mem-ping fixture capture di atas)
hijau tanpa totem; fixture adalah file JSON statis di-commit.

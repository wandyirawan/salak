# AGENTS.md — Salak (Inventory Core Rumman · Rust + PostgreSQL)

Dokumen ini **sumber kebenaran** salak. Baca utuh sebelum menulis kode.
Stack lama (Python/FastAPI) diarsipkan utuh di branch `totem` — hanya
referensi, jangan jadi dasar keputusan baru.

---

## 1. Apa yang dibangun

Salak = buku kas Rumman: satu sumber kebenaran soal **sku → stock** (per
lokasi), movement, dan mutasi gudang. Ditulis ulang di Rust di atas kit
[pomace](https://github.com/wandyirawan/pomace) supaya lahir dengan fondasi
yang sama dengan service saudara: axum + sqlx + tokio, auth sanca, telemetry,
health, registry fail-closed — semua wiring non-DB datang dari pomace, bukan
ditulis ulang di sini.

- **Katalog (pome) menyimpan apa itu produk. Salak menyimpan berapa isinya.**
  Keduanya berjumpa lewat **SKU** — string lowercase slug, immutable, tidak
  pernah diubah setelah dibuat. Join antar service pakai SKU, bukan id
  internal (id boleh beda antar service).
- API parity duwet TUI masuk tiket #6 — salak awalnya dibaca/mutasi dari TUI
  duwet, jadi bentuk respons mengikuti kebutuhan itu.

### Status saat ini (tiket #7)

**Auth sanca + redaksi pomace.** Yang sudah ada: crate Rust (edition 2024),
wiring pomace `boot()`, config fail-fast, pool sqlx, CLI `serve`/`migrate`,
compose dev DB, skema stock + movement + trigger (tiket #5), domain stok
(tiket #5), route API parity duwet (tiket #6): `POST /stock-in`,
`POST /stock-out`, `GET /inventory`, `GET /inventory/transactions` (lihat
§3.1 API), dan **auth sanca (tiket #7)**: JWT RS256 via JWKS IAM
(`pomace::auth`), gate role pada route mutasi, proxy `/auth/login` untuk
duwet, `who` = klaim `sub`. Redaksi log menyala default `strict` lewat
pomace `boot()` (rev pin dinaikkan ke `1515934` secara sadar — lihat §4).
**Belum ada: registry pomace (skeleton di pomace; enforcement scope-based,
salak memakai gate role `MUTATING_ROLES` dulu — tiket menyusul), event
emission (tiket #8).**

## 3.1 API (parity duwet, tiket #6)

Sumber kontrak: TUI duwet (`duwet/src/main.rs`) + arsip totem. Product
master (products/categories/warehouses) **bukan** route salak — milik
katalog granate (tiket #2); tab Products/Categories/Warehouses duwet
menunjuk katalog.

| Route | Method | Request | Response | Error |
|---|---|---|---|---|
| `/stock-in` | POST | `{sku, quantity, warehouse_id (angka|string), reference_id?, notes?, location?}` | baris movement `{id: uuid, direction, sku, location_from, location_to, qty, reference, reason, who, occurred_at}` | 400 `{"detail": "..."}`; 500 `{"detail": "Internal server error"}` |
| `/stock-out` | POST | idem | idem | 400 `{"detail": "Insufficient stock"}` (stok kurang — teks persis totem) |
| `/inventory` | GET | `?sku=&location=` (sku kosong = semua) | array `{sku, location, qty, real_qty}`; sku tak dikenal → 404 `{"detail": "SKU not found"}` | 400/404/500 |
| `/inventory/transactions` | GET | `?limit=` (default 50, maks 200), `?sku=` | array baris compat duwet | 400/500 |

Shim compat yang disengaja (jangan dihapus sampai duwet dimigrasi):

- **`warehouse_id` angka → `location` teks.** Duwet mengirim `warehouse_id`
  bilangan; salak menyimpan lokasi sebagai teks. Angka dipetakan 1:1 ke
  string lokasi (`1` → `"1"`). Jalur native: field `location` teks.
- **Baris transactions** menambahkan `id`/`product_id`/`warehouse_id`
  numerik agar parser ketat `TransactionRow` duwet lolos: `id` = nomor urut
  baris respons (bukan identitas), `product_id`/`warehouse_id` = 0.
  Identitas nyata: `movement_id` (uuid v7); kaki lokasi: `location_from`/
  `location_to`; `delta_qty` bertanda (`out` negatif, `transfer` 0 karena
  dua kaki, lainnya positif); `product_name` = null (milik katalog).
- **`who` = klaim `sub` token** (tiket #7). Fallback `system:duwet` hanya
  menyala saat middleware auth tidak terpasang (dev tanpa env `IAM_*`);
  `sub` wajib di validasi pomace, jadi dengan token valid `who` selalu sub.

### Auth (tiket #7)

Dikonfirmasi dari duwet-ref (`duwet/src/main.rs`): duwet `POST /auth/login`
dengan `{email, password}` (tanpa app_slug), membaca `access_token`, lalu
semua request berikutnya membawa header `Authorization: Bearer <token>`
(16 call-site). Tidak ada pemanggilan endpoint profil.

- **Verifikasi**: `pomace::auth::jwt_middleware` (RS256, JWKS IAM, `kid`
  wajib, refresh sekali saat `kid` tak dikenal). `AuthState::from_config`
  fetch JWKS sekali di boot — gagal = mati di boot (fail-closed).
- **Gate mutasi**: middleware hanya dipasang pada `POST /stock-in` +
  `POST /stock-out`; role token dicek terhadap `MUTATING_ROLES` (default
  `admin,superadmin`). Route baca (`GET /inventory*`) tetap terbuka —
  disengaja, karena duwet masih kirim token kosong (`app.token` belum
  di-wire lewat channel di TUI-nya); kalau semua route dijaga sekarang,
  TUI mati sebelum TODO itu beres. Teks persis totem di route mutasi
  tidak berubah; 401/403 dari middleware berbadan kosong, duwet
  menampilkannya apa adanya di status bar.
- **`/auth/login`** (`src/api/auth.rs`): proxy ke `{IAM_URL}/api/auth/login`,
  menambahkan `app_slug` salak (`IAM_APP_SLUG`, default `salak`) — duwet
  mengirim login tanpa slug, sanca menuntut slug. Respons token IAM
  diteruskan (`access_token`/`refresh_token`/`expires_in`). Error tetap
  bentuk `{"detail": ...}`: IAM tidak dikonfigurasi → 503, IAM tidak
  bisa dihubungi → 502, IAM menolak → status diteruskan. Publik karena
  dipakai sebelum pegang token. Register/profil tidak diproksi (duwet
  tidak memakai; registrasi user/app = urusan operator, lihat bawah).
- **Audience**: `IAM_JWT_AUDIENCE=salak` (slug app di sanca). Token dari
  app lain ditolak.
- **Redaksi log**: pomace `boot()` menyalakan `RedactionLevel::Strict`
  secara default (field `password`/`token`/`secret` → `***REDACTED***`,
  rule regex bawaan). Tidak ada wiring tambahan di salak — jangan set
  `REDACTION_LEVEL=none` di prod.
- **Registrasi app di sanca**: langkah deployment, bukan kode — daftarkan
  app slug `salak` di DB sanca (via console/CLI sanca) supaya aud `salak`
  dan `app_slug=salak` diterima IAM.

## 2. Invariant yang tidak boleh dilanggar

1. **SKU immutable.** Buku kas hanya sah kalau kuncinya tidak berubah. Pindah
   SKU = movement, bukan update field.
2. **Stock adalah turunan movement.** Skema akhir di tiket #5, tapi arahnya:
   `stock` per `(sku, lokasi)` boleh di-cache/di-trigger, sumber kebenarannya
   log movement. Tidak ada penulisan stock langsung yang melewati movement.
3. **Fail-closed.** Env wajib kosong = mati di boot (`config.rs` fail-fast).
   Route tak terdaftar di registry pomace = tertutup. Auth middleware tidak
   dipasang setengah-setengah.
4. **SQL ditulis tangan, dicek saat compile** lewat macro sqlx (`query!`/
   `query_as!`) — pola sanca. Tidak ada ORM, tidak ada query yang dirakit
   runtime. Cache `.sqlx/` di-commit supaya build tetap hijau tanpa DB.
5. **Migrasi hanya lewat `sqlx migrate`** (`make migrate` atau subcommand
   `salak migrate`). Tidak ada DDL manual di psql.
6. **Business logic tidak masuk pomace.** Apa pun tentang stock/movement/
   vallet hidup di salak, di `domain/`.

## 3. Struktur direktori + aturan dependency

Aturan arah dependency (tidak boleh ada siklus):

```
api/        transport: parse request, validasi bentuk, encode JSON
    ↓
domain/     use-case: aturan kas, transaksi, urutan langkah
    ↓
db/         primitif: SQL bertipe (query!), pool
    ↓
config.rs  state.rs  startup.rs  infrastruktur
```

- `api/` **tidak merender HTML** — salak service-to-service + TUI duwet
  (JSON), tidak ada console seperti sanca. Ini membedakan salak dari sanca:
  satu muka, bukan dua.
- `db/` tidak boleh `use crate::api` atau `crate::domain`. Hanya SQL + tipe.
- `domain/` (tiket #5) boleh memanggil `db/`, tidak merender HTML.
- `api/` hanya memanggil `domain/`.
- Tanpa `mod.rs` — gaya Rust 2018+: `api.rs` + `api/`, `db.rs` + `db/`.

```
~/Sandbox/salak/
├── AGENTS.md                  # dokumen ini
├── Cargo.toml                 # pomace (git, rev pin) + axum 0.8 + sqlx 0.9
├── Cargo.lock                 # di-commit (ini aplikasi, bukan library)
├── rust-toolchain.toml        # pin 1.99.1 + clippy + rustfmt
├── .env.example               # nama variabel, tanpa nilai
├── compose.yaml               # postgres 18 dev, port 5435 (beda dari sanca 5433)
├── Makefile                   # db, dev, migrate, prepare, test, clippy
├── migrations/                # 0001 stock+movement, 0002 trigger (tiket #5)
├── src/
│   ├── main.rs                # parse CLI → serve | migrate
│   ├── lib.rs                 # deklarasi modul (crate lib, untuk tests/)
│   ├── cli.rs                 # clap derive: serve | migrate (pola sanca)
│   ├── config.rs              # env → Config, fail-fast, lewat pomace::config
│   ├── state.rs               # AppState { cfg, pool, auth? }
│   ├── startup.rs             # build_app() → Router; run() → serve
│   ├── api.rs                 # router: gate auth mutasi + route parity duwet
│   ├── api/auth.rs            # proxy /auth/login → IAM (app_slug salak)
│   ├── api/stock.rs           # handler /stock-in|out, /inventory*, error `{"detail"}`
│   └── db.rs                  # pool init (eager + lazy); query di tiket #5
├── tests/
│   ├── config.rs              # fail-fast config (reader tiruan, no env race)
│   ├── boot_smoke.rs          # build_app: healthz 200, readyz 503 sebelum ready
│   ├── db_stock.rs            # skema + trigger + domain stok (sqlx::test)
│   └── api_stock.rs           # route parity duwet + parser ketat duwet (sqlx::test)
└── .github/workflows/ci.yml   # fmt + clippy -D warnings + test
```

### Resep menambah satu fitur (tiket #5/#6 ke depan)

1. `migrations/000N_*.sql` → `make migrate`
2. `src/db/<area>.rs` — query bertype `query_as!`
3. `src/domain/<area>.rs` — use-case + validasi bisnis
4. `src/api/<area>.rs` — handler tipis + daftarkan route
5. Registry pomace: daftarkan route + permission sebelum bisa di-hit
6. `make prepare` (refresh `.sqlx`) → `make fmt clippy test` → commit

## 4. Stack

| Layer | Pilihan | Versi |
|---|---|---|
| Rust | edition 2024, rustc | 1.99.1 (pinned di rust-toolchain.toml) |
| Kit | pomace (git, rev pin) | `1515934c97ef52a500ea7a25b59a8ca99e02349f` |
| HTTP | axum | 0.8.9 |
| Async | tokio | 1.54.1 |
| DB | sqlx (postgres, macros, migrate, uuid, time, tls-rustls) | 0.9.0 |
| Migrasi | sqlx-cli | 0.9.x |
| Serialisasi | serde + serde_json | 1.0.229 |
| Log | tracing + tracing-subscriber | 0.1.44 / 0.3.23 (via pomace) |
| CLI | clap (derive) | 4.6.7 |
| Error di lapisan bootstrap | anyhow | 1 |
| ID | uuid v7 | 1.29.0 |
| DB | PostgreSQL | 18 |

Versi mengikuti sanca/pomace — jangan menebak versi baru sebelum sanca
bergeser. **Dependency pomace di-pin ke rev** (bukan `branch = "main"`)
supaya build salak tidak ikut bergerak saat pomace masih pre-1.0; naikkan rev
secara sadar per commit, bukan pasif. Saat pomace rilis tag, pindah ke tag.

**Catatan naik pin (tiket #7):** rev dinaikkan `0ed7b6b` → `1515934`
(satu commit: redaction engine + layer otomatis di `boot()`). Alasan:
tiket #7 menuntut redaksi menyala default — dengan rev ini `Boot::redaction`
bernilai `Strict` tanpa wiring di salak; pin lama tidak punya redaksi sama
sekali. Satu-satunya commit, dipilih sadar, sesuai aturan di atas.

## 5. Konfigurasi env

Fail-fast: env wajib kosong = proses mati di boot, bukan 500 di request
pertama. Semua bacaan lewat helper `pomace::config` (`required_env` /
`optional_env`; nilai kosong `FOO=` dianggap tidak diset).

| Env | Wajib | Default | Isi |
|---|---|---|---|
| `DATABASE_URL` | ✅ | — | `postgres://salak:salak@localhost:5435/salak_dev` |
| `SALAK_BIND` | — | `127.0.0.1:4002` | alamat listen (4002 = port warisan salak) |
| `LOG_FORMAT` | — | `pretty` | `pretty` di dev, `json` di prod (dibaca pomace telemetry) |
| `RUST_LOG` | — | `info` | filter tracing, mis. `info,salak::db=debug` |
| `IAM_URL` | — | — | base URL IAM sanca; dengan `IAM_JWKS_URL` → auth dipasang |
| `IAM_JWKS_URL` | — | — | `IAM_URL + /.well-known/jwks.json`; fetch sekali di boot |
| `IAM_JWT_ISSUER` | — | — | opsional, dicek hanya kalau diset |
| `IAM_JWT_AUDIENCE` | — | — | app slug `salak`; aud tetap wajib ada di token walau tidak diset |
| `IAM_APP_SLUG` | — | `salak` | slug app yang disuntikkan body `/auth/login` |
| `MUTATING_ROLES` | — | `admin,superadmin` | role yang boleh mutasi; `["*"]` = semua role |

Aturan IAM_*: **keduanya kosong atau keduanya terisi** — setengah config
lebih berbahaya daripada tidak ada. `IAM_*` tidak diset = middleware auth
tidak terpasang dan route mutasi terbuka (dev only; di prod wajib diset).
`REDACTION_LEVEL`/`REDACTION_CONFIG` dibaca pomace `boot()` — default
`strict`, jangan diset `none` di prod.

**Belum dibaca di config (dipasang saat tiket terkait):**

- `S3_*` — inventory core tidak menyentuh object store; kontrak media milik
  granate. Jangan tambah pembacaan env S3 sebelum ada tiket yang butuh.
- `RUST_LOG` dsb dibaca pomace, bukan di `config.rs`.

## 6. Alur kerja dev

```bash
make db        # postgres 18 di 5435 (compose.yaml)
make migrate   # sqlx migrate run (kosong untuk sekarang)
make dev       # cargo watch, restart saat src/ atau migrations/ berubah
make test      # cargo test
make clippy    # cargo clippy --all-targets -- -D warnings
```

- Test config pakai **reader tiruan** (map), bukan `std::env` — mengutak-atik
  env proses racy antar test. Semantik `optional_env` (kosong = unset)
  ditiru di reader, jadi test mendekripsikan perilaku env nyata.
- `build_app()` dipisah dari `run()` supaya test smoke menyusun router yang
  sama persis dengan yang diserve (pola `startup.rs` sanca).
- `connect_lazy` untuk test wiring: pool tidak membuka koneksi sampai query
  pertama, jadi smoke test hijau tanpa DB nyata.
- Setelah migrasi pertama ada: `make prepare` → commit `.sqlx/`.

## 7. Kontrak event (nanti, tiket #8)

Mengikuti kontrak pomace AGENTS.md §3 — topik `rumman.<domain>.<event>`,
envelope `{event_id, occurred_at, producer, data}`, SKU immutable sebagai
join key. Salak adalah **producer** untuk domain `inventory`:

- `rumman.inventory.stock.changed` — stock per `(sku, lokasi)` berubah.
- `rumman.inventory.stock.low` — opsional, kalau threshold dipakai.

Belum ada transport resmi (v0). Jangan menulis producer sebelum tiket #8;
nama topik di atas dikunci sekarang supaya konsumen (orange, duku) tahu apa
yang boleh didengarkan.

## 8. Keputusan terbuka

1. **Skema stock per `(sku, lokasi)` + movement + trigger** — tiket #5.
   Invariant §2.2 di atas membatasi bentuknya.
2. **Parity API duwet** — tiket #6; bentuk respons mengikuti TUI duwet.
3. **Auth sanca + redaction pomace** — tiket #7 ✅: mutasi dijaga JWT
   (role `MUTATING_ROLES`), baca tetap terbuka sampai duwet mengirim token
   sungguhan; `who` = `sub`; redaksi strict default pomace.
4. **Registry pomace** — masih skeleton (enforcement berbasis `scope`);
   salak memakai gate role `MUTATING_ROLES` dari `jwt_middleware`. Sinkron
   permission katalog → sanca menyusul tiket sendiri.

Diperiksa: 2026-12-02 — auth sanca + redaksi (tiket #7).

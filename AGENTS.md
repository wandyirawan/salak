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

### Status saat ini (tiket #9)

**Parity vs totem terverifikasi live.** Stack lama (branch `totem`,
Python/FastAPI/Granian) dijalankan lokal dari worktree sementara — granian
:8100, postgres sendiri :5434, JWKS tiruan (mangosteen tidak dijalankan) —
dan urutan movement yang SAMA (in 10 → out 3 → out 2) dijalani kedua stack:
stok akhir identik (5 == 5), error shape byte-for-byte sama
(`{"detail":"Insufficient stock"}` 400, `{"detail":"SKU not found"}` 404).
Sampel respons asli totem di-commit sebagai fixture
(`tests/fixtures/totem/`) dan dipatok test `tests/parity.rs` — CI tetap
hijau tanpa totem (totem hanya referensi manual). Checklist lengkap +
tabel parity + divergensi disengaja: `tests/parity.md`.

Sebelumnya (tiket #8):

**Event emission: transactional outbox + worker NATS.** Yang sudah ada:
crate Rust (edition 2024), wiring pomace `boot()`, config fail-fast, pool
sqlx, CLI `serve`/`migrate`, compose dev DB, skema stock + movement +
trigger (tiket #5), domain stok (tiket #5), route API parity duwet (tiket
#6): `POST /stock-in`, `POST /stock-out`, `GET /inventory`,
`GET /inventory/transactions` (lihat §3.1 API), **auth sanca (tiket #7)**:
JWT RS256 via JWKS IAM (`pomace::auth`), gate role pada route mutasi, proxy
`/auth/login` untuk duwet, `who` = klaim `sub` — dan **event emission
(tiket #8)**: setiap movement menulis baris `event_outbox` DI TRANSAKSI
YANG SAMA (§7), worker tokio mem-poll dan menerbitkan
`rumman.inventory.stock.changed` ke NATS dengan envelope v0 pomace §3 +
header `Nats-Msg-Id` (dedupe). `NATS_URL` tidak diset = worker mati dengan
warning boot (pola "auth warn" #7), event tertahan di outbox. Redaksi log
menyala default `strict` lewat pomace `boot()` (rev pin `1515934`).
**Konsumen GR (tiket #11):** salak sekarang juga **consumer**
`rumman.procurement.goods_received`. Dokumen GR dari belimbing diterjemahkan
jadi movement `in` (idempotent per `event_id`), dengan jejak dokumen
`reference_type = 'goods_receipt'` + `reference_id = <gr_id>`. Event yang
tidak sah masuk `consumer_dead_letter` (tidak di-skip diam-diam); error DB
sementara tidak di-ACK supaya JetStream retry. Kode: `src/consumer.rs` +
`src/domain/goods_receipt.rs`, migrasi `0004`.
**Konsumen katalog (tiket #13):** salak juga **consumer**
`rumman.catalog.*` dari lengkeng ke cache `known_skus` (migrasi `0005`):
`variant.created` meng-upsert SKU, `product.archived` menandai semua SKU
produk itu `archived`, `product.created`/`updated` hanya dedupe tanpa
baris cache (payload produk tidak membawa SKU). Cek SKU asing di jalur
movement = **warning saja** (keputusan terkunci): movement tetap berhasil
persis seperti sebelumnya, dan cache kosong (standalone) = tanpa
peringatan. Kode: `src/catalog_consumer.rs` + `src/domain/catalog.rs` +
`src/db/known_sku.rs`. Kontrak di §7.
**Cache human-readable (tiket #14):** `known_skus` diperluas (migrasi
`0006`) dengan `product_name` + `variant_label` (dari `option_values`,
format `kunci: nilai` terurut kunci) — tetap cache Postgres, tanpa
Valkey/Redis. `product.created`/`updated` menyimpan nama ke staging
`known_products` (event produk bisa datang sebelum variannya; payload
varian tidak membawa nama) lalu menyalinnya ke baris `known_skus`.
`/inventory` + `/inventory/transactions` mengekspos nama/label
(null bila SKU asing), dan `GET /known-skus?limit=&offset=` mendaftar
SKU dikenal yang masih aktif (arsip tersaring) untuk sheet opname &
autocomplete.
**Koreksi bertanda (tiket #15):** `POST /stock-adjust` (gate mutasi sama
seperti stock-in/out) menerima `delta` non-nol + sku + lokasi +
`reference`/`reference_id` + `notes`/`reason`. Delta > 0 dicatat
movement `adjust` (domain `adjust()` kini menerima reference); delta
< 0 dicatat `out` reason opname (notes pemanggil bila diisi) dengan
magnitude sama — qty per movement selalu > 0. Delta 0 = 400; stok
kurang ditolak trigger (rollback tanpa outbox); SKU asing tetap
warning-only.
**Opname-lite UMKM (tiket #16):** TANPA sesi/draft/approve/freeze.
`GET /opname-sheet?location=&limit=&offset=` mendaftar semua SKU
dikenal yang aktif (termasuk qty 0) × qty sistem per lokasi.
`POST /opname` (gate mutasi sama) menerima `opname_id` (idempotency
key klien, wajib), `location`, `counts: [{sku, qty_physical}]`,
`reference`/`notes` opsional — hanya varians diterapkan sebagai
movement `adjust`/`out` reason opname dalam SATU tx bersama klaim
`processed_opname` (migrasi `0007`) + outbox per movement. Replay
`opname_id` sama = sukses `duplicate: true` tanpa movement ganda;
gagal validasi (qty_physical < 0, SKU ganda, SKU di luar `known_skus`
atau `archived` — di jalur opname ini error per baris, bukan
warning-only) = rollback utuh nol movement, klaim ikut hilang.

**Belum ada: registry pomace (skeleton di pomace; enforcement scope-based,
salak memakai gate role `MUTATING_ROLES` dulu — tiket menyusul).**

## 3.1 API (parity duwet, tiket #6)

Sumber kontrak: TUI duwet (`duwet/src/main.rs`) + arsip totem. Product
master (products/categories/warehouses) **bukan** route salak — milik
katalog granate (tiket #2); tab Products/Categories/Warehouses duwet
menunjuk katalog.

| Route | Method | Request | Response | Error |
|---|---|---|---|---|
| `/stock-in` | POST | `{sku, quantity, warehouse_id (angka|string), reference_id?, notes?, location?}` | baris movement `{id: uuid, direction, sku, location_from, location_to, qty, reference, reason, who, occurred_at}` | 400 `{"detail": "..."}`; 500 `{"detail": "Internal server error"}` |
| `/stock-out` | POST | idem | idem | 400 `{"detail": "Insufficient stock"}` (stok kurang — teks persis totem) |
| `/stock-adjust` | POST | `{sku, delta (non-nol), location\|warehouse_id, reference\|reference_id?, notes\|reason?}` | baris movement (`adjust` bila delta > 0; `out` reason opname bila < 0), qty selalu > 0 | 400 delta nol / `{"detail": "Insufficient stock"}` |
| `/inventory` | GET | `?sku=&location=` (sku kosong = semua) | array `{sku, location, qty, real_qty, product_name, variant_label}` (nama/label cache #14, null bila SKU asing); sku tak dikenal → 404 `{"detail": "SKU not found"}` | 400/404/500 |
| `/inventory/transactions` | GET | `?limit=` (default 50, maks 200), `?sku=` | array baris compat duwet + `product_name`/`variant_label` (#14) | 400/500 |
| `/known-skus` | GET | `?limit=` (default 100, maks 500), `?offset=` (default 0) | array SKU dikenal katalog yang aktif `{sku, product_id, variant_id, status, product_name, variant_label}` (#14) | 500 |
| `/opname-sheet` | GET | `?location=` (wajib), `?limit=` (default 100, maks 500), `?offset=` | array `{sku, location, qty_system, product_name, variant_label}` — semua SKU dikenal aktif incl. qty 0 (#16) | 400/500 |
| `/opname` | POST | `{opname_id, location, counts: [{sku, qty_physical}], reference?, notes?\|reason?}` | `{opname_id, location, duplicate, applied: [{sku, qty_system, qty_physical, delta, movement_id}], movements_applied}` (#16) | 400 (validasi per baris)/500 |

Shim compat yang disengaja (jangan dihapus sampai duwet dimigrasi):

- **`warehouse_id` angka → `location` teks.** Duwet mengirim `warehouse_id`
  bilangan; salak menyimpan lokasi sebagai teks. Angka dipetakan 1:1 ke
  string lokasi (`1` → `"1"`). Jalur native: field `location` teks.
- **Baris transactions** menambahkan `id`/`product_id`/`warehouse_id`
  numerik agar parser ketat `TransactionRow` duwet lolos: `id` = nomor urut
  baris respons (bukan identitas), `product_id`/`warehouse_id` = 0.
  Identitas nyata: `movement_id` (uuid v7); kaki lokasi: `location_from`/
  `location_to`; `delta_qty` bertanda (`out` negatif, `transfer` 0 karena
  dua kaki, lainnya positif); `product_name` = null bila SKU tidak ada
di cache `known_skus` (#14; sebelumnya selalu null).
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
  `POST /stock-out` + `POST /stock-adjust` (#15) + `POST /opname` (#16); role token dicek terhadap `MUTATING_ROLES` (default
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
- `events.rs` (tiket #8) = infrastruktur: tipe envelope + worker NATS.
  `domain/` memanggil `events::enqueue_stock_changed` (satu tx dengan
  movement); `events` memanggil `db/outbox` — tidak ada arah balik.
- Tanpa `mod.rs` — gaya Rust 2018+: `api.rs` + `api/`, `db.rs` + `db/`.

```
~/Sandbox/salak/
├── AGENTS.md                  # dokumen ini
├── Cargo.toml                 # pomace (git, rev pin) + axum 0.8 + sqlx 0.9 + async-nats
├── Cargo.lock                 # di-commit (ini aplikasi, bukan library)
├── rust-toolchain.toml        # pin 1.99.1 + clippy + rustfmt
├── .env.example               # nama variabel, tanpa nilai
├── compose.yaml               # postgres 18 dev (5435) + nats dev (4225, tiket #8)
├── Makefile                   # db, nats, dev, migrate, prepare, test, clippy
├── migrations/                # 0001 stock+movement, 0002 trigger (#5), 0003 outbox (#8),
│                              # 0004 konsumen GR (#11), 0005 known_skus (#13),
│                              # 0006 known_skus human-readable (#14),
│                              # 0007 processed_opname (#16)
├── src/
│   ├── main.rs                # parse CLI → serve | migrate
│   ├── lib.rs                 # deklarasi modul (crate lib, untuk tests/)
│   ├── cli.rs                 # clap derive: serve | migrate (pola sanca)
│   ├── config.rs              # env → Config, fail-fast, lewat pomace::config
│   ├── state.rs               # AppState { cfg, pool, auth? }
│   ├── startup.rs             # build_app() → Router; run() → serve + spawn worker
│   ├── api.rs                 # router: gate auth mutasi + route parity duwet
│   ├── api/auth.rs            # proxy /auth/login → IAM (app_slug salak)
│   ├── api/stock.rs           # handler /stock-in|out|adjust, /inventory*, /known-skus, error `{"detail"}`
│   ├── api/opname.rs          # handler /opname-sheet + /opname (tiket #16)
│   ├── db.rs                  # pool init (eager + lazy)
│   ├── db/movement.rs         # insert + riwayat movement (tiket #5/#6)
│   ├── db/stock.rs            # baca stock (tiket #5)
│   ├── db/outbox.rs           # event_outbox: enqueue/poll/mark (tiket #8)
│   ├── db/known_sku.rs        # cache known_skus: upsert/arsip/status + nama/label + sheet (#13/#14/#16)
│   ├── db/opname.rs           # klaim processed_opname (tiket #16)
│   ├── catalog_consumer.rs    # konsumen rumman.catalog.* (tiket #13)
│   ├── domain/catalog.rs      # use-case cache katalog + warn SKU asing (#13)
│   ├── domain/opname.rs       # use-case opname-lite: sheet + apply varians satu tx (#16)
│   ├── domain/goods_receipt.rs # use-case GR -> movement (tiket #11)
│   ├── domain/stock.rs        # use-case stok; record() = movement + outbox SATU tx
│   └── events.rs              # envelope v0 + worker outbox → NATS (tiket #8)
├── tests/
│   ├── config.rs              # fail-fast config (reader tiruan, no env race)
│   ├── boot_smoke.rs          # build_app: healthz 200, readyz 503 sebelum ready
│   ├── db_stock.rs            # skema + trigger + domain stok (sqlx::test)
│   ├── db_outbox.rs           # outbox di tx yang sama + rollback (sqlx::test)
│   ├── api_stock.rs           # route parity duwet + parser ketat duwet (sqlx::test)
│   ├── api_auth.rs            # auth: 401/403/200 + proxy login
│   ├── events_nats.rs         # worker → nats nyata (gate NATS_TEST_URL, skip tanpa)
│   ├── parity.rs              # parity vs totem (tiket #9): rekon + error shape vs fixture
│   └── fixtures/totem/        # capture respons asli totem 2026-12-02 (tiket #9)
└── .github/workflows/ci.yml   # fmt + clippy -D warnings + test (postgres + nats)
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
| Event | async-nats | 0.53.0 |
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
| `NATS_URL` | — | — | server NATS (`nats://localhost:4225` dev compose); diset = outbox worker + konsumen `goods_received` + konsumen katalog menyala; tidak diset = ketiganya mati + warning (event tertahan / GR tidak dikonsumsi / cache katalog tidak terisi) |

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
make nats      # nats dev di 4225 (untuk test event, tiket #8)
make migrate   # sqlx migrate run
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
- Test event (`tests/events_nats.rs`) memakai **nats server nyata**, bukan
  mock: gate `NATS_TEST_URL` — tidak diset = test skip (dev tanpa NATS
  tetap hijau), diset (mis. `NATS_TEST_URL=nats://localhost:4225 make test`
  setelah `make nats`) = worker diuji end-to-end. CI memasang service nats
  dan selalu set `NATS_TEST_URL`.
- Test berjalan paralel di satu server NATS; subscriber wildcard menerima
  pesan test lain — test menyaring berdasarkan `event_id` sendiri
  (`tunggu_event`).
- Setelah migrasi/query baru: `make prepare` → commit `.sqlx/`.

## 7. Kontrak event (tiket #8 ✅)

Kontrak v0 `pomace/AGENTS.md §3` — topik `rumman.<domain>.<event>`,
envelope `{event_id, occurred_at, producer, data}` (bentuk TIDAK pernah
berubah), SKU immutable sebagai join key. Salak producer untuk domain
`inventory`:

- `rumman.inventory.stock.changed` — stock per `(sku, lokasi)` berubah
  (implemented; `data` = `{sku, location_from, location_to, direction,
  qty, reason, reference, who}`).
- `rumman.inventory.stock.low` — opsional, kalau threshold dipakai
  (belum).

Salak juga **konsumen** (tiket #11):

- `rumman.procurement.goods_received` → movement `in` per baris GR.
  Stream `RUMMAN_PROCUREMENT` (jambu), durable `salak-goods-received`.
  `reference_type/reference_id` = `goods_receipt` / id GR; `who` =
  `received_by` (fallback `system:belimbing`). Dedupe `event_id` di
  `processed_events` (satu TX dengan movement).

Salak juga **konsumen katalog** (tiket #13, producer lengkeng):

- `rumman.catalog.variant.created` → upsert `known_skus`
  (`data` = `{variant_id, product_id, sku, status, option_values,
  base_unit_id}`; `event_id` = id varian). Satu-satunya event pembawa SKU.
  Label varian (#14) = `option_values` terurut kunci `kunci: nilai`.
- `rumman.catalog.product.archived` → semua baris `known_skus` produk itu
  (`data.product_id`) berstatus `archived`.
- `rumman.catalog.product.created` / `product.updated` → nama produk
  (`data.name`, #14) disimpan ke staging `known_products` + disalin ke
  baris `known_skus` yang sudah ada; tanpa SKU tetap tanpa baris
  `known_skus` (payload produk tidak membawa SKU; SKU menyusul lewat
  `variant.created`).

Stream `RUMMAN_CATALOG` (jambu), durable `salak-catalog`, filter
`rumman.catalog.>`. Payload tidak sah (sku bukan slug, field wajib hilang,
topik tak dikenal) → `consumer_dead_letter` disimpan utuh + ACK; error DB
sementara → tidak di-ACK (JetStream retry). Skema `known_skus` (0005):
`sku` PK (CHECK slug sama dengan `stock`/`movement`), `product_id`,
`variant_id`, `status` teks bebas dari katalog, `seen_at`/`updated_at`;
0006 menambah `product_name`/`variant_label` nullable + staging
`known_products` (`product_id` PK, `product_name`) untuk nama yang
datang sebelum SKU-nya.

**Aturan peringatan SKU (keputusan terkunci):** di jalur pembuatan movement
(`domain::stock::record` — mencakup stock-in/out/transfer/adjust/return),
kalau cache **tidak kosong** dan SKU tidak ada di `known_skus` atau
statusnya `archived` → `tracing::warn!` dengan sku, **movement tetap
berhasil persis seperti sebelumnya** (tidak ada penolakan, tidak ada
perubahan bentuk respons/error API). Cache kosong = salak standalone
tanpa lengkeng → tanpa peringatan. Bentuk API parity (§3.1) tidak berubah.

### Mekanisme: transactional outbox

**Keputusan** (tiket #8): baris `event_outbox` ditulis **di transaksi yang
sama** dengan insert movement (`domain/stock.rs::record`), worker tokio
(`src/events.rs`) mem-poll baris `published_at IS NULL`, publish ke NATS
(`async-nats`, env `NATS_URL`), lalu menandai `published_at`.

Kenapa bukan publish setelah commit: itu bisa **kehilangan event** — proses
mati di antara commit dan publish, event hilang selamanya. Outbox menjamin
"commit movement = event dijamin akan terbit": NATS mati berapa lama pun,
event tertahan di tabel dan terbit begitu NATS pulih. Harga: satu tabel +
partial index + worker 1 detik. Tradeoff pengiriman jadi **at-least-once**
(publish sukses lalu crash sebelum `mark_published` = event terbit ulang)
— ditangani server: producer wajib set header `Nats-Msg-Id: <event_id>`
(`event_id` = uuid movement), JetStream jambu mendedupe 2 menit. Konsumen
harus tetap idempotent (lapisan ini saja tidak kasih exactly-once).

Detail:

- Envelope diserialisasi serde; `occurred_at` diambil dari
  `movement.occurred_at` (baris nyata dibaca balik dalam tx), bukan now().
- Worker: konek gagal = warn + retry tiap 2s (tidak fatal, event aman);
  publish gagal = warn + event tetap di outbox. Poll batch 100, interval
  1 detik. Shutdown rapi: server turun dulu, lalu `stop()` + `join()`.
- `NATS_URL` tidak diset = worker tidak di-spawn + warning boot (pola
  "auth warn" #7) — dev tanpa NATS tetap hijau, event menumpuk di outbox.
- Envelope helper versi generik akan naik ke kit pomace nanti (tiket
  terpisah) — untuk sekarang tipe envelope hidup di `src/events.rs`.
- Migrasi `event_outbox` (0003): `id` uuid v7, `event_id` (uuid movement),
  `topic` (CHECK `rumman.inventory.*`), `payload` jsonb, `created_at`,
  `published_at` NULLable; partial index `(created_at, id) WHERE
  published_at IS NULL` untuk poll worker.

## 8. Keputusan terbuka

1. **Skema stock per `(sku, lokasi)` + movement + trigger** — tiket #5.
   Invariant §2.2 di atas membatasi bentuknya.
2. **Parity API duwet** — tiket #6; bentuk respons mengikuti TUI duwet.
3. **Auth sanca + redaction pomace** — tiket #7 ✅: mutasi dijaga JWT
   (role `MUTATING_ROLES`), baca tetap terbuka sampai duwet mengirim token
   sungguhan; `who` = `sub`; redaksi strict default pomace.
4. **Event transport** — tiket #8 ✅: transactional outbox (`event_outbox`
   di tx yang sama dengan movement) + worker poll → NATS async-nats,
   at-least-once dengan dedupe `Nats-Msg-Id` (alasan di §7). Env
   `NATS_URL` opsional (unset = worker mati + warning, pola #7).
5. **Registry pomace** — masih skeleton (enforcement berbasis `scope`);
   salak memakai gate role `MUTATING_ROLES` dari `jwt_middleware`. Sinkron
   permission katalog → sanca menyusul tiket sendiri.
6. **Parity oracle totem (tiket #9 ✅)** — stack lama dijalankan LIVE
   (worktree + postgres :5434 + JWKS tiruan), sampel respons asli
   di-commit sebagai fixture `tests/fixtures/totem/`, dipatok
   `tests/parity.rs`; rekon stok identik (5==5). Divergensi disengaja
   (shim #6, error 500 tidak bocor, route baca terbuka) didokumen
   `tests/parity.md`. totem tidak pernah jalan di CI.

Diperiksa: 2026-12-02 — parity vs totem live capture + fixture pinned (tiket #9).

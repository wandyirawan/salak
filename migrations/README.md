# migrations — salak

Direktori migrasi sqlx. **Kosong sengaja**: skema (stock per `(sku, lokasi)` +
movement + trigger) masuk tiket [#5](https://github.com/wandyirawan/salak/issues/5).

Migrasi hanya lewat `make migrate` (`sqlx migrate run`) atau subcommand
`salak migrate` (`sqlx::migrate!` tertanam di binary) — tidak ada DDL manual
di psql.

File di sini di-embed saat compile; setelah migrasi pertama, jalankan
`make prepare` untuk menyegarkan cache `.sqlx/` (di-commit, supaya build
tetap hijau tanpa DB).

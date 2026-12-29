-- 0007_processed_opname.sql (tiket #16)
-- Opname-lite UMKM: TANPA sesi/draft/approve/freeze. Klien mengirim
-- hitungan fisik per lokasi dengan `opname_id` sebagai idempotency key;
-- selisihnya diterapkan sebagai movement adjust/out-opname dalam SATU
-- transaksi (lihat domain/opname.rs).
--
-- Tabel ini adalah klaim idempotency pola processed_events (#11/#13):
-- baris ditulis di transaksi yang sama dengan movement + outbox-nya.
-- Replay `opname_id` yang sama = sukses tanpa movement ganda; gagal
-- validasi = transaksi rollback, klaim ikut hilang sehingga retry
-- dengan hitungan terkoreksi dan opname_id yang sama bisa jalan.

CREATE TABLE processed_opname (
    opname_id  TEXT PRIMARY KEY CHECK (btrim(opname_id) <> '' AND length(opname_id) <= 128),
    location   TEXT NOT NULL CHECK (btrim(location) <> ''),
    who        TEXT NOT NULL,
    applied_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

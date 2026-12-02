-- 0001_stock_movement.sql (tiket #5)
-- Buku kas salak: stock per (sku, lokasi) adalah TURUNAN movement.
-- Port dari totem:migrations/001_init.sql (inventory + inventory_transactions
-- + trigger update_inventory_qty), dikeraskan:
--   * kunci = sku slug lowercase immutable (join key antar service, lihat #2)
--   * movement punya arah enum, reference, who, occurred_at
--   * qty bilangan bulat > 0 (unit barang, bukan NUMERIC pecahan)
-- Nggak ada data produk di sini — product master milik katalog (pome).

CREATE TYPE movement_direction AS ENUM ('in', 'out', 'transfer', 'adjust', 'return');

-- Sisa fisik per (sku, lokasi). DITULIS HANYA oleh trigger di 0002 —
-- perubahan langsung (INSERT/UPDATE/DELETE dari klien) ditolak guard.
CREATE TABLE stock (
    sku       TEXT    NOT NULL CHECK (sku ~ '^[a-z0-9]+(-[a-z0-9]+)*$'),
    location  TEXT    NOT NULL CHECK (btrim(location) <> '' AND location = btrim(location)),
    qty       BIGINT  NOT NULL CHECK (qty >= 0),
    PRIMARY KEY (sku, location)
);

-- Log mutasi: satu-satunya pintu masuk perubahan stock. Satu baris = satu
-- perubahan; trigger di 0002 yang menerapkannya ke stock.
CREATE TABLE movement (
    id             UUID PRIMARY KEY DEFAULT uuidv7(),
    direction      movement_direction NOT NULL,
    sku            TEXT NOT NULL CHECK (sku ~ '^[a-z0-9]+(-[a-z0-9]+)*$'),
    -- in/adjust/return: location_to terisi, location_from NULL.
    -- out: location_from terisi, location_to NULL.
    -- transfer: keduanya terisi dan beda.
    location_from  TEXT,
    location_to    TEXT,
    qty            BIGINT NOT NULL CHECK (qty > 0),
    -- PO/SO id, nomor dokumen, dsb. Boleh kosong (mis. opname manual).
    reference      TEXT,
    reason         TEXT,
    -- user sub IAM (atau aktor sistem, mis. 'system:backfill'). Wajib —
    -- setiap perubahan harus bisa ditanya "siapa yang gerak".
    who            TEXT NOT NULL CHECK (btrim(who) <> ''),
    occurred_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- Satu arah = satu bentuk kaki lokasi, jadi log tidak bisa miring.
    CONSTRAINT movement_legs CHECK (
        (direction IN ('in', 'adjust', 'return')
            AND location_from IS NULL AND location_to IS NOT NULL)
     OR (direction = 'out'
            AND location_from IS NOT NULL AND location_to IS NULL)
     OR (direction = 'transfer'
            AND location_from IS NOT NULL AND location_to IS NOT NULL
            AND location_from <> location_to)
    )
);

-- Index sesuai tiket: movement by (sku, occurred_at) untuk riwayat,
-- stock lookup sudah tertutup PK (sku, location).
CREATE INDEX idx_movement_sku_occurred_at ON movement (sku, occurred_at DESC);
-- stock list by location: filter lokasi saja butuh index sendiri.
CREATE INDEX idx_stock_location ON stock (location);

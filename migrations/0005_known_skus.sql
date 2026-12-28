-- 0005_known_skus.sql (tiket #13)
-- Salak jadi konsumen event katalog lengkeng (`rumman.catalog.*`): cache
-- SKU yang dikenal katalog supaya movement dengan SKU asing bisa
-- diperingatkan. Cache ini BUKAN sumber kebenaran stock — hanya daftar
-- SKU yang pernah diberitahukan katalog (join key tetap SKU teks).
--
-- Peringatan SKU asing BERSIFAT WARNING SAJA (keputusan terkunci): movement
-- tetap berhasil persis seperti sebelumnya; tidak ada penolakan di jalur
-- movement. Cache kosong (salak standalone tanpa lengkeng) = tidak ada
-- peringatan sama sekali.

CREATE TABLE known_skus (
    sku        TEXT NOT NULL CHECK (sku ~ '^[a-z0-9]+(-[a-z0-9]+)*$'),
    product_id UUID NOT NULL,
    variant_id UUID NOT NULL,
    -- Status terakhir dari katalog apa adanya (`active`, `archived`, ...);
    -- `product.archived` menimpanya jadi `archived` untuk semua SKU produk.
    status     TEXT NOT NULL CHECK (btrim(status) <> ''),
    seen_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (sku)
);

-- `product.archived` menandai semua SKU satu produk sekaligus.
CREATE INDEX idx_known_skus_product ON known_skus (product_id);

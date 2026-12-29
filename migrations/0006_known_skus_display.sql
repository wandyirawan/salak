-- 0006_known_skus_display.sql (tiket #14)
-- known_skus jadi human-readable: nama produk + label varian dari event
-- katalog lengkeng, supaya /inventory dan /inventory/transactions bisa
-- menampilkan nama, bukan SKU mentah saja. Tetap cache Postgres yang ada
-- (keputusan terkunci: TIDAK ada Valkey/Redis baru).
--
-- `known_products` adalah staging nama per produk: event
-- `product.created/updated` biasanya datang SEBELUM `variant.created`
-- masing-masing, dan payload varian tidak membawa nama produk. Tanpa
-- staging, nama produk pertama hilang sebelum ada baris SKU untuk
-- ditempelinya. `known_skus.product_name` adalah salinan denormalisasi
-- untuk jalur baca; staging ini sumbernya sampai varian tiba.

ALTER TABLE known_skus
    ADD COLUMN product_name TEXT CHECK (product_name IS NULL OR btrim(product_name) <> ''),
    ADD COLUMN variant_label TEXT CHECK (variant_label IS NULL OR btrim(variant_label) <> '');

CREATE TABLE known_products (
    product_id   UUID PRIMARY KEY,
    product_name TEXT NOT NULL CHECK (btrim(product_name) <> ''),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now()
);

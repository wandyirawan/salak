-- 0004_goods_receipt_consumer.sql (tiket #11)
-- Salak mulai jadi KONSUMEN event, bukan cuma producer:
-- `rumman.procurement.goods_received` -> movement `in` (buku kuantitas).
--
-- Tiga tambahan:
--   1. movement menyimpan identitas dokumen sumber (`reference_type` +
--      `reference_id`), bukan teks bebas. Bisa dilacak ke GR di belimbing.
--   2. `processed_events` = dedupe konsumen. Pengiriman event at-least-once;
--      event_id yang sama hanya diproses sekali (dicek dalam TX yang sama
--      dengan movement, jadi tidak ada balapan).
--   3. `consumer_dead_letter` = event yang tidak bisa diterapkan (payload
--      rusak, sku/qty tidak sah) TIDAK di-skip diam-diam: disimpan utuh
--      supaya bisa diperiksa/di-replay setelah diperbaiki.

ALTER TABLE movement ADD COLUMN reference_type TEXT;
ALTER TABLE movement ADD COLUMN reference_id   TEXT;

-- Telusuri movement per dokumen (mis. semua baris satu GR).
CREATE INDEX idx_movement_reference
    ON movement (reference_type, reference_id)
    WHERE reference_type IS NOT NULL;

CREATE TABLE processed_events (
    event_id     UUID PRIMARY KEY,
    topic        TEXT NOT NULL,
    processed_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE consumer_dead_letter (
    id         UUID PRIMARY KEY DEFAULT uuidv7(),
    -- event_id boleh NULL kalau payload tidak bisa di-parse sama sekali.
    event_id   UUID,
    topic      TEXT NOT NULL,
    error      TEXT NOT NULL CHECK (btrim(error) <> ''),
    payload    JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX idx_consumer_dead_letter_created
    ON consumer_dead_letter (created_at DESC);

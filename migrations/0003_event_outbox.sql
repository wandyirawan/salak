-- 0003_event_outbox.sql (tiket #8)
-- Transactional outbox: event emission dijamin ikut commit movement.
-- Baris ditulis DI TRANSAKSI YANG SAMA dengan insert movement (domain/stock.rs
-- `record`); worker (src/events.rs) mem-poll baris unpublished dan
-- mem-publish-nya ke NATS lalu menandai published_at.
--
-- Kenapa outbox, bukan publish setelah commit (lihat AGENTS.md §7):
-- publish after-commit bisa kehilangan event kalau proses mati di antara
-- commit dan publish. Outbox = event tertahan di tabel sampai NATS hidup
-- lagi; pengiriman at-least-once, dedupe di server lewat header
-- `Nats-Msg-Id: <event_id>` (kontrak jambu, dedupe 2 menit).

CREATE TABLE event_outbox (
    -- Identitas baris outbox (uuid v7).
    id           UUID PRIMARY KEY DEFAULT uuidv7(),
    -- event_id untuk envelope + header `Nats-Msg-Id`: id movement yang
    -- menimbulkan event. Sama untuk retry publish yang sama — server
    -- JetStream mendedupe (jambu: 2 menit).
    event_id     UUID NOT NULL,
    -- Topik kontrak v0: `rumman.<domain>.<event>`, domain salak = inventory.
    -- <event> snake_case, tapi boleh bertingkat (mis. stock.changed).
    topic        TEXT NOT NULL
                 CHECK (topic ~ '^rumman\.inventory\.[a-z0-9_]+(\.[a-z0-9_]+)*$'),
    -- Envelope lengkap per pomace AGENTS.md §3:
    -- {"event_id","occurred_at","producer","data"} — serial via serde.
    payload      JSONB NOT NULL,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- NULL = belum terbit. Diisi worker setelah publish sukses.
    published_at TIMESTAMPTZ
);

-- Poll worker: ambil baris tertua yang belum terbit. Partial index —
-- ukurannya kecil (baris published tidak ikut) dan cukup untuk LIMIT.
CREATE INDEX idx_event_outbox_unpublished
    ON event_outbox (created_at, id)
    WHERE published_at IS NULL;

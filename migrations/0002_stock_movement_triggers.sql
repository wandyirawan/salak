-- 0002_stock_movement_triggers.sql (tiket #5)
-- Port + pengerasan trigger totem:migrations/001_init.sql
-- (update_inventory_qty: AFTER INSERT inventory_transactions → upsert
-- inventory). Tambahan yang totem belum punya:
--   * kaki out/transfer menolak stok jadi negatif (errcode SL001)
--   * guard yang MENOLAK INSERT/UPDATE/DELETE langsung ke stock (SL002)
--     — satu-satunya jalur sah adalah trigger movement ini (pg_trigger_depth())
-- Trigger tetap SQL, bukan kode Rust — invariant berlaku bahkan kalau
-- klien mengakses DB tanpa lewat salak.

-- Terapkan satu baris movement ke stock. Semua kaki dilakukan di fungsi yang
-- sama sehingga transfer benar-benar atomik: satu statement INSERT, satu
-- transaksi implisit, dua sisi berpindah serentak atau tidak sama sekali.
CREATE OR REPLACE FUNCTION trg_movement_apply_fn()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    -- Validasi belt-and-suspenders (CHECK tabel sudah menahan kebanyakan).
    IF NEW.qty IS NULL OR NEW.qty <= 0 THEN
        RAISE EXCEPTION 'movement.qty harus > 0 (sku %, direction %)', NEW.sku, NEW.direction
            USING ERRCODE = 'SL003';
    END IF;

    -- Kaki negatif dulu: kurangi sisi asal, tolak kalau stok kurang.
    -- Row yang di-UPDATE terkunci sampai transaksi selesai, jadi dua out
    -- bersamaan tidak bisa sama-sama lewat dari stok yang sama.
    IF NEW.direction IN ('out', 'transfer') THEN
        UPDATE stock
           SET qty = stock.qty - NEW.qty
         WHERE sku = NEW.sku
           AND location = NEW.location_from
           AND stock.qty >= NEW.qty;
        IF NOT FOUND THEN
            RAISE EXCEPTION 'stok tidak cukup: sku % di % minta %',
                NEW.sku, NEW.location_from, NEW.qty
                USING ERRCODE = 'SL001';
        END IF;
    END IF;

    -- Kaki positif: tambah sisi tujuan (upsert — stok baru mulai dari sini,
    -- port dari upsert totem dengan ON CONFLICT).
    IF NEW.direction IN ('in', 'adjust', 'return', 'transfer') THEN
        INSERT INTO stock (sku, location, qty)
        VALUES (NEW.sku, NEW.location_to, NEW.qty)
        ON CONFLICT (sku, location)
        DO UPDATE SET qty = stock.qty + EXCLUDED.qty;
    END IF;

    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_movement_apply
AFTER INSERT ON movement
FOR EACH ROW
EXECUTE FUNCTION trg_movement_apply_fn();

-- Guard stock: setiap tulisan langsung ke stock dari luar rantai trigger
-- movement ditolak. Kedalaman 2 = kita dijalankan oleh trigger lain
-- (movement apply); kedalaman 1 = tulisan langsung dari klien/kode apapun.
CREATE OR REPLACE FUNCTION trg_stock_guard_fn()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF pg_trigger_depth() < 2 THEN
        RAISE EXCEPTION 'stock hanya boleh berubah lewat movement (baris %/%)',
            COALESCE(NEW.sku, OLD.sku), COALESCE(NEW.location, OLD.location)
            USING ERRCODE = 'SL002';
    END IF;
    RETURN COALESCE(NEW, OLD);
END;
$$;

CREATE TRIGGER trg_stock_guard
BEFORE INSERT OR UPDATE OR DELETE ON stock
FOR EACH ROW
EXECUTE FUNCTION trg_stock_guard_fn();

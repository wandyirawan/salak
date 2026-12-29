//! Test integrasi skema stock + movement (tiket #5) terhadap Postgres
//! nyata. `#[sqlx::test]` membuat database sementara lalu menjalankan
//! seluruh migrasi — termasuk trigger guard dan trigger movement.

use salak::db::{movement, stock};
use salak::domain::stock::{self as dom, DomainError};
use sqlx::PgPool;

/// Rekonsiliasi baca-sisi: stock harus sama persis dengan akumulasi kaki
/// movement. Dipakai test rekonsiliasi di bawah.
async fn selisih_rekonsiliasi(pool: &PgPool) -> sqlx::Result<i64> {
    let (selisih,): (i64,) = sqlx::query_as(
        r#"
        SELECT count(*)
        FROM (SELECT sku, location, qty FROM stock) AS s
        FULL OUTER JOIN (
            SELECT sku, location, sum(delta) AS qty FROM (
                SELECT sku, location_to AS location, qty AS delta
                FROM movement
                WHERE direction IN ('in', 'adjust', 'return')
                UNION ALL
                SELECT sku, location_from AS location, -qty AS delta
                FROM movement
                WHERE direction IN ('out', 'transfer')
                UNION ALL
                SELECT sku, location_to AS location, qty AS delta
                FROM movement
                WHERE direction = 'transfer'
            ) kaki
            GROUP BY sku, location
        ) AS hitung USING (sku, location)
        WHERE COALESCE(s.qty, 0) IS DISTINCT FROM COALESCE(hitung.qty, 0)
        "#,
    )
    .fetch_one(pool)
    .await?;
    Ok(selisih)
}

#[sqlx::test]
async fn stock_in_menaikkan_qty_dan_tercatat_sebagai_movement(pool: PgPool) -> sqlx::Result<()> {
    dom::stock_in(
        &pool,
        "Kaos-Polo-01 ",
        "gudang-jkt",
        10,
        "user:faiz",
        Some("PO-1"),
        None,
    )
    .await
    .expect("stock_in pertama harus masuk");
    dom::stock_in(
        &pool,
        "kaos-polo-01",
        "gudang-jkt",
        5,
        "user:faiz",
        Some("PO-2"),
        None,
    )
    .await
    .expect("stock_in kedua harus masuk");

    let sisa = stock::get(&pool, "kaos-polo-01", "gudang-jkt")
        .await?
        .expect("baris stock harus ada");
    // sku dinormalisasi ke slug lowercase yang sama.
    assert_eq!(sisa.sku, "kaos-polo-01");
    assert_eq!(sisa.qty, 15);

    let riwayat = movement::history(&pool, "kaos-polo-01", 50).await?;
    assert_eq!(riwayat.len(), 2);
    assert_eq!(riwayat[0].direction, movement::Direction::In);
    assert!(
        riwayat[0].occurred_at >= riwayat[1].occurred_at,
        "terbaru dulu"
    );
    assert!(
        riwayat
            .iter()
            .all(|m| m.location_from.is_none() && m.location_to.as_deref() == Some("gudang-jkt"))
    );

    assert_eq!(selisih_rekonsiliasi(&pool).await?, 0);
    Ok(())
}

#[sqlx::test]
async fn stock_out_menolak_menjadikan_negatif(pool: PgPool) -> sqlx::Result<()> {
    dom::stock_in(
        &pool,
        "selimut-merah",
        "gudang-bdg",
        5,
        "user:faiz",
        None,
        None,
    )
    .await
    .expect("domain call gagal");

    let salah = dom::stock_out(
        &pool,
        "selimut-merah",
        "gudang-bdg",
        6,
        "user:faiz",
        Some("SO-9"),
        None,
    )
    .await
    .expect_err("out lebih dari stok harus ditolak");
    let DomainError::InsufficientStock {
        sku,
        location,
        requested,
    } = salah
    else {
        panic!("harus InsufficientStock, dapat {salah}")
    };
    assert_eq!(sku, "selimut-merah");
    assert_eq!(location, "gudang-bdg");
    assert_eq!(requested, 6);

    // qty tidak bergeser dan tidak ada movement yang lolos.
    let sisa = stock::get(&pool, "selimut-merah", "gudang-bdg")
        .await?
        .unwrap();
    assert_eq!(sisa.qty, 5);
    assert_eq!(
        movement::history(&pool, "selimut-merah", 50).await?.len(),
        1
    );

    // out yang pas tetap sah.
    dom::stock_out(
        &pool,
        "selimut-merah",
        "gudang-bdg",
        5,
        "user:faiz",
        Some("SO-9"),
        None,
    )
    .await
    .expect("domain call gagal");
    let sisa = stock::get(&pool, "selimut-merah", "gudang-bdg")
        .await?
        .unwrap();
    assert_eq!(sisa.qty, 0, "habis boleh, minus tidak");
    Ok(())
}

#[sqlx::test]
async fn transfer_memindahkan_dua_sisi_sekaligus(pool: PgPool) -> sqlx::Result<()> {
    dom::stock_in(
        &pool,
        "gantungan-kunci",
        "gudang-jkt",
        20,
        "user:faiz",
        None,
        None,
    )
    .await
    .expect("domain call gagal");

    dom::transfer(
        &pool,
        "gantungan-kunci",
        "gudang-jkt",
        "toko-bandung",
        12,
        "user:faiz",
        Some("TRF-1"),
        None,
    )
    .await
    .expect("transfer sah");

    let asal = stock::get(&pool, "gantungan-kunci", "gudang-jkt")
        .await?
        .unwrap();
    let tujuan = stock::get(&pool, "gantungan-kunci", "toko-bandung")
        .await?
        .unwrap();
    assert_eq!(asal.qty, 8);
    assert_eq!(tujuan.qty, 12);

    // Satu baris movement yang memuat dua kaki — bukan dua baris.
    let riwayat = movement::history(&pool, "gantungan-kunci", 50).await?;
    assert_eq!(riwayat.len(), 2);
    let pindah = riwayat
        .iter()
        .find(|m| m.direction == movement::Direction::Transfer)
        .unwrap();
    assert_eq!(pindah.location_from.as_deref(), Some("gudang-jkt"));
    assert_eq!(pindah.location_to.as_deref(), Some("toko-bandung"));

    // Menolak transfer lebih dari stok: kedua sisi tidak boleh berubah.
    let salah = dom::transfer(
        &pool,
        "gantungan-kunci",
        "gudang-jkt",
        "toko-bandung",
        100,
        "user:faiz",
        None,
        None,
    )
    .await
    .expect_err("transfer kelebihan harus ditolak");
    assert!(matches!(salah, DomainError::InsufficientStock { .. }));
    let asal = stock::get(&pool, "gantungan-kunci", "gudang-jkt")
        .await?
        .unwrap();
    assert_eq!(asal.qty, 8, "sisi asal tidak boleh ikut berubah saat gagal");

    // Menolak transfer ke lokasi yang sama.
    assert!(matches!(
        dom::transfer(
            &pool,
            "gantungan-kunci",
            "gudang-jkt",
            "gudang-jkt",
            1,
            "user:faiz",
            None,
            None
        )
        .await,
        Err(DomainError::SameLocation)
    ));

    assert_eq!(selisih_rekonsiliasi(&pool).await?, 0);
    Ok(())
}

#[sqlx::test]
async fn qty_nol_dan_negatif_ditolak_sebelum_db(pool: PgPool) -> sqlx::Result<()> {
    assert!(matches!(
        dom::stock_in(
            &pool,
            "topi-hitam",
            "gudang-jkt",
            0,
            "user:faiz",
            None,
            None
        )
        .await,
        Err(DomainError::QtyMustBePositive)
    ));
    assert!(matches!(
        dom::stock_out(
            &pool,
            "topi-hitam",
            "gudang-jkt",
            -3,
            "user:faiz",
            None,
            None
        )
        .await,
        Err(DomainError::QtyMustBePositive)
    ));
    // Tidak ada movement maupun baris stock yang tercipta.
    assert!(
        stock::get(&pool, "topi-hitam", "gudang-jkt")
            .await?
            .is_none()
    );
    assert!(movement::history(&pool, "topi-hitam", 50).await?.is_empty());
    Ok(())
}

#[sqlx::test]
async fn tulisan_langsung_ke_stock_ditolak_guard(pool: PgPool) -> sqlx::Result<()> {
    dom::stock_in(
        &pool,
        "sarung-tenun",
        "gudang-jkt",
        7,
        "user:faiz",
        None,
        None,
    )
    .await
    .expect("domain call gagal");

    // Invariant utama tiket #5: tidak ada update stock langsung yang
    // melewati movement — guard trigger menolak semua jalurnya (SL002).
    for sql in [
        "UPDATE stock SET qty = 999 WHERE sku = 'sarung-tenun'",
        "DELETE FROM stock WHERE sku = 'sarung-tenun'",
        "INSERT INTO stock (sku, location, qty) VALUES ('barung-baru', 'gudang-jkt', 3)",
    ] {
        let salah = sqlx::query(sql)
            .execute(&pool)
            .await
            .expect_err("tulisan langsung harus ditolak guard");
        let db = salah.as_database_error().expect("harus database error");
        assert_eq!(
            db.code().as_deref(),
            Some("SL002"),
            "guard harus memakai SL002 untuk {sql}"
        );
    }

    let sisa = stock::get(&pool, "sarung-tenun", "gudang-jkt")
        .await?
        .unwrap();
    assert_eq!(
        sisa.qty, 7,
        "qty tidak boleh tergeser oleh percobaan langsung"
    );
    Ok(())
}

#[sqlx::test]
async fn rekonsiliasi_stock_sama_dengan_akumulasi_movement(pool: PgPool) -> sqlx::Result<()> {
    // Campuran arah di beberapa sku/lokasi — alur layaknya operasi harian.
    dom::stock_in(
        &pool,
        "kaos-polo-01",
        "gudang-jkt",
        100,
        "user:faiz",
        Some("PO-10"),
        None,
    )
    .await
    .expect("domain call gagal");
    dom::stock_in(
        &pool,
        "celana-cargo",
        "gudang-jkt",
        50,
        "user:faiz",
        Some("PO-10"),
        None,
    )
    .await
    .expect("domain call gagal");
    dom::transfer(
        &pool,
        "kaos-polo-01",
        "gudang-jkt",
        "toko-bandung",
        25,
        "user:faiz",
        Some("TRF-3"),
        None,
    )
    .await
    .expect("domain call gagal");
    dom::stock_out(
        &pool,
        "kaos-polo-01",
        "toko-bandung",
        7,
        "user:faiz",
        Some("SO-31"),
        None,
    )
    .await
    .expect("domain call gagal");
    dom::stock_return(
        &pool,
        "kaos-polo-01",
        "toko-bandung",
        2,
        "user:faiz",
        Some("RET-4"),
        Some("barang kembali"),
    )
    .await
    .expect("domain call gagal");
    dom::adjust(
        &pool,
        "celana-cargo",
        "gudang-jkt",
        3,
        "user:faiz",
        None,
        Some("opname lebih"),
    )
    .await
    .expect("domain call gagal");
    dom::stock_out(
        &pool,
        "celana-cargo",
        "gudang-jkt",
        4,
        "user:faiz",
        Some("SO-32"),
        Some("opname kurang"),
    )
    .await
    .expect("domain call gagal");

    // Setiap (sku, lokasi) di stock harus sama dengan akumulasi movement.
    assert_eq!(selisih_rekonsiliasi(&pool).await?, 0);

    let jkt = stock::get(&pool, "kaos-polo-01", "gudang-jkt")
        .await?
        .unwrap();
    let bdg = stock::get(&pool, "kaos-polo-01", "toko-bandung")
        .await?
        .unwrap();
    assert_eq!(jkt.qty, 75);
    assert_eq!(bdg.qty, 20); // 25 masuk − 7 keluar + 2 retur

    let celana = stock::get(&pool, "celana-cargo", "gudang-jkt")
        .await?
        .unwrap();
    assert_eq!(celana.qty, 49); // 50 + 3 adjust − 4 opname kurang

    // Riwayat by reference menarik seluruh mutasi dokumen yang sama.
    let po = movement::by_reference(&pool, "PO-10").await?;
    assert_eq!(po.len(), 2);
    assert!(po.iter().all(|m| m.reference.as_deref() == Some("PO-10")));
    Ok(())
}

#[sqlx::test]
async fn sku_atau_lokasi_tidak_sah_ditolak(pool: PgPool) -> sqlx::Result<()> {
    // Domain menolak sebelum DB; CHECK tabel menegakkan yang sama untuk
    // klien yang lewat langsung.
    assert!(matches!(
        dom::stock_in(
            &pool,
            "kaos merah!",
            "gudang-jkt",
            1,
            "user:faiz",
            None,
            None
        )
        .await,
        Err(DomainError::InvalidSku(_))
    ));

    let salah = sqlx::query("INSERT INTO movement (direction, sku, location_to, qty, who) VALUES ('in', 'SKU Huruf', 'gudang-jkt', 1, 'user:faiz')")
        .execute(&pool)
        .await
        .expect_err("sku uppercase harus ditolak CHECK");
    assert_eq!(
        salah
            .as_database_error()
            .expect("database error")
            .code()
            .as_deref(),
        Some("23514"),
        "pelanggaran CHECK"
    );

    // who kosong juga ditolak — setiap perubahan wajib punya aktor.
    let salah = sqlx::query("INSERT INTO movement (direction, sku, location_to, qty, who) VALUES ('in', 'topi-putih', 'gudang-jkt', 1, ' ')")
        .execute(&pool)
        .await
        .expect_err("who kosong harus ditolak");
    assert_eq!(
        salah
            .as_database_error()
            .expect("database error")
            .code()
            .as_deref(),
        Some("23514")
    );

    // id memakai uuid v7 dari DB (uuidv7() postgres 18) — v7 punya
    // awal timestamp, jadi sort by id = sort by waktu. Karakter ke-15
    // dari representasi kanonik adalah nibble versi.
    let id = dom::stock_in(
        &pool,
        "topi-putih",
        "gudang-jkt",
        1,
        "user:faiz",
        None,
        None,
    )
    .await
    .expect("domain call gagal");
    let (versi,): (String,) =
        sqlx::query_as("SELECT substring(id::text from 15 for 1) FROM movement WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(versi, "7", "id movement harus uuid v7");
    Ok(())
}

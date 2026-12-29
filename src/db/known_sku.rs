//! Query tabel `known_skus` (tiket #13) + tampilan manusiawinya
//! (tiket #14: `product_name`, `variant_label`, staging
//! `known_products`) — cache SKU dari event katalog lengkeng. Hanya
//! SQL + tipe; keputusan bisnis (validasi, dedupe, peringatan)
//! hidup di `domain::catalog` dan `domain::stock`.

use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

/// Satu SKU dikenal katalog — bentuk baca untuk API (#14).
#[derive(Debug, Clone)]
pub struct KnownSku {
    pub sku: String,
    pub product_id: Uuid,
    pub variant_id: Uuid,
    pub status: String,
    pub product_name: Option<String>,
    pub variant_label: Option<String>,
}

/// Upsert satu SKU dari `variant.created`: SKU yang sama dikirim ulang
/// (event_id baru) menimpa product/variant/status/label terakhir, bukan
/// menduplikasi. `product_name = None` (staging nama belum ada) tidak
/// menimpa nama yang sudah tersimpan.
pub async fn upsert(
    exec: impl PgExecutor<'_>,
    sku: &str,
    product_id: Uuid,
    variant_id: Uuid,
    status: &str,
    product_name: Option<&str>,
    variant_label: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        INSERT INTO known_skus (sku, product_id, variant_id, status, product_name, variant_label)
        VALUES ($1, $2, $3, $4, $5, $6)
        ON CONFLICT (sku) DO UPDATE
          SET product_id = EXCLUDED.product_id,
              variant_id = EXCLUDED.variant_id,
              status = EXCLUDED.status,
              product_name = COALESCE(EXCLUDED.product_name, known_skus.product_name),
              variant_label = EXCLUDED.variant_label,
              updated_at = now()
        "#,
        sku,
        product_id,
        variant_id,
        status,
        product_name,
        variant_label,
    )
    .execute(exec)
    .await?;
    Ok(())
}

/// Nama produk dari staging `known_products` (tiket #14): sumber nama
/// saat `variant.created` tiba sebelum/sesudah `product.created`.
pub async fn staged_product_name(
    exec: impl PgExecutor<'_>,
    product_id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let row = sqlx::query_scalar!(
        "SELECT product_name FROM known_products WHERE product_id = $1",
        product_id,
    )
    .fetch_optional(exec)
    .await?;
    Ok(row)
}

/// Simpan nama produk ke staging + semua baris `known_skus` produk itu
/// (event `product.created`/`updated`, tiket #14).
pub async fn set_product_name(
    exec: impl PgExecutor<'_>,
    product_id: Uuid,
    product_name: &str,
) -> Result<(), sqlx::Error> {
    // Satu statement: staging ditulis CTE-nya, update known_skus membaca
    // hasil CTE. (Executor generik tidak bisa dipakai dua kali.)
    sqlx::query!(
        r#"
        WITH staged AS (
            INSERT INTO known_products (product_id, product_name)
            VALUES ($1, $2)
            ON CONFLICT (product_id) DO UPDATE
              SET product_name = EXCLUDED.product_name, updated_at = now()
            RETURNING product_name
        )
        UPDATE known_skus ks
        SET product_name = staged.product_name, updated_at = now()
        FROM staged
        WHERE ks.product_id = $1
        "#,
        product_id,
        product_name,
    )
    .execute(exec)
    .await?;
    Ok(())
}

/// Daftar SKU dikenal yang masih aktif (bukan `archived`), urut SKU —
/// kandidat sheet opname & autocomplete UI (tiket #14). Paging dibatasi
/// pemanggil (`limit`/`offset`).
pub async fn list_active(
    exec: impl PgExecutor<'_>,
    limit: i64,
    offset: i64,
) -> Result<Vec<KnownSku>, sqlx::Error> {
    sqlx::query_as!(
        KnownSku,
        r#"
        SELECT sku, product_id, variant_id, status, product_name, variant_label
        FROM known_skus
        WHERE status <> 'archived'
        ORDER BY sku
        LIMIT $1 OFFSET $2
        "#,
        limit,
        offset,
    )
    .fetch_all(exec)
    .await
}

/// Tandai semua SKU satu produk sebagai `archived`. Kembalian: jumlah baris.
pub async fn mark_product_archived(
    exec: impl PgExecutor<'_>,
    product_id: Uuid,
) -> Result<u64, sqlx::Error> {
    let res = sqlx::query!(
        r#"
        UPDATE known_skus
        SET status = 'archived', updated_at = now()
        WHERE product_id = $1
        "#,
        product_id,
    )
    .execute(exec)
    .await?;
    Ok(res.rows_affected())
}

/// Satu baris sheet opname (tiket #16): SKU dikenal katalog × qty
/// sistem di satu lokasi. `qty_system` 0 bila SKU belum punya stock di
/// lokasi itu — sheet memang harus memuat SKU qty-0 supaya fisik yang
/// tak tercatat tetap bisa dihitung.
#[derive(Debug, Clone)]
pub struct OpnameSheetRow {
    pub sku: String,
    pub product_name: Option<String>,
    pub variant_label: Option<String>,
    /// `Some(0)` juga mungkin dari COALESCE; `None` hanya bila driver
    /// membaca ekspresi sebagai nullable — domain memetakan ke 0.
    pub qty_system: Option<i64>,
}

/// Sheet opname satu lokasi: semua SKU dikenal yang masih aktif
/// (produk `archived` tersaring, sama seperti `/known-skus`), urut SKU.
/// Paging dibatasi pemanggil (`limit`/`offset`).
pub async fn opname_sheet(
    exec: impl PgExecutor<'_>,
    location: &str,
    limit: i64,
    offset: i64,
) -> Result<Vec<OpnameSheetRow>, sqlx::Error> {
    sqlx::query_as!(
        OpnameSheetRow,
        r#"
        SELECT ks.sku, ks.product_name, ks.variant_label,
               COALESCE(s.qty, 0)::bigint AS qty_system
        FROM known_skus ks
        LEFT JOIN stock s ON s.sku = ks.sku AND s.location = $1
        WHERE ks.status <> 'archived'
        ORDER BY ks.sku
        LIMIT $2 OFFSET $3
        "#,
        location,
        limit,
        offset,
    )
    .fetch_all(exec)
    .await
}

/// Kunci baris satu SKU (`SELECT ... FOR UPDATE`) dan kembalikan
/// statusnya — dipakai apply opname (tiket #16) supaya dua opname
/// konkuren untuk SKU yang sama terserialisasi di sini: transaksi kedua
/// menunggu, lalu membaca qty sistem yang sudah termasuk varians
/// pertama (bukan snapshot basi yang sama). `None` = tidak dikenal.
pub async fn lock_status_by_sku(
    exec: impl PgExecutor<'_>,
    sku: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT status FROM known_skus WHERE sku = $1 FOR UPDATE",
        sku,
    )
    .fetch_optional(exec)
    .await
}

/// Status cache satu SKU. `None` = SKU tidak ada di cache.
pub async fn status(pool: &PgPool, sku: &str) -> Result<Option<String>, sqlx::Error> {
    let row = sqlx::query_scalar!("SELECT status FROM known_skus WHERE sku = $1", sku)
        .fetch_optional(pool)
        .await?;
    Ok(row)
}

/// Cache kosong = salak standalone tanpa lengkeng: tanpa peringatan.
pub async fn is_empty(pool: &PgPool) -> Result<bool, sqlx::Error> {
    let n: i64 = sqlx::query_scalar!("SELECT count(*) FROM known_skus")
        .fetch_one(pool)
        .await?
        .expect("count(*) selalu ada");
    Ok(n == 0)
}

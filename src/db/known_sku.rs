//! Query tabel `known_skus` (tiket #13) — cache SKU dari event katalog
//! lengkeng. Hanya SQL + tipe; keputusan bisnis (validasi, dedupe,
//! peringatan) hidup di `domain::catalog` dan `domain::stock`.

use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

/// Upsert satu SKU dari `variant.created`: SKU yang sama dikirim ulang
/// (event_id baru) menimpa product/variant/status terakhir, bukan menduplikasi.
pub async fn upsert(
    exec: impl PgExecutor<'_>,
    sku: &str,
    product_id: Uuid,
    variant_id: Uuid,
    status: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        INSERT INTO known_skus (sku, product_id, variant_id, status)
        VALUES ($1, $2, $3, $4)
        ON CONFLICT (sku) DO UPDATE
          SET product_id = EXCLUDED.product_id,
              variant_id = EXCLUDED.variant_id,
              status = EXCLUDED.status,
              updated_at = now()
        "#,
        sku,
        product_id,
        variant_id,
        status,
    )
    .execute(exec)
    .await?;
    Ok(())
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

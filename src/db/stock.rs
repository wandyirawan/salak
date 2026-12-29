//! Query tabel `stock` — sisa fisik per (sku, lokasi).
//! Stock ditulis HANYA oleh trigger movement (migrations/0002); modul ini
//! hanya membaca. `product_name`/`variant_label` adalah LEFT JOIN cache
//! `known_skus` (tiket #14) — NULL bila SKU tidak dikenal katalog
//! (standalone), bukan syarat baris stock ada.

use sqlx::PgExecutor;

/// Sisa fisik satu (sku, lokasi) + tampilan manusiawi dari cache katalog.
#[derive(Debug, Clone)]
pub struct Stock {
    pub sku: String,
    pub location: String,
    pub qty: i64,
    pub product_name: Option<String>,
    pub variant_label: Option<String>,
}

/// Sisa stok satu (sku, lokasi) — `None` kalau sku itu belum pernah
/// masuk di lokasi itu (bukan nol; buku kas tidak punya baris hampa).
pub async fn get(
    exec: impl PgExecutor<'_>,
    sku: &str,
    location: &str,
) -> Result<Option<Stock>, sqlx::Error> {
    sqlx::query_as!(
        Stock,
        r#"
        SELECT s.sku, s.location, s.qty, ks.product_name, ks.variant_label
        FROM stock s
        LEFT JOIN known_skus ks ON ks.sku = s.sku
        WHERE s.sku = $1 AND s.location = $2
        "#,
        sku,
        location,
    )
    .fetch_optional(exec)
    .await
}

/// Semua stok di satu lokasi, urut sku.
pub async fn list_by_location(
    exec: impl PgExecutor<'_>,
    location: &str,
) -> Result<Vec<Stock>, sqlx::Error> {
    sqlx::query_as!(
        Stock,
        r#"
        SELECT s.sku, s.location, s.qty, ks.product_name, ks.variant_label
        FROM stock s
        LEFT JOIN known_skus ks ON ks.sku = s.sku
        WHERE s.location = $1
        ORDER BY s.sku
        "#,
        location,
    )
    .fetch_all(exec)
    .await
}

/// Semua baris stock, urut sku, lokasi. Untuk `/inventory` tanpa filter.
pub async fn list_all(exec: impl PgExecutor<'_>) -> Result<Vec<Stock>, sqlx::Error> {
    sqlx::query_as!(
        Stock,
        r#"
        SELECT s.sku, s.location, s.qty, ks.product_name, ks.variant_label
        FROM stock s
        LEFT JOIN known_skus ks ON ks.sku = s.sku
        ORDER BY s.sku, s.location
        "#,
    )
    .fetch_all(exec)
    .await
}

/// Semua lokasi tempat satu sku berada, urut lokasi.
pub async fn list_by_sku(exec: impl PgExecutor<'_>, sku: &str) -> Result<Vec<Stock>, sqlx::Error> {
    sqlx::query_as!(
        Stock,
        r#"
        SELECT s.sku, s.location, s.qty, ks.product_name, ks.variant_label
        FROM stock s
        LEFT JOIN known_skus ks ON ks.sku = s.sku
        WHERE s.sku = $1
        ORDER BY s.location
        "#,
        sku,
    )
    .fetch_all(exec)
    .await
}

//! Query tabel `stock` — sisa fisik per (sku, lokasi).
//! Stock ditulis HANYA oleh trigger movement (migrations/0002); modul ini
//! hanya membaca.

use sqlx::PgExecutor;

/// Sisa fisik satu (sku, lokasi).
#[derive(Debug, Clone)]
pub struct Stock {
    pub sku: String,
    pub location: String,
    pub qty: i64,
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
        SELECT sku, location, qty
        FROM stock
        WHERE sku = $1 AND location = $2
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
        SELECT sku, location, qty
        FROM stock
        WHERE location = $1
        ORDER BY sku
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
        SELECT sku, location, qty
        FROM stock
        ORDER BY sku, location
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
        SELECT sku, location, qty
        FROM stock
        WHERE sku = $1
        ORDER BY location
        "#,
        sku,
    )
    .fetch_all(exec)
    .await
}

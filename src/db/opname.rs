//! Query tabel `processed_opname` (tiket #16) — klaim idempotency
//! opname-lite. Hanya SQL + tipe; keputusan bisnis (validasi hitungan,
//! varians, urutan klaim vs movement) hidup di `domain::opname`.

use sqlx::PgExecutor;

/// Klaim `opname_id` dalam tx pemanggil — pola sama dengan
/// `processed_events` di konsumen (#11/#13). `true` = baru ter-insert
/// (pemanggil boleh lanjut menerapkan movement dalam tx yang sama);
/// `false` = sudah pernah diproses (replay — pemanggil berhenti tanpa
/// menulis movement apa pun).
pub async fn claim(
    exec: impl PgExecutor<'_>,
    opname_id: &str,
    location: &str,
    who: &str,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query_scalar!(
        r#"
        INSERT INTO processed_opname (opname_id, location, who)
        VALUES ($1, $2, $3)
        ON CONFLICT (opname_id) DO NOTHING
        RETURNING opname_id
        "#,
        opname_id,
        location,
        who,
    )
    .fetch_optional(exec)
    .await?;
    Ok(row.is_some())
}

/// Lokasi yang tercatat untuk `opname_id` yang sudah diproses —
/// dipakai respons replay supaya klien tahu opname mana yang duplikat.
pub async fn processed_location(
    exec: impl PgExecutor<'_>,
    opname_id: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT location FROM processed_opname WHERE opname_id = $1",
        opname_id,
    )
    .fetch_optional(exec)
    .await
}

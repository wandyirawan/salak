//! Salak — inventory core Rumman.
//!
//! Buku kas: satu sumber kebenaran **sku → stock** (per lokasi), movement,
//! dan mutasi gudang. Dibangun di atas kit [pomace](https://github.com/wandyirawan/pomace)
//! mengikuti pola sanca: `api/` → `domain/` → `db/`, config fail-fast,
//! migrasi lewat `sqlx migrate`.
//!
//! Kontrak ekosistem (JWT, event, registry) ada di `AGENTS.md`.

pub mod api;
pub mod catalog_consumer;
pub mod cli;
pub mod config;
pub mod consumer;
pub mod db;
pub mod domain;
pub mod events;
pub mod startup;
pub mod state;

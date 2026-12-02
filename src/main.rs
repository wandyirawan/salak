use clap::Parser;

use salak::cli::{Cli, Command};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    match &cli.command {
        // Tanpa subcommand = serve, pola sanca: binary utama adalah server.
        Some(Command::Migrate) => salak::cli::run_migrate().await,
        Some(Command::Serve) | None => salak::startup::run().await,
    }
}

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "rigel-server",
    version,
    about = "Lightweight self-hosted chat server"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Start the HTTP and WebSocket server (default)
    Serve,
    /// Open the interactive terminal administration dashboard
    Tui,
    /// Check for and install Rigel Server updates from GitHub Releases
    Update {
        /// Only check if a newer release is available without downloading
        #[arg(long)]
        check: bool,
        /// Include pre-release versions
        #[arg(long)]
        prerelease: bool,
        /// Install even if already on the latest version
        #[arg(long)]
        force: bool,
    },
}

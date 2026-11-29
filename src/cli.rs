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
}

use std::path::PathBuf;

use clap::{Arg, ArgAction, CommandFactory, FromArgMatches, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "rigel-server",
    version,
    disable_version_flag = true,
    about = "Lightweight self-hosted chat server"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

impl Cli {
    pub fn build_command() -> clap::Command {
        <Self as CommandFactory>::command().arg(
            Arg::new("version")
                .short('v')
                .long("version")
                .action(ArgAction::Version)
                .help("Print version"),
        )
    }

    pub fn parse_args() -> Self {
        let matches = Self::build_command().get_matches();
        <Self as FromArgMatches>::from_arg_matches(&matches).unwrap_or_else(|err| err.exit())
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Open the interactive terminal administration dashboard
    Admin,
    /// Register Rigel Server to start automatically on system boot
    Startup {
        /// Install as a user-level service (no root/admin required)
        #[arg(long, conflicts_with = "system")]
        user: bool,
        /// Install as a system-wide boot service
        #[arg(long, conflicts_with = "user")]
        system: bool,
        /// Working directory containing .env and static/ (defaults to current directory)
        #[arg(long, value_name = "DIR")]
        dir: Option<PathBuf>,
        /// Also start the service immediately after registering it
        #[arg(long)]
        start: bool,
    },
    /// Remove the automatic boot startup configuration for Rigel Server
    Unstartup {
        /// Remove user-level startup service
        #[arg(long, conflicts_with = "system")]
        user: bool,
        /// Remove system-wide startup service
        #[arg(long, conflicts_with = "user")]
        system: bool,
    },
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

#[cfg(test)]
mod tests {
    use clap::error::ErrorKind;

    use super::*;

    #[test]
    fn cli_parses_admin_startup_unstartup_and_lowercase_v_without_serve() {
        Cli::build_command().debug_assert();

        let default_matches = Cli::build_command()
            .try_get_matches_from(["rigel-server"])
            .expect("default invocation should succeed");
        let default_cli = Cli::from_arg_matches(&default_matches).unwrap();
        assert!(default_cli.command.is_none());

        for removed in ["serve", "tui"] {
            let err = Cli::build_command()
                .try_get_matches_from(["rigel-server", removed])
                .unwrap_err();
            assert_eq!(err.kind(), ErrorKind::InvalidSubcommand);
        }

        for ver_flag in ["-v", "--version"] {
            let err = Cli::build_command()
                .try_get_matches_from(["rigel-server", ver_flag])
                .unwrap_err();
            assert_eq!(err.kind(), ErrorKind::DisplayVersion);
        }

        let upper_v_err = Cli::build_command()
            .try_get_matches_from(["rigel-server", "-V"])
            .unwrap_err();
        assert_eq!(upper_v_err.kind(), ErrorKind::UnknownArgument);

        let admin_matches = Cli::build_command()
            .try_get_matches_from(["rigel-server", "admin"])
            .expect("admin subcommand should parse");
        assert!(matches!(
            Cli::from_arg_matches(&admin_matches).unwrap().command,
            Some(Command::Admin)
        ));

        let startup_matches = Cli::build_command()
            .try_get_matches_from([
                "rigel-server",
                "startup",
                "--user",
                "--dir",
                "/opt/rigel",
                "--start",
            ])
            .expect("startup subcommand should parse");
        assert!(matches!(
            Cli::from_arg_matches(&startup_matches).unwrap().command,
            Some(Command::Startup {
                user: true,
                system: false,
                dir: Some(_),
                start: true,
            })
        ));

        let conflict_err = Cli::build_command()
            .try_get_matches_from(["rigel-server", "startup", "--user", "--system"])
            .unwrap_err();
        assert_eq!(conflict_err.kind(), ErrorKind::ArgumentConflict);

        let unstartup_matches = Cli::build_command()
            .try_get_matches_from(["rigel-server", "unstartup", "--system"])
            .expect("unstartup subcommand should parse");
        assert!(matches!(
            Cli::from_arg_matches(&unstartup_matches).unwrap().command,
            Some(Command::Unstartup {
                user: false,
                system: true,
            })
        ));
    }
}

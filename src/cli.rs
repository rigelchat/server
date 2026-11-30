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

#[derive(Debug, Clone, Copy, clap::Args)]
pub struct ScopeArgs {
    /// Target the user-level service (no root/admin required)
    #[arg(long, conflicts_with = "system")]
    pub user: bool,
    /// Target the system-wide service
    #[arg(long, conflicts_with = "user")]
    pub system: bool,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Open the interactive terminal administration dashboard
    Admin,
    /// Register Rigel Server to start automatically as a system/user service
    Startup {
        #[command(flatten)]
        scope: ScopeArgs,
        /// Working directory containing .env and static/ (defaults to current directory)
        #[arg(long, value_name = "DIR")]
        dir: Option<PathBuf>,
        /// Also start the service immediately after registering it
        #[arg(long)]
        now: bool,
    },
    /// Remove the automatic startup service configuration for Rigel Server
    Unstartup {
        #[command(flatten)]
        scope: ScopeArgs,
    },
    /// Start the registered Rigel Server service
    Start {
        #[command(flatten)]
        scope: ScopeArgs,
    },
    /// Stop the running Rigel Server service
    Stop {
        #[command(flatten)]
        scope: ScopeArgs,
    },
    /// Restart the Rigel Server service
    Restart {
        #[command(flatten)]
        scope: ScopeArgs,
    },
    /// Show the current status of the Rigel Server service
    Status {
        #[command(flatten)]
        scope: ScopeArgs,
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
    fn cli_parses_admin_startup_service_controls_and_lowercase_v_without_serve() {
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
                "--now",
            ])
            .expect("startup subcommand should parse");
        assert!(matches!(
            Cli::from_arg_matches(&startup_matches).unwrap().command,
            Some(Command::Startup {
                scope: ScopeArgs {
                    user: true,
                    system: false,
                },
                dir: Some(_),
                now: true,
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
                scope: ScopeArgs {
                    user: false,
                    system: true,
                },
            })
        ));

        for (subcmd, expected_start, expected_stop, expected_restart, expected_status) in [
            ("start", true, false, false, false),
            ("stop", false, true, false, false),
            ("restart", false, false, true, false),
            ("status", false, false, false, true),
        ] {
            let parsed = Cli::build_command()
                .try_get_matches_from(["rigel-server", subcmd, "--user"])
                .unwrap();
            let cmd = Cli::from_arg_matches(&parsed).unwrap().command;
            assert_eq!(
                matches!(
                    cmd,
                    Some(Command::Start {
                        scope: ScopeArgs {
                            user: true,
                            system: false,
                        }
                    })
                ),
                expected_start
            );
            assert_eq!(
                matches!(
                    cmd,
                    Some(Command::Stop {
                        scope: ScopeArgs {
                            user: true,
                            system: false,
                        }
                    })
                ),
                expected_stop
            );
            assert_eq!(
                matches!(
                    cmd,
                    Some(Command::Restart {
                        scope: ScopeArgs {
                            user: true,
                            system: false,
                        }
                    })
                ),
                expected_restart
            );
            assert_eq!(
                matches!(
                    cmd,
                    Some(Command::Status {
                        scope: ScopeArgs {
                            user: true,
                            system: false,
                        }
                    })
                ),
                expected_status
            );
        }
    }
}

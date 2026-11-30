use std::path::PathBuf;

use clap::{Arg, ArgAction, CommandFactory, FromArgMatches, Parser, Subcommand};

use crate::services::startup_service::ServiceAction;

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
pub enum ServiceCommand {
    /// Register Rigel Server to run as an OS service
    Install {
        #[command(flatten)]
        scope: ScopeArgs,
        /// Working directory containing .env and static/ (defaults to current directory)
        #[arg(long, value_name = "DIR")]
        dir: Option<PathBuf>,
        /// Also start the service immediately after installing it
        #[arg(long)]
        now: bool,
    },
    /// Remove the registered OS service configuration for Rigel Server
    Uninstall {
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
}

impl ServiceCommand {
    pub fn as_lifecycle_action(&self) -> Option<(ScopeArgs, ServiceAction)> {
        match *self {
            Self::Start { scope } => Some((scope, ServiceAction::Start)),
            Self::Stop { scope } => Some((scope, ServiceAction::Stop)),
            Self::Restart { scope } => Some((scope, ServiceAction::Restart)),
            Self::Status { scope } => Some((scope, ServiceAction::Status)),
            Self::Install { .. } | Self::Uninstall { .. } => None,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Open the interactive terminal administration dashboard
    Admin,
    /// Manage Rigel Server as an OS service (install, start, stop, restart, status)
    Service {
        #[command(subcommand)]
        action: ServiceCommand,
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
    fn cli_parses_admin_service_subcommands_and_lowercase_v_without_serve() {
        Cli::build_command().debug_assert();

        let default_matches = Cli::build_command()
            .try_get_matches_from(["rigel-server"])
            .expect("default invocation should succeed");
        let default_cli = Cli::from_arg_matches(&default_matches).unwrap();
        assert!(default_cli.command.is_none());

        for removed in [
            "serve",
            "tui",
            "startup",
            "unstartup",
            "start",
            "stop",
            "restart",
            "status",
        ] {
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

        let install_matches = Cli::build_command()
            .try_get_matches_from([
                "rigel-server",
                "service",
                "install",
                "--user",
                "--dir",
                "/opt/rigel",
                "--now",
            ])
            .expect("service install subcommand should parse");
        assert!(matches!(
            Cli::from_arg_matches(&install_matches).unwrap().command,
            Some(Command::Service {
                action: ServiceCommand::Install {
                    scope: ScopeArgs {
                        user: true,
                        system: false,
                    },
                    dir: Some(_),
                    now: true,
                }
            })
        ));

        let conflict_err = Cli::build_command()
            .try_get_matches_from(["rigel-server", "service", "install", "--user", "--system"])
            .unwrap_err();
        assert_eq!(conflict_err.kind(), ErrorKind::ArgumentConflict);

        let uninstall_matches = Cli::build_command()
            .try_get_matches_from(["rigel-server", "service", "uninstall", "--system"])
            .expect("service uninstall subcommand should parse");
        assert!(matches!(
            Cli::from_arg_matches(&uninstall_matches).unwrap().command,
            Some(Command::Service {
                action: ServiceCommand::Uninstall {
                    scope: ScopeArgs {
                        user: false,
                        system: true,
                    },
                }
            })
        ));

        for (subcmd, expected_action) in [
            ("start", ServiceAction::Start),
            ("stop", ServiceAction::Stop),
            ("restart", ServiceAction::Restart),
            ("status", ServiceAction::Status),
        ] {
            let parsed = Cli::build_command()
                .try_get_matches_from(["rigel-server", "service", subcmd, "--user"])
                .unwrap();
            let Some(Command::Service { action }) = Cli::from_arg_matches(&parsed).unwrap().command
            else {
                panic!("expected service subcommand");
            };
            let (scope, lifecycle) = action
                .as_lifecycle_action()
                .expect("expected lifecycle action");
            assert!(scope.user && !scope.system);
            assert_eq!(lifecycle, expected_action);
        }
    }
}

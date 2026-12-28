use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "virtax-meter",
    version,
    about = "Host-side usage meter for virtax machines"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the host-side sampler agent.
    Agent,
    /// Run the collector API and SQLite ledger.
    Collector,
    /// Show accumulated usage for one machine.
    Usage {
        /// Machine ID reported by virtax.
        machine: String,
    },
    /// Run the randomized torture test.
    Torture,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Agent | Command::Collector | Command::Usage { .. } | Command::Torture => {
            anyhow::bail!("this subcommand is not implemented yet (C2-C7)")
        }
    }
}

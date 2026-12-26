//! The `weftcheck` command-line tool. Exit codes (docs/product.md): 0 success, 1 verification failed,
//! 2 nothing done (invalid input or precondition), 3 failed part-way (resumable).

mod log;

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;
use weftcheck_core::{Error, Severity};

#[derive(Parser)]
#[command(
    name = "weftcheck",
    version,
    about = "Verifiable data migrations: move data under a typed mapping, then prove the destination equals the mapping applied to the source."
)]
struct Cli {
    /// Event output on stderr.
    #[arg(long, global = true, value_parser = ["human", "json"], default_value = "human")]
    log: String,
    /// No event output on stderr.
    #[arg(long, global = true)]
    quiet: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Parse and type-check a specification against both live schemas.
    Check { spec: PathBuf },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let format = if cli.quiet {
        log::LogFormat::Quiet
    } else if cli.log == "json" {
        log::LogFormat::Json
    } else {
        log::LogFormat::Human
    };
    let mut sink = log::StderrSink { format };
    let result = match cli.command {
        Command::Check { spec } => check(&spec, &mut sink),
    };
    match result {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            report_error(&e);
            ExitCode::from(e.kind.exit_code() as u8)
        }
    }
}

fn check(path: &std::path::Path, _sink: &mut log::StderrSink) -> Result<u8, Error> {
    let spec = weftcheck_core::spec::load(path)?;
    println!(
        "{}: specification is well-formed ({} targets)",
        path.display(),
        spec.targets.len()
    );
    Ok(0)
}

fn report_error(e: &Error) {
    for d in &e.diagnostics {
        eprintln!("{d}");
    }
    let errors = e.diagnostics.iter().filter(|d| d.severity == Severity::Error).count();
    if e.diagnostics.is_empty() || errors > 0 {
        eprintln!("error: {e}");
    }
}

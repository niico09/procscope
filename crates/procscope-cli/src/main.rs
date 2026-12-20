//! `procscope` command-line entry point.

use clap::Parser;

/// Low-overhead Linux profiler for desktop applications.
#[derive(Debug, Parser)]
#[command(name = "procscope", version, about, arg_required_else_help = true)]
struct Cli {}

fn main() {
    let _cli = Cli::parse();
}

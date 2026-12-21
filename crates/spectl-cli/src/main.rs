mod cli;
mod commands;
mod reporter;
mod web;

use clap::Parser;
use cli::Cli;
use commands::dispatch;
use spectl_core::error::ExitCode;
use std::process;

#[tokio::main]
async fn main() {
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(err) => {
            use clap::error::ErrorKind;
            let code = match err.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => 0,
                _ => ExitCode::Invalid.as_i32(),
            };
            let _ = err.print();
            process::exit(code);
        }
    };

    let code = dispatch(cli).await;
    process::exit(code);
}

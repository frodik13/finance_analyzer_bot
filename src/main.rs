#![forbid(unsafe_code)]

mod category;
mod config;
mod db;
mod expense;
mod receipt;
mod report;
mod telegram;

use std::{path::Path, process::ExitCode};

use config::Config;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), &'static str> {
    let config = Config::from_env()?;
    let mut store = db::Store::open(Path::new("data"))?;
    telegram::poll(config, &mut store)
}

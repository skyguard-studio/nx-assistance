use std::path::Path;
use std::process::ExitCode;

use nx_server::{Account, Config, log_filter, serve};
use tokio::net::TcpListener;
use tracing::{info, level_filters::LevelFilter};
use tracing_subscriber::prelude::*;

const HELP: &str = "\
Uso:
  nx-server [config.toml]           pone en marcha el servidor
  nx-server crear-cuenta <nombre>   crea la cuenta de prueba de un técnico";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        ["crear-cuenta", name] => create_account(name),
        ["crear-cuenta", ..] | [_, _, ..] => Err(HELP.to_owned()),
        [option] if option.starts_with('-') => Err(HELP.to_owned()),
        [path] => run(Path::new(path)).await,
        [] => run(Path::new("config.toml")).await,
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn create_account(name: &str) -> Result<(), String> {
    let (account, token) = Account::create(name.to_owned()).map_err(|e| e.to_string())?;
    println!("Token del técnico. No se puede volver a mostrar:\n\n{token}\n");
    println!("Líneas para config.toml:\n\n{}", account.to_toml());
    Ok(())
}

async fn run(path: &Path) -> Result<(), String> {
    let config = Config::load(path).map_err(|e| format!("{}: {e}", path.display()))?;
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer())
        .with(log_filter(LevelFilter::INFO))
        .init();
    let listener = TcpListener::bind(config.listen)
        .await
        .map_err(|e| format!("no se puede escuchar en {}: {e}", config.listen))?;
    tokio::select! {
        result = serve(config, listener) => result.map_err(|e| e.to_string()),
        _ = tokio::signal::ctrl_c() => {
            info!("stopped");
            Ok(())
        }
    }
}

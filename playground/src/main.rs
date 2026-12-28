//! Starts a NEAR network on this computer, and serves the playground.

use near_sandbox::SandboxConfig;
use near_sandbox::config::{DEFAULT_GENESIS_ACCOUNT, DEFAULT_GENESIS_ACCOUNT_PRIVATE_KEY};
use std::path::{Path, PathBuf};
use std::process::Command;
use tiny_http::{Header, Response, Server};

type Error = Box<dyn std::error::Error + Send + Sync>;

/// Build the DAO contract with policy scripts, unless `DAO_WASM` is the path of one.
fn dao_wasm(root: &Path) -> Result<Vec<u8>, Error> {
    if let Some(path) = std::env::var_os("DAO_WASM") {
        return Ok(std::fs::read(path)?);
    }
    println!("Building the DAO contract. The first time takes a few minutes.");
    let status = Command::new("cargo")
        .args(["near", "build", "non-reproducible-wasm", "--locked"])
        .args(["--features", "policy-script", "--manifest-path"])
        .arg(root.join("sputnikdao2/Cargo.toml"))
        .status()?;
    if !status.success() {
        return Err("Could not build the DAO contract. Is cargo-near installed?".into());
    }
    Ok(std::fs::read(
        root.join("target/near/sputnikdao2/sputnikdao2.wasm"),
    )?)
}

fn content_type(name: &str) -> &'static str {
    match name.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let wasm = dao_wasm(
        folder
            .parent()
            .expect("the playground is in the repository"),
    )?;

    // When skipping blocks, the clock moves by about half of this for each one. With a day, the
    // page can skip 90 days in a few seconds.
    let network = SandboxConfig {
        additional_config: Some(serde_json::json!({
            "consensus": {"max_block_production_delay": {"secs": 24 * 60 * 60, "nanos": 0}}
        })),
        ..Default::default()
    };
    let sandbox =
        near_sandbox::Sandbox::start_sandbox_with_config_and_version(network, "2.15.3").await?;
    // The key is the same for every sandbox, and has no value anywhere else
    let config = format!(
        r#"{{"rpc":"{}","root":"{DEFAULT_GENESIS_ACCOUNT}","rootKey":"{DEFAULT_GENESIS_ACCOUNT_PRIVATE_KEY}"}}"#,
        sandbox.rpc_addr
    );

    let port = std::env::var("PORT").unwrap_or("8080".to_string());
    let server = Server::http(format!("127.0.0.1:{port}"))?;
    println!("\nThe playground is ready: http://localhost:{port}\nStop it with Ctrl+C.");
    tokio::task::spawn_blocking(move || {
        for request in server.incoming_requests() {
            let url = request.url().to_string();
            let path = url.split('?').next().unwrap_or("/");
            let name = if path == "/" {
                "index.html"
            } else {
                &path[1..]
            };
            let body = match name {
                "config.json" => Some(config.clone().into_bytes()),
                "dao.wasm" => Some(wasm.clone()),
                // Only files directly in the folder
                _ if !name.contains(['/', '\\', '%']) && !name.starts_with('.') => {
                    std::fs::read(folder.join("web").join(name)).ok()
                }
                _ => None,
            };
            let _ = match body {
                Some(body) => request.respond(
                    Response::from_data(body)
                        .with_header(
                            Header::from_bytes("Content-Type", content_type(name)).unwrap(),
                        )
                        .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap()),
                ),
                None => request.respond(Response::from_string("Not found").with_status_code(404)),
            };
        }
    });
    tokio::signal::ctrl_c().await?;
    drop(sandbox);
    std::process::exit(0);
}

mod config;
mod local_request;
mod pairing;

use std::{env, error::Error, process::ExitCode};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Bridge command failed: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let home = config::home()?;
    let socket = local_request::path(&home);
    config::load(&home)?;
    match args.first().map(String::as_str) {
        Some("pair") => {
            let code = args.get(1).filter(|s| !s.is_empty());
            let url = args[1..]
                .windows(2)
                .find(|p| p[0] == "--url")
                .map(|p| &p[1])
                .filter(|s| !s.is_empty());
            let (Some(code), Some(url)) = (code, url) else {
                return Err("Usage: uplink-bridge pair <code> --url <convex url>".into());
            };
            if !local_request::absent(&local_request::send(&socket, "probe").await) {
                return Err("A bridge is running with this config. Stop it first (end uplink-bridge run, quit the Uplink Room app, or systemctl --user stop uplink-bridge), then pair again.".into());
            }
            let identity = pairing::exchange(url, code).await?;
            config::change_pairing(&home, Some((url, identity)), true)?;
            println!("Machine paired. Run uplink-bridge run to share terminals.");
        }
        Some("unlink") => {
            let live = local_request::send(&socket, "unlink").await;
            let absent = local_request::absent(&live);
            if !absent {
                live?;
            }
            config::change_pairing(&home, None, absent)?;
            println!("Machine unlinked.");
        }
        Some("stop-sharing") => {
            local_request::send(&socket, "stop-sharing").await?;
            println!("Sharing stopped.");
        }
        _ => {
            return Err(
                "Usage: uplink-bridge pair <code> --url <convex url> | stop-sharing | unlink"
                    .into(),
            );
        }
    }
    Ok(())
}

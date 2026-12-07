mod mcp;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd] if cmd == "mcp" => mcp::run_stdio(false).await,
        [cmd, flag] if cmd == "mcp" && flag == "--channel" => mcp::run_stdio(true).await,
        _ => Err("The Rust uplink is not available yet.".into()),
    }
}

mod cli;
mod mcp;

use std::process::ExitCode;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let code = match args.as_slice() {
        [cmd] if cmd == "mcp" => report(mcp::run_stdio(false).await),
        [cmd, flag] if cmd == "mcp" && flag == "--channel" => report(mcp::run_stdio(true).await),
        _ => cli::run(args).await,
    };
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

fn report(result: Result<(), String>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("Error: {message}");
            1
        }
    }
}

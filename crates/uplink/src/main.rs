mod cli;
mod mcp;

use std::process::ExitCode;

fn main() -> ExitCode {
    uplink_core::tls::install();
    let args: Vec<_> = std::env::args().skip(1).collect();
    use_home(&args);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a Tokio runtime");
    let code = runtime.block_on(async {
        match args.as_slice() {
            [cmd] if cmd == "mcp" => report(mcp::run_stdio(false).await),
            [cmd, flag] if cmd == "mcp" && flag == "--channel" => {
                report(mcp::run_stdio(true).await)
            }
            _ => cli::run(args).await,
        }
    });
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

/// The hooks and the keeper get the UPLINK_HOME `uplink join` ran with as `--home`, since Claude
/// Code may run them in another environment. It becomes theirs before anything reads it.
fn use_home(args: &[String]) {
    if !matches!(
        args.first().map(String::as_str),
        Some("hook" | "joined-keeper")
    ) {
        return;
    }
    let home = args
        .iter()
        .enumerate()
        .find_map(|(i, a)| match a.strip_prefix("--home") {
            Some("") => args.get(i + 1).cloned(),
            Some(inline) => inline.strip_prefix('=').map(str::to_owned),
            None => None,
        });
    if let Some(home) = home {
        // SAFETY: no other thread runs yet: the runtime starts after this.
        unsafe { std::env::set_var("UPLINK_HOME", home) };
    }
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

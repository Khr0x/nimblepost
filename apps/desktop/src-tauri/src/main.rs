#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(
    non_snake_case,
    reason = "The executable uses the NimblePost brand name."
)]

#[cfg(target_os = "linux")]
mod linux_renderer;

fn main() {
    let command = std::env::args_os().nth(1);
    let connect: Option<fn() -> Result<(), String>> =
        match command.as_deref().and_then(std::ffi::OsStr::to_str) {
            Some("connect-codex") => Some(nimblepost_desktop::connect_codex_cli),
            Some("connect-claude") => Some(nimblepost_desktop::connect_claude_cli),
            _ => None,
        };
    if let Some(connect) = connect {
        if let Err(error) = connect() {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    if command.as_deref() == Some(std::ffi::OsStr::new("mcp")) {
        use clap::Parser;
        use nimblepost_cli::mcp;
        let options = mcp::Options::parse_from(std::env::args_os().skip(1));
        let result = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(Box::<dyn std::error::Error + Send + Sync>::from)
            .and_then(|runtime| runtime.block_on(mcp::serve(options)));
        if let Err(error) = result {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }

    #[cfg(target_os = "linux")]
    linux_renderer::configure_dmabuf();
    nimblepost_desktop::run();
}

//! `bsgo-dashboard.exe`: the Wingman dashboard (`python -m bsgo_offline.easy_launcher`), and the
//! runtime's other command lines as subcommands (Python ran each as `python -m bsgo_offline.<name>`):
//!
//! - `bsgo-dashboard [--workspace W] [--runs-root R] [--port P] [--no-browser] [--dashboard]`
//! - `bsgo-dashboard wingman <command> ...` drives the running dashboard
//! - `bsgo-dashboard wingman-mcp` serves those commands as MCP tools over stdio (the wingman agent)
//! - `bsgo-dashboard manual-assist-session ...` runs one pinned session with its own server
//! - `bsgo-dashboard stats ...`, `log-retention ...`, `run-timing <run>`

fn print_result<E: std::fmt::Display>(result: Result<String, E>) -> i32 {
    match result {
        Ok(text) => {
            println!("{text}");
            0
        }
        Err(error) => {
            eprintln!("{error}");
            2
        }
    }
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let rest = argv.get(1..).unwrap_or_default();
    let code = match argv.first().map(String::as_str) {
        Some("wingman") => bsgo::wingman::main(rest),
        Some("wingman-mcp") => bsgo::wingman_mcp::main(),
        Some("manual-assist-session") => bsgo::manual_assist_session::main(rest),
        Some("stats") => print_result(bsgo::stats::main(rest)),
        Some("log-retention") => print_result(bsgo::log_retention::main(rest,
            &bsgo::repo::root().join("logs").join("mining").join("live-20261003"))),
        Some("selected-ore") => print_result(bsgo::selected_scan_vision::main(rest)),
        Some("ammo-plates") => print_result(bsgo::ammo_plates::main(rest)),
        Some("ship-names") => print_result(bsgo::colonial_ships::main(rest)),
        Some("run-timing") => print_result(bsgo::run_timing::main(rest)),
        _ => bsgo::easy_launcher::main(&argv),
    };
    std::process::exit(code);
}

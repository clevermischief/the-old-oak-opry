//! The `opry` command.

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let runtime = match tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => {
            opry::cli::complain(&format!("the runtime could not start: {e}"));
            return ExitCode::from(1);
        }
    };
    let env = |name: &str| std::env::var(name).ok();
    ExitCode::from(runtime.block_on(opry::cli::run(&env, &args)))
}

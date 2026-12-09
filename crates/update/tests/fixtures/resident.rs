// CI-only process fixture. Never shipped or used as a real publisher verifier.
use std::{io::{self, Write}, process::ExitCode, time::Duration};
fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [a, _] if a == "--update-self-test" => ExitCode::SUCCESS,
        [a, v] if a == "--resident-ready" => {
            if v == "0.0.3" { return ExitCode::from(1); }
            let mut out = io::stdout().lock();
            if writeln!(out, "NATIVE READY {v}").and_then(|_| out.flush()).is_err() {
                return ExitCode::from(2);
            }
            drop(out);
            std::thread::sleep(Duration::from_secs(30));
            ExitCode::SUCCESS
        }
        _ => ExitCode::from(2),
    }
}

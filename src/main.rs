use std::process::ExitCode;

fn main() -> ExitCode {
    let cli = killport::cli::parse();
    killport::run(&cli)
}

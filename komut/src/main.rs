use std::process::ExitCode;

mod sinama;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.split_first() {
        Some((first, files)) if first == "sina" => sinama::run(files),
        _ => ExitCode::from(2),
    }
}

use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let data = std::env::var("KEX_DATA").ok();
    let stdout = std::io::stdout();
    let stderr = std::io::stderr();
    let mut out = std::io::BufWriter::new(stdout.lock());
    let code = kex_cli::run(&args, data.as_deref(), &mut out, &mut stderr.lock());
    // As in `run`, a reader that went away is not a failure.
    let lost = out
        .flush()
        .is_err_and(|e| e.kind() != std::io::ErrorKind::BrokenPipe);
    std::process::exit(if lost && code == 0 { 3 } else { code });
}

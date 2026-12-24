use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let data = std::env::var("KEX_DATA").ok();
    let stdout = std::io::stdout();
    let stderr = std::io::stderr();
    let mut out = std::io::BufWriter::new(stdout.lock());
    let code = kex_cli::run(&args, data.as_deref(), &mut out, &mut stderr.lock());
    let flushed = out.flush();
    std::process::exit(if flushed.is_err() && code == 0 {
        3
    } else {
        code
    });
}

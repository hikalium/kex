use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let code = kex_ingest::run(&args, &mut out, &mut std::io::stderr().lock());
    let flushed = out.flush();
    std::process::exit(if flushed.is_err() && code == 0 {
        1
    } else {
        code
    });
}

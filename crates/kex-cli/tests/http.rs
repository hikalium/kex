//! Runs commands against published data served over HTTP by a test origin.

mod support;

use kex_data::Memory;
use support::{Mode, Origin};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

/// Chunk size of the test site: small, so that files span chunk files.
const CHUNK: u64 = 64;

const SOURCE: &[u8] = b"one\ntwo\n\"three\"\nfour\nfive";

fn origin(mode: Mode) -> Origin {
    let memory = Memory::publish(
        CHUNK,
        &[(
            "v1",
            SHA,
            &[
                ("Makefile", false, b"all:\n\ttrue\n"),
                ("src/a b.c", false, SOURCE),
                ("src/raw", false, &[0, 255]),
            ],
        )],
    );
    Origin::start(memory.objects, mode)
}

fn kex(data: &str, args: &[&str]) -> (i32, String, String) {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = kex_cli::run(&args, Some(data), &mut out, &mut err);
    (
        code,
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8(err).unwrap(),
    )
}

#[test]
fn reads_the_same_data_as_a_directory_over_few_connections() {
    let origin = origin(Mode::Honest);
    assert_eq!(
        kex(&origin.url, &["revs"]),
        (0, format!("v1\t{SHA}\tlatest\n"), String::new())
    );
    assert_eq!(
        kex(&origin.url, &["ls", "-r", "v1:src"]).1,
        "text\t5\t25\tsrc/a b.c\nhex\t1\t2\tsrc/raw\n"
    );
    let before = origin.connections();
    let (code, out, err) = kex(&format!("{}/", origin.url), &["verify"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    let opened = origin.connections() - before;
    assert!(
        (1..=6).contains(&opened),
        "one command reuses at most six connections, not {opened}"
    );
    let requests = origin.requests();
    assert!(requests.iter().any(|r| r.range.is_some()));
    assert!(
        requests
            .iter()
            .all(|r| r.range.is_none() || r.path.starts_with("/pack/"))
    );
    assert_eq!(
        kex(&origin.url, &["cat", "v1:src/a b.c"]).1.as_bytes(),
        SOURCE
    );
    assert_eq!(kex(&origin.url, &["cat", "v1:missing"]).0, 1);
}

#[test]
fn reads_from_an_origin_that_ignores_ranges() {
    let origin = origin(Mode::NoRanges);
    assert_eq!(
        kex(&origin.url, &["cat", "v1:src/a b.c:L2-L3"]),
        (0, "2:two\n3:\"three\"\n".into(), String::new())
    );
    assert_eq!(kex(&origin.url, &["verify"]).0, 0);
}

#[test]
fn rejects_ranges_the_origin_mislabels_or_cuts_short() {
    for (mode, reason) in [
        (Mode::ShiftedRange, "Content-Range is bytes "),
        (Mode::UnlabelledRange, "206 without Content-Range"),
        (Mode::ShortRange, " bytes received"),
    ] {
        let origin = origin(mode);
        let (code, out, err) = kex(&origin.url, &["cat", "v1:src/a b.c"]);
        assert_eq!((code, out.as_str()), (3, ""), "{mode:?}");
        assert!(err.contains(reason), "{mode:?}: {err}");
        assert!(err.contains(&origin.url), "{mode:?}: {err}");
    }
}

#[test]
fn reports_refused_requests_as_data_errors_without_retrying() {
    for status in [403, 404] {
        let origin = origin(Mode::Status(status));
        let (code, out, err) = kex(&origin.url, &["revs"]);
        assert_eq!((code, out.as_str()), (3, ""));
        assert!(err.contains(&format!("HTTP {status}")), "{err}");
        assert_eq!(origin.requests().len(), 1);
    }
    let origin = origin(Mode::Redirect);
    let (code, _, err) = kex(&origin.url, &["revs"]);
    assert_eq!(code, 3, "{err}");
}

#[test]
fn retries_busy_origins_and_dropped_connections_then_gives_up() {
    for mode in [Mode::BusyFor(2), Mode::DropFor(2)] {
        let origin = origin(mode);
        let (code, out, err) = kex(&origin.url, &["revs"]);
        assert_eq!((code, err.as_str()), (0, ""), "{mode:?}");
        assert_eq!(out, format!("v1\t{SHA}\tlatest\n"));
    }
    let origin = origin(Mode::Status(503));
    let (code, out, err) = kex(&origin.url, &["revs"]);
    assert_eq!((code, out.as_str()), (3, ""));
    assert!(err.contains("HTTP 503 (3 attempts)"), "{err}");
    assert_eq!(origin.requests().len(), 3);
}

#[test]
fn reports_unreachable_origins_as_data_errors() {
    let (code, out, err) = kex("http://127.0.0.1:1", &["revs"]);
    assert_eq!((code, out.as_str()), (3, ""));
    assert!(err.contains("http://127.0.0.1:1/releases"), "{err}");
}

#[test]
fn reports_failed_tls_handshakes_as_data_errors() {
    // The test origin speaks plain HTTP, so the handshake cannot succeed.
    let origin = origin(Mode::Honest);
    let url = origin.url.replace("http://", "https://");
    let (code, out, err) = kex(&url, &["revs"]);
    assert_eq!((code, out.as_str()), (3, ""));
    assert!(err.contains(&format!("{url}/releases")), "{err}");
}

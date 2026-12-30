use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sidepulse::client::{ClientError, submit};
use tempfile::tempdir;

const TIMEOUT: Duration = Duration::from_millis(200);

fn service(path: &PathBuf, answer: Vec<u8>) -> thread::JoinHandle<Value> {
    let listener = UnixListener::bind(path).unwrap();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        stream.read_to_end(&mut request).unwrap();
        let _ = stream.write_all(&answer);
        serde_json::from_slice(&request).unwrap()
    })
}

#[test]
fn the_first_service_that_is_there_gets_the_report() {
    let folder = tempdir().unwrap();
    let [missing, abandoned, live] = ["m", "a", "l"].map(|name| folder.path().join(name));
    drop(UnixListener::bind(&abandoned).unwrap());
    let received = service(&live, br#"{"ok":true,"seq":4}"#.to_vec());
    let report = json!({"v": 1, "text": "한"});
    let reply = submit(
        &report,
        &[missing.clone(), abandoned.clone(), live],
        TIMEOUT,
    );
    assert_eq!(reply.unwrap()["seq"], 4);
    assert_eq!(received.join().unwrap(), report);
    let absent = submit(&report, &[missing, abandoned], TIMEOUT);
    assert!(matches!(absent, Err(ClientError::Unreachable(_))));
}

#[test]
fn a_refusal_names_its_reason_and_nonsense_is_an_error() {
    let folder = tempdir().unwrap();
    for (index, (answer, expected)) in [
        (
            r#"{"ok":false,"error":"Report too large"}"#,
            "Report too large",
        ),
        (r#"{"ok":false}"#, "Report rejected"),
        ("nonsense", "Invalid daemon response"),
        ("", "Invalid daemon response"),
    ]
    .into_iter()
    .enumerate()
    {
        let path = folder.path().join(index.to_string());
        let received = service(&path, answer.into());
        let error = submit(&json!({}), &[path], TIMEOUT).unwrap_err();
        assert_eq!(error.to_string(), expected);
        received.join().unwrap();
    }
}

#[test]
fn a_reply_that_drips_or_never_ends_is_given_up() {
    let folder = tempdir().unwrap();
    let dripping = folder.path().join("d");
    let listener = UnixListener::bind(&dripping).unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        while stream.write_all(b" ").is_ok() {
            thread::sleep(Duration::from_millis(50));
        }
    });
    let started = Instant::now();
    assert!(submit(&json!({}), &[dripping], TIMEOUT).is_err());
    assert!(started.elapsed() < Duration::from_millis(900));
    server.join().unwrap();

    let endless = folder.path().join("e");
    let received = service(&endless, vec![b' '; 2 * 1024 * 1024]);
    let error = submit(&json!({}), &[endless], Duration::from_secs(5)).unwrap_err();
    assert!(matches!(error, ClientError::Unreachable(_)));
    received.join().unwrap();
}

#[test]
fn a_report_over_the_limit_is_not_sent() {
    let report = json!({"text": "x".repeat(65536)});
    let error = submit(&report, &[PathBuf::from("/nonexistent")], TIMEOUT).unwrap_err();
    assert_eq!(error.to_string(), "Status message exceeds 65536 bytes");
}

#[test]
fn a_service_that_hangs_is_not_replaced_by_the_next_one() {
    let folder = tempdir().unwrap();
    let [hanging, next] = ["h", "n"].map(|name| folder.path().join(name));
    let _hanging = UnixListener::bind(&hanging).unwrap();
    let listener = UnixListener::bind(&next).unwrap();
    listener.set_nonblocking(true).unwrap();
    let error = submit(&json!({}), &[hanging, next], TIMEOUT).unwrap_err();
    assert!(matches!(error, ClientError::Unreachable(_)));
    assert!(listener.accept().is_err());
}

#[test]
fn an_answer_in_parts_and_lines_is_read_to_its_end() {
    let folder = tempdir().unwrap();
    let path = folder.path().join("s");
    let listener = UnixListener::bind(&path).unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.read_to_end(&mut Vec::new()).unwrap();
        stream.write_all(b"{\"ok\":true,\n").unwrap();
        thread::sleep(Duration::from_millis(50));
        stream.write_all(b"\"seq\":4}").unwrap();
    });
    let reply = submit(&json!({}), &[path], TIMEOUT).unwrap();
    assert_eq!(reply["seq"], 4);
    server.join().unwrap();
}

#[test]
fn a_reply_without_a_bound_is_refused() {
    let folder = tempdir().unwrap();
    for (index, (length, is_read)) in [(1024 * 1024, true), (1024 * 1024 + 1, false)]
        .into_iter()
        .enumerate()
    {
        let path = folder.path().join(index.to_string());
        let mut answer = br#"{"ok":true}"#.to_vec();
        answer.resize(length, b' ');
        let received = service(&path, answer);
        let reply = submit(&json!({}), &[path], Duration::from_secs(2));
        assert_eq!(reply.is_ok(), is_read);
        received.join().unwrap();
    }
}

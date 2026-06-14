use std::io::{Read, Write};
use std::time::{Duration, Instant};
use terminal_pty::{CommandSpec, PtySession, PtySize};

fn read_until<R: Read>(reader: &mut R, pattern: &[u8], timeout: Duration) -> Vec<u8> {
    let start = Instant::now();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 256];
    loop {
        if start.elapsed() >= timeout {
            break;
        }
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(pattern.len()).any(|w| w == pattern) {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break,
        }
    }
    buf
}

#[test]
fn child_receives_input_and_reports_output() {
    let mut session = PtySession::spawn(
        CommandSpec::new("/bin/sh").args(["-c", "read line; printf 'got:%s\n' \"$line\""]),
        PtySize { rows: 24, cols: 80 },
    )
    .unwrap();

    session.write_all(b"hello\n").unwrap();
    let output = read_until(&mut session, b"got:hello", Duration::from_secs(2));
    assert!(output.windows(9).any(|part| part == b"got:hello"));
    assert!(session.wait().unwrap().success());
}

#[test]
fn resize_updates_child_stty() {
    let mut session = PtySession::spawn(
        CommandSpec::new("/bin/sh").args(["-c", "while true; do stty size; sleep 0.1; done"]),
        PtySize { rows: 24, cols: 80 },
    )
    .unwrap();

    let output = read_until(&mut session, b"24 80", Duration::from_secs(2));
    assert!(
        output.windows(5).any(|w| w == b"24 80"),
        "expected initial size '24 80' in output: {:?}",
        String::from_utf8_lossy(&output)
    );

    session
        .resize(PtySize {
            rows: 40,
            cols: 120,
        })
        .unwrap();

    let mut reader = session.try_clone_reader().unwrap();
    let output = read_until(&mut reader, b"40 120", Duration::from_secs(2));
    assert!(
        output.windows(6).any(|w| w == b"40 120"),
        "expected resized '40 120' in output: {:?}",
        String::from_utf8_lossy(&output)
    );

    session.terminate().unwrap();
}

#[test]
fn env_override_is_passed_to_child() {
    let mut session = PtySession::spawn(
        CommandSpec::new("/bin/sh")
            .env("OMT_TEST_VAR", "hello-omt")
            .args(["-c", "printf 'var:%s\\n' \"$OMT_TEST_VAR\""]),
        PtySize { rows: 24, cols: 80 },
    )
    .unwrap();

    let output = read_until(&mut session, b"var:hello-omt", Duration::from_secs(2));
    assert!(
        output.windows(13).any(|w| w == b"var:hello-omt"),
        "expected env override in output: {:?}",
        String::from_utf8_lossy(&output)
    );
    // The shell must also exit cleanly: a late failure after the bytes appear (e.g. a setup
    // error) would otherwise pass unnoticed and mask a broken env-propagation path.
    let status = session.wait().expect("child should exit cleanly");
    assert!(
        status.success(),
        "child shell exited unsuccessfully: {status:?}"
    );
}

#[test]
fn spawn_does_not_mutate_parent_term_but_child_receives_default_term() {
    let original_term = std::env::var_os("TERM");
    unsafe { std::env::set_var("TERM", "oh-my-terminal-parent-sentinel") };

    let mut session = PtySession::spawn(
        CommandSpec::new("/bin/sh").args(["-c", "printf 'term:%s\n' \"$TERM\""]),
        PtySize { rows: 24, cols: 80 },
    )
    .unwrap();

    let output = read_until(&mut session, b"term:xterm-256color", Duration::from_secs(2));
    let expected = b"term:xterm-256color";
    assert!(
        output.windows(expected.len()).any(|part| part == expected),
        "expected child TERM in output: {:?}",
        String::from_utf8_lossy(&output)
    );
    assert_eq!(
        std::env::var("TERM").as_deref(),
        Ok("oh-my-terminal-parent-sentinel")
    );

    let _ = session.wait();

    match original_term {
        Some(value) => unsafe { std::env::set_var("TERM", value) },
        None => unsafe { std::env::remove_var("TERM") },
    }
}

#[test]
fn term_and_colorterm_overrides_are_ignored() {
    // The renderer's identity is fixed (xterm-256color / truecolor); a caller override of
    // TERM/COLORTERM must not reach the child, or it could emit escapes the renderer never
    // implements. The forced values always win, regardless of what the caller asks for.
    let mut session = PtySession::spawn(
        CommandSpec::new("/bin/sh")
            .env("TERM", "dumb")
            .env("COLORTERM", "")
            .args([
                "-c",
                "printf 'term:%s colorterm:%s\\n' \"$TERM\" \"$COLORTERM\"",
            ]),
        PtySize { rows: 24, cols: 80 },
    )
    .unwrap();

    let expected = b"term:xterm-256color colorterm:truecolor";
    let output = read_until(&mut session, expected, Duration::from_secs(2));
    assert!(
        output.windows(expected.len()).any(|part| part == expected),
        "expected forced TERM/COLORTERM despite overrides: {:?}",
        String::from_utf8_lossy(&output)
    );
    // The shell must also exit cleanly: a late failure after the bytes appear would otherwise
    // pass unnoticed.
    let status = session.wait().expect("child should exit cleanly");
    assert!(
        status.success(),
        "child shell exited unsuccessfully: {status:?}"
    );
}

use super::*;
use std::cell::Cell;
use std::net::TcpStream;
use std::rc::Rc;

const TEST_POLICY: Policy = Policy {
    flow: Duration::from_secs(5),
    request: Duration::from_millis(30),
    response: Duration::from_millis(30),
    poll: Duration::from_millis(1),
    connections: 2,
    line_bytes: 2048,
};
const GOOD: &[u8] = b"GET /auth/callback?state=expected&code=good HTTP/1.1\r\n";

/// A peer that sends the bytes `script` yields, takes none, and counts itself
/// while it is open.
struct Scripted<F> {
    script: F,
    open: Rc<Cell<usize>>,
}

impl<F> Scripted<F> {
    fn new(open: &Rc<Cell<usize>>, script: F) -> Self {
        open.set(open.get() + 1);
        Self {
            script,
            open: Rc::clone(open),
        }
    }
}

impl<F> Drop for Scripted<F> {
    fn drop(&mut self) {
        self.open.set(self.open.get() - 1);
    }
}

type Sent = std::io::Result<&'static [u8]>;

impl<F: FnMut() -> Sent> Read for Scripted<F> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let sent = (self.script)()?;
        let n = sent.len().min(buf.len());
        buf[..n].copy_from_slice(&sent[..n]);
        Ok(n)
    }
}

impl<F> Write for Scripted<F> {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(ErrorKind::WouldBlock.into())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Runs a flow over the peers `arrive` yields, each a script.
fn flow<F: FnMut() -> Sent>(
    policy: Policy,
    open: &Rc<Cell<usize>>,
    mut arrive: impl FnMut() -> Option<F>,
) -> CallbackResult {
    let accept = || match arrive() {
        Some(script) => Ok(Some(Scripted::new(open, script))),
        None => Err(ErrorKind::WouldBlock.into()),
    };
    receive_from(accept, "expected", &AtomicBool::new(false), policy)
}

#[test]
fn a_matching_callback_settles_the_flow_and_nothing_else_does() {
    let parsed = |line: &str| parse_request(line.as_bytes(), "expected");
    for (extra, client) in [("", None), ("&client_id=issued", Some("issued"))] {
        let line = format!("GET {CALLBACK_PATH}?state=expected&code=c{extra} HTTP/1.0\r\n");
        let (status, Some(Ok(callback))) = parsed(&line) else {
            panic!("{line} carries a code")
        };
        assert_eq!(status, "200 OK");
        assert_eq!(callback.code, "c");
        assert_eq!(callback.client_id.as_deref(), client);
    }
    let long = format!("state=expected&error={}", "a".repeat(2000));
    for query in [
        "state=expected&error=denied&error_description=No%0Athanks",
        "state=expected",
        "state=expected&code=",
        "state=expected&code=a&error=denied",
        &long,
    ] {
        let (status, Some(Err(error))) =
            parsed(&format!("GET {CALLBACK_PATH}?{query} HTTP/1.1\r\n"))
        else {
            panic!("{query} ends the flow")
        };
        assert_eq!(status, "200 OK");
        assert!(!error.chars().any(char::is_control) && error.len() < 300);
    }
    for (status, line) in [
        ("404 Not Found", "GET /favicon.ico HTTP/1.1\r\n"),
        (
            "404 Not Found",
            "POST /auth/callback?state=expected&code=bad HTTP/1.1\r\n",
        ),
        (
            "404 Not Found",
            "GET /other?state=expected&code=bad HTTP/1.1\r\n",
        ),
        ("400 Bad Request", "not an HTTP request\r\n"),
        (
            "400 Bad Request",
            "GET /auth/callback?code=bad HTTP/1.1\r\n",
        ),
        (
            "400 Bad Request",
            "GET /auth/callback?state=wrong&error=denied HTTP/1.1\r\n",
        ),
        (
            "400 Bad Request",
            "GET /auth/callback?state=expected&state=wrong&code=bad HTTP/1.1\r\n",
        ),
        (
            "400 Bad Request",
            "GET /auth/callback?state=expected&code=a&code=b HTTP/1.1\r\n",
        ),
        (
            "400 Bad Request",
            "GET http://localhost/auth/callback?state=expected&code=bad HTTP/1.1\r\n",
        ),
        (
            "400 Bad Request",
            "GET //localhost/auth/callback?state=expected&code=bad HTTP/1.1\r\n",
        ),
        (
            "400 Bad Request",
            "GET /auth/callback?state=expected&code=bad#fragment HTTP/1.1\r\n",
        ),
        (
            "400 Bad Request",
            "GET /auth/callback?state=expected&code=bad HTTP/2\r\n",
        ),
        (
            "400 Bad Request",
            "GET /auth/callback?state=expected&code=bad HTTP/1.1\n",
        ),
    ] {
        let (answered, settled) = parsed(line);
        assert_eq!(answered, status, "{line}");
        assert!(settled.is_none(), "{line}");
    }
    assert!(parse_request(b"\xff\r\n", "expected").1.is_none());
}

#[test]
fn a_connection_closes_at_its_end_an_overlong_line_or_its_deadline() {
    let deadline = Instant::now();
    let earlier = deadline.checked_sub(Duration::from_secs(1)).unwrap();
    let closes = |now, script: &dyn Fn() -> Sent| {
        let mut connection = Connection {
            stream: Scripted::new(&Rc::default(), script),
            deadline,
            phase: Phase::Reading(Vec::new()),
        };
        let mut advance = || connection.advance(now, 8);
        [advance(), advance()].map(|progress| matches!(progress, Progress::Closed))
    };
    assert_eq!(closes(earlier, &|| Ok(b"")), [true, true]);
    assert_eq!(closes(earlier, &|| Ok(b"xxxx")), [false, true]);
    assert_eq!(
        closes(earlier, &|| Err(ErrorKind::WouldBlock.into())),
        [false, false]
    );
    assert_eq!(closes(deadline, &|| Ok(b"x")), [true, true]);
}

/// Silent and trickling peers fill the flow, which takes no more until they
/// expire; the callback that follows comes in fragments.
#[test]
fn connections_are_capped_and_their_expiry_makes_room() {
    let open = Rc::new(Cell::new(0));
    let mut arrived = 0;
    let callback = flow(TEST_POLICY, &open, || {
        arrived += 1;
        assert!(open.get() <= 2, "over the cap");
        let mut parts = [Ok(&GOOD[..30]), Err(()), Ok(&GOOD[30..])].into_iter();
        let mut next = move || parts.next().unwrap_or(Err(()));
        let script: Box<dyn FnMut() -> Sent> = match arrived {
            1 => Box::new(|| Err(ErrorKind::WouldBlock.into())),
            2 | 3 => Box::new(|| Ok(b"G")),
            _ if open.get() == 0 => {
                Box::new(move || next().map_err(|()| ErrorKind::WouldBlock.into()))
            }
            _ => return None,
        };
        Some(script)
    });
    assert_eq!(callback.unwrap().code, "good");
}

#[test]
fn stray_traffic_does_not_extend_the_flow() {
    let policy = Policy {
        flow: Duration::from_millis(50),
        ..TEST_POLICY
    };
    let open = Rc::default();
    let stray = || Some(|| Ok(b"GET /favicon.ico HTTP/1.1\r\n".as_slice()));
    let start = Instant::now();
    let error = flow(policy, &open, stray).err().unwrap();
    assert!(error.contains("timed out"), "{error}");
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_peer_that_never_takes_its_acknowledgement_cannot_lose_the_callback() {
    let start = Instant::now();
    let callback = flow(TEST_POLICY, &Rc::default(), || Some(|| Ok(GOOD)));
    assert_eq!(callback.unwrap().code, "good");
    assert!(start.elapsed() < TEST_POLICY.flow);
}

#[test]
fn a_listener_answers_strays_and_the_callback_over_real_sockets() {
    let listener = &TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let request = |line: &[u8]| {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.write_all(line).unwrap();
        let mut page = String::new();
        // Closing over unread bytes may reset the connection.
        let _ = stream.read_to_string(&mut page);
        page
    };
    let callback = std::thread::scope(|scope| {
        // It wakes too late to write before the response's deadline.
        let policy = Policy {
            flow: TEST_POLICY.flow,
            poll: 2 * POLICY.response,
            ..POLICY
        };
        let flow =
            scope.spawn(move || receive(listener, "expected", &AtomicBool::new(false), policy));
        assert!(request(b"GET /favicon.ico HTTP/1.1\r\n").starts_with("HTTP/1.1 404"));
        assert!(request(GOOD).starts_with("HTTP/1.1 200"));
        flow.join().unwrap()
    });
    assert_eq!(callback.unwrap().code, "good");
}

#[test]
fn cancelling_closes_open_connections_and_precedes_any_accept() {
    let cancel = AtomicBool::new(false);
    let open = Rc::new(Cell::new(0));
    let mut accepted = 0;
    let accept = || {
        accepted += 1;
        cancel.store(accepted == 2, Ordering::Relaxed);
        Ok(Some(Scripted::new(&open, || {
            Err(ErrorKind::WouldBlock.into()) as Sent
        })))
    };
    let error = receive_from(accept, "expected", &cancel, TEST_POLICY).err();
    assert_eq!(error.unwrap(), "sign-in cancelled");
    assert_eq!((accepted, open.get()), (2, 0));
    let error = receive_from(
        || -> std::io::Result<Option<TcpStream>> { panic!("accepted after cancelling") },
        "expected",
        &AtomicBool::new(true),
        TEST_POLICY,
    );
    assert!(error.is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn a_browser_is_kept_off_the_terminal_and_reaped() {
    const REPORT: &str = r#"told=$(for fd in 0 1 2; do readlink /proc/$$/fd/$fd; done; echo $$)
echo "$told" > "$0.part"
mv "$0.part" "$0.told""#;
    let dir = ral_core::own::OwnDir::for_test("browser").unwrap();
    let script = dir.path().join("report");
    std::fs::write(&script, REPORT).unwrap();
    open_with("sh", script.to_str().unwrap());
    let within = Duration::from_secs(10);
    let told = ral_core::test_helper::eventually(within, || {
        std::fs::read_to_string(script.with_extension("told")).ok()
    });
    let told = told.expect("the script reports");
    let [stdin, stdout, stderr, pid] = told.lines().collect::<Vec<_>>()[..] else {
        panic!("{told:?}");
    };
    assert_eq!([stdin, stdout, stderr], ["/dev/null"; 3]);
    let zombie = std::path::Path::new("/proc").join(pid);
    ral_core::test_helper::eventually(within, || (!zombie.exists()).then_some(()))
        .expect("nothing of it is left");
}

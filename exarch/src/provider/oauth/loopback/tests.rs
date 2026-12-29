use super::*;
use std::sync::atomic::Ordering;
use tokio::task::JoinHandle;
use tokio::time::Instant;

const HOUR: Duration = Duration::from_hours(1);
/// Nothing ends by time but what a test cuts short.
const TEST_POLICY: Policy = Policy {
    flow: HOUR,
    request: HOUR,
    response: HOUR,
    connections: 2,
    line_bytes: 2048,
};
const GOOD: &[u8] = b"GET /auth/callback?state=expected&code=good HTTP/1.1\r\n";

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

/// A flow on a port of its own.
fn flow(
    policy: Policy,
    cancel: &Arc<AtomicBool>,
) -> (std::net::SocketAddr, JoinHandle<CallbackResult>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let cancel = Arc::clone(cancel);
    let flow =
        tokio::spawn(async move { receive(listener, "expected".into(), &cancel, policy).await });
    (address, flow)
}

async fn send(address: std::net::SocketAddr, bytes: &[u8]) -> TcpStream {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(bytes).await.unwrap();
    stream
}

/// `work`, or a failure where it hangs.
async fn ended<T>(work: impl Future<Output = T>) -> T {
    let ended = timeout(Duration::from_mins(1), work).await;
    ended.expect("it never ended")
}

/// What comes back before the connection closes, or is reset.
async fn page(mut stream: TcpStream) -> String {
    let mut page = String::new();
    let _ = ended(stream.read_to_string(&mut page)).await;
    page
}

#[tokio::test]
async fn a_listener_answers_strays_and_the_callback_over_real_sockets() {
    let (address, flow) = flow(TEST_POLICY, &Arc::default());
    let stray = send(address, b"GET /favicon.ico HTTP/1.1\r\n").await;
    assert!(page(stray).await.starts_with("HTTP/1.1 404"));
    let mut callback = send(address, &GOOD[..30]).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    callback.write_all(&GOOD[30..]).await.unwrap();
    assert!(page(callback).await.starts_with("HTTP/1.1 200"));
    assert_eq!(flow.await.unwrap().unwrap().code, "good");
}

#[tokio::test]
async fn a_connection_closes_at_its_end_an_overlong_line_or_its_deadline() {
    let policy = Policy {
        line_bytes: 8,
        ..TEST_POLICY
    };
    let (address, untimed) = flow(policy, &Arc::default());
    let mut half = send(address, b"GET").await;
    half.shutdown().await.unwrap();
    assert_eq!(page(half).await, "");
    assert_eq!(page(send(address, b"xxxxxxxx").await).await, "");
    untimed.abort();

    let policy = Policy {
        request: Duration::from_millis(50),
        ..policy
    };
    let start = Instant::now();
    let (address, timed) = flow(policy, &Arc::default());
    assert_eq!(page(send(address, b"x").await).await, "");
    assert!(start.elapsed() >= policy.request);
    timed.abort();
}

#[tokio::test]
async fn connections_are_capped_and_one_that_ends_makes_room() {
    let (address, flow) = flow(TEST_POLICY, &Arc::default());
    let _silent = send(address, b"").await;
    let mut partial = send(address, b"G").await;
    let callback = send(address, GOOD).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(!flow.is_finished(), "over the cap");
    partial.shutdown().await.unwrap();
    assert!(page(callback).await.contains("200 OK"));
    assert_eq!(flow.await.unwrap().unwrap().code, "good");
}

/// Each stray comes well within the flow: were it extended, it would not end.
#[tokio::test]
async fn stray_traffic_does_not_extend_the_flow() {
    let policy = Policy {
        flow: Duration::from_millis(200),
        ..TEST_POLICY
    };
    let (address, flow) = flow(policy, &Arc::default());
    let strays = async {
        loop {
            // Refused once the flow is over.
            if let Ok(mut stray) = TcpStream::connect(address).await {
                let _ = stray.write_all(b"GET /favicon.ico HTTP/1.1\r\n").await;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let flow = ended(async {
        tokio::select! {
            flow = flow => flow.unwrap(),
            () = strays => unreachable!("strays keep coming"),
        }
    });
    let error = flow.await.err().unwrap();
    assert!(error.contains("timed out"), "{error}");
}

#[tokio::test]
async fn a_callback_counts_though_its_answer_is_never_taken_but_not_once_cancelled() {
    // Room for one byte, which is never read.
    let (stream, _peer) = tokio::io::duplex(1);
    let good = || {
        Ok(Callback {
            code: "good".into(),
            client_id: None,
        })
    };
    let budget = Duration::from_millis(20);
    let cancel = Arc::default();
    let callback = ended(acknowledged(stream, good(), budget, &cancel)).await;
    assert_eq!(callback.unwrap().code, "good");

    cancel.store(true, Ordering::Relaxed);
    let (stream, _peer) = tokio::io::duplex(1024);
    let callback = acknowledged(stream, good(), budget, &cancel).await;
    assert_eq!(callback.err().unwrap(), "sign-in cancelled");
}

#[tokio::test]
async fn cancelling_closes_open_connections_and_precedes_any_accept() {
    let cancel = Arc::new(AtomicBool::new(false));
    let (address, waiting) = flow(TEST_POLICY, &cancel);
    let open = send(address, b"G").await;
    cancel.store(true, Ordering::Relaxed);
    let error = ended(waiting).await.unwrap().err();
    assert_eq!(error.unwrap(), "sign-in cancelled");
    assert_eq!(page(open).await, "");

    // A callback that already waits is never accepted.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let queued = send(listener.local_addr().unwrap(), GOOD).await;
    let cancelled = receive(listener, "expected".into(), &cancel, TEST_POLICY).await;
    assert_eq!(cancelled.err().unwrap(), "sign-in cancelled");
    assert_eq!(page(queued).await, "");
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

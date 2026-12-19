//! The provider stream survives an engine disconnect.

use super::*;
use crate::provider::{Billing, Pool};
use serde_json::json;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::Arc;

#[test]
fn an_engine_lost_during_provider_streaming_cancels_nothing() {
    let mut session = trunk(false);
    let (emit, rx) = emitter(&session);
    let transport = Arc::clone(session.engine().identity());
    let cause = Disconnect::Closed(ral_core::fact::ConnectionClosed::TransportDropped);
    let lost = cause.clone();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1/", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut request = BufReader::new(&stream);
        let mut length = 0;
        loop {
            let mut line = String::new();
            request.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap();
            }
        }
        request.read_exact(&mut vec![0; length]).unwrap();
        ral_core::carrier::Transport::disconnect(&*transport, lost);
        let body = [
            json!({"type":"message_start","message":{"id":"m1","role":"assistant","content":[]}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"done"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
            json!({"type":"message_stop"}),
        ]
        .map(|event| format!("event: {}\ndata: {event}\n\n", event["type"].as_str().unwrap()))
        .concat();
        write!(
            &stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    });

    set_provider(
        &mut session,
        Arc::new(Pool::loopback_for_test(endpoint, Billing::Metered)),
    );
    session.handle().steer("go".into(), None).unwrap();
    let Next::Take { input, .. } = session.mailbox.next(session.rest()) else {
        panic!("the prompt is taken")
    };
    let prompt = session.admit(input).unwrap();
    assert!(session.mailbox.begin());
    let _outcome = session.exchange(&SessionScope::default().child(), prompt, &emit);
    server.join().unwrap();
    assert!(session.handle().is_live());
    assert_eq!(
        session.generation(),
        0,
        "the post-exchange probe does not replace at rest"
    );
    assert_eq!(session.disconnect_cause(), Some(cause));
    assert!(crate::bus::drain_records(&rx).iter().any(|r| matches!(
        r,
        Record::Display(crate::record::Display::Answer { text, .. }) if text == "done"
    )));
}

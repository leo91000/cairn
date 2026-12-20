use super::*;
use crate::runner::logs;

fn record(stderr: bool, bytes: &[u8]) -> bytes::Bytes {
    wire::encode(&Event::Output {
        stderr,
        data: STANDARD.encode(bytes),
    })
    .unwrap()
}

async fn cursor(
    path: &std::path::Path,
    offset: u64,
    compress: bool,
) -> (axum::http::response::Parts, bytes::Bytes) {
    let response = logs::response(path.to_owned(), offset, compress, None, || {
        logs::Status::Finished
    })
    .await
    .unwrap();
    let (head, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, 2_000_000).await.unwrap();
    (head, bytes)
}

#[tokio::test]
async fn negotiated_cursor_recovers_exact_stdout_after_a_cut_inside_a_prefix_packet() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("log");
    let snapshot = |text: &str| {
        run_output::event_line(&json!({
            "type": "item.updated",
            "item": {
                "id": "answer",
                "type": "agent_message",
                "text": text,
            },
        }))
    };
    let answer = "é🌱\n".repeat(700);
    let first = snapshot(&answer);
    let second = snapshot(&format!("{answer}a synthetic secret"));
    let reset = snapshot("replacement");
    let end = b"{\"type\":\"turn.failed\"}\n";
    let at = std::str::from_utf8(&second)
        .unwrap()
        .match_indices('🌱')
        .nth(100)
        .unwrap()
        .0
        + 1;
    assert!(!std::str::from_utf8(&second).unwrap().is_char_boundary(at));
    let records = [
        record(false, &first),
        record(false, &second[..at]),
        record(true, b"diagnostic"),
        record(false, &second[at..]),
        record(false, &reset),
        record(false, end),
    ];
    let log = records.concat();
    tokio::fs::write(&path, &log).await.unwrap();

    let (legacy, full) = cursor(&path, 0, false).await;
    assert_eq!(legacy.headers["content-type"], logs::CONTENT_TYPE);
    let (head, compressed) = cursor(&path, 0, true).await;
    assert_eq!(head.headers["content-type"], prefix::CONTENT_TYPE);
    assert!(compressed.len() < full.len() * 3 / 4);
    let mut packets = compressed.split_inclusive(|byte| *byte == b'\n');
    let cut = packets.by_ref().take(3).map(<[u8]>::len).sum::<usize>();
    let interrupted = packets.next().unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(interrupted).unwrap()["type"],
        "stdout.prefix"
    );

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut offset = 0;
    let partial = compressed.slice(..cut + interrupted.len() - 3);
    let result = relay_cursor_output(
        axum::http::Response::from_parts(head, reqwest::Body::from(partial)).into(),
        &mut offset,
        &mut stdout,
        &mut stderr,
        &mut OutputProgress::default(),
    )
    .await;
    assert!(result.is_err());
    assert_eq!(offset, records[..3].concat().len() as u64);
    assert_eq!(stdout, [first.as_slice(), &second[..at]].concat());

    let (head, resumed) = cursor(&path, offset, true).await;
    assert_eq!(
        wire::read(&mut resumed.as_ref()).await.unwrap().unwrap()["type"],
        "log"
    );
    relay_cursor_output(
        axum::http::Response::from_parts(head, reqwest::Body::from(resumed)).into(),
        &mut offset,
        &mut stdout,
        &mut stderr,
        &mut OutputProgress::default(),
    )
    .await
    .unwrap();
    assert_eq!(offset, log.len() as u64);
    assert_eq!(stdout, [first.as_slice(), &second, &reset, end].concat());
    assert_eq!(stderr, b"diagnostic");
}

#[test]
fn invalid_prefixes_never_forward_a_suffix_or_change_history() {
    let mut history = Some(prefix::Prefix::default());
    let mut packet = json!({
        "type": "stdout.prefix",
        "offset": 300 + record(false, &[0; 134]).len(),
        "base": 300,
        "count": 128,
        "length": 134,
        "tail": STANDARD.encode("suffix"),
    });
    assert!(LogPacket::decode(&packet, 300, &mut None).is_err());
    assert!(LogPacket::decode(&packet, 300, &mut history).is_err());
    history.as_mut().unwrap().observe(&[b'a'; 128]);
    history.as_mut().unwrap().observe(b"\n");
    for base in [0, 301, 700] {
        assert!(LogPacket::decode(&packet, base, &mut history).is_err());
    }
    for count in [0, 127, 256, u64::MAX] {
        packet["count"] = count.into();
        assert!(LogPacket::decode(&packet, 300, &mut history).is_err());
    }
    packet["count"] = 128.into();
    for tail in ["?".to_owned(), STANDARD.encode(vec![0; wire::MAX_CHUNK])] {
        packet["tail"] = tail.into();
        assert!(LogPacket::decode(&packet, 300, &mut history).is_err());
    }
    packet["tail"] = STANDARD.encode("suffix").into();
    let LogPacket::Log {
        output: Some((false, bytes)),
        ..
    } = LogPacket::decode(&packet, 300, &mut history).unwrap()
    else {
        panic!()
    };
    assert_eq!(bytes, [vec![b'a'; 128], b"suffix".to_vec()].concat());
}

#[tokio::test]
async fn complete_answer_is_redacted_across_a_prefix_boundary() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("log");
    let secret = "s".repeat(300);
    let mut log = Vec::new();
    let mut expected = Vec::new();
    for kind in ["item.updated", "item.completed"] {
        let line = run_output::event_line(&json!({
            "type": kind,
            "item": {
                "type": "agent_message",
                "text": secret,
            },
        }));
        log.extend_from_slice(&record(false, &line));
        expected.extend(line);
    }
    tokio::fs::write(&path, &log).await.unwrap();
    let (head, bytes) = cursor(&path, 0, true).await;
    let mut packets = bytes.as_ref();
    wire::read(&mut packets).await.unwrap().unwrap();
    let packet = wire::read(&mut packets).await.unwrap().unwrap();
    assert_eq!(packet["type"], "stdout.prefix");
    let tail = STANDARD.decode(packet["tail"].as_str().unwrap()).unwrap();
    assert!(tail.starts_with(b"sss"));

    // A shorter, still aligned copy would leave valid JSON with only
    // part of the secret. Never write it or acknowledge its cursor.
    assert_eq!(packet["count"], 256);
    let mut shortened = packet.clone();
    shortened["count"] = 128.into();

    // A forged cursor matching a later receipt must not skip the
    // intervening final turn marker.
    let mut skipped = packet.clone();
    let terminal = record(false, b"{\"type\":\"turn.completed\"}\n");
    skipped["offset"] = (log.len() + terminal.len()).into();
    let first = bytes.split_inclusive(|byte| *byte == b'\n').next().unwrap();
    for invalid in [shortened, skipped] {
        let corrupt = [first, format!("{invalid}\n").as_bytes()].concat();
        let response = axum::http::Response::builder()
            .header("content-type", prefix::CONTENT_TYPE)
            .body(reqwest::Body::from(corrupt))
            .unwrap();
        let mut stdout = Vec::new();
        let mut offset = 0;
        assert!(
            relay_cursor_output(
                response.into(),
                &mut offset,
                &mut stdout,
                &mut Vec::new(),
                &mut OutputProgress::default(),
            )
            .await
            .is_err()
        );
        assert_eq!(offset, packet["base"].as_u64().unwrap());
        assert_eq!(
            stdout,
            expected
                .split_inclusive(|byte| *byte == b'\n')
                .next()
                .unwrap()
        );
    }

    let mut stdout = Vec::new();
    let mut offset = 0;
    relay_cursor_output(
        axum::http::Response::from_parts(head, reqwest::Body::from(bytes)).into(),
        &mut offset,
        &mut stdout,
        &mut Vec::new(),
        &mut OutputProgress::default(),
    )
    .await
    .unwrap();
    assert_eq!(stdout, expected);
    let mut received = stdout.as_slice();
    for kind in ["item.updated", "item.completed"] {
        let event = wire::read(&mut received).await.unwrap().unwrap();
        let stored = run_output::payload(&event, std::slice::from_ref(&secret));
        assert_eq!(stored["type"], kind);
        assert_eq!(stored["item"]["text"], "[redacted]");
    }
}

//! 受け付けの繰り返しと `Engine::handle` の結合（W1-c）。メモリ上の流れと、テスト用の辞書（`testdata/sudachi-mini`）。

mod common;

use std::io::{self, Read, Write};
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use common::*;
use ikari_engine::Engine;
use ikari_engine_host::serve;
use ikari_engine_host::slot::EngineSlot;
use ikari_pipe::mem;
use ikari_pipe::{Client, ClientError, Duplex, Listener};
use ikari_proto::SCHEMA_VERSION;
use ikari_proto::v1 as pb;
use ikari_proto::v1::{Envelope, envelope};
use prost::Message;

/// `serve` を別のスレッドで動かす。`connector` を全部落とすと受け口が閉じ、`serve` が戻る。
fn spawn_host(engine: Arc<Engine>) -> (mem::MemConnector, thread::JoinHandle<()>) {
    let (listener, connector) = mem::listener();
    let slot = Arc::new(EngineSlot::opened(engine));
    let host = thread::spawn(move || serve(listener, slot).expect("serve"));
    (connector, host)
}

#[test]
fn convert_makes_a_round_trip_through_the_pipe() {
    let (engine, _data) = open_engine();
    let (connector, host) = spawn_host(Arc::new(engine));
    let client = Client::new(connector.connect().unwrap(), None);

    begin_session(&client, SESSION);
    let reply = convert(&client, SESSION);
    let surfaces: Vec<&str> = reply
        .candidates
        .iter()
        .map(|c| c.surface.as_str())
        .collect();
    for expected in CANDIDATES {
        assert!(surfaces.contains(&expected), "{expected} in {surfaces:?}");
    }

    drop(client);
    drop(connector);
    host.join().unwrap();
}

#[test]
fn bad_requests_come_back_as_error_envelopes_not_as_a_dropped_connection() {
    let (engine, _data) = open_engine();
    let (connector, host) = spawn_host(Arc::new(engine));
    let client = Client::new(connector.connect().unwrap(), None);

    // Envelope として読めないバイト列
    let reply = client.request(&[0xff; 16], long()).expect("an error reply");
    let reply = Envelope::decode(reply.as_slice()).unwrap();
    assert!(matches!(reply.body, Some(envelope::Body::Error(_))));
    // 接続はそのまま使える
    begin_session(&client, SESSION);

    drop(client);
    drop(connector);
    host.join().unwrap();
}

#[test]
fn several_connections_share_one_engine_and_run_in_parallel() {
    let (engine, _data) = open_engine();
    let (connector, host) = spawn_host(Arc::new(engine));
    let workers: Vec<_> = (1..=4u64)
        .map(|session| {
            let connector = connector.clone();
            thread::spawn(move || {
                let client = Client::new(connector.connect().unwrap(), None);
                begin_session(&client, session);
                for _ in 0..5 {
                    let reply = convert(&client, session);
                    assert!(!reply.candidates.is_empty());
                }
            })
        })
        .collect();
    for w in workers {
        w.join().unwrap();
    }
    drop(connector);
    host.join().unwrap();
}

#[test]
fn two_connections_with_the_same_session_id_do_not_mix() {
    let (engine, _data) = open_engine();
    let (connector, host) = spawn_host(Arc::new(engine));
    let a = Client::new(connector.connect().unwrap(), None);
    let b = Client::new(connector.connect().unwrap(), None);
    assert_connections_with_the_same_session_id_stay_apart(&a, &b);
    drop(a);
    drop(b);
    drop(connector);
    host.join().unwrap();
}

#[test]
fn a_dropped_connection_takes_its_conversions_with_it() {
    let (engine, _data) = open_engine();
    let (connector, host) = spawn_host(Arc::new(engine));
    let a = Client::new(connector.connect().unwrap(), None);
    begin_session(&a, SESSION);
    let ra = convert(&a, SESSION);
    drop(a);
    // つなぎ直した殻は新しい接続になる。前の接続のセッションはもうない（D2。殻は BeginSession を送り直す）
    let again = Client::new(connector.connect().unwrap(), None);
    let reply = call(
        &again,
        5,
        envelope::Body::Convert(pb::Convert {
            session_id: SESSION,
            reading: READING.into(),
            context: None,
            context_rev: 0,
            page_size: 0,
        }),
    );
    assert_eq!(error_code(&reply), pb::ErrorCode::UnknownSession);
    assert_eq!(
        error_code(&page(&again, ra.conversion_id)),
        pb::ErrorCode::UnknownConversion
    );
    begin_session(&again, SESSION);
    assert!(!convert(&again, SESSION).candidates.is_empty());
    drop(again);
    drop(connector);
    host.join().unwrap();
}

#[test]
fn closing_the_listener_closes_open_connections_and_releases_the_engine() {
    let (engine, _data) = open_engine();
    let engine = Arc::new(engine);
    let (connector, host) = spawn_host(Arc::clone(&engine));
    let client = Client::new(connector.connect().unwrap(), None);
    begin_session(&client, SESSION);

    drop(connector);
    host.join().unwrap();
    // 接続は serve が閉じた
    assert_eq!(
        client.request(
            &envelope_bytes(3, envelope::Body::Ack(pb::Ack::default())),
            long()
        ),
        Err(ClientError::Disconnected)
    );
    // 接続のスレッドの持つ `Arc` はなくなった。最後の 1 つを落とせば、`Engine` の `Drop` が走る
    assert_eq!(Arc::strong_count(&engine), 1);
}

#[test]
fn admin_requests_are_refused_on_the_engine_pipe_and_the_connection_stays_usable() {
    let (engine, _data) = open_engine();
    let (connector, host) = spawn_host(Arc::new(engine));
    let client = Client::new(connector.connect().unwrap(), None);

    let admin = [
        envelope::Body::ExportData(pb::ExportData {}),
        envelope::Body::ResetLearning(pb::LearningReset::default()),
        envelope::Body::LearningStatus(pb::LearningStatus::default()),
    ];
    for body in admin {
        let reply = call(&client, 5, body);
        let envelope::Body::Error(e) = reply else {
            panic!("expected an error: {reply:?}");
        };
        assert_eq!(e.code, pb::ErrorCode::BadRequest as i32);
    }
    // 接続はそのまま使える
    begin_session(&client, SESSION);

    drop(client);
    drop(connector);
    host.join().unwrap();
}

#[test]
fn older_shell_version_hello_succeeds_and_converts() {
    let (engine, _data) = open_engine();
    let (connector, host) = spawn_host(Arc::new(engine));
    let client = Client::new(connector.connect().unwrap(), None);

    // 同じ schema_version で shell_version が古い殻（ADR 0063 §3-6、ADR 0064）
    let reply = call(
        &client,
        1,
        envelope::Body::Hello(pb::Hello {
            shell_version: "0.0.1-old".into(),
        }),
    );
    let envelope::Body::HelloReply(hello) = reply else {
        panic!("expected HelloReply, got {reply:?}");
    };
    assert!(!hello.engine_version.is_empty());

    // そのまま変換も通る
    begin_session(&client, SESSION);
    assert!(!convert(&client, SESSION).candidates.is_empty());

    drop(client);
    drop(connector);
    host.join().unwrap();
}

#[test]
fn schema_version_mismatch_hello_returns_schema_mismatch_without_affecting_other_clients() {
    let (engine, _data) = open_engine();
    let (connector, host) = spawn_host(Arc::new(engine));
    let skewed = Client::new(connector.connect().unwrap(), None);
    let normal = Client::new(connector.connect().unwrap(), None);

    let bad_hello = Envelope {
        schema_version: SCHEMA_VERSION + 1,
        request_id: 42,
        body: Some(envelope::Body::Hello(pb::Hello {
            shell_version: "99.0.0".into(),
        })),
    }
    .encode_to_vec();
    let raw = skewed.request(&bad_hello, long()).expect("error reply");
    let reply = Envelope::decode(raw.as_slice()).expect("reply is an Envelope");
    assert_eq!(reply.request_id, 42);
    assert_eq!(
        error_code(&reply.body.expect("reply body")),
        pb::ErrorCode::SchemaMismatch
    );

    // 別の正規版クライアントは影響を受けずに変換できる
    begin_session(&normal, SESSION);
    assert!(!convert(&normal, SESSION).candidates.is_empty());

    drop(skewed);
    drop(normal);
    drop(connector);
    host.join().unwrap();
}

/// テスト用の `Listener`。任意の `MemDuplex`（上限付きを含む）を受け口に流せる。
struct ChannelListener(mpsc::Receiver<mem::MemDuplex>);

impl Listener for ChannelListener {
    type Conn = mem::MemDuplex;

    fn accept(&mut self) -> io::Result<Option<mem::MemDuplex>> {
        Ok(self.0.recv().ok())
    }
}

#[test]
fn stalled_client_that_stops_reading_times_out_without_blocking_other_clients() {
    let (engine, _data) = open_engine();
    let (tx, rx) = mpsc::channel();
    let slot = Arc::new(EngineSlot::opened(Arc::new(engine)));
    let host = thread::spawn(move || serve(ChannelListener(rx), slot).expect("serve"));

    // 返事を読まないクライアント。容量 64 バイト・書きの締め切り 50ms の上限付きパイプを使う
    let (stalled_client, stalled_server) =
        mem::duplex_pair_bounded(64, ikari_testtime::scaled(Duration::from_millis(50)));
    tx.send(stalled_server).unwrap();
    let (mut stalled_reader, mut stalled_writer, _stalled_shutdown) = stalled_client.split();

    // 返事（ConvertReply）が 64 バイトを超えるように複数回送り、クライアント側は一切読まない
    let begin = envelope_bytes(
        1,
        envelope::Body::BeginSession(pb::BeginSession {
            session_id: SESSION,
            client_bundle_id: "stalled".into(),
            secure: false,
        }),
    );
    let conv = envelope_bytes(
        2,
        envelope::Body::Convert(pb::Convert {
            session_id: SESSION,
            reading: READING.into(),
            context: None,
            context_rev: 0,
            page_size: 0,
        }),
    );
    for (seq, body) in [(1u64, &begin), (2, &conv), (3, &conv)] {
        let mut frame = Vec::with_capacity(13 + body.len());
        frame.extend_from_slice(&((1 + 8 + body.len()) as u32).to_le_bytes());
        frame.push(1); // FrameKind::Request
        frame.extend_from_slice(&seq.to_le_bytes());
        frame.extend_from_slice(body);
        if stalled_writer.write_all(&frame).is_err() {
            break;
        }
    }

    // 別の正常なクライアントはハングせずに変換できる
    let (good_client, good_server) = mem::duplex_pair();
    tx.send(good_server).unwrap();
    let good = Client::new(good_client, None);
    begin_session(&good, SESSION);
    assert!(!convert(&good, SESSION).candidates.is_empty());

    // 受け口を閉じる前に、詰まった接続がサーバー側の書きの締め切り（50ms）で自発的に切断されることを確かめる。
    // クライアントからは何も送らない（送るとサーバーの読みの失敗でも切れてしまい、書きの締め切りを区別できない）。
    // 切断は、クライアント側の読みで「溜まった分（上限 64 バイト以内）のあとに EOF が来る」ことで見る
    // 読む前に、書きの締め切りを十分に過ぎるまで待つ（読み始めると空きができて詰まりが解ける）
    thread::sleep(ikari_testtime::scaled(Duration::from_millis(500)));
    let (done_tx, done_rx) = mpsc::channel();
    let drain = thread::spawn(move || {
        let mut total = 0usize;
        let mut buf = [0u8; 16];
        let result = loop {
            match stalled_reader.read(&mut buf) {
                Ok(0) => break Ok(total),
                Ok(n) => total += n,
                Err(e) => break Err(e),
            }
        };
        let _ = done_tx.send(result);
    });
    let total = done_rx
        .recv_timeout(ikari_testtime::scaled(Duration::from_secs(2)))
        .expect(
            "stalled client connection should be closed by server write deadline before shutdown",
        )
        .expect("reading the stalled connection should end with EOF, not an error");
    assert!(
        total <= 64,
        "only what fits in the bounded pipe can have been written, got {total} bytes"
    );
    drain.join().unwrap();

    // 受け口を閉じれば、詰まったクライアントがまだ開いたままでも serve は抜ける
    drop(good);
    drop(tx);
    host.join().unwrap();
}

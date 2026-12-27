//! What a server hears from the handshake to the game and through a
//! reconfiguration, checked against a recording of the 1.21.11 vanilla client
//! answering the same scripted server.

use pomme_protocol::wire::{read_varint, write_varint};
use pomme_protocol::{Direction, PacketTable, Phase};
use tokio::sync::mpsc;

use super::NetworkEvent;
use super::conn::{Conn, memory_pipes};
use super::connection::{ConnectArgs, Transport, connect_to_server};
use super::sender::{Outbound, PackStatus, PacketSender};

const PROTOCOL: i32 = 774;

struct Server {
    conn: Conn,
    wire: &'static PacketTable,
}

impl Server {
    async fn send(&mut self, phase: Phase, name: &str, body: &[u8]) {
        let id = self.wire.id(phase, Direction::Clientbound, name).unwrap();
        let mut frame = Vec::new();
        write_varint(&mut frame, id);
        frame.extend_from_slice(body);
        self.conn.writer.write(&frame).await.unwrap();
    }

    /// The next packet from the client: its name and body.
    async fn next(&mut self, phase: Phase) -> (&'static str, Vec<u8>) {
        let limit = std::time::Duration::from_secs(10);
        let read = tokio::time::timeout(limit, self.conn.reader.read()).await;
        let raw = read.expect("the client says nothing").unwrap();
        let mut pos = 0;
        let id = read_varint(&raw, &mut pos).unwrap();
        let name = self.wire.name_of(phase, Direction::Serverbound, id);
        (name.unwrap(), raw[pos..].to_vec())
    }

    async fn expect(&mut self, phase: Phase, name: &str, body: &[u8]) {
        let got = self.next(phase).await;
        assert_eq!(got, (name, body.to_vec()), "in {phase:?}");
    }
}

fn text(value: &str) -> Vec<u8> {
    let mut out = Vec::new();
    pomme_protocol::wire::write_utf(&mut out, value);
    out
}

fn joined(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

fn core_pack() -> Vec<u8> {
    joined(&[&[1], &text("minecraft"), &text("core"), &text("1.21.11")])
}

/// What the recording's client information held: English, 7 chunks, full
/// chat in colour, every skin part, right hand, no filtering, listed, all
/// particles.
fn client_information() -> Vec<u8> {
    joined(&[&text("en_us"), &[7, 0, 1, 0x7f, 1, 0, 1, 0]])
}

/// Set in the process the join runs in.
const CHILD: &str = "POMME_JOIN_ORDER_TEST";

/// In a process of its own: a connection sets the protocol the whole process
/// speaks, which the tests beside it under `cargo test` read.
#[test]
fn a_join_answers_as_vanilla_does() {
    if std::env::var_os(CHILD).is_some() {
        // On one thread: under test the protocol spoken is each thread's own,
        // and a connection moved to another would forget its version.
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(join());
        return;
    }
    let test = concat!(module_path!(), "::a_join_answers_as_vanilla_does");
    let (_, test) = test.split_once("::").unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && said.contains("1 passed"),
        "{said}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn join() {
    use Phase::{Configuration, Game, Login};

    let (client_end, server_end) = memory_pipes();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let (packet_tx, packet_rx) = mpsc::unbounded_channel::<Outbound>();
    let game = PacketSender::new(packet_tx.clone());
    let client = tokio::spawn(connect_to_server(
        ConnectArgs {
            transport: Transport::Memory {
                end: client_end,
                protocol: PROTOCOL,
            },
            username: "Tester".to_owned(),
            uuid: uuid::Uuid::nil(),
            access_token: None,
            view_distance: 7,
            options: Default::default(),
            transferred: false,
            account_store: None,
        },
        event_tx,
        packet_tx,
        packet_rx,
    ));
    let mut server = Server {
        conn: Conn::from_memory(server_end),
        wire: PacketTable::for_protocol(PROTOCOL).unwrap(),
    };

    // The handshake, then the login.
    server.conn.reader.read().await.unwrap();
    let hello = joined(&[&text("Tester"), &[0; 16]]);
    server.expect(Login, "hello", &hello).await;
    let question = joined(&[&[7], &text("pomme:question"), &[1, 2]]);
    server.send(Login, "custom_query", &question).await;
    server.expect(Login, "custom_query_answer", &[7, 0]).await;
    let kept = text("pomme:kept");
    server.send(Login, "cookie_request", &kept).await;
    let no_cookie = joined(&[&kept, &[0]]);
    server.expect(Login, "cookie_response", &no_cookie).await;
    let profile = joined(&[&[0; 16], &text("Tester"), &[0]]);
    server.send(Login, "login_finished", &profile).await;
    server.expect(Login, "login_acknowledged", &[]).await;

    // The brand and the settings go unasked; everything else is an answer.
    let brand = joined(&[&text("minecraft:brand"), &text("pomme")]);
    server.expect(Configuration, "custom_payload", &brand).await;
    server
        .expect(Configuration, "client_information", &client_information())
        .await;
    server
        .send(Configuration, "select_known_packs", &core_pack())
        .await;
    server
        .expect(Configuration, "select_known_packs", &core_pack())
        .await;
    server.send(Configuration, "ping", &[0, 0, 0, 77]).await;
    server.expect(Configuration, "pong", &[0, 0, 0, 77]).await;
    let cookie = joined(&[&kept, &[3], b"abc"]);
    server.send(Configuration, "store_cookie", &cookie).await;
    server.send(Configuration, "cookie_request", &kept).await;
    let answer = joined(&[&kept, &[1, 3], b"abc"]);
    server
        .expect(Configuration, "cookie_response", &answer)
        .await;

    // The code of conduct waits for the player, and a pushed pack for the
    // game: neither is answered from here.
    server
        .send(Configuration, "code_of_conduct", &text("Be kind."))
        .await;
    let pack = uuid::Uuid::from_u128(2);
    let push = joined(&[
        pack.as_bytes(),
        &text("http://localhost/"),
        &text(""),
        &[0, 0],
    ]);
    server
        .send(Configuration, "resource_pack_push", &push)
        .await;
    server.send(Configuration, "ping", &[0; 4]).await;
    server.expect(Configuration, "pong", &[0; 4]).await;
    let events: Vec<_> = event_rx.try_iter().collect();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, NetworkEvent::CodeOfConduct { text } if text == "Be kind."))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, NetworkEvent::ResourcePackPush { id, .. } if *id == pack))
    );
    game.accept_code_of_conduct();
    server
        .expect(Configuration, "accept_code_of_conduct", &[])
        .await;
    game.pack_status(pack, PackStatus::Downloaded);
    let downloaded = joined(&[pack.as_bytes(), &[4]]);
    server
        .expect(Configuration, "resource_pack", &downloaded)
        .await;

    server
        .send(Configuration, "finish_configuration", &[])
        .await;
    server
        .expect(Configuration, "finish_configuration", &[])
        .await;

    // A reconfiguration is acknowledged once the game has left its level, and
    // repeats neither brand nor settings.
    let tick_end = || {
        use azalea_protocol::packets::game::{ServerboundGamePacket, s_client_tick_end};
        game.send(ServerboundGamePacket::ClientTickEnd(
            s_client_tick_end::ServerboundClientTickEnd,
        ));
    };
    server.send(Game, "start_configuration", &[]).await;
    let left = std::time::Instant::now();
    let mut heard = crate::net::OneByOne::new(|| event_rx.try_recv().ok());
    while !heard.any(|e| matches!(e, NetworkEvent::Reconfiguring)) {
        if client.is_finished() {
            panic!("the client left: {:?}", client.await.unwrap());
        }
        assert!(left.elapsed().as_secs() < 10, "never told to reconfigure");
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    tick_end();
    game.level_left();
    server.expect(Game, "client_tick_end", &[]).await;
    server.expect(Game, "configuration_acknowledged", &[]).await;
    // There is no level to say anything of.
    tick_end();
    let loaded = joined(&[pack.as_bytes(), &[0]]);
    game.pack_status(pack, PackStatus::SuccessfullyLoaded);
    server.expect(Configuration, "resource_pack", &loaded).await;
    server
        .send(Configuration, "finish_configuration", &[])
        .await;
    server
        .expect(Configuration, "finish_configuration", &[])
        .await;
    tick_end();
    server.expect(Game, "client_tick_end", &[]).await;

    client.abort();
}

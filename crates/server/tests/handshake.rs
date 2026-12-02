use std::time::Duration;

use bytes::BytesMut;
use phoenix_protocol::{self as proto, ClientMsg, CombatEvent, ServerMsg, Vec3, PROTOCOL_VERSION};
use phoenix_sim::ZoneConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn start() -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(phoenix_server::run(listener, ZoneConfig::default()));
    addr
}

struct Client {
    stream: TcpStream,
    buf: BytesMut,
}

impl Client {
    async fn connect(addr: std::net::SocketAddr) -> Self {
        Self {
            stream: TcpStream::connect(addr).await.unwrap(),
            buf: BytesMut::new(),
        }
    }

    async fn send(&mut self, msg: ClientMsg) {
        let mut out = BytesMut::new();
        proto::encode(&msg, &mut out).unwrap();
        self.stream.write_all(&out).await.unwrap();
    }

    async fn recv(&mut self) -> ServerMsg {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(m) = proto::decode(&mut self.buf).unwrap() {
                    return m;
                }
                assert!(
                    self.stream.read_buf(&mut self.buf).await.unwrap() > 0,
                    "server closed"
                );
            }
        })
        .await
        .expect("timed out waiting for server")
    }

    async fn join(addr: std::net::SocketAddr) -> (Self, u64) {
        let mut c = Self::connect(addr).await;
        c.send(ClientMsg::Hello {
            protocol_version: PROTOCOL_VERSION,
            auth_token: "dev".into(),
        })
        .await;
        match c.recv().await {
            ServerMsg::Welcome { entity_id, .. } => (c, entity_id),
            other => panic!("expected Welcome, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn rejects_wrong_protocol_version() {
    let addr = start().await;
    let mut c = Client::connect(addr).await;
    c.send(ClientMsg::Hello {
        protocol_version: PROTOCOL_VERSION + 1,
        auth_token: "dev".into(),
    })
    .await;
    assert!(matches!(c.recv().await, ServerMsg::Rejected { .. }));
}

#[tokio::test]
async fn players_move_and_see_each_other() {
    let addr = start().await;
    let (mut a, a_id) = Client::join(addr).await;
    let (_b, b_id) = Client::join(addr).await;

    a.send(ClientMsg::MoveTo {
        seq: 1,
        target: Vec3::new(30.0, 0.0, 0.0),
    })
    .await;
    loop {
        if let ServerMsg::Snapshot {
            ack_seq, entities, ..
        } = a.recv().await
        {
            let me = entities.iter().find(|e| e.id == a_id).expect("sees itself");
            if ack_seq == 1 && me.pos.x > 0.0 {
                assert!(
                    entities.iter().any(|e| e.id == b_id),
                    "sees the other player"
                );
                break;
            }
        }
    }
}

#[tokio::test]
async fn answers_ping() {
    let addr = start().await;
    let (mut a, _) = Client::join(addr).await;
    a.send(ClientMsg::Ping { nonce: 77 }).await;
    loop {
        if let ServerMsg::Pong { nonce } = a.recv().await {
            assert_eq!(nonce, 77);
            break;
        }
    }
}

#[tokio::test]
async fn players_can_fight_to_the_death() {
    let addr = start().await;
    let (mut a, a_id) = Client::join(addr).await;
    let (_b, b_id) = Client::join(addr).await;
    a.send(ClientMsg::Attack {
        seq: 1,
        target: b_id,
    })
    .await;

    let mut hits = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        assert!(tokio::time::Instant::now() < deadline, "b never died");
        if let ServerMsg::Snapshot {
            entities, events, ..
        } = a.recv().await
        {
            let me = entities.iter().find(|e| e.id == a_id).unwrap();
            hits += events
                .iter()
                .filter(|e| matches!(e, CombatEvent::Hit { attacker, target, .. } if *attacker == a_id && *target == b_id))
                .count();
            if events.contains(&CombatEvent::Died {
                id: b_id,
                killer: a_id,
            }) {
                break;
            }
            if hits == 0 {
                assert_eq!(me.target, Some(b_id));
            }
        }
    }
    assert_eq!(hits, 10, "100 hp at 10 damage per hit");
}

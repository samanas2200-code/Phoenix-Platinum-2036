//! Zone server.
//!
//! One task owns the [`World`] and steps it at [`TICK_HZ`]. Each client
//! connection gets a reader task and a writer task that talk to the world task
//! over channels, so the simulation never waits on a socket.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use bytes::BytesMut;
use phoenix_protocol::{
    self as proto, ClientMsg, CombatEvent, EntityId, ServerMsg, Vec3, PROTOCOL_VERSION, TICK_HZ,
};
use phoenix_sim::{World, ZoneConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, info, warn};

/// Outgoing messages queued per client. A client that falls this far behind
/// misses snapshots rather than slowing everyone else down.
const OUTBOX_CAPACITY: usize = 64;

/// How long a new connection has to send `Hello`.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

enum Command {
    Join {
        outbox: mpsc::Sender<ServerMsg>,
        reply: oneshot::Sender<EntityId>,
    },
    MoveTo {
        id: EntityId,
        seq: u32,
        target: Vec3,
    },
    Stop {
        id: EntityId,
        seq: u32,
    },
    Attack {
        id: EntityId,
        seq: u32,
        target: EntityId,
    },
    Leave {
        id: EntityId,
    },
}

/// Accepts connections on `listener` and runs the zone until the process exits.
pub async fn run(listener: TcpListener, zone: ZoneConfig) -> Result<()> {
    let (cmd_tx, cmd_rx) = mpsc::channel(4096);
    tokio::spawn(world_loop(zone, cmd_rx));
    info!(addr = %listener.local_addr()?, "zone server listening");
    loop {
        let (stream, peer) = listener.accept().await?;
        stream.set_nodelay(true)?;
        let cmd_tx = cmd_tx.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_connection(stream, cmd_tx).await {
                debug!(%peer, error = %e, "connection closed");
            }
        });
    }
}

async fn world_loop(zone: ZoneConfig, mut commands: mpsc::Receiver<Command>) {
    let mut world = World::new(zone);
    let mut sessions: HashMap<EntityId, mpsc::Sender<ServerMsg>> = HashMap::new();
    let dt = 1.0 / TICK_HZ as f32;
    let mut ticker = tokio::time::interval(Duration::from_secs_f32(dt));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            cmd = commands.recv() => match cmd {
                Some(Command::Join { outbox, reply }) => {
                    let id = world.spawn(Vec3::ZERO);
                    sessions.insert(id, outbox);
                    let _ = reply.send(id);
                }
                Some(Command::MoveTo { id, seq, target }) => world.move_to(id, seq, target),
                Some(Command::Stop { id, seq }) => world.stop(id, seq),
                Some(Command::Attack { id, seq, target }) => world.attack(id, seq, target),
                Some(Command::Leave { id }) => {
                    world.despawn(id);
                    sessions.remove(&id);
                }
                None => return,
            },
            _ = ticker.tick() => {
                world.tick(dt);
                let tick = world.tick_count();
                let events = world.drain_events();
                for (&id, outbox) in &sessions {
                    let visible: HashSet<EntityId> = world.visible_ids(id).collect();
                    let snapshot = ServerMsg::Snapshot {
                        tick,
                        ack_seq: world.last_input_seq(id).unwrap_or(0),
                        entities: world.visible_from(id),
                        // Events are cosmetic (damage numbers, death animations):
                        // hp in `entities` stays authoritative if a snapshot is dropped.
                        events: events
                            .iter()
                            .filter(|e| involved(e).iter().any(|x| visible.contains(x)))
                            .copied()
                            .collect(),
                    };
                    // A full outbox means a slow client; it simply misses this snapshot.
                    let _ = outbox.try_send(snapshot);
                }
            }
        }
    }
}

/// The entities a combat event is about; a client gets the event if it can
/// see any of them.
fn involved(event: &CombatEvent) -> [EntityId; 2] {
    match *event {
        CombatEvent::Hit {
            attacker, target, ..
        } => [attacker, target],
        CombatEvent::Died { id, killer } => [id, killer],
        CombatEvent::Respawned { id, .. } => [id, id],
    }
}

async fn handle_connection(stream: TcpStream, commands: mpsc::Sender<Command>) -> Result<()> {
    let (mut reader, writer) = stream.into_split();
    let mut buf = BytesMut::with_capacity(4096);

    let hello = tokio::time::timeout(HANDSHAKE_TIMEOUT, read_msg(&mut reader, &mut buf))
        .await
        .context("handshake timed out")??;
    let (out_tx, out_rx) = mpsc::channel(OUTBOX_CAPACITY);
    let writer_task = tokio::spawn(write_loop(writer, out_rx));

    if let Err(reason) = check_hello(hello) {
        let _ = out_tx
            .send(ServerMsg::Rejected {
                reason: reason.clone(),
            })
            .await;
        drop(out_tx);
        let _ = writer_task.await;
        bail!("rejected: {reason}");
    }

    let (reply_tx, reply_rx) = oneshot::channel();
    commands
        .send(Command::Join {
            outbox: out_tx.clone(),
            reply: reply_tx,
        })
        .await?;
    let id = reply_rx.await?;
    out_tx
        .send(ServerMsg::Welcome {
            entity_id: id,
            tick_hz: TICK_HZ,
        })
        .await?;
    info!(entity = id, "player joined");

    let result = read_loop(id, &mut reader, &mut buf, &commands, &out_tx).await;
    let _ = commands.send(Command::Leave { id }).await;
    info!(entity = id, "player left");
    drop(out_tx);
    writer_task.abort();
    result
}

/// Validates the handshake. Authentication is a placeholder until the login
/// service exists: any non-empty token is accepted.
fn check_hello(msg: ClientMsg) -> std::result::Result<(), String> {
    match msg {
        ClientMsg::Hello {
            protocol_version, ..
        } if protocol_version != PROTOCOL_VERSION => Err(format!(
            "protocol version {protocol_version} not supported (server speaks {PROTOCOL_VERSION})"
        )),
        ClientMsg::Hello { auth_token, .. } if auth_token.is_empty() => {
            Err("missing auth token".into())
        }
        ClientMsg::Hello { .. } => Ok(()),
        _ => Err("expected Hello".into()),
    }
}

async fn read_loop(
    id: EntityId,
    reader: &mut OwnedReadHalf,
    buf: &mut BytesMut,
    commands: &mpsc::Sender<Command>,
    outbox: &mpsc::Sender<ServerMsg>,
) -> Result<()> {
    loop {
        match read_msg(reader, buf).await? {
            ClientMsg::MoveTo { seq, target } => {
                commands.send(Command::MoveTo { id, seq, target }).await?
            }
            ClientMsg::Stop { seq } => commands.send(Command::Stop { id, seq }).await?,
            ClientMsg::Attack { seq, target } => {
                commands.send(Command::Attack { id, seq, target }).await?
            }
            ClientMsg::Ping { nonce } => {
                let _ = outbox.try_send(ServerMsg::Pong { nonce });
            }
            ClientMsg::Goodbye => return Ok(()),
            ClientMsg::Hello { .. } => {
                warn!(entity = id, "duplicate Hello");
                bail!("duplicate Hello");
            }
        }
    }
}

async fn write_loop(
    mut writer: OwnedWriteHalf,
    mut outbox: mpsc::Receiver<ServerMsg>,
) -> Result<()> {
    let mut buf = BytesMut::with_capacity(4096);
    while let Some(msg) = outbox.recv().await {
        proto::encode(&msg, &mut buf)?;
        // Batch whatever else is already queued into the same write.
        while let Ok(more) = outbox.try_recv() {
            proto::encode(&more, &mut buf)?;
        }
        writer.write_all(&buf).await?;
        buf.clear();
    }
    writer.shutdown().await?;
    Ok(())
}

async fn read_msg(reader: &mut OwnedReadHalf, buf: &mut BytesMut) -> Result<ClientMsg> {
    loop {
        if let Some(msg) = proto::decode(buf)? {
            return Ok(msg);
        }
        if reader.read_buf(buf).await? == 0 {
            bail!("connection closed by peer");
        }
    }
}

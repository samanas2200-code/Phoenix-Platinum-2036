//! Spawns N headless players that wander and pick fights, for smoke and load
//! tests.
//!
//!     cargo run -p phoenix-bot -- 200            # 200 bots against 127.0.0.1:7777
//!     PHOENIX_ADDR=host:7777 cargo run -p phoenix-bot -- 50

use std::time::Duration;

use anyhow::{bail, Result};
use bytes::BytesMut;
use phoenix_protocol::{
    self as proto, ClientMsg, CombatEvent, EntityState, ServerMsg, Vec3, PROTOCOL_VERSION,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tracing::{info, warn};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().init();
    let count: u32 = std::env::args()
        .nth(1)
        .map(|s| s.parse())
        .transpose()?
        .unwrap_or(10);
    let addr = std::env::var("PHOENIX_ADDR").unwrap_or_else(|_| "127.0.0.1:7777".into());
    info!(count, %addr, "starting bots");
    let mut tasks = Vec::new();
    for n in 0..count {
        let addr = addr.clone();
        tasks.push(tokio::spawn(async move {
            if let Err(e) = bot(n, &addr).await {
                warn!(bot = n, error = %e, "bot stopped");
            }
        }));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    for t in tasks {
        let _ = t.await;
    }
    Ok(())
}

async fn bot(n: u32, addr: &str) -> Result<()> {
    let mut stream = TcpStream::connect(addr).await?;
    stream.set_nodelay(true)?;
    let mut out = BytesMut::new();
    proto::encode(
        &ClientMsg::Hello {
            protocol_version: PROTOCOL_VERSION,
            auth_token: format!("bot-{n}"),
        },
        &mut out,
    )?;
    stream.write_all(&out).await?;

    let mut buf = BytesMut::new();
    let mut rng = 0x9E37_79B9_7F4A_7C15u64 ^ u64::from(n);
    let mut seq = 0u32;
    let mut snapshots = 0u64;
    let (mut me, mut kills, mut deaths) = (0, 0u32, 0u32);
    loop {
        let msg = loop {
            if let Some(m) = proto::decode::<ServerMsg>(&mut buf)? {
                break m;
            }
            if stream.read_buf(&mut buf).await? == 0 {
                bail!("server closed the connection");
            }
        };
        match msg {
            ServerMsg::Rejected { reason } => bail!("rejected: {reason}"),
            ServerMsg::Welcome { entity_id, .. } => me = entity_id,
            ServerMsg::Snapshot {
                entities, events, ..
            } => {
                snapshots += 1;
                for e in &events {
                    match *e {
                        CombatEvent::Died { id, .. } if id == me => deaths += 1,
                        CombatEvent::Died { killer, .. } if killer == me => kills += 1,
                        _ => {}
                    }
                }
                // About once a second, pick something to do. Half the time,
                // attack the nearest other player in view (heavy PvP!);
                // otherwise click somewhere nearby.
                if snapshots % 20 == 1 {
                    seq += 1;
                    let mine = entities.iter().find(|e| e.id == me).map(|e| e.pos);
                    let prey = mine.and_then(|p| nearest_other(&entities, me, p));
                    let order = match prey {
                        Some(target) if next_unit(&mut rng) > 0.0 => {
                            ClientMsg::Attack { seq, target }
                        }
                        _ => ClientMsg::MoveTo {
                            seq,
                            target: Vec3::new(
                                next_unit(&mut rng) * 50.0,
                                next_unit(&mut rng) * 50.0,
                                0.0,
                            ),
                        },
                    };
                    out.clear();
                    proto::encode(&order, &mut out)?;
                    stream.write_all(&out).await?;
                }
                if n == 0 && snapshots.is_multiple_of(100) {
                    info!(visible = entities.len(), kills, deaths, "bot 0 status");
                }
            }
            _ => {}
        }
    }
}

fn nearest_other(entities: &[EntityState], me: u64, from: Vec3) -> Option<u64> {
    entities
        .iter()
        .filter(|e| e.id != me && e.hp > 0)
        .map(|e| {
            let (dx, dy) = (e.pos.x - from.x, e.pos.y - from.y);
            (dx * dx + dy * dy, e.id)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, id)| id)
}

/// xorshift: plenty for wandering bots, and no extra dependency.
fn next_unit(state: &mut u64) -> f32 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    (*state >> 40) as f32 / (1u64 << 23) as f32 * 2.0 - 1.0
}

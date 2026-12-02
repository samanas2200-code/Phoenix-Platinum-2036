//! Spawns N headless players that wander randomly, for smoke and load tests.
//!
//!     cargo run -p phoenix-bot -- 200            # 200 bots against 127.0.0.1:7777
//!     PHOENIX_ADDR=host:7777 cargo run -p phoenix-bot -- 50

use std::time::Duration;

use anyhow::{bail, Result};
use bytes::BytesMut;
use phoenix_protocol::{self as proto, ClientMsg, ServerMsg, Vec3, PROTOCOL_VERSION};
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
            ServerMsg::Snapshot { entities, .. } => {
                snapshots += 1;
                // Click somewhere new nearby about once a second.
                if snapshots % 20 == 1 {
                    seq += 1;
                    let target = Vec3::new(
                        next_unit(&mut rng) * 200.0,
                        next_unit(&mut rng) * 200.0,
                        0.0,
                    );
                    out.clear();
                    proto::encode(&ClientMsg::MoveTo { seq, target }, &mut out)?;
                    stream.write_all(&out).await?;
                }
                if n == 0 && snapshots.is_multiple_of(100) {
                    info!(visible = entities.len(), "bot 0 status");
                }
            }
            _ => {}
        }
    }
}

/// xorshift: plenty for wandering bots, and no extra dependency.
fn next_unit(state: &mut u64) -> f32 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    (*state >> 40) as f32 / (1u64 << 23) as f32 * 2.0 - 1.0
}

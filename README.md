# Phoenix-Platinum-2036
Project PP36 — a next-generation flagship MMO: classic click-to-move, top-down, heavy-PvP
gameplay in the Lineage II tradition, with modern graphics and servers.

Start with [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Run it locally

Needs a stable Rust toolchain (https://rustup.rs).

```sh
cargo test                          # unit + integration tests
cargo run -p phoenix-server         # zone server on 127.0.0.1:7777 (PHOENIX_BIND to change)
cargo run -p phoenix-bot -- 200     # in another terminal: 200 wandering bots
```

## Layout

- `crates/protocol` — wire format shared by everything
- `crates/sim` — authoritative world simulation
- `crates/server` — zone server
- `crates/bot` — headless load-test clients
- `client/` — game client (Unreal Engine 5 prototype, coming next)
- `docs/` — architecture and decision records

# Phoenix Platinum 2036 — Architecture

Status: draft v0.1 (December 2026). This is the starting shape of the system,
meant to be argued with. Decisions that are hard to undo get an ADR in
[`docs/adr/`](adr/).

## Game pillars

The target audience is players of classic Korean-style PvP MMOs (Lineage II
era): we keep that style of play and bring modern graphics, servers and
quality of life. All world, names, classes, art and lore are our own.

- **Click to move, click to target.** Isometric/top-down camera, mouse-driven
  movement and targeting, hotbar skills. No action-combat aiming.
- **Heavy open-world PvP.** Flagging and karma-style consequences for
  attacking non-combatants, item drops on death, clan wars.
- **Clans, alliances and castle sieges** as the endgame, with hundreds of
  players fighting in one place.
- **Multi-boxing is allowed: up to 3 accounts at once** on one machine, as a
  supported way to play (e.g. a damage dealer plus support characters).
- **In-game macros** for skill and chat sequences, built into the client and
  executed by the server like normal input, so there is no need for
  third-party bot tools.
- **Flashy, cutting-edge Korean-style graphics**: stylised high-fidelity
  characters, bright skill effects, rich armour sets that show progression.
- **Long progression.** Grinding, crafting, enchanting with risk, a
  player-driven economy (private stores, trading).

What this means for the architecture:

- Server-side pathfinding (navmesh) for click-to-move; the client only sends
  the clicked point.
- Mass-PvP density is the scaling target, not just total players: a siege
  of 500+ players in a few cells is the load test that matters.
- Combat is target-based, so hit resolution is server-only and cheap
  (no per-shot lag compensation needed), which suits large fights.
- Multi-boxing: the login service permits 3 concurrent game sessions per
  player (linked accounts), and the client needs a low-resource mode
  (frame-rate and effects throttled when unfocused) so three copies run
  comfortably on one PC.
- Macros run through the same `ClientMsg` input path as clicks, with
  server-side rate limits, so they cannot do anything a player couldn't.
- Item drop, enchant and trade outcomes must be server-authoritative and
  logged in an audit ledger from day one.

## Built to run for 20+ years

Phoenix is a permanent live-service game: the core game stays, and new
content, events and revenue keep arriving on top of it. That shapes the
technology from the start:

- **Content is data, not code.** Items, skills, monsters, quests, zones and
  events are defined in versioned data files loaded by the server, so a
  content update rarely needs an engine or server rebuild.
- **Updates without downtime.** Zones can be drained and restarted one at a
  time; feature flags turn new content on for a test server, a percentage
  of players, or everyone, and can switch it off instantly.
- **Old saves always load.** Character and item data get explicit schema
  versions and migrations, so a 2028 character still works in 2045.
- **Protocol versioning, not breakage.** Client and server negotiate
  versions; launcher-driven patching keeps clients current.
- **Live ops tooling.** Scheduled in-game events, a GM console, and
  server-side analytics (retention, progression, economy health) so we can
  see what keeps players and what drives revenue.
- **Terms of Service acceptance.** The login service stores which ToS
  version each account accepted and blocks entry until the current version
  is accepted, so terms can change over the game's lifetime.
- **Commerce as its own service.** Store, currency and purchase records live
  in an audited service separate from the game world, so monetisation can
  change without touching gameplay code.
- **Economy guards.** Inflation and duplication are what kill long-lived
  MMOs, so every item and currency change goes through the audit ledger and
  is monitored.

## Guiding principles

1. **The server is the game.** Every rule that matters (movement, combat,
   loot, economy) runs on the server. Clients send intent and render results.
   This is what keeps an MMO cheat-resistant and lets the client be replaced.
2. **The engine is a layer, not the foundation.** The project will run for
   a decade. No engine version alive today will still be current then, so
   nothing outside `client/` may depend on one. See
   [ADR 0001](adr/0001-engine-and-server-stack.md).
3. **Deterministic, testable simulation.** World logic lives in a library
   with no sockets or clocks, so it can be unit tested, replayed and run in
   bots and tools.
4. **Scale by splitting space, not by making one box bigger.** The world is
   divided into zones (later: dynamically resized cells) each owned by one
   process.
5. **Measure early.** Headless bots exist from day one so every change can be
   load tested.

## System overview

```
   Players (game client: Unreal for prototyping, engine re-evaluated at milestones)
        │  TCP now, QUIC/UDP later — phoenix-protocol frames
        ▼
 ┌──────────────┐     ┌──────────────┐
 │  Gateway(s)  │────▶│ Login / Auth │──▶ account DB
 └──────┬───────┘     └──────────────┘
        │ routes each player to the zone that owns their position
        ▼
 ┌────────────┐ ┌────────────┐ ┌────────────┐
 │  Zone 1    │ │  Zone 2    │ │  Zone N    │   phoenix-server (fixed-tick world loop)
 └─────┬──────┘ └─────┬──────┘ └─────┬──────┘
       │   hand-offs at borders, shared events
       ▼
 ┌──────────────────────────────────────────┐
 │ World services: chat, guilds, market,    │
 │ persistence writer, matchmaking, metrics │
 └──────────────────────────────────────────┘
```

Today only the **zone server** exists, and it also accepts client connections
directly (it doubles as the gateway). The other boxes are the planned path.

## What's in the repo now

| Path | What it is |
|---|---|
| `crates/protocol` | Wire format shared by every component: length-prefixed bincode frames, message enums, version constant. |
| `crates/sim` | Authoritative world simulation: click-to-move, click-to-attack melee combat (chase into range, auto-attack on a cooldown, death and timed respawn), zone bounds, grid-based interest management (who can see whom). |
| `crates/server` | Zone server: Tokio TCP listener, handshake, 20 Hz tick loop, per-client snapshots, slow clients drop snapshots instead of stalling the tick. |
| `crates/bot` | Headless bots that join and wander, for smoke and load tests. |
| `client/` | Placeholder for the game client project. |

### Connection lifecycle

1. Client connects and sends `Hello { protocol_version, auth_token }` within 5 s.
2. Server rejects wrong versions or empty tokens (real auth comes with the
   login service), otherwise spawns an entity and replies `Welcome`.
3. Client sends click-to-move orders, `MoveTo { seq, target }` (or `Stop`).
   The server owns speed and pathing, so speed hacks are impossible by
   construction, and stale or non-finite orders are ignored.
4. `Attack { seq, target }` makes the player chase the target into range and
   auto-attack until it dies or another order replaces it.
5. Every tick the server sends a `Snapshot` with everything in the player's
   interest area (position, HP, current target), combat events involving
   anything visible, plus `ack_seq` so the client can reconcile its prediction.
6. On disconnect or `Goodbye` the entity is removed.

### Interest management

The zone is a grid of square cells (64 m by default). A player sees its own
cell and the eight around it. This bounds per-player bandwidth regardless of
how many players are in the zone. Later steps: per-entity relevance priority,
delta-compressed snapshots, and larger radii for big objects.

## Roadmap

**Phase 0 — Foundation (this PR)**: protocol, simulation, zone server, bots, CI.

**Phase 1 — Playable slice**
- Client: connect, render other players, client-side prediction and
  interpolation using `ack_seq`.
- Delta snapshots and a UDP/QUIC transport.
- Login service with real tokens; Postgres for accounts and characters.
- Navmesh pathfinding for click-to-move.
- Load-test targets: 1,000 bots in one zone, and 500 bots packed into one
  siege-sized area, at 20 Hz on a single core.

**Phase 2 — A world, not a room**
- Multiple zones with seamless hand-off at borders.
- Gateway split out of the zone server.
- Persistence: periodic character saves, crash-safe writes.
- Chat and presence service.

**Phase 3 — Game systems**
- Skills, classes and stats on top of the basic melee combat now in place.
- NPC monsters and AI running in the sim crate.
- PvP flagging and karma, death penalties and item drops.
- Clans, alliances, castle sieges.
- Macro system and 3-session multi-boxing limits.
- Inventory, items and an auditable economy ledger.
- Observability: metrics, tracing, replay of recorded sessions.

**Phase 4 — Live service**
- Data-driven content pipeline and hot reload.
- Feature flags, rolling zone restarts, launcher patching.
- Store and commerce service, analytics, live-event scheduler, GM tools.

## Engine checkpoints

The client engine is re-evaluated at the end of Phase 1 and again before
each major content milestone. The question each time: is the current engine
still the best way to put the server's world on screen? Because the protocol
is engine-neutral, switching only means rewriting `client/`.

## Open questions for Scott

- Target platforms: PC only, or consoles and cloud streaming too?
- Setting and art direction: classic high fantasy, or a fresh twist?
- Scale ambition: how many players should share one seamless world?
- Business model: subscription, buy-to-play, free-to-play?

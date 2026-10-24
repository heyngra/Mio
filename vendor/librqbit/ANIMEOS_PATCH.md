# Anime OS patch to librqbit 9.0.1

This is librqbit 9.0.1 from crates.io (Apache-2.0, see `Cargo.toml`) with the `webui/` and `examples/`
directories removed and the small changes below. It is wired in
through `[patch.crates-io]` in the workspace `Cargo.toml`.

## Why

Torrents are streamed into RAM only (see ARCHITECTURE.md, "Torrent RAM streaming"). A custom
`TorrentStorage` can hold pieces in memory and drop them, but librqbit's chunk tracker would still believe
it has them: streams would try to read the dropped data and fail instead of re-downloading it. The tracker
is crate-private, so this cannot be done from outside.

## Changes

| Where | What |
|---|---|
| `chunk_tracker.rs` | `unmark_piece_downloaded`: forget a verified piece (have bit, byte counters, per-file bytes, chunk status). Not re-queued, so only a stream asking for it fetches it again. `clear_queue`: stop the background in-order queue. |
| `piece_tracker.rs` | Wrappers for the above (refuses in-flight pieces). |
| `torrent_state/live/mod.rs` | `TorrentStateLive::evict_piece(piece)` and `clear_background_queue()`: public entry points taking the state lock. |
| `torrent_state/streaming.rs`, `lib.rs` | `set_stream_lookahead(bytes)`: the stream prefetch distance (hard-coded 32 MiB upstream). Process-wide. |

## Known limits

- `set_stream_lookahead` is global, so only one budgeted stream per process is supported.
- A read that overlaps an eviction of the same piece fails (the piece is un-had first, then freed). The window
  manager only evicts far from the playhead, so this is rare; the HTTP client just reconnects.
- Ideally these hooks go upstream (a `TorrentStorage` that can report "piece lost") and this copy goes away.

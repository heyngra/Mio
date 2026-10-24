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
| `torrent_state/live/mod.rs` | `TorrentStateLive::evict_piece(piece)` and `clear_background_queue()`: public entry points taking the state lock. `chunk_is_available` and `notify_new_pieces`: crate-internal helpers. `on_download_request` now ignores a request for a chunk we no longer have (it used to `bail!`, which closed the peer connection). `PeerHandler::read_chunk` reports a chunk that is gone, or vanishes during the storage read, as `ChunkNotAvailable` instead of a storage error. |
| `peer_connection.rs` | `ChunkNotAvailable`: the upload writer skips such a request and keeps the connection, instead of failing with `Error::ReadChunk`. |
| `torrent_state/streaming.rs` | `set_stream_lookahead(bytes)`: the stream prefetch distance (hard-coded 32 MiB upstream). Process-wide. `poll_read`: if the storage read fails because the piece was evicted after the "have" check, the stream registers its waker, nudges the download loop and returns `Pending`, so the read completes once the piece is downloaded again, instead of failing. A read error for a piece that is still marked as had remains an error. |
| `lib.rs` | Exports `set_stream_lookahead` and `TorrentStateLive`. |

## Known limits

- `set_stream_lookahead` is global, so only one budgeted torrent stream per process is supported. With several
  readers the caller divides the budget between them (`spikes/torrent-ram` does).
- Peers that request an evicted piece are ignored, not rejected: the peer protocol crate has no fast extension
  (BEP 6 Reject), and BitTorrent has no way to retract a HAVE we already sent. A peer may time out and retry
  or drop such requests on its own.
- A stream read that races an eviction waits for the piece to be downloaded again, so it is delayed by one
  re-download; it does not fail, and the HTTP client does not need to reconnect.
- Ideally these hooks go upstream (a `TorrentStorage` that can report "piece lost") and this copy goes away.

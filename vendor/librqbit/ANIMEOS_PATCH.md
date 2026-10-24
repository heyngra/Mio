## Changes

| Where | What |
|---|---|
| `chunk_tracker.rs` | `unmark_piece_downloaded`: forget a verified piece (have bit, byte counters, per-file bytes, chunk status). Not re-queued, so only a stream asking for it fetches it again. `clear_queue`: stop the background in-order queue. |
| `piece_tracker.rs` | Wrappers for the above (refuses in-flight pieces). |
| `torrent_state/live/mod.rs` | `TorrentStateLive::evict_piece(piece)` and `clear_background_queue()`: public entry points taking the state lock. `chunk_is_available` and `notify_new_pieces`: crate-internal helpers. `on_download_request` now ignores a request for a chunk we no longer have (it used to `bail!`, which closed the peer connection). `PeerHandler::read_chunk` reports a chunk that is gone, or vanishes during the storage read, as `ChunkNotAvailable` instead of a storage error. |
| `peer_connection.rs` | `ChunkNotAvailable`: the upload writer skips such a request and keeps the connection, instead of failing with `Error::ReadChunk`. |
| `torrent_state/streaming.rs` | `set_stream_lookahead(bytes)`: the stream prefetch distance (hard-coded 32 MiB upstream). Process-wide. `poll_read`: if the storage read fails because the piece was evicted after the "have" check, the stream registers its waker, nudges the download loop and returns `Pending`, so the read completes once the piece is downloaded again, instead of failing. A read error for a piece that is still marked as had remains an error. |
| `lib.rs` | Exports `set_stream_lookahead` and `TorrentStateLive`. |

# Teleframe build of rustdesk-server

This is an **unofficial** build of [rustdesk-server](https://github.com/rustdesk/rustdesk-server),
run by Teleframe (teleframe.io) to host private servers for stock RustDesk clients. It is **not
affiliated with or endorsed by RustDesk** or Purslane Ltd. Licence: AGPL-3.0, like upstream; this
repository is the source of what Teleframe runs.

`main` is an upstream release tag plus our server-only patches; our releases are tagged
`<upstream>-tf.<n>` (for example `1.1.16-tf.1`). Clients are not modified.

## Patches

All in `src/teleframe/`, with short hooks in `rendezvous_server.rs`, `peer.rs` and `database.rs`.
Each part is off unless its setting is in the environment; with none set, hbbs behaves like
upstream (checked by `tests/teleframe.rs`).

| Setting | Does |
| --- | --- |
| `STATUS_FILE` | hbbs writes a JSON status (devices online, registered, reached, new today, cap hits, sessions, wrong keys) every 10 s |
| `MAX_DEVICES`, `DEVICES_FILE` | Caps the devices that may be reached with the key; checked when a session starts, and refused with a message the client shows. `DEVICES_FILE` lines: `id<TAB>allow\|hold<TAB>date` |
| `MAX_NEW_PER_DAY` | Caps newly reached devices per UTC day |
| `HELP_URL` | Appended to refusal messages |
| `ACTIVITY_LOG` | One JSON line per registration, session start, refusal and wrong key: time, device ID, IP |

With a cap set, hbbs also checks the key on `RequestRelay` sent to it over TCP, which upstream
forwards unchecked, so the caps cannot be skipped by asking for a relay directly.

## Build and test

```bash
cargo test --lib --test teleframe
cargo build --release
```

Run hbbs and hbbr with `-k _` (or `KEY=_`): hbbr checks no key without it.

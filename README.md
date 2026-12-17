# protondrive-bridge

Small local HTTP API on top of the Proton Drive CLI, used by
[ha-protondrive](https://github.com/Aarklendoia/ha-protondrive) to store Home
Assistant backups on Proton Drive.

Why a separate service: the Proton Drive CLI is a Bun binary linked to glibc,
so it does not run in Home Assistant's Alpine/musl image.

## Setup

```bash
echo "BRIDGE_TOKEN=$(openssl rand -hex 32)" > .env
docker compose pull
mkdir -p data && chmod 700 data && sudo chown 1000:1000 data   # the container's "bridge" user
# Sign in to Proton once: the command prints a link to open in a browser
# (on any device). The session is kept in ./data.
docker compose run --rm protondrive-bridge proton-drive auth login
docker compose up -d
```

`compose.yaml` mounts the CLI from the host at `/usr/local/bin/proton-drive`.

The image `ghcr.io/aarklendoia/protondrive-bridge` is published for each
release (tags `latest`, `X.Y.Z` and `X.Y`, linux/amd64). To update:

```bash
docker compose pull && docker compose up -d
```

To build from source instead, replace `image:` with `build: .` in
`compose.yaml`.

With Home Assistant on the host network, the bridge URL is
`http://127.0.0.1:8787`.

The CLI keeps its session in `$XDG_DATA_HOME/proton-drive-cli/auth-session.json`
and its cache in `$XDG_CACHE_HOME/proton-drive-cli`, that is
`./data/.local/share/…` and `./data/.cache/…` here.

The container has no keyring (libsecret / D-Bus), so `compose.yaml` sets
`PROTON_DRIVE_CREDENTIALS_STORE=unsafe_file`: the session is stored unencrypted
in `./data`. Keep that folder readable by the container user only.

## Configuration

| Variable | Default | Purpose |
|---|---|---|
| `BRIDGE_TOKEN` | (required, 32+ characters) | bearer token expected from Home Assistant |
| `PROTON_DRIVE_DIR` | `/my-files/HomeAssistant` | remote folder, created at startup if missing |
| `PROTON_DRIVE_BIN` | `/usr/local/bin/proton-drive` | path to the CLI |
| `BRIDGE_LISTEN` | `0.0.0.0:8787` | listen address in the container |

## API

Every route but `/health` requires `Authorization: Bearer <BRIDGE_TOKEN>`.

| Method | Route | Purpose |
|---|---|---|
| GET | `/health` | liveness check |
| GET | `/auth` | 204 if the token is valid; does not call Proton |
| GET | `/backups` | list of metadata |
| GET | `/backups/{id}/meta` | metadata of one backup |
| GET | `/backups/{id}` | archive download |
| PUT | `/backups/{id}` | archive upload, metadata in `X-Backup-Metadata` (base64 JSON) |
| DELETE | `/backups/{id}` | moves both files to the trash, then deletes them permanently |

Remote storage: `{stem}.tar` + `{stem}.json` in `PROTON_DRIVE_DIR`, where the
stem is `{date}_{name}_{id}`, for example
`2026-12-15_10.00_Automatic_backup_2026.12.0_1a2b3c4d.tar`: the files sort by
date, and the id after the last `_` lets the bridge find them. Files named
`{id}.tar` + `{id}.json` (bridge 0.3 and older) are still read and deleted.

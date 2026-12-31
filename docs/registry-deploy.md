# Deploying the hosted NPMX registry

NPMX has two registries, and they coexist:

- the **local index file** (`docs/npmx.md`): a TOML file listing
  package versions and their git repositories. No server, works
  offline, still the default when nothing else is configured.
- the **hosted registry** (this document): an HTTP(S) server —
  the reference implementation is written in NEXA on `std::web`
  in `examples/registry_server/` — with token-authenticated
  publish, public search, and checksum-verified downloads.

## Why not Vercel (or any serverless host)?

The registry is a **long-running server with on-disk state**: it
holds a listening socket and writes package bundles to a data
directory that must survive restarts. Vercel functions are
short-lived request handlers with no persistent listener and no
durable writable volume, so the registry cannot run there.
Deploy it where containers or long-running processes run:
Fly.io, Railway, Render, a small VPS, or your own machine behind
a tunnel/VPN. (A static website *about* the registry can live on
Vercel; the registry itself cannot.)

## Quick start (local)

```sh
mkdir -p registry-data
NPMX_REGISTRY_TOKEN=<choose-a-long-secret> \
  nexac run examples/registry_server/main.nx -- 8734 ./registry-data
```

On the VM, set `NEXA_VM_MAX_INSTRUCTIONS=0` for a server you
leave running (the default instruction guard eventually stops
it). For anything beyond a quick test, build the native binary:

```sh
nexac build --target native -o registry_server examples/registry_server/main.nx
NPMX_REGISTRY_TOKEN=<secret> ./registry_server 8734 ./registry-data
```

The data directory must already exist (`std::filesystem` has no
mkdir); the server warns at startup when it cannot write there.

## Docker

Build context is the repository root:

```sh
docker build -f examples/registry_server/Dockerfile -t npmx-registry .
docker run -d --name npmx-registry -p 8734:8734 \
  -e NPMX_REGISTRY_TOKEN=<secret> \
  -v npmx-data:/data \
  npmx-registry
curl http://127.0.0.1:8734/health
```

The image runs as a non-root user, stores everything in the
`/data` volume, honors `$PORT` (container platforms inject it),
and health-checks `GET /health`. On Fly.io/Railway/Render: point
the platform at `examples/registry_server/Dockerfile`, attach a
persistent volume at `/data`, set `NPMX_REGISTRY_TOKEN` as a
secret, and let the platform terminate TLS (below).

## Configuration

Server (environment, or positional args `[port] [data-dir]
[cert.pem] [key.pem]`):

| Variable | Meaning |
|---|---|
| `PORT` | Listen port (default 8734) |
| `NPMX_REGISTRY_DATA` | Data directory (default `./registry-data`, must exist) |
| `NPMX_REGISTRY_TOKEN` | Bearer token required to publish. **Unset = publishing disabled (503)**, search/download still work |
| `NPMX_REGISTRY_CERT` / `NPMX_REGISTRY_KEY` | PEM files; when both are set the server speaks HTTPS directly |

Client (`nexac publish/search/install/add`):

| Setting | Meaning |
|---|---|
| `--registry <url>` | Hosted registry base URL (may carry a path prefix) |
| `NEXA_REGISTRY` | Same, from the environment |
| `[registry] url = "..."` in `nexa.toml` | Same, per project; `nexac install` records it |
| `NEXA_REGISTRY_TOKEN` | Publish token. Environment only — never a CLI flag, so it stays out of shell history and process listings |
| `NEXA_REGISTRY_CACERT` | CA bundle for `https://` registries with private/self-signed certificates |

Precedence: `--registry` > `NEXA_REGISTRY` > `[registry] url`.
`--index` (local) and `--registry` (hosted) are mutually
exclusive; when both a local index and a registry URL are
configured in `nexa.toml`, resolution keeps using the local
index (backward compatibility) — remove `[registry] index` to
switch a project to the hosted registry.

## TLS: read this before exposing it

Plain HTTP sends the publish token in clear text. Options, best
first:

1. **Platform/reverse-proxy TLS** (Fly/Railway/Render, Caddy,
   nginx): the proxy terminates HTTPS and forwards HTTP to the
   registry on a private interface. This is the normal hosted
   setup.
2. **Direct HTTPS**: give the server a PEM certificate chain and
   key (`NPMX_REGISTRY_CERT`/`NPMX_REGISTRY_KEY`). Native TLS
   loads the system OpenSSL at runtime.
3. **Trusted network only**: localhost, VPN, Tailscale, SSH
   tunnel. Fine for a team registry that never faces the
   internet.

Client side, honestly: `http://` uses a small built-in HTTP/1.1
client. `https://` delegates to the system `curl` (the same
pattern as delegating clones to the system `git`), passing the
token through curl's stdin config, never argv; without `curl`
an `https://` registry fails with `NX0913` instead of silently
downgrading. Set `NEXA_REGISTRY_CACERT` for a private CA.

## Publishing and installing

```sh
export NEXA_REGISTRY=https://registry.example.com
export NEXA_REGISTRY_TOKEN=<secret>
nexac publish path/to/mathlib     # 201; duplicate version -> 409 unless --force
nexac search math                 # public, no token
cd my-app
nexac install mathlib@^1.2        # solve, download, verify, vendor, pin, lock
nexac run                         # offline: builds from vendor/
```

What install does: the version solver picks a compatible set
from the registry metadata (including transitive registry
dependencies), each bundle is downloaded and its SHA-256 package
checksum verified against the registry record, packages are
vendored into `vendor/<name>/` (a vendored package's registry
dependencies are rewritten to sibling `vendor/` paths, so later
builds need neither registry nor network), the manifest gains
`mathlib = { path = "vendor/mathlib", version = "^1.2" }`, and
`nexa.lock` is rewritten. Commit `vendor/` and `nexa.lock` for
reproducible offline builds. An existing `vendor/<name>` with
different contents is refused unless `--force`.

Registry dependencies written by hand also resolve through the
hosted registry when no local index is configured:

```toml
[registry]
url = "https://registry.example.com"

[dependencies]
mathlib = "^1.2"
```

Those download into the NPMX cache (`hosted/<name>-<version>-…`)
and lock as `source = "registry+<url>#mathlib@1.2.0"`. Note the
metadata (search) is fetched on each resolution, so builds need
the registry reachable; `nexac install` + `vendor/` is the
offline-proof route.

## API

| Route | Auth | Result |
|---|---|---|
| `GET /` | — | Service info JSON |
| `GET /health` | — | `{"status":"ok"}` |
| `GET /api/v1/search?q=<text>` | — | `{"packages":[{"name","version","checksum","dependencies":["helper ^1.2"]}]}` |
| `GET /api/v1/packages/<name>` | — | `{"name","versions":[{...}]}` or 404 |
| `GET /api/v1/packages/<name>/<version>/download` | — | Bundle text, `X-NPMX-Checksum` header, or 404 |
| `POST /api/v1/publish[?force=1]` | Bearer token | 201 created / 200 replaced, JSON receipt `{name,version,checksum}`; 400 invalid bundle or checksum mismatch, 401 bad token, 409 duplicate, 503 publishing disabled |

Bundle format: UTF-8 text — `NPMX-BUNDLE 1`, `name:` /
`version:` / `checksum:` header lines, `dep: name constraint`
per registry dependency, then `file: <path> <base64>` per source
file (`nexa.toml` first, then `src/**/*.nx` sorted; exactly the
files the package checksum covers — `README.md` is not
included). The server recomputes the checksum over the decoded
files and checks the manifest declares the header's
name/version before storing anything. The client re-verifies on
download (`NX0911` on mismatch).

New diagnostics: `NX0913` hosted-registry failures (transport,
auth, malformed responses, vendor conflicts). Existing codes
keep their meanings (`NX0905` not listed, `NX0911` checksum,
`NX0912` publish refusals).

## Operations and limits

- **State**: one `<name>-<version>.bundle` per version plus
  `index.txt` in the data directory. Back up / snapshot that
  directory; restoring it restores the registry. There is no
  database.
- **One process per data directory.** The server is sequential
  (one request at a time) so index updates cannot race; running
  two processes on one directory can lose index updates.
- **Auth model**: one shared publish token, public reads. No
  accounts, per-package ownership, yanking, or download counts.
  Rotate the token by restarting with a new
  `NPMX_REGISTRY_TOKEN` and updating publishers'
  `NEXA_REGISTRY_TOKEN`.
- **Size**: request bodies cap at 1 MiB (`std::web`); the client
  refuses bundles over 900,000 bytes with the package named.
- **Republishing** the same name+version is refused (409)
  because projects may have locked its checksum; `--force`
  replaces it and those projects then fail verification until
  they re-install/re-lock. Prefer bumping the version.
- Path dependencies cannot be published (same rule as the local
  index); publish the dependency first and depend on it as a
  registry dependency.

# registry_server — the hosted NPMX registry, in NEXA

A package registry server written in NEXA on `std::web`
(`main.nx`): token-authenticated publish, public search and
download, SHA-256 checksum verification on both ends. The
client is `nexac publish/search/install --registry <url>`.
Full deployment guide: [`docs/registry-deploy.md`](../../docs/registry-deploy.md).

## Run it

From the repository root:

```sh
mkdir -p registry-data
NPMX_REGISTRY_TOKEN=<secret> \
  nexac run examples/registry_server/main.nx -- 8734 ./registry-data
# or native:
nexac build --target native -o registry_server examples/registry_server/main.nx
NPMX_REGISTRY_TOKEN=<secret> ./registry_server 8734 ./registry-data
# or in Docker (build context is the repository root):
docker build -f examples/registry_server/Dockerfile -t npmx-registry .
docker run -d -p 8734:8734 -e NPMX_REGISTRY_TOKEN=<secret> \
  -v npmx-data:/data npmx-registry
```

Arguments: `[port] [data-dir] [cert.pem] [key.pem]`. Port
defaults to `$PORT` or 8734; the data directory to
`$NPMX_REGISTRY_DATA` or `./registry-data` and **must already
exist** (`std::filesystem` has no mkdir). With a PEM certificate
and key (arguments or `$NPMX_REGISTRY_CERT`/`$NPMX_REGISTRY_KEY`)
it serves HTTPS instead of HTTP.

Without `NPMX_REGISTRY_TOKEN` publishing is disabled (503);
search/download still work. Never commit the token.

## Use it

```sh
export NEXA_REGISTRY=http://127.0.0.1:8734
export NEXA_REGISTRY_TOKEN=<secret>     # publish only
nexac publish path/to/mathlib           # upload (token required)
nexac search math                       # list/search
nexac install mathlib@^1.2              # vendor into vendor/, pin + lock
nexac run                               # builds offline from vendor/
```

Or record `[registry] url = "http://127.0.0.1:8734"` in
`nexa.toml` (install does this for you) and drop the flags.

## Endpoints

| Route | What |
|---|---|
| `GET /` | Service info JSON |
| `GET /health` | `{"status":"ok"}` |
| `GET /api/v1/search?q=<text>` | `{"packages":[{name,version,checksum,dependencies}]}` |
| `GET /api/v1/packages/<name>` | Version list for one package |
| `GET /api/v1/packages/<name>/<version>/download` | Bundle text + `X-NPMX-Checksum` header |
| `POST /api/v1/publish[?force=1]` | Publish a bundle; `Authorization: Bearer <token>`; 201 new, 200 replaced, 401 bad token, 409 duplicate, 503 publishing disabled |

A bundle is UTF-8 text: `NPMX-BUNDLE 1` header, `name:` /
`version:` / `checksum:` lines, one `dep: name constraint` per
registry dependency, then one `file: <path> <base64>` per source
file (`nexa.toml` first, then `src/**/*.nx` sorted). The server
recomputes the package checksum over the decoded files and
refuses mismatches, bad paths, and manifests that disagree with
the header.

## Storage and limits, honestly

- One `<name>-<version>.bundle` file per version plus
  `index.txt` in the data directory. Back up that directory;
  that is the whole registry.
- Sequential server (one request at a time) so index updates
  cannot race. Run **one** process per data directory. This is
  a small-team registry, not a crates.io-scale service: no
  accounts, no per-package ownership (one shared publish token),
  no yanking, no download counts.
- Request bodies cap at 1 MiB (`std::web`), so bundles cap at
  900,000 bytes on the client.
- Plain HTTP exposes the publish token on the wire: use HTTPS
  (PEM files, or a TLS-terminating reverse proxy) or a trusted
  network (localhost, VPN, SSH tunnel) for anything real.

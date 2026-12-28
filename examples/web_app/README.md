# web_app — website + API + WebSocket echo in NEXA

Built on `std::web` (see `std/web.nx` for the API and its honest
limits). It runs 4 concurrent workers with HTTP/1.1 keep-alive,
WebSocket echo plus broadcast, and optional HTTPS.

Run from the repository root:

```sh
nexac run examples/web_app/main.nx -- 8080        # VM
nexac build --target native -o web_app examples/web_app/main.nx
./web_app 8080                                    # native
```

Arguments: `[port] [static-dir] [cert.pem] [key.pem]`; the static
directory defaults to `examples/web_app/static` relative to the
working directory. With a PEM certificate and key it serves HTTPS
instead of HTTP (with a self-signed pair, verify with `curl -k`).

Endpoints:

| Route | What |
|---|---|
| `GET /` | HTML page |
| `GET /api/time` | JSON `{"now_ms": ..., "iso8601": "..."}` |
| `POST /api/echo` | JSON in `{"message": "hello"}`, JSON out `{"echo": "hello"}` |
| `GET /users/:id` | JSON with the captured path parameter |
| `GET /static/hello.txt` | static file from `static/` |
| `GET /api/broadcast?message=hi` | Push `hi` to every connected WebSocket client; replies `{"delivered":N}` |
| `GET /ws` (upgrade) | WebSocket text echo, replies `echo: <message>`; also receives broadcasts |

Verify with curl:

```sh
curl http://127.0.0.1:8080/
curl http://127.0.0.1:8080/api/time
curl -X POST -d '{"message":"hello"}' http://127.0.0.1:8080/api/echo
curl http://127.0.0.1:8080/users/42
curl http://127.0.0.1:8080/static/hello.txt
curl "http://127.0.0.1:8080/api/broadcast?message=hi"
# HTTPS with a self-signed pair:
nexac run examples/web_app/main.nx -- 8443 examples/web_app/static cert.pem key.pem
curl -k https://127.0.0.1:8443/api/time
```

# web_app — website + API + WebSocket echo in NEXA

Built on `std::web` (see `std/web.nx` for the API and its honest
limits: sequential connections, `Connection: close`, no TLS).

Run from the repository root:

```sh
nexac run examples/web_app/main.nx -- 8080        # VM
nexac build --target native -o web_app examples/web_app/main.nx
./web_app 8080                                    # native
```

Arguments: `[port] [static-dir]`; the static directory defaults to
`examples/web_app/static` relative to the working directory.

Endpoints:

| Route | What |
|---|---|
| `GET /` | HTML page |
| `GET /api/time` | JSON `{"now_ms": ..., "iso8601": "..."}` |
| `POST /api/echo` | JSON in `{"message": "hello"}`, JSON out `{"echo": "hello"}` |
| `GET /users/:id` | JSON with the captured path parameter |
| `GET /static/hello.txt` | static file from `static/` |
| `GET /ws` (upgrade) | WebSocket text echo, replies `echo: <message>` |

Verify with curl:

```sh
curl http://127.0.0.1:8080/
curl http://127.0.0.1:8080/api/time
curl -X POST -d '{"message":"hello"}' http://127.0.0.1:8080/api/echo
curl http://127.0.0.1:8080/users/42
curl http://127.0.0.1:8080/static/hello.txt
```

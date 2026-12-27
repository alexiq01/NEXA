# NEXA v0.7.0

Web server, networking, GUI and app templates release. By
Yassin T. Ibrahim, inventor of NEXA.

> بالعربي: إصدار 0.7.0 يضيف إطار ويب سيرفر `std::web` ويا
> WebSocket، شبكات UDP/DNS، واجهات `std::gui`، وقوالب تطبيقات
> أندرويد/سطح مكتب/Apple عبر `nexac new`.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh
# Windows PowerShell:
irm https://raw.githubusercontent.com/alexiq01/NEXA/main/install.ps1 | iex
nexac new myapp --template web && cd myapp && nexac run
```

## What's new

- `std::web`: routing with `:param`/`*`, query/headers, JSON,
  static files (traversal-guarded), logging, CORS, WebSocket
  server (SHA-1 in `std::crypto`). Example `examples/web_app/`
  curl-verified on VM and native. Sequential, no TLS — honest.
- Networking: UDP, DNS lookup, TCP timeouts, binary-safe IO.
- `std::gui`: localhost web UI widgets from NEXA code.
- `nexac new --template cli|web|android|desktop|apple`.
- `cpu: N instructions` VM budgets enforced; bytecode v6.
- Studio web/gui examples (code-only in browser).

## Known limitations

Sequential web/gui servers, no TLS/HTTPS, no dyn Trait/async fn
(design in docs/design-dyn-async.md), Apple templates unverified
(need macOS/Xcode), Android/desktop shells need platform
toolchains to build/sign. See docs/targets.md.

Apache-2.0.

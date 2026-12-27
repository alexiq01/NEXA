# NEXA v0.6.0

Audit-and-fix release. Hardened LSP (crash/abort inputs), NPMX
(checksum symlink bypass, lockfile symlink redirection, git cache
config audit), debugger argument handling, symlink-cycle hang in
project file collection, and Studio bundler ambiguous-variant
resolution. New stdlib: `std::regex` (Thompson NFA, no
backtracking blowup), `std::csv`, `std::xml`, verified on VM and
native. VM call-frame allocation optimization.

بالعربي: إصدار 0.6.0 تدقيق وإصلاح أخطاء وأمان، ومكتبات regex وcsv وxml جديدة.

Install: `curl -fsSL https://raw.githubusercontent.com/alexiq01/NEXA/main/install.sh | sh`
(Linux/macOS/Termux); Windows: `irm https://raw.githubusercontent.com/alexiq01/NEXA/main/install.ps1 | iex`.
Studio: https://nexa-studio-tau.vercel.app

Known limitations: no HTTPS (documented, no fake TLS), no
`dyn Trait`/`async fn`/recursive closures, `cpu` declared not
enforced. Apache-2.0.

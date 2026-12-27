# NEXA for VS Code

Syntax highlighting and language-server features for `.nx` files:
real compiler diagnostics as you type, hover (signatures and doc
comments for your items, locals, keywords, builtin types and
`std::` items), completion (keywords, types, document symbols,
`std::` modules and items — try `crypto::`), go-to-definition, and
document symbols (outline).

The server is `nexac lsp`, built into the NEXA compiler; this
extension is a small dependency-free LSP client that spawns it.

## Requirements

- `nexac` on your `PATH` (see `docs/install.md` in the NEXA repo),
  or set `nexa.serverPath` to the binary.
- VS Code 1.75 or newer.

## Install (from source)

```sh
cd editors/vscode
code --install-extension .   # or copy this folder to ~/.vscode/extensions/nexa-0.1.0
```

Then open any `.nx` file. To package a `.vsix` instead:

```sh
npx @vscode/vsce package
code --install-extension nexa-0.1.0.vsix
```

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `nexa.serverPath` | `nexac` | Path to the `nexac` binary; the server runs as `nexac lsp`. |
| `nexa.trace.server` | `off` | `messages` logs JSON-RPC traffic to the NEXA output channel. |

Command: **NEXA: Restart Language Server**.

## Other editors

Any LSP client works: point it at `nexac lsp` (stdio transport)
for the `nexa` language / `.nx` files. The server uses full
document sync and publishes diagnostics for the open document;
go-to-definition into `std::` items resolves when the workspace
root contains `std/<module>.nx` (as in the NEXA repo itself),
otherwise hover still shows the stdlib signature and docs.

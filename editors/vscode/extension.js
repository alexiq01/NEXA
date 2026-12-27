'use strict';

// NEXA VS Code extension: a small hand-written LSP client (no npm
// dependencies) that spawns `nexac lsp` and forwards diagnostics,
// hover, completion, go-to-definition and document symbols.

const vscode = require('vscode');
const { spawn } = require('child_process');

let client = null;
let diagnostics = null;
let output = null;

class LspClient {
  constructor(serverPath) {
    this.nextId = 1;
    this.pending = new Map();
    this.buffer = Buffer.alloc(0);
    this.trace = vscode.workspace
      .getConfiguration('nexa')
      .get('trace.server') === 'messages';
    this.process = spawn(serverPath, ['lsp'], {
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    this.process.stdout.on('data', (chunk) => this.onData(chunk));
    this.process.stderr.on('data', (chunk) => {
      output.appendLine(`[nexac lsp] ${chunk.toString().trimEnd()}`);
    });
    this.process.on('error', (error) => {
      vscode.window.showErrorMessage(
        `NEXA: could not start '${serverPath} lsp' (${error.message}). ` +
          'Set nexa.serverPath to your nexac binary.'
      );
    });
    this.process.on('exit', (code) => {
      if (code !== 0 && code !== null) {
        output.appendLine(`[nexac lsp] exited with code ${code}`);
      }
      for (const { reject } of this.pending.values()) {
        reject(new Error('nexac lsp exited'));
      }
      this.pending.clear();
    });
  }

  onData(chunk) {
    this.buffer = Buffer.concat([this.buffer, chunk]);
    for (;;) {
      const headerEnd = this.buffer.indexOf('\r\n\r\n');
      if (headerEnd === -1) return;
      const header = this.buffer.slice(0, headerEnd).toString('ascii');
      const match = /Content-Length:\s*(\d+)/i.exec(header);
      if (!match) {
        this.buffer = this.buffer.slice(headerEnd + 4);
        continue;
      }
      const length = Number(match[1]);
      const bodyStart = headerEnd + 4;
      if (this.buffer.length < bodyStart + length) return;
      const body = this.buffer
        .slice(bodyStart, bodyStart + length)
        .toString('utf8');
      this.buffer = this.buffer.slice(bodyStart + length);
      if (this.trace) output.appendLine(`<-- ${body}`);
      let message;
      try {
        message = JSON.parse(body);
      } catch {
        continue;
      }
      if (message.id !== undefined && this.pending.has(message.id)) {
        const { resolve, reject } = this.pending.get(message.id);
        this.pending.delete(message.id);
        if (message.error) reject(new Error(message.error.message));
        else resolve(message.result);
      } else if (message.method === 'textDocument/publishDiagnostics') {
        applyDiagnostics(message.params);
      }
    }
  }

  send(message) {
    const body = JSON.stringify(message);
    if (this.trace) output.appendLine(`--> ${body}`);
    this.process.stdin.write(
      `Content-Length: ${Buffer.byteLength(body, 'utf8')}\r\n\r\n${body}`
    );
  }

  request(method, params) {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.send({ jsonrpc: '2.0', id, method, params });
    });
  }

  notify(method, params) {
    this.send({ jsonrpc: '2.0', method, params });
  }

  async stop() {
    try {
      await this.request('shutdown', null);
    } catch {
      // Server already gone; still send exit below.
    }
    this.notify('exit');
    this.process.stdin.end();
  }
}

function applyDiagnostics(params) {
  if (!params || !params.uri) return;
  const uri = vscode.Uri.parse(params.uri);
  const items = (params.diagnostics || []).map((d) => {
    const range = new vscode.Range(
      d.range.start.line,
      d.range.start.character,
      d.range.end.line,
      d.range.end.character
    );
    // LSP severity 1..4 -> VS Code DiagnosticSeverity 0..3.
    const severity = Math.min(Math.max((d.severity || 1) - 1, 0), 3);
    const diagnostic = new vscode.Diagnostic(range, d.message, severity);
    diagnostic.source = d.source || 'nexac';
    if (d.code) diagnostic.code = d.code;
    return diagnostic;
  });
  diagnostics.set(uri, items);
}

function textDocumentParams(document, position) {
  return {
    textDocument: { uri: document.uri.toString() },
    position: { line: position.line, character: position.character },
  };
}

async function startServer() {
  const serverPath = vscode.workspace
    .getConfiguration('nexa')
    .get('serverPath');
  client = new LspClient(serverPath || 'nexac');
  const folders = vscode.workspace.workspaceFolders;
  const rootUri = folders && folders.length ? folders[0].uri.toString() : null;
  await client.request('initialize', {
    processId: process.pid,
    rootUri,
    capabilities: {},
    workspaceFolders: folders
      ? folders.map((f) => ({ uri: f.uri.toString(), name: f.name }))
      : null,
  });
  client.notify('initialized', {});
  for (const document of vscode.workspace.textDocuments) {
    if (document.languageId === 'nexa') sendDidOpen(document);
  }
}

function sendDidOpen(document) {
  if (!client) return;
  client.notify('textDocument/didOpen', {
    textDocument: {
      uri: document.uri.toString(),
      languageId: 'nexa',
      version: document.version,
      text: document.getText(),
    },
  });
}

async function activate(context) {
  output = vscode.window.createOutputChannel('NEXA');
  diagnostics = vscode.languages.createDiagnosticCollection('nexa');
  context.subscriptions.push(output, diagnostics);

  context.subscriptions.push(
    vscode.commands.registerCommand('nexa.restartServer', async () => {
      if (client) await client.stop();
      diagnostics.clear();
      await startServer();
      vscode.window.showInformationMessage('NEXA language server restarted.');
    })
  );

  context.subscriptions.push(
    vscode.workspace.onDidOpenTextDocument((document) => {
      if (document.languageId === 'nexa') sendDidOpen(document);
    }),
    vscode.workspace.onDidChangeTextDocument((event) => {
      if (!client || event.document.languageId !== 'nexa') return;
      client.notify('textDocument/didChange', {
        textDocument: {
          uri: event.document.uri.toString(),
          version: event.document.version,
        },
        contentChanges: [{ text: event.document.getText() }],
      });
    }),
    vscode.workspace.onDidCloseTextDocument((document) => {
      if (!client || document.languageId !== 'nexa') return;
      client.notify('textDocument/didClose', {
        textDocument: { uri: document.uri.toString() },
      });
      diagnostics.delete(document.uri);
    })
  );

  const selector = { language: 'nexa', scheme: 'file' };
  context.subscriptions.push(
    vscode.languages.registerHoverProvider(selector, {
      async provideHover(document, position) {
        if (!client) return null;
        const result = await client
          .request('textDocument/hover', textDocumentParams(document, position))
          .catch(() => null);
        if (!result || !result.contents) return null;
        const markdown = new vscode.MarkdownString(result.contents.value);
        const range = result.range
          ? new vscode.Range(
              result.range.start.line,
              result.range.start.character,
              result.range.end.line,
              result.range.end.character
            )
          : undefined;
        return new vscode.Hover(markdown, range);
      },
    }),
    vscode.languages.registerCompletionItemProvider(
      selector,
      {
        async provideCompletionItems(document, position) {
          if (!client) return [];
          const result = await client
            .request(
              'textDocument/completion',
              textDocumentParams(document, position)
            )
            .catch(() => null);
          const items = Array.isArray(result) ? result : result?.items || [];
          return items.map((item) => {
            // LSP CompletionItemKind is VS Code's + 1.
            const kind = Math.max((item.kind || 1) - 1, 0);
            const completion = new vscode.CompletionItem(item.label, kind);
            completion.detail = item.detail;
            if (item.documentation) {
              completion.documentation = new vscode.MarkdownString(
                item.documentation.value || item.documentation
              );
            }
            return completion;
          });
        },
      },
      ':',
      '.'
    ),
    vscode.languages.registerDefinitionProvider(selector, {
      async provideDefinition(document, position) {
        if (!client) return null;
        const result = await client
          .request(
            'textDocument/definition',
            textDocumentParams(document, position)
          )
          .catch(() => null);
        if (!result) return null;
        const locations = Array.isArray(result) ? result : [result];
        return locations.map(
          (loc) =>
            new vscode.Location(
              vscode.Uri.parse(loc.uri),
              new vscode.Range(
                loc.range.start.line,
                loc.range.start.character,
                loc.range.end.line,
                loc.range.end.character
              )
            )
        );
      },
    }),
    vscode.languages.registerDocumentSymbolProvider(selector, {
      async provideDocumentSymbols(document) {
        if (!client) return [];
        const result = await client
          .request('textDocument/documentSymbol', {
            textDocument: { uri: document.uri.toString() },
          })
          .catch(() => null);
        if (!Array.isArray(result)) return [];
        return result.map((symbol) => {
          // LSP SymbolKind is VS Code's + 1.
          const kind = Math.max((symbol.kind || 1) - 1, 0);
          return new vscode.DocumentSymbol(
            symbol.name,
            symbol.detail || '',
            kind,
            new vscode.Range(
              symbol.range.start.line,
              symbol.range.start.character,
              symbol.range.end.line,
              symbol.range.end.character
            ),
            new vscode.Range(
              symbol.selectionRange.start.line,
              symbol.selectionRange.start.character,
              symbol.selectionRange.end.line,
              symbol.selectionRange.end.character
            )
          );
        });
      },
    })
  );

  await startServer();
}

async function deactivate() {
  if (client) {
    await client.stop();
    client = null;
  }
}

module.exports = { activate, deactivate };

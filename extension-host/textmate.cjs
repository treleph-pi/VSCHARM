'use strict';

const fs = require('node:fs/promises');
const path = require('node:path');

function createTextMate(extensions, emit) {
  const grammars = new Map();
  const languages = new Map();
  const injections = new Map();
  const timers = new Map();

  for (const extension of extensions.values()) {
    for (const grammar of extension.manifest.contributes?.grammars ?? []) {
      if (typeof grammar.scopeName !== 'string' || typeof grammar.path !== 'string') continue;
      const file = path.resolve(extension.directory, grammar.path);
      if (!file.startsWith(extension.directory + path.sep)) continue;
      grammars.set(grammar.scopeName, file);
      if (grammar.language) languages.set(grammar.language, grammar.scopeName);
      for (const target of grammar.injectTo ?? []) {
        if (!injections.has(target)) injections.set(target, []);
        injections.get(target).push(grammar.scopeName);
      }
    }
  }

  let engine;
  async function initialize() {
    const textmate = require('./textmate-engine.cjs');
    const oniguruma = require('./oniguruma-engine.cjs');
    const engineBytes = await fs.readFile(path.join(__dirname, 'onig.wasm'));
    await oniguruma.loadWASM(engineBytes.buffer.slice(engineBytes.byteOffset, engineBytes.byteOffset + engineBytes.byteLength));
    const registry = new textmate.Registry({
      onigLib: Promise.resolve({
        createOnigScanner: patterns => new oniguruma.OnigScanner(patterns),
        createOnigString: text => new oniguruma.OnigString(text),
      }),
      loadGrammar: async scope => {
        const file = grammars.get(scope);
        if (!file) return null;
        const metadata = await fs.stat(file);
        if (metadata.size > 16 * 1024 * 1024) return null;
        return textmate.parseRawGrammar(await fs.readFile(file, 'utf8'), file);
      },
      getInjections: scope => injections.get(scope) ?? [],
    });
    return { registry, initial: textmate.INITIAL };
  }

  const failed = new Set();
  function cancel(uri) {
    clearTimeout(timers.get(uri));
    timers.delete(uri);
  }

  function queue(document) {
    const uri = document.uri.toString();
    cancel(uri);
    const scope = languages.get(document.languageId);
    if (!scope || failed.has(scope) || document.text.length > 128_000 || document.lineCount > 5000) return;
    const version = document.version;
    const lines = document.lines;
    timers.set(uri, setTimeout(async () => {
      try {
        engine ??= initialize();
        const { registry, initial } = await engine;
        const grammar = await registry.loadGrammar(scope);
        if (!grammar || document.version !== version || document.isClosed) return;
        let stack = initial;
        let rows = [];
        const started = performance.now();
        for (let row = 0; row < lines.length; row++) {
          const result = grammar.tokenizeLine(lines[row], stack, 8);
          if (result.stoppedEarly || performance.now() - started > 500) break;
          stack = result.ruleStack;
          const items = result.tokens.filter(item => item.startIndex < lines[row].length).map(item => [
            item.startIndex, Math.min(item.endIndex, lines[row].length), item.scopes.slice(1).reverse().find(isColorScope) ?? '',
          ]).filter(item => item[2] && item[1] > item[0]);
          rows.push(items);
          if (row % 40 === 39) {
            await new Promise(resolve => setImmediate(resolve));
            if (document.version !== version || document.isClosed) return;
          }
        }
        if (document.version === version && !document.isClosed) {
          emit('syntax.tokens', { uri, version, rows });
        }
      } catch (error) {
        failed.add(scope);
        emit('notice', { level: 'warning', message: 'Grammar ' + scope + ': ' + String(error) });
      } finally {
        if (document.version === version) timers.delete(uri);
      }
    }, 90));
  }
  return { queue, cancel };
}

function isColorScope(scope) {
  return /^(comment|constant|entity\.name|keyword|markup|meta\.tag|punctuation|storage|support|string|variable\.parameter)(\.|$)/.test(scope);
}

module.exports = { createTextMate };

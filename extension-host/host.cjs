'use strict';

const fs = require('node:fs');
const path = require('node:path');
const readline = require('node:readline');
const { Module, createRequire } = require('node:module');
const { createTextMate } = require('./textmate.cjs');
const { TabInputText, decodeWebviewMessage, createApi, EventEmitter, Uri, Position, Range, Selection, TextDocument, TextEditor, matchSelector, token } = require('./vscode.cjs');

const root = path.resolve(process.argv[2]);
const workspace = process.argv[3] && path.resolve(process.argv[3]);
const protocol = process.stdout.write.bind(process.stdout);
// Keep extension logs separate from the application protocol.
process.stdout.write = process.stderr.write.bind(process.stderr);

function wire(value) {
  return JSON.stringify(value, (_key, item) => item instanceof Uri ? item.toString() : item);
}
function emit(method, params) { protocol(wire({ method, params }) + '\n'); }
let sequence = 0;
const pending = new Map();
function request(method, params) {
  const id = ++sequence;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    protocol(wire({ id, method, params }) + '\n');
  });
}
const bridge = { emit, request };

function readJson(file, fallback) {
  try { return JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, '')); }
  catch (error) { if (error.code !== 'ENOENT') console.error(file, error.message); return fallback; }
}

function memento(directory, filename) {
  const file = path.join(directory, filename);
  const values = readJson(file, {});
  return {
    get: (key, fallback) => values[key] ?? fallback,
    keys: () => Object.keys(values),
    async update(key, value) {
      if (value === undefined) delete values[key]; else values[key] = value;
      fs.mkdirSync(directory, { recursive: true, mode: 0o700 });
      const temporary = file + '.' + process.pid;
      fs.writeFileSync(temporary, JSON.stringify(values), { mode: 0o600 });
      fs.renameSync(temporary, file);
    },
  };
}

const extensions = new Map();
const commands = new Map();
const commandContributions = new Map();
const providers = new Set();
const trees = new Map();
const webviews = new Map();
const webviewProviders = new Map();
const customEditors = new Map();
const uriHandlers = new Map();
const tabs = new Map();
const prompts = new Map();
const documents = new Map();
const diagnostics = new Map();
const folder = workspace ? { uri: Uri.file(workspace), name: path.basename(workspace), index: 0 } : undefined;
const defaults = Object.create(null);
const settingsFile = workspace && path.join(workspace, '.vela', 'settings.json');
const overrides = settingsFile ? readJson(settingsFile, {}) : {};
const events = Object.fromEntries(['open', 'close', 'change', 'save', 'active', 'selection', 'configuration', 'folders', 'diagnostics', 'tabs', 'tabGroups', 'windowState', 'terminalShellIntegration', 'logLevel']
  .map(event => [event, new EventEmitter()]));

const tabGroup = {
  viewColumn: 1, isActive: true,
  get tabs() { return [...tabs.values()]; },
  get activeTab() { return tabs.get(host.active?.document.uri.toString()); },
};
const tabGroups = {
  all: [tabGroup], activeTabGroup: tabGroup,
  onDidChangeTabs: events.tabs.event, onDidChangeTabGroups: events.tabGroups.event,
};

function updateTabs(editor, created = false) {
  const document = editor.document;
  const id = document.uri.toString();
  const prior = tabs.get(id);
  if (prior && prior.isDirty === document.isDirty && prior.isActive === (host.active === editor)) return;
  const changed = [];
  for (const [key, tab] of tabs) {
    if (key !== id && tab.isActive && host.active === editor) {
      tab.isActive = false;
      changed.push(tab);
    }
  }
  const tab = prior ?? { input: new TabInputText(document.uri), label: path.basename(document.uri.path), group: tabGroup,
    isPinned: false, isPreview: false };
  tab.isActive = host.active === editor;
  tab.isDirty = document.isDirty;
  tabs.set(id, tab);
  if (prior) changed.push(tab);
  events.tabs.fire({ opened: created || !prior ? [tab] : [], closed: [], changed });
}

const host = {
  bridge, commands, commandContributions, extensions, providers, trees, webviews, webviewProviders, prompts, documents, diagnostics,
  folder, defaults, overrides, events, counter: 0, active: undefined,
  customEditors, uriHandlers, tabGroups, windowState: { focused: false, active: false },
  async handleUri(uri) {
    const handler = uri.scheme === 'vela' && uriHandlers.get(uri.authority.toLowerCase());
    if (!handler) return false;
    await handler.handleUri(uri);
    return true;
  },
  configuration: () => ({ ...defaults, ...overrides }),
  async updateConfiguration(key, value) {
    if (!settingsFile) throw new Error('A workspace folder is required');
    if (value === undefined) delete overrides[key]; else overrides[key] = value;
    fs.mkdirSync(path.dirname(settingsFile), { recursive: true });
    fs.writeFileSync(settingsFile + '.tmp', JSON.stringify(overrides, null, 2));
    fs.renameSync(settingsFile + '.tmp', settingsFile);
    events.configuration.fire({ affectsConfiguration: section => key === section || key.startsWith(section + '.') });
  },
  getDiagnostics(uri) {
    const all = new Map();
    for (const collection of diagnostics.values()) {
      for (const [key, values] of collection) all.set(key, [...all.get(key) ?? [], ...values]);
    }
    return uri ? all.get(uri.toString()) ?? [] : [...all].map(([key, values]) => [Uri.parse(key), values]);
  },
  async execute(id, args = []) {
    await activateEvent('onCommand:' + id);
    if (commands.has(id)) return commands.get(id).invoke(...args);
    if (id === 'vscode.openWith' && customEditors.has(args[1])) {
      return customEditors.get(args[1])(typeof args[0] === 'string' ? Uri.parse(args[0]) : args[0], args[2]);
    }
    if (id === 'vscode.executeCodeLensProvider') {
      const editor = await host.openDocument(args[0]);
      const lenses = [...providers].filter(item => item.kind === 'codeLens' && matchSelector(item.selector, editor.document));
      const results = await Promise.allSettled(lenses.map(item => item.provider.provideCodeLenses(editor.document, token)));
      return results.flatMap(result => result.status === 'fulfilled' ? result.value ?? [] : []);
    }
    return bridge.request('command.builtin', { id, args });
  },
  async message(level, message, items) {
    if (items[0] && typeof items[0] === 'object' && !('title' in items[0])) items.shift();
    if (!items.length) { emit('notice', { level, message }); return undefined; }
    const index = await request('prompt.input', {
      kind: 'pick', prompt: message, items: items.map(item => ({ label: typeof item === 'string' ? item : item.title })),
    });
    return items[index];
  },
  syncDocument(data) {
    let editor = documents.get(data.uri);
    const previous = editor?.document.getText();
    const previousVersion = editor?.document.version;
    const previousSelection = JSON.stringify(editor?.selections);
    const created = !editor;
    if (!editor) {
      editor = new TextEditor(bridge, new TextDocument(data));
      documents.set(data.uri, editor);
    } else if (data.version >= previousVersion) {
      editor.document.update(data);
    }
    if (data.active) host.active = editor;
    updateTabs(editor, created);
    if (created) events.open.fire(editor.document);
    if (data.active && host.lastActive !== editor) {
      host.lastActive = editor;
      events.active.fire(editor);
    }
    if (!created && previous !== editor.document.getText()) {
      if (data.selectionsBefore?.length) {
        editor.setSelections(data.selectionsBefore.map(item => new Selection(item.anchor, item.active)));
      }
      const changes = (data.contentChanges ?? wholeChange(previous, data.text)).map(change => ({
        ...change, range: new Range(change.range.start, change.range.end),
      }));
      events.change.fire({ document: editor.document, contentChanges: changes, reason: data.reason ?? undefined });
    }
    if (data.selections?.length) {
      editor.setSelections(data.selections.map(item => new Selection(item.anchor, item.active)));
    }
    if (created || previous !== editor.document.getText()) textMate.queue(editor.document);
    if (data.saved) events.save.fire(editor.document);
    if (previousSelection !== JSON.stringify(editor.selections)) events.selection.fire({ textEditor: editor, selections: editor.selections });
    return editor;
  },
  async openDocument(uri) {
    if (documents.has(uri.toString())) return documents.get(uri.toString());
    const text = await fs.promises.readFile(uri.fsPath, 'utf8');
    const languageIds = { '.js': 'javascript', '.ts': 'typescript', '.rs': 'rust', '.py': 'python', '.json': 'json', '.md': 'markdown' };
    const languageId = languageIds[path.extname(uri.fsPath)] ?? 'plaintext';
    return this.syncDocument({ uri: uri.toString(), text, languageId, version: 0, dirty: false, active: false });
  },
};

function wholeChange(previous, text) {
  let start = 0;
  while (start < previous.length && start < text.length && previous[start] === text[start]) start++;
  let oldEnd = previous.length, newEnd = text.length;
  while (oldEnd > start && newEnd > start && previous[oldEnd - 1] === text[newEnd - 1]) { oldEnd--; newEnd--; }
  const pos = offset => {
    const lines = previous.slice(0, offset).split(/\r\n|\n|\r/);
    return new Position(lines.length - 1, lines.at(-1).length);
  };
  return [{ range: new Range(pos(start), pos(oldEnd)), rangeOffset: start, rangeLength: oldEnd - start, text: text.slice(start, newEnd) }];
}

function discover() {
  for (const entry of fs.readdirSync(root, { withFileTypes: true })) {
    if (!entry.isDirectory() || entry.name.startsWith('.')) continue;
    const directory = path.join(root, entry.name);
    if (fs.existsSync(path.join(directory, '.vela-disabled'))) continue;
    const manifest = readJson(path.join(directory, 'package.json'));
    if (!manifest?.publisher || !manifest.name) continue;
    const id = (manifest.publisher + '.' + manifest.name).toLowerCase();
    if (id !== entry.name) continue;
    const storage = path.join(path.dirname(root), 'extension-data', id);
    const globalState = memento(storage, 'global.json');
    globalState.setKeysForSync = () => {};
    const local = folder ? path.join(storage, require('node:crypto').createHash('sha256').update(workspace).digest('hex')) : undefined;
    const extension = { id, directory, manifest, activated: false };
    extension.public = {
      id, extensionPath: directory, extensionUri: Uri.file(directory), packageJSON: manifest, extensionKind: 1,
      get isActive() { return extension.activated; },
      get exports() { return extension.exports; },
      activate: () => activate(extension),
    };
    extension.context = {
      subscriptions: [], extension: extension.public, extensionMode: 1,
      extensionPath: directory, extensionUri: Uri.file(directory),
      asAbsolutePath: relative => path.join(directory, relative),
      globalStoragePath: storage, globalStorageUri: Uri.file(storage), globalState,
      storagePath: local, storageUri: local && Uri.file(local),
      workspaceState: local ? memento(local, 'workspace.json') : {
        get: (_key, fallback) => fallback, keys: () => [], update: async () => {},
      },
      logPath: path.join(storage, 'logs'), logUri: Uri.file(path.join(storage, 'logs')),
    };
    extension.api = createApi(host, extension);
    extensions.set(id, extension);
    const contribution = manifest.contributes ?? {};
    const activation = new Set(manifest.activationEvents ?? []);
    for (const { command, title } of contribution.commands ?? []) {
      commandContributions.set(command, { command, title, extension: id });
      activation.add('onCommand:' + command);
    }
    for (const language of contribution.languages ?? []) activation.add('onLanguage:' + language.id);
    for (const views of Object.values(contribution.views ?? {})) {
      for (const view of views) activation.add('onView:' + view.id);
    }
    extension.events = activation;
    for (const configuration of [contribution.configuration ?? {}].flat()) {
      for (const [key, property] of Object.entries(configuration.properties ?? {})) {
        if ('default' in property) defaults[key] = property.default;
      }
    }
  }
}

// Node resolves symlinked directories before assigning module.filename.
const moduleRoot = fs.realpathSync(root);
const originalLoad = Module._load;
Module._load = function (id, parent, ...args) {
  if (id === 'vscode') {
    const relative = parent?.filename && path.relative(moduleRoot, parent.filename);
    const owner = relative && extensions.get(relative.split(path.sep)[0]);
    if (owner) return owner.api;
  }
  return originalLoad.call(this, id, parent, ...args);
};

function validateDependencies(extension, chain = new Set(), checked = new Set()) {
  if (chain.has(extension.id)) throw new Error('Cyclic dependency: ' + extension.id);
  if (checked.has(extension.id)) return;
  chain.add(extension.id);
  for (const id of extension.manifest.extensionDependencies ?? []) {
    const dependency = extensions.get(id.toLowerCase());
    if (!dependency) throw new Error('Required extension disabled or missing: ' + id);
    validateDependencies(dependency, chain, checked);
  }
  chain.delete(extension.id);
  checked.add(extension.id);
}

async function activate(extension, ancestors = new Set()) {
  if (ancestors.has(extension.id)) throw new Error('Cyclic dependency: ' + extension.id);
  if (extension.activation) return extension.activation;
  const seen = new Set([...ancestors, extension.id]);
  const promise = Promise.resolve().then(async () => {
    validateDependencies(extension);
    for (const id of extension.manifest.extensionDependencies ?? []) {
      const dependency = extensions.get(id.toLowerCase());
      if (!dependency) throw new Error('Required extension disabled or missing: ' + id);
      await activate(dependency, seen);
    }
    if (extension.manifest.main) {
      const entry = path.resolve(extension.directory, extension.manifest.main);
      if (!entry.startsWith(extension.directory + path.sep)) throw new Error('Extension entry outside package');
      extension.module = createRequire(path.join(extension.directory, 'package.json'))(entry);
      extension.exports = await extension.module.activate?.(extension.context);
    } else if (extension.manifest.browser) {
      throw new Error('Browser-only extension entry is unsupported');
    }
    extension.activated = true;
    emit('extension.activated', { id: extension.id });
    return extension.exports;
  });
  extension.activation = promise.catch(error => {
    for (const item of extension.context.subscriptions.splice(0)) {
      try { item.dispose(); } catch (disposeError) { console.error(disposeError); }
    }
    emit('extension.error', { id: extension.id, message: String(error), stack: error.stack });
    throw error;
  });
  return extension.activation;
}

async function activateEvent(event) {
  await Promise.allSettled([...extensions.values()].filter(extension => extension.events.has(event)).map(extension => activate(extension)));
}

const kinds = {
  completion: 'provideCompletionItems',
  hover: 'provideHover',
  definition: 'provideDefinition',
  format: 'provideDocumentFormattingEdits',
  actions: 'provideCodeActions',
};

async function provide(params) {
  const editor = documents.get(params.uri);
  if (!editor || editor.document.version !== params.version) return [];
  const { document } = editor;
  await activateEvent('onLanguage:' + document.languageId);
  const position = Position.of(params.position);
  const matches = [...providers].filter(entry => entry.kind === params.kind && matchSelector(entry.selector, document))
    .sort((a, b) => matchSelector(b.selector, document) - matchSelector(a.selector, document));
  const results = await Promise.allSettled(matches.map(async ({ provider }) => {
    const method = provider[kinds[params.kind]].bind(provider);
    if (params.kind === 'format') return await method(document, { tabSize: 4, insertSpaces: true }, token);
    if (params.kind === 'actions') {
      return await method(document, new Range(position, position), { diagnostics: host.getDiagnostics(document.uri), triggerKind: 1 }, token);
    }
    return await method(document, position, token, { triggerKind: 0 });
  }));
  return results.flatMap(result => result.status === 'fulfilled' ? result.value?.items ?? result.value ?? [] : []);
}

async function handle(method, params) {
  switch (method) {
    case 'window.state':
      if (host.windowState.focused !== params.focused) {
        host.windowState = { focused: params.focused, active: params.focused };
        events.windowState.fire(host.windowState);
      }
      return;
    case 'document.sync': {
      const editor = host.syncDocument(params);
      await activateEvent('onLanguage:' + editor.document.languageId);
      return true;
    }
    case 'document.delta': {
      const editor = documents.get(params.uri);
      if (!editor || editor.document.version !== params.previous) {
        emit('document.resync', { uri: params.uri });
        return;
      }
      let text = editor.document.getText();
      for (const edit of [...params.contentChanges].reverse()) {
        text = text.slice(0, edit.rangeOffset) + edit.text + text.slice(edit.rangeOffset + edit.rangeLength);
      }
      host.syncDocument({ ...params, text, languageId: editor.document.languageId });
      return;
    }
    case 'document.cursor': {
      const editor = documents.get(params.uri);
      if (!editor || editor.document.version !== params.version) return;
      const previous = JSON.stringify(editor.selections);
      if (params.selections?.length) {
        editor.setSelections(params.selections.map(item => new Selection(item.anchor, item.active)));
      }
      if (params.active && host.active !== editor) {
        host.active = host.lastActive = editor;
        updateTabs(editor);
        events.active.fire(editor);
      }
      if (previous !== JSON.stringify(editor.selections)) events.selection.fire({ textEditor: editor, selections: editor.selections });
      return;
    }
    case 'document.close': {
      const editor = documents.get(params.uri);
      if (!editor) return;
      documents.delete(params.uri);
      const tab = tabs.get(params.uri);
      tabs.delete(params.uri);
      if (tab) events.tabs.fire({ opened: [], closed: [tab], changed: [] });
      textMate.cancel(params.uri);
      editor.document.isClosed = true;
      events.close.fire(editor.document);
      if (host.active === editor) {
        host.active = host.lastActive = undefined;
        events.active.fire(undefined);
      }
      return;
    }
    case 'command.execute': return host.execute(params.id, params.args);
    case 'language.provide': return provide(params);
    case 'prompt.event': prompts.get(params.key)?.(params.event, params.value); return;
    case 'view.open': {
      await activateEvent('onView:' + params.id);
      const provider = webviewProviders.get(params.id);
      try {
        if (!provider) throw new Error('View provider unavailable');
        await provider.open();
      } catch (error) {
        emit('view.unavailable', { id: params.id });
        console.error(error);
      }
      return;
    }
    case 'view.visible': webviewProviders.get(params.id)?.setVisible(params.visible); return;
    case 'webview.received': webviews.get(params.key)?.received.fire(decodeWebviewMessage(params.message)); return;
    case 'webview.closed': webviews.get(params.key)?.close(); return;
    case 'tree.activate': await activateEvent('onView:' + params.id); return true;
    case 'tree.list': return trees.get(params.key)?.list(params.parent);
    case 'tree.interact': {
      const tree = trees.get(params.key);
      if (!tree) return;
      const node = tree.nodes.get(params.id);
      if (params.action === 'visible') {
        tree.visible = params.visible;
        tree.visibility.fire({ visible: params.visible });
      } else if (node && params.action === 'select') {
        tree.current = [node.element];
        tree.selection.fire({ selection: tree.current });
        const command = node.item.command;
        if (command) await host.execute(command.command, command.arguments);
      } else if (node && params.action === 'expand') {
        tree.expanded.add(node.element);
        tree.expansion.fire({ element: node.element });
      } else if (node && params.action === 'collapse') {
        tree.expanded.delete(node.element);
        tree.collapse.fire({ element: node.element });
      }
      return;
    }
    default: throw new Error('Unknown host method: ' + method);
  }
}

discover();
const textMate = createTextMate(extensions, emit);
readline.createInterface({ input: process.stdin, crlfDelay: Infinity }).on('close', () => process.exit(0)).on('line', async line => {
  let message;
  try {
    message = JSON.parse(line);
    if (message.id && !message.method) {
      const item = pending.get(message.id);
      pending.delete(message.id);
      if (message.error) item?.reject(new Error(message.error));
      else item?.resolve(message.result);
      return;
    }
    const result = await handle(message.method, message.params ?? {});
    if (message.params?.request !== undefined) emit('result', { request: message.params.request, result });
  } catch (error) {
    if (message?.params?.request !== undefined) emit('result', { request: message.params.request, error: String(error) });
    else emit('host.error', { message: String(error) });
  }
});

emit('ready', { commands: [...commandContributions.values()] });
(async () => {
  await activateEvent('*');
  await activateEvent('onStartupFinished');
})();
let previous = process.cpuUsage();
let then = process.hrtime.bigint();
setInterval(() => {
  const cpu = process.cpuUsage(previous);
  previous = process.cpuUsage();
  const now = process.hrtime.bigint();
  const elapsed = Number(now - then) / 1000;
  then = now;
  emit('host.metrics', { rss: process.memoryUsage.rss(), cpu: 100 * (cpu.user + cpu.system) / elapsed });
}, 3000).unref();

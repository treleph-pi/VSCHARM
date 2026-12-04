'use strict';

const fs = require('node:fs/promises');
const path = require('node:path');
const { fileURLToPath, pathToFileURL } = require('node:url');

const LogLevel = { Off: 0, Trace: 1, Debug: 2, Info: 3, Warning: 4, Error: 5 };

const webviewBinaryTypes = { ArrayBuffer, DataView, Int8Array, Uint8Array, Uint8ClampedArray,
  Int16Array, Uint16Array, Int32Array, Uint32Array, Float32Array, Float64Array,
  BigInt64Array, BigUint64Array };

function encodeWebviewMessage(message) {
  return JSON.parse(JSON.stringify(message, function (key, serialized) {
    const value = this[key];
    if (!(value instanceof ArrayBuffer) && !ArrayBuffer.isView(value)) return serialized;
    const buffer = value instanceof ArrayBuffer
      ? Buffer.from(value) : Buffer.from(value.buffer, value.byteOffset, value.byteLength);
    return { $velaBuffer: [Buffer.isBuffer(value) ? 'Uint8Array' : value.constructor.name, buffer.toString('base64')] };
  }) ?? 'null');
}

function decodeWebviewMessage(value) {
  if (!value || typeof value !== 'object') return value;
  if (Array.isArray(value)) return value.map(decodeWebviewMessage);
  if (Object.keys(value).length === 1 && Array.isArray(value.$velaBuffer)) {
    const [name, base64] = value.$velaBuffer;
    if (Object.hasOwn(webviewBinaryTypes, name) && typeof base64 === 'string') {
      const bytes = Uint8Array.from(Buffer.from(base64, 'base64'));
      try { return name === 'ArrayBuffer' ? bytes.buffer : new webviewBinaryTypes[name](bytes.buffer); }
      catch { return value; }
    }
  }
  return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, decodeWebviewMessage(item)]));
}

class TabInputText {
  constructor(uri) { this.uri = uri; }
}
class TabInputCustom {
  constructor(uri, viewType) { this.uri = uri; this.viewType = viewType; }
}

class Disposable {
  constructor(dispose) { this.callback = dispose; }
  dispose() { const cb = this.callback; this.callback = undefined; cb?.(); }
  static from(...items) { return new Disposable(() => items.forEach(item => item.dispose())); }
}

class EventEmitter {
  constructor() {
    this.listeners = new Set();
    this.event = (callback, thisArg, disposables) => {
      const listener = value => callback.call(thisArg, value);
      this.listeners.add(listener);
      const item = new Disposable(() => this.listeners.delete(listener));
      disposables?.push(item);
      return item;
    };
  }
  fire(value) {
    for (const listener of [...this.listeners]) {
      try { Promise.resolve(listener(value)).catch(error => console.error(error)); }
      catch (error) { console.error(error); }
    }
  }
  dispose() { this.listeners.clear(); }
}

class Uri {
  constructor(scheme, authority, pathname, query = '', fragment = '') {
    Object.assign(this, { scheme, authority, path: pathname, query, fragment });
  }
  static parse(value) {
    const url = new URL(value);
    return new Uri(url.protocol.slice(0, -1), url.host, decodeURIComponent(url.pathname),
      url.search.slice(1), url.hash.slice(1));
  }
  static file(value) { return Uri.parse(pathToFileURL(value).href); }
  static from(value) { return new Uri(value.scheme, value.authority ?? '', value.path ?? '', value.query, value.fragment); }
  static joinPath(base, ...segments) { return base.with({ path: path.posix.join(base.path, ...segments) }); }
  with(changes) { return Uri.from({ ...this, ...changes }); }
  toString(skipEncoding = false) {
    let pathname = skipEncoding ? this.path : this.path.split('/').map(encodeURIComponent).join('/');
    if (this.scheme === 'file') pathname = pathname.replace(/^\/([a-z])%3A\//i, '/$1:/');
    const authority = this.authority || this.scheme === 'file' ? '//' + this.authority : '';
    return `${this.scheme}:${authority}${pathname}${this.query ? '?' + this.query : ''}${this.fragment ? '#' + this.fragment : ''}`;
  }
  get fsPath() { return this.scheme === 'file' ? fileURLToPath(this.toString()) : this.path; }
}

class Position {
  constructor(line, character) {
    if (!Number.isInteger(line) || !Number.isInteger(character) || line < 0 || character < 0) throw new RangeError('Invalid position');
    this.line = line;
    this.character = character;
  }
  static of(value) { return value instanceof Position ? value : new Position(value.line, value.character); }
  compareTo(other) { return Math.sign(this.line - other.line || this.character - other.character); }
  isBefore(other) { return this.compareTo(other) < 0; }
  isBeforeOrEqual(other) { return this.compareTo(other) <= 0; }
  isAfter(other) { return this.compareTo(other) > 0; }
  isAfterOrEqual(other) { return this.compareTo(other) >= 0; }
  isEqual(other) { return this.compareTo(other) === 0; }
  translate(line = 0, character = 0) {
    if (typeof line === 'object') ({ lineDelta: line = 0, characterDelta: character = 0 } = line);
    return new Position(this.line + line, this.character + character);
  }
  with(line = this.line, character = this.character) {
    if (typeof line === 'object') ({ line = this.line, character = this.character } = line);
    return new Position(line, character);
  }
}

class Range {
  constructor(a, b, c, d) {
    const start = typeof a === 'number' ? new Position(a, b) : Position.of(a);
    const end = typeof a === 'number' ? new Position(c, d) : Position.of(b);
    [this.start, this.end] = start.isAfter(end) ? [end, start] : [start, end];
  }
  get isEmpty() { return this.start.isEqual(this.end); }
  get isSingleLine() { return this.start.line === this.end.line; }
  contains(value) {
    return value.start
      ? this.contains(value.start) && this.contains(value.end)
      : this.start.isBeforeOrEqual(value) && this.end.isAfterOrEqual(value);
  }
  isEqual(other) { return this.start.isEqual(other.start) && this.end.isEqual(other.end); }
  intersection(other) {
    const start = this.start.isAfter(other.start) ? this.start : other.start;
    const end = this.end.isBefore(other.end) ? this.end : other.end;
    return start.isAfter(end) ? undefined : new Range(start, end);
  }
  union(other) {
    return new Range(this.start.isBefore(other.start) ? this.start : other.start,
      this.end.isAfter(other.end) ? this.end : other.end);
  }
  with(start = this.start, end = this.end) {
    if (!('line' in start)) ({ start = this.start, end = this.end } = start);
    return new Range(start, end);
  }
}

class Selection extends Range {
  constructor(a, b, c, d) {
    const anchor = typeof a === 'number' ? new Position(a, b) : Position.of(a);
    const active = typeof a === 'number' ? new Position(c, d) : Position.of(b);
    super(anchor, active);
    Object.assign(this, { anchor, active });
  }
  get isReversed() { return this.active.isBefore(this.anchor); }
}

class TextDocument {
  constructor(data) { this.update(data); }
  update(data) {
    this.uri = Uri.parse(data.uri);
    this.fileName = this.uri.fsPath;
    this.isUntitled = this.uri.scheme === 'untitled';
    this.languageId = data.languageId;
    this.version = data.version;
    this.isDirty = data.dirty;
    this.isClosed = false;
    this.text = data.text;
    this.eol = this.text.includes('\r\n') ? 2 : 1;
    this.lines = this.text.split(/\r\n|\n|\r/);
    this.offsets = [0];
    for (const match of this.text.matchAll(/\r\n|\n|\r/g)) {
      this.offsets.push(match.index + match[0].length);
    }
  }
  get lineCount() { return this.lines.length; }
  lineAt(line) {
    const row = typeof line === 'number' ? line : line.line;
    const text = this.lines[row];
    if (text === undefined) throw new RangeError('Invalid line');
    const range = new Range(row, 0, row, text.length);
    const next = row + 1 < this.lineCount ? new Range(range.start, new Position(row + 1, 0)) : range;
    const first = text.search(/\S/);
    return {
      lineNumber: row, text, range, rangeIncludingLineBreak: next,
      firstNonWhitespaceCharacterIndex: first < 0 ? text.length : first,
      isEmptyOrWhitespace: first < 0,
    };
  }
  validatePosition(position) {
    if (position.line >= this.lineCount) {
      const last = this.lineCount - 1;
      return new Position(last, this.lines[last].length);
    }
    return new Position(position.line, Math.min(position.character, this.lines[position.line].length));
  }
  validateRange(range) { return new Range(this.validatePosition(range.start), this.validatePosition(range.end)); }
  offsetAt(position) {
    const valid = this.validatePosition(position);
    return this.offsets[valid.line] + valid.character;
  }
  positionAt(offset) {
    offset = Math.max(0, Math.min(this.text.length, Math.floor(offset)));
    let low = 0, high = this.offsets.length;
    while (low + 1 < high) {
      const mid = Math.floor((low + high) / 2);
      if (this.offsets[mid] <= offset) low = mid;
      else high = mid;
    }
    return new Position(low, Math.min(offset - this.offsets[low], this.lines[low].length));
  }
  getText(range) { return range ? this.text.slice(this.offsetAt(range.start), this.offsetAt(range.end)) : this.text; }
  getWordRangeAtPosition(position, regex = /[\p{L}\p{N}_]+/gu) {
    const text = this.lineAt(position).text;
    const matcher = new RegExp(regex.source, regex.flags.replace('y', '').includes('g') ? regex.flags.replace('y', '') : regex.flags.replace('y', '') + 'g');
    for (const match of text.matchAll(matcher)) {
      const end = match.index + match[0].length;
      if (match.index <= position.character && end >= position.character && end > match.index) {
        return new Range(position.line, match.index, position.line, end);
      }
    }
    return undefined;
  }
}

class TextEdit {
  constructor(range, newText) { Object.assign(this, { range, newText }); }
  static replace(range, text) { return new TextEdit(range, text); }
  static insert(position, text) { return new TextEdit(new Range(position, position), text); }
  static delete(range) { return new TextEdit(range, ''); }
  static setEndOfLine(newEol) { return { newEol }; }
}

class WorkspaceEdit {
  constructor() { this.edits = new Map(); }
  static uri(uri) { return uri.toString(); }
  set(uri, edits) { this.edits.set(WorkspaceEdit.uri(uri), edits); }
  get(uri) { return this.edits.get(WorkspaceEdit.uri(uri)) ?? []; }
  has(uri) { return this.edits.has(WorkspaceEdit.uri(uri)); }
  entries() { return [...this.edits].map(([uri, edits]) => [Uri.parse(uri), edits]); }
  get size() { return this.edits.size; }
  replace(uri, range, text) { this.set(uri, [...this.get(uri), TextEdit.replace(range, text)]); }
  insert(uri, position, text) { this.replace(uri, new Range(position, position), text); }
  delete(uri, range) { this.replace(uri, range, ''); }
}

class TextEditor {
  constructor(bridge, document) {
    Object.assign(this, { bridge, document, options: { tabSize: 4, insertSpaces: true }, viewColumn: 1 });
    this.setSelections([new Selection(0, 0, 0, 0)]);
  }
  setSelections(selections) { this.currentSelections = selections; }
  get selection() { return this.currentSelections[0]; }
  set selection(selection) { this.selections = [selection, ...this.currentSelections.slice(1)]; }
  get selections() { return this.currentSelections; }
  set selections(selections) {
    this.setSelections(selections);
    this.bridge.emit('editor.selections', { uri: this.document.uri.toString(), selections });
  }
  get visibleRanges() {
    return [new Range(new Position(0, 0), this.document.lineAt(this.document.lineCount - 1).range.end)];
  }
  async edit(callback) {
    const edits = [];
    const builder = {
      replace: (range, text) => edits.push(TextEdit.replace(range.start ? range : new Range(range, range), text)),
      insert: (position, text) => edits.push(TextEdit.insert(position, text)),
      delete: range => edits.push(TextEdit.delete(range)),
      setEndOfLine: eol => edits.push(TextEdit.setEndOfLine(eol)),
    };
    callback(builder);
    return this.bridge.request('editor.apply', {
      changes: [{ uri: this.document.uri.toString(), version: this.document.version, edits }],
    });
  }
  revealRange(range) { this.bridge.emit('editor.reveal', { uri: this.document.uri.toString(), range }); }
  insertSnippet(snippet, location = this.selections) {
    const locations = Array.isArray(location) ? location : [location];
    return this.edit(builder => locations.forEach(range => builder.replace(range, snippetText(snippet.value))));
  }
}

class Location {
  constructor(uri, range) { Object.assign(this, { uri, range: range.start ? range : new Range(range, range) }); }
}
class Diagnostic {
  constructor(range, message, severity = 0) { Object.assign(this, { range, message, severity }); }
}
class DiagnosticRelatedInformation {
  constructor(location, message) { Object.assign(this, { location, message }); }
}
class CompletionItem {
  constructor(label, kind) { Object.assign(this, { label, kind }); }
}
class CompletionList {
  constructor(items = [], isIncomplete = false) { Object.assign(this, { items, isIncomplete }); }
}
class Hover {
  constructor(contents, range) { this.contents = Array.isArray(contents) ? contents : [contents]; this.range = range; }
}
class MarkdownString {
  constructor(value = '', supportThemeIcons = false) { Object.assign(this, { value, supportThemeIcons }); }
  appendText(value) { this.value += value.replace(/[\\`*_{}[\]()#+.!]/g, '\\$&'); return this; }
  appendMarkdown(value) { this.value += value; return this; }
  appendCodeblock(value, language = '') { this.value += '\n```' + language + '\n' + value + '\n```\n'; return this; }
}
class SnippetString {
  constructor(value = '') { this.value = value; this.index = 1; }
  appendText(value) { this.value += value.replace(/[\\$}]/g, '\\$&'); return this; }
  appendTabstop(index = this.index++) { this.value += '$' + index; return this; }
  appendPlaceholder(value, index = this.index++) {
    this.value += '${' + index + ':' + (typeof value === 'function' ? nestedSnippet(value) : value.replace(/[\\$}]/g, '\\$&')) + '}';
    return this;
  }
}
function nestedSnippet(callback) { const result = new SnippetString(); callback(result); return result.value; }
function snippetText(text) {
  return text.replace(/\\([\\$}])|\$\{\d+:([^}]*)\}|\$\{\d+\}|\$\d+/g,
    (_, escaped, placeholder) => escaped ?? placeholder ?? '');
}

class ThemeColor { constructor(id) { this.id = id; } }
class ThemeIcon { constructor(id, color) { Object.assign(this, { id, color }); } }
class TreeItem {
  constructor(labelOrUri, collapsibleState = 0) {
    this.collapsibleState = collapsibleState;
    if (labelOrUri instanceof Uri) this.resourceUri = labelOrUri;
    else this.label = labelOrUri;
  }
}
class CancellationTokenSource {
  constructor() {
    const event = new EventEmitter();
    this.token = { isCancellationRequested: false, onCancellationRequested: event.event };
    this.cancel = () => { if (!this.token.isCancellationRequested) { this.token.isCancellationRequested = true; event.fire(); } };
    this.dispose = () => event.dispose();
  }
}
const token = { isCancellationRequested: false, onCancellationRequested: () => new Disposable(() => {}) };

function enumOf(...names) {
  return Object.freeze(Object.fromEntries(names.flatMap((name, index) => [[name, index], [index, name]])));
}
function label(value) { return typeof value === 'string' ? value : value?.label; }

function createApi(host, extension) {
  const { bridge } = host;
  const subscriptions = extension.context.subscriptions;
  function owned(dispose) { const item = new Disposable(dispose); subscriptions.push(item); return item; }
  function statusBar(idOrAlignment, alignmentOrPriority, priority) {
    const id = typeof idOrAlignment === 'string' ? idOrAlignment : String(++host.counter);
    const key = extension.id + ':' + id;
    const alignment = typeof idOrAlignment === 'number' ? idOrAlignment : alignmentOrPriority;
    const order = typeof idOrAlignment === 'number' ? alignmentOrPriority : priority;
    let shown = false;
    const props = { id, alignment, priority: order, text: '' };
    const publish = () => bridge.emit('status.set', { key, value: shown ? props : null });
    const item = {
      show() { shown = true; publish(); },
      hide() { if (shown) { shown = false; publish(); } },
    };
    item.dispose = () => item.hide();
    subscriptions.push(item);
    return new Proxy(item, {
      get(target, key) { return key in target ? target[key] : props[key]; },
      set(_target, key, value) { props[key] = value; if (shown) publish(); return true; },
    });
  }
  function tree(view, options) {
    const provider = options.treeDataProvider;
    const key = extension.id + ':' + view;
    const nodes = new Map();
    const ids = new Map();
    let serial = 0;
    const expanded = new Set();
    const expansion = new EventEmitter();
    const collapse = new EventEmitter();
    const selection = new EventEmitter();
    const visibility = new EventEmitter();
    const data = { provider, nodes, ids, expanded, expansion, collapse, selection, visibility, current: [], visible: false };
    function refresh() { bridge.emit('tree.refresh', { key }); }
    data.list = async parent => {
      const elements = await provider.getChildren(parent == null ? undefined : nodes.get(parent)?.element) ?? [];
      const items = [];
      for (const element of elements) {
        const item = await provider.getTreeItem(element);
        const id = item.id ?? ids.get(element) ?? String(++serial);
        ids.set(element, id);
        nodes.set(id, { element, item, parent });
        items.push({ id, label: label(item.label) ?? path.basename(item.resourceUri?.path ?? ''), description: item.description, state: item.collapsibleState ?? 0, tooltip: item.tooltip });
      }
      return items;
    };
    const registration = provider.onDidChangeTreeData?.(refresh);
    host.trees.set(key, data);
    bridge.emit('tree.register', { key, id: view });
    const dispose = owned(() => {
      registration?.dispose();
      for (const event of [expansion, collapse, selection, visibility]) event.dispose();
      host.trees.delete(key);
      bridge.emit('tree.remove', { key });
    });
    return {
      get selection() { return data.current; },
      get visible() { return data.visible; },
      onDidExpandElement: expansion.event, onDidCollapseElement: collapse.event,
      onDidChangeSelection: selection.event, onDidChangeVisibility: visibility.event,
      get title() { return data.title; }, set title(value) { data.title = value; bridge.emit('tree.title', { key, value }); },
      get message() { return data.message; }, set message(value) { data.message = value; bridge.emit('tree.message', { key, value }); },
      dispose: () => dispose.dispose(),
    };
  }
  function configuration(section, scope) {
    const values = host.configuration(scope);
    const prefix = section ? section + '.' : '';
    const get = (key, fallback) => values[prefix + key] ?? fallback;
    return {
      ...Object.fromEntries(Object.entries(values).filter(([key]) => key.startsWith(prefix))
        .map(([key, value]) => [key.slice(prefix.length), value])),
      get, has: key => Object.hasOwn(values, prefix + key),
      inspect: key => ({ key: prefix + key, defaultValue: host.defaults[prefix + key], workspaceValue: host.overrides[prefix + key] }),
      update: (key, value) => host.updateConfiguration(prefix + key, value),
    };
  }
  function diagnosticCollection(name = '') {
    const key = extension.id + ':' + ++host.counter;
    const values = new Map();
    const publish = () => {
      host.diagnostics.set(key, values);
      bridge.emit('diagnostics.set', { key, entries: [...values] });
      host.events.diagnostics.fire({ uris: [...values.keys()].map(Uri.parse) });
    };
    const collection = {
      name,
      set(uri, diagnostics) {
        const entries = Array.isArray(uri) ? uri : [[uri, diagnostics]];
        for (const [target, valuesForUri] of entries) {
          if (valuesForUri) values.set(target.toString(), valuesForUri);
          else values.delete(target.toString());
        }
        publish();
      },
      delete(uri) { values.delete(uri.toString()); publish(); },
      clear() { values.clear(); publish(); },
      get(uri) { return values.get(uri.toString()); },
      has(uri) { return values.has(uri.toString()); },
      forEach(callback, thisArg) { for (const [uri, entries] of values) callback.call(thisArg, Uri.parse(uri), entries, collection); },
      *[Symbol.iterator]() { for (const [uri, entries] of values) yield [Uri.parse(uri), entries]; },
      dispose() { values.clear(); publish(); host.diagnostics.delete(key); },
    };
    subscriptions.push(collection);
    return collection;
  }
  function registerProvider(kind, selector, provider, triggers) {
    const entry = { kind, selector, provider, triggers };
    host.providers.add(entry);
    return owned(() => host.providers.delete(entry));
  }
  function input(kind, options, cancellation) {
    if (cancellation?.isCancellationRequested) return Promise.resolve(undefined);
    const key = extension.id + ':' + ++host.counter;
    const registration = cancellation?.onCancellationRequested(() => bridge.emit('prompt.cancel', { key }));
    return bridge.request('prompt.input', { kind, key, ...options }).finally(() => registration?.dispose());
  }

  function createPicker(kind) {
    const key = extension.id + ':' + ++host.counter;
    const changed = new EventEmitter(), accepted = new EventEmitter(), hidden = new EventEmitter();
    const selected = new EventEmitter(), active = new EventEmitter();
    const properties = { value: '', items: [], selectedItems: [], activeItems: [], enabled: true, busy: false };
    let open = false;
    let disposed = false;
    const serializable = () => ({
      kind, key, title: properties.title, value: properties.value, prompt: properties.prompt,
      placeHolder: properties.placeholder ?? properties.placeHolder, password: properties.password,
      canPickMany: properties.canSelectMany, disabled: properties.enabled === false,
      items: properties.items.map(item => ({ label: label(item), description: item?.description, detail: item?.detail })),
    });
    const picker = {
      onDidChangeValue: changed.event, onDidAccept: accepted.event, onDidHide: hidden.event,
      onDidChangeSelection: selected.event, onDidChangeActive: active.event,
      show() {
        if (open || disposed) return;
        open = true;
        host.prompts.set(key, (event, value) => {
          if (event === 'value') { properties.value = value; changed.fire(value); }
          else if (event === 'active' && kind === 'pick') {
            const item = properties.items[value];
            properties.activeItems = item === undefined ? [] : [item];
            active.fire(properties.activeItems);
          }
        });
        bridge.request('prompt.input', serializable()).then(result => {
          open = false;
          host.prompts.delete(key);
          if (disposed) return;
          if (result !== undefined && result !== null) {
            if (kind === 'pick') {
              const indexes = Array.isArray(result) ? result : [result];
              properties.selectedItems = indexes.map(index => properties.items[index]).filter(item => item !== undefined);
              selected.fire(properties.selectedItems);
            } else properties.value = result;
            accepted.fire();
          }
          hidden.fire();
        }, error => { open = false; host.prompts.delete(key); console.error(error); hidden.fire(); });
      },
      hide() { if (open) bridge.emit('prompt.cancel', { key }); },
      dispose() {
        picker.hide();
        disposed = true;
        for (const event of [changed, accepted, hidden, selected, active]) event.dispose();
      },
    };
    subscriptions.push(picker);
    return new Proxy(picker, {
      get(target, key) { return key in target ? target[key] : properties[key]; },
      set(_target, property, value) {
        properties[property] = value;
        if (open) bridge.emit('prompt.update', serializable());
        return true;
      },
    });
  }

  function webviewPanel(viewType, title, showOptions, options = {}, viewId) {
    const key = extension.id + ':' + ++host.counter;
    const uriOrigin = process.platform === 'win32' ? 'http://vela-resource.localhost' : 'vela-resource://localhost';
    const received = new EventEmitter();
    const disposed = new EventEmitter();
    const states = new EventEmitter();
    let html = '';
    let opened = false;
    let closed = false;
    let visible = true;
    let codexReady = false;
    const webview = {
      get html() { return html; },
      set html(value) {
        html = String(value);
        if (closed) throw new Error('Webview panel has been disposed');
        codexReady = false;
        if (opened) bridge.emit('webview.update', { key, method: 'html', html });
        else {
          opened = true;
          const roots = (webview.options.localResourceRoots ?? [extension.context.extensionUri, ...(host.folder ? [host.folder.uri] : [])])
            .filter(uri => uri.scheme === 'file').map(uri => uri.fsPath);
          bridge.request('webview.open', { key, viewId, title, html, roots, enableScripts: webview.options.enableScripts === true })
            .catch(error => { bridge.emit('notice', { level: 'error', message: String(error) }); close(); });
        }
      },
      options, cspSource: uriOrigin,
      onDidReceiveMessage: received.event,
      asWebviewUri(uri) {
        if (uri.scheme !== 'file') return uri;
        return Uri.parse(uriOrigin + '/file/' + Buffer.from(uri.toString()).toString('hex'));
      },
      postMessage: message => closed || !opened ? Promise.resolve(false) : bridge.request('webview.message', { key, message: encodeWebviewMessage(message) }),
    };
    function close() {
      if (closed) return;
      closed = true;
      host.webviews.delete(key);
      disposed.fire();
      received.dispose();
      states.dispose();
      disposed.dispose();
    }
    const panel = {
      webview, viewType, options,
      get viewColumn() { return typeof showOptions === 'number' ? showOptions : showOptions?.viewColumn ?? 1; },
      get active() { return opened && !closed; },
      get visible() { return (viewId ? visible : opened) && !closed; },
      get title() { return title; },
      set title(value) {
        title = value;
        if (viewId) bridge.emit('view.title', { id: viewId, title: value });
        else bridge.emit('webview.update', { key, method: 'title', title: value });
      },
      setVisible(value) {
        if (closed || visible === value) return;
        visible = value;
        states.fire();
      },
      onDidChangeVisibility: states.event,
      onDidDispose: disposed.event,
      onDidChangeViewState: states.event,
      reveal() {
        if (viewId && !closed) {
          bridge.emit('view.show', { id: viewId });
        } else if (!closed && opened) {
          bridge.emit('webview.update', { key, method: 'reveal' });
          states.fire({ webviewPanel: panel });
        }
      },
      dispose() { if (!closed && opened) bridge.emit('webview.update', { key, method: 'dispose' }); close(); },
    };
    host.webviews.set(key, {
      close,
      receive(message) {
        if (extension.id === 'openai.chatgpt' && !codexReady) {
          if (message?.type === 'ready') codexReady = true;
          if (message?.type === 'vscode-capn-rpc-connect') {
            // Codex needs a host snapshot before its renderer can finish mounting and send ready.
            codexReady = true;
            received.fire({ type: 'ready' });
          }
        }
        received.fire(message);
      },
    });
    subscriptions.push(panel);
    return panel;
  }

  function registerWebviewViewProvider(id, provider) {
    if (host.webviewProviders.has(id)) throw new Error('A provider is already registered for ' + id);
    let panel;
    let resolving;
    let visible = false;
    const registration = {
      setVisible(value) {
        visible = value;
        panel?.setVisible(value);
      },
      async open() {
        visible = true;
        if (resolving) return resolving;
        if (panel) return panel.setVisible(true);
        panel = webviewPanel(id, id, undefined, {}, id);
        const publicView = {
          viewType: id,
          webview: panel.webview,
          get visible() { return panel.visible; },
          get title() { return panel.title; },
          set title(value) { panel.title = value; },
          onDidChangeVisibility: panel.onDidChangeVisibility,
          onDidDispose: panel.onDidDispose,
          show: () => panel.reveal(),
        };
        const cancellation = new CancellationTokenSource();
        resolving = Promise.resolve().then(() =>
          provider.resolveWebviewView(publicView, { state: undefined }, cancellation.token)
        );
        try {
          await resolving;
          panel.setVisible(visible);
        } catch (error) {
          panel.dispose();
          panel = undefined;
          throw error;
        } finally {
          resolving = undefined;
          cancellation.dispose();
        }
      },
    };
    host.webviewProviders.set(id, registration);
    const disposable = new Disposable(() => {
      host.webviewProviders.delete(id);
      panel?.dispose();
    });
    subscriptions.push(disposable);
    return disposable;
  }

  function registerCustomEditorProvider(viewType, provider) {
    if (host.customEditors.has(viewType)) throw new Error('A provider is already registered for ' + viewType);
    host.customEditors.set(viewType, async (uri, options) => {
      const source = new CancellationTokenSource();
      const panel = webviewPanel(viewType, path.basename(uri.path), options);
      try {
        if (provider.openCustomDocument) {
          const document = await provider.openCustomDocument(uri, {}, source.token);
          panel.onDidDispose(() => document.dispose?.());
          await provider.resolveCustomEditor(document, panel, source.token);
        } else {
          await provider.resolveCustomTextEditor(await host.openDocument(uri).then(editor => editor.document), panel, source.token);
        }
      } catch (error) {
        panel.dispose();
        throw error;
      } finally {
        source.dispose();
      }
    });
    return owned(() => host.customEditors.delete(viewType));
  }

  function createOutputChannel(name, options) {
    const output = text => bridge.emit('output.append', { name, text });
    const clear = () => bridge.emit('output.clear', { name });
    const appendLine = text => output(String(text) + '\n');
    const channel = { name, append: output, appendLine, clear,
      replace: text => { clear(); output(text); },
      show: () => bridge.emit('output.show', { name }),
      hide: () => bridge.emit('output.hide', { name }),
      dispose: () => bridge.emit('output.remove', { name }) };
    if (!options?.log) return channel;
    const log = (level, label) => (message, ...args) => {
      if (level >= LogLevel.Info) appendLine(`[${label}] ${[message, ...args].map(String).join(' ')}`);
    };
    return Object.assign(channel, {
      logLevel: LogLevel.Info, onDidChangeLogLevel: host.events.logLevel.event,
      trace: log(LogLevel.Trace, 'trace'), debug: log(LogLevel.Debug, 'debug'),
      info: log(LogLevel.Info, 'info'), warn: log(LogLevel.Warning, 'warn'),
      error: log(LogLevel.Error, 'error'),
    });
  }

  const events = host.events;
  return {
    version: '1.95.0',
    LogLevel, TabInputText, TabInputCustom,
    Disposable, EventEmitter, Uri, Position, Range, Selection, Location, TextEdit, WorkspaceEdit,
    CompletionItem, CompletionList, Hover, Diagnostic, DiagnosticRelatedInformation,
    MarkdownString, SnippetString, ThemeColor, ThemeIcon, TreeItem, CancellationTokenSource,
    EndOfLine: { LF: 1, CRLF: 2 },
    TextDocumentChangeReason: { Undo: 1, Redo: 2 },
    TextEditorSelectionChangeKind: { Keyboard: 1, Mouse: 2, Command: 3 },
    ExtensionMode: { Production: 1, Development: 2, Test: 3 },
    UIKind: { Desktop: 1, Web: 2 },
    FileType: { Unknown: 0, File: 1, Directory: 2, SymbolicLink: 64 },
    DiagnosticSeverity: enumOf('Error', 'Warning', 'Information', 'Hint'),
    DiagnosticTag: { Unnecessary: 1, Deprecated: 2 },
    CompletionItemKind: enumOf('Text', 'Method', 'Function', 'Constructor', 'Field', 'Variable', 'Class', 'Interface',
      'Module', 'Property', 'Unit', 'Value', 'Enum', 'Keyword', 'Snippet', 'Color', 'File', 'Reference',
      'Folder', 'EnumMember', 'Constant', 'Struct', 'Event', 'Operator', 'TypeParameter'),
    CompletionTriggerKind: enumOf('Invoke', 'TriggerCharacter', 'TriggerForIncompleteCompletions'),
    StatusBarAlignment: { Left: 1, Right: 2 },
    TreeItemCollapsibleState: enumOf('None', 'Collapsed', 'Expanded'),
    ViewColumn: { Active: -1, Beside: -2, One: 1, Two: 2, Three: 3 },
    ConfigurationTarget: { Global: 1, Workspace: 2, WorkspaceFolder: 3 },
    commands: {
      registerCommand(id, callback, thisArg) {
        if (host.commands.has(id)) throw new Error('Command already registered: ' + id);
        host.commands.set(id, { invoke: (...args) => callback.apply(thisArg, args), owner: extension.id });
        bridge.emit('command.register', { id });
        return owned(() => { host.commands.delete(id); bridge.emit('command.remove', { id }); });
      },
      registerTextEditorCommand(id, callback, thisArg) {
        return this.registerCommand(id, (...args) => host.active?.edit(builder => callback.call(thisArg, host.active, builder, ...args)));
      },
      executeCommand: (id, ...args) => host.execute(id, args),
      getCommands: async filterInternal => [...new Set([...host.commands.keys(), ...host.commandContributions.keys()])]
        .filter(id => !filterInternal || !id.startsWith('_')),
    },
    workspace: {
      get workspaceFolders() { return host.folder ? [host.folder] : undefined; },
      get rootPath() { return host.folder?.uri.fsPath; },
      get name() { return host.folder?.name; },
      get textDocuments() { return [...host.documents.values()].map(editor => editor.document); },
      get isTrusted() { return true; },
      getWorkspaceFolder(uri) {
        if (uri.scheme !== 'file' || !host.folder) return undefined;
        const relative = path.relative(host.folder.uri.fsPath, uri.fsPath);
        return !path.isAbsolute(relative) && relative !== '..' && !relative.startsWith('..' + path.sep) ? host.folder : undefined;
      },
      asRelativePath(uri, includeWorkspaceFolder = false) {
        const file = typeof uri === 'string' ? uri : uri.fsPath;
        const folder = this.getWorkspaceFolder(typeof uri === 'string' ? Uri.file(file) : uri);
        return folder ? path.join(includeWorkspaceFolder ? folder.name : '', path.relative(folder.uri.fsPath, file)) : file;
      },
      fs: {
        readFile: async uri => new Uint8Array(await fs.readFile(uri.fsPath)),
        writeFile: (uri, bytes) => fs.writeFile(uri.fsPath, bytes),
        readDirectory: async uri => (await fs.readdir(uri.fsPath, { withFileTypes: true })).map(entry =>
          [entry.name, entry.isSymbolicLink() ? 64 : entry.isDirectory() ? 2 : 1]),
        stat: async uri => {
          const value = await fs.lstat(uri.fsPath);
          return { type: value.isSymbolicLink() ? 64 : value.isDirectory() ? 2 : 1, ctime: value.ctimeMs, mtime: value.mtimeMs, size: value.size };
        },
        createDirectory: uri => fs.mkdir(uri.fsPath, { recursive: true }),
        delete: (uri, options) => fs.rm(uri.fsPath, { recursive: options?.recursive }),
        rename: async (a, b, options) => {
          if (!options?.overwrite && await fs.stat(b.fsPath).then(() => true, () => false)) throw new Error('Target exists');
          return fs.rename(a.fsPath, b.fsPath);
        },
      },
      getConfiguration: configuration,
      onDidOpenTextDocument: events.open.event, onDidCloseTextDocument: events.close.event,
      onDidChangeTextDocument: events.change.event, onDidSaveTextDocument: events.save.event,
      onDidChangeConfiguration: events.configuration.event, onDidChangeWorkspaceFolders: events.folders.event,
      openTextDocument: async target => {
        const uri = typeof target === 'string' ? Uri.file(target) : target;
        if (uri?.scheme !== 'file') throw new Error('Only file-backed openTextDocument is supported');
        return (await host.openDocument(uri)).document;
      },
      applyEdit: edit => bridge.request('editor.apply', {
        changes: edit.entries().map(([uri, edits]) => ({
          uri: uri.toString(), version: host.documents.get(uri.toString())?.document.version, edits,
        })),
      }),
    },
    window: {
      get state() { return host.windowState; },
      onDidChangeWindowState: events.windowState.event,
      onDidChangeTerminalShellIntegration: events.terminalShellIntegration.event,
      registerUriHandler(handler) {
        if (host.uriHandlers.has(extension.id)) throw new Error('An extension URI handler is already registered');
        host.uriHandlers.set(extension.id, handler);
        return owned(() => host.uriHandlers.delete(extension.id));
      },
      registerCustomEditorProvider,
      tabGroups: host.tabGroups,
      get activeTextEditor() { return host.active; },
      get visibleTextEditors() { return host.active ? [host.active] : []; },
      onDidChangeActiveTextEditor: events.active.event,
      onDidChangeTextEditorSelection: events.selection.event,
      showTextDocument: async target => {
        const uri = target instanceof TextDocument ? target.uri : target;
        const data = await bridge.request('editor.open', { uri: uri.toString() });
        return host.syncDocument(data);
      },
      showInformationMessage: (message, ...items) => host.message('info', message, items),
      showWarningMessage: (message, ...items) => host.message('warning', message, items),
      showErrorMessage: (message, ...items) => host.message('error', message, items),
      createQuickPick: () => createPicker('pick'),
      createInputBox: () => createPicker('input'),
      showQuickPick: async (items, options = {}, cancellation) => {
        items = await items;
        const response = await input('pick', { items: items.map(item => ({ label: label(item), description: item?.description, detail: item?.detail })), ...options }, cancellation);
        return Array.isArray(response) ? response.map(index => items[index]) : items[response];
      },
      showInputBox: async (options = {}, cancellation) => {
        const { validateInput, ...serializable } = options;
        let value = await input('input', serializable, cancellation);
        while (value != null && validateInput) {
          const error = await validateInput(value);
          if (!error || (typeof error === 'object' && error.severity !== 3)) break;
          value = await input('input', { ...serializable, value, prompt: typeof error === 'string' ? error : error.message }, cancellation);
        }
        return value ?? undefined;
      },
      createStatusBarItem: statusBar,
      setStatusBarMessage(text, duration) {
        const item = statusBar();
        item.text = text;
        item.show();
        if (typeof duration === 'number') setTimeout(() => item.dispose(), duration).unref();
        else if (duration) Promise.resolve(duration).finally(() => item.dispose()).catch(() => {});
        return item;
      },
      createTreeView: tree,
      createWebviewPanel: webviewPanel,
      registerWebviewViewProvider,
      registerTreeDataProvider(name, provider) { return tree(name, { treeDataProvider: provider }); },
      createOutputChannel,

    },
    languages: {
      registerCodeLensProvider: (selector, provider) => registerProvider("codeLens", selector, provider),
      createDiagnosticCollection: diagnosticCollection,
      onDidChangeDiagnostics: events.diagnostics.event,
      getDiagnostics: uri => host.getDiagnostics(uri),
      match: (selector, document) => matchSelector(selector, document),
      registerCompletionItemProvider: (selector, provider, ...triggers) => registerProvider('completion', selector, provider, triggers),
      registerHoverProvider: (selector, provider) => registerProvider('hover', selector, provider),
      registerDefinitionProvider: (selector, provider) => registerProvider('definition', selector, provider),
      registerDocumentFormattingEditProvider: (selector, provider) => registerProvider('format', selector, provider),
      registerCodeActionsProvider: (selector, provider) => registerProvider('actions', selector, provider),
    },
    extensions: {
      get all() { return [...host.extensions.values()].map(item => item.public); },
      getExtension: id => host.extensions.get(id.toLowerCase())?.public,
    },
    env: {
      appName: 'VSCHARM', appHost: 'desktop', language: 'en', uriScheme: 'vela', uiKind: 1,
      isTelemetryEnabled: false,
      async openExternal(uri) {
        if (uri.scheme === 'vela') return host.handleUri(uri);
        if (!['http', 'https'].includes(uri.scheme)) return false;
        return bridge.request('external.open', { url: uri.toString() });
      },
      clipboard: {
        readText: () => bridge.request('clipboard.read', {}),
        writeText: text => bridge.request('clipboard.write', { text }),
      },
    },
  };
}

function matchSelector(selector, document) {
  if (Array.isArray(selector)) return Math.max(0, ...selector.map(item => matchSelector(item, document)));
  if (typeof selector === 'string') return selector === '*' ? 5 : selector === document.languageId ? 10 : 0;
  if (!selector) return 0;
  if (selector.language && selector.language !== '*' && selector.language !== document.languageId) return 0;
  if (selector.scheme && selector.scheme !== '*' && selector.scheme !== document.uri.scheme) return 0;
  if (selector.pattern) {
    const pattern = typeof selector.pattern === 'string' ? selector.pattern : selector.pattern.pattern;
    const base = selector.pattern.baseUri?.fsPath ?? selector.pattern.base;
    const file = (base ? path.relative(base, document.uri.fsPath) : document.uri.path).replaceAll('\\', '/');
    if (!path.posix.matchesGlob(file, pattern) && !path.posix.matchesGlob(file.replace(/^\//, ''), pattern)) return 0;
  }
  return selector.language === '*' || selector.scheme === '*' ? 5 : 10;
}

module.exports = { TabInputText, decodeWebviewMessage, createApi, EventEmitter, Uri, Position, Range, Selection, TextDocument, TextEditor, matchSelector, token, snippetText };

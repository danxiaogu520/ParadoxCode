import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { runInNewContext } from 'node:vm';

const extension = join(dirname(fileURLToPath(import.meta.url)), '..');
const realRequire = createRequire(import.meta.url);
let now = 0;
let discoveries = 0;
let fontDiscoveries = 0;
let fontLoads = 0;
const localFonts = [' Test Latin ', '测试中文', '</style><script>', 'x";color:red', 12, ''];
const expectedFamily = '"Test Latin", "测试中文", var(--vscode-font-family, sans-serif)';
const settings = { 'preview.fontFamilies': localFonts };
const document = {
    uri: { fsPath: '/mod/missions/tree.txt', toString: () => 'file:///mod/missions/tree.txt' },
    version: 1, getText: () => 'tree = { slot = 1 }',
};
const messages = [];
class TokenSource {
    constructor() { this.token = { isCancellationRequested: false }; }
    cancel() { this.token.isCancellationRequested = true; }
    dispose() {}
}
const vscode = {
    CancellationTokenSource: TokenSource,
    workspace: {
        getConfiguration: () => ({ get: (key, fallback) => settings[key] ?? fallback }),
        workspaceFolders: [{ uri: { fsPath: '/mod' } }], textDocuments: [document],
        getWorkspaceFolder: () => ({ uri: { fsPath: '/mod' } }),
    },
    window: { activeTextEditor: { document } }, l10n: { t: value => value },
};
class Store {
    async spriteUrls() { return {}; }
    async flagUrls(tags) { return tags.has('FRA') ? new Map([['FRA', flagUrl]]) : new Map(); }
    async loadFonts() { fontLoads++; return {}; }
}
const flagUrl = 'data:image/png;base64,flag';
const module = { exports: {} };
const imports = id => {
    if (id === 'vscode') return vscode;
    if (id === '../assets') return {
        FRAME_SPRITE: 'frame', GameAssetStore: Store,
        findGameDirectory: () => { discoveries++; return '/game'; },
        findChineseFontMod: () => { fontDiscoveries++; return '/font'; },
    };
    if (id === '../localisation/transparent') return { realUriOf: doc => doc.uri };
    if (id === '../assets/workspace') return workspaceModule;
    if (id === '../workspaceModel') return realRequire(join(extension, 'out/workspaceModel.js'));
    if (id === '../preview/fonts' || id === './fonts') return realRequire(join(extension, 'out/preview/fonts.js'));
    if (id === '../hover/cards') return realRequire(join(extension, 'out/hover/cards.js'));
    if (id === '../i18n' || id === 'vscode-languageclient/node') return {};
    return realRequire(id);
};
const workspaceModule = {};
runInNewContext(readFileSync(join(extension, 'out/assets/workspace.js'), 'utf8'),
    { Date: { now: () => now }, require: imports, exports: workspaceModule });
runInNewContext(`(function(require, module, exports) { ${readFileSync(join(extension, 'out/preview/panel.js'), 'utf8')}\n})`,
    { Date: { now: () => now } })(imports, module, module.exports);
const panelClass = module.exports.MissionPreviewPanel;
const initialStore = workspaceModule.workspaceAssets();
for (let i = 0; i < 100; i++) assert.equal(workspaceModule.workspaceAssets(), initialStore);
assert.equal(discoveries, 1);
assert.equal(fontDiscoveries, 0, 'local fonts skip Workshop discovery');
settings['preview.gameFonts'] = true;
workspaceModule.workspaceAssets();
assert.equal(fontDiscoveries, 1, 'bitmap fonts opt in to Workshop discovery');
settings['preview.chineseFontMod'] = '/new-font';
workspaceModule.workspaceAssets();
assert.equal(discoveries, 3, 'settings immediately invalidate discovery');
now = 30_000;
workspaceModule.workspaceAssets();
assert.equal(discoveries, 4, 'new installations are discovered periodically');
delete settings['preview.gameFonts'];

panelClass.panel = { webview: { postMessage: message => messages.push(message) } };
const pending = [];
const client = { sendRequest: (_method, _params, token) => new Promise((resolve, reject) => pending.push({ resolve, reject, token })) };
const first = panelClass.refresh(client);
const second = panelClass.refresh(client);
assert.equal(pending[0].token.isCancellationRequested, true);
pending[0].reject(new Error('obsolete response'));
await first;
assert.equal(messages.some(message => message.type === 'error'), false, 'cancelled failures cannot replace a newer preview');
const payload = { documentUri: document.uri.toString(), documentVersion: 1, nodes: [], arrows: [], groups: [], external: [], diagnostics: [] };
pending[1].resolve(payload);
await second;
await new Promise(resolve => setImmediate(resolve));
const localOptions = messages.find(message => message.type === 'options');
assert.equal(localOptions.gameFonts, false);
assert.equal(localOptions.fontFamily, expectedFamily);
assert.equal(fontLoads, 0, 'default mission preview skips atlas loading');
assert.equal(messages.filter(message => message.type === 'preview').length, 1);
const third = panelClass.refresh(client);
document.version++;
pending[2].resolve(payload);
await third;
assert.equal(messages.filter(message => message.type === 'preview').length, 1, 'edited documents reject stale previews');
console.log('mission preview discovery and cancellation checks passed');

export function createRenderer(script, imageSizes = {}) {
    let measures = 0;
    const painted = [];
    const images = [];
    const posted = [];
    const handlers = new Map();
    const frames = [];
    const canvasContext = new Proxy({
        measureText: text => { measures++; return { width: text.length * 7 }; },
        fillText: (text, x, y) => painted.push([text, x, y, canvasContext.font, canvasContext.textAlign]),
        drawImage: (...args) => images.push(args),
    }, { get: (target, name) => target[name] ?? (() => {}) });
    class Element {
        constructor() {
            this.dataset = {}; this.style = {}; this.value = ''; this.children = []; this.events = new Map();
            this.clientWidth = 1600; this.clientHeight = 1600;
            this.classList = { add() {}, remove() {}, toggle() {} };
        }
        addEventListener(name, fn) { this.events.set(name, fn); }
        setAttribute() {}
        append(...children) { this.children.push(...children); }
        appendChild(child) { this.append(child); }
        replaceChildren(...children) { this.children = children; }
        getContext() { return canvasContext; }
        getBoundingClientRect() { return { left: 0, top: 0 }; }
        querySelectorAll() { return []; }
    }
    const elements = new Map();
    const doc = {
        body: {}, documentElement: {}, querySelectorAll: () => [],
        fonts: { addEventListener: (name, callback) => handlers.set(name, callback) },
        getElementById: id => {
            if (!elements.has(id)) elements.set(id, new Element());
            return elements.get(id);
        },
        createElement: () => new Element(), createDocumentFragment: () => new Element(),
    };
    const window = {
        devicePixelRatio: 1, LocFormat: realRequire(join(extension, 'media/format.js')),
        requestAnimationFrame: callback => frames.push(callback),
        addEventListener: (name, callback) => handlers.set(name, callback),
    };
    const resources = ['assets.js', 'arrows.js', 'controls.js'].map(file =>
        readFileSync(join(extension, 'media', file), 'utf8'));
    runInNewContext([...resources, script].join('\n'), { window, document: doc,
        acquireVsCodeApi: () => ({ postMessage: message => posted.push(message), getState: () => ({}), setState() {} }),
        getComputedStyle: element => ({
            fontFamily: element.style?.fontFamily?.replace('var(--vscode-font-family, sans-serif)', 'sans-serif') || 'sans-serif',
            color: '#ffffff', getPropertyValue: () => '',
        }),
        Image: class {
            complete = true;
            get width() { return imageSizes[this.src]?.[0] ?? 32; }
            get height() { return imageSizes[this.src]?.[1] ?? 32; }
            get naturalWidth() { return this.width; }
            get naturalHeight() { return this.height; }
        },
    });
    const flush = () => { while (frames.length) frames.shift()(); };
    flush();
    return {
        click: id => { elements.get(id).events.get('click')({}); flush(); },
        clickAt(clientX, clientY) {
            elements.get('tree').events.get('mousedown')({ clientX, clientY });
            handlers.get('mouseup')();
        },
        message: data => { handlers.get('message')({ data }); flush(); },
        resize(width, height) {
            const tree = elements.get('tree');
            tree.clientWidth = width ?? tree.clientWidth;
            tree.clientHeight = height ?? tree.clientHeight;
            handlers.get('resize')();
            flush();
        },
        fontsLoaded: () => { handlers.get('loadingdone')(); flush(); },
        painted, images, posted, get measures() { return measures; },
    };
}

const view = createRenderer(readFileSync(join(extension, 'media/renderer.js'), 'utf8'));
const nodes = Array.from({ length: 80 }, (_, index) => ({
    tree: 0, mission: index, id: `mission_${index}`, x: index % 10 * 132, y: Math.floor(index / 10) * 152,
    title: { language: 'english', value: `§YMission ${index}§! long title` },
}));
view.message({ type: 'preview', payload: { ...payload, nodes } });
const firstMeasurements = view.measures;
assert.ok(firstMeasurements > 0);
const firstPaint = JSON.stringify(view.painted);
view.painted.length = 0;
view.message({ type: 'options', gameFonts: false });
assert.ok(view.measures - firstMeasurements < firstMeasurements / 5,
    'unchanged frames only measure drawn text runs, reusing wrapping and centering');
assert.equal(JSON.stringify(view.painted), firstPaint, 'cached layouts preserve the drawn text and positions');
const beforeResize = view.measures;
view.resize();
assert.ok(view.measures - beforeResize >= firstMeasurements, 'theme/viewport changes invalidate title layouts');
const beforeFontChange = view.measures;
view.painted.length = 0;
view.message(localOptions);
assert.ok(view.measures - beforeFontChange >= firstMeasurements, 'changing the font reflows titles');
assert.ok(view.painted.some(([text, , , font]) => text.startsWith('Mission') && font.endsWith('"Test Latin", "测试中文", sans-serif')));
const beforeLoad = view.measures;
view.fontsLoaded();
assert.ok(view.measures - beforeLoad >= firstMeasurements, 'loaded web fonts replace cached fallback widths');
console.log('mission preview title layout checks passed');

// The game frame has two separate ribbons. A short title belongs on the
// upper one, level with the first line of its two-line neighbor.
{
    const tree = createRenderer(readFileSync(join(extension, 'media/renderer.js'), 'utf8'),
        { frame: [103, 123], icon: [59, 63] });
    const groups = ['left', 'right'].map((label, tree) => ({ label, tree, x: 16 + 104 * tree, y: 26 }));
    const pair = groups.map(({ tree, x }) => ({
        ...nodes[tree], tree, x, y: 56, icon: 'mission_icon',
        title: { value: tree ? '在那黄沙与狂\\n风之中' : '往日之影' },
    }));
    tree.message({ type: 'assets', textures: { GFX_mission_icons_frame: 'frame', mission_icon: 'icon' } });
    tree.message({ type: 'preview', payload: { ...payload, groups, nodes: pair } });
    function checkAlignment(center, zoom) {
        const near = (a, b) => assert.ok(Math.abs(a - b) < 0.001, String(a) + ' != ' + b);
        const left = center - 52 * zoom;
        const right = center + 52 * zoom;
        const line = label => tree.painted.find(([text]) => text === label);
        const textCenter = label => line(label)[1] + label.length * 7 / 2;
        near(line('left')[1], left);
        near(line('right')[1], right);
        assert.equal(line('left')[4], 'center');
        near(textCenter('往日之影'), left);
        near(textCenter('在那黄沙与狂'), right);
        near(textCenter('风之中'), right);
        near(line('往日之影')[2], line('在那黄沙与狂')[2]);
        near(line('风之中')[2] - line('往日之影')[2], 18 * zoom);
        assert.equal(tree.images.length, 4);
        tree.images.forEach(([, x, , w], index) => near(x + w / 2, index < 2 ? left : right));
        near(line('往日之影')[2] - tree.images[1][2], (84 + 13) * zoom);
        tree.clickAt(left + 28, line('left')[2]);
        assert.equal(tree.posted.at(-1).type, 'openGroup');
        const count = tree.posted.length;
        tree.clickAt(left + 32, line('left')[2]);
        assert.equal(tree.posted.length, count, 'the label hit box stops at the painted edge');
        tree.painted.length = tree.images.length = 0;
    }
    checkAlignment(800, 1.5);
    tree.resize(304, 420);
    checkAlignment(152, 1);
    tree.click('zoom-in');
    checkAlignment(152, 1.15);
    tree.resize(600, 420);
    checkAlignment(300, 1.15);
    tree.click('fit');
    checkAlignment(300, 1.5);
    console.log('mission preview column and ribbon alignment checks passed');
}

const focusPayload = { ...payload, nodes: [{ ...nodes[0], x: 3000, title: { value: 'Zed' } }],
    groups: [{ tree: 0, label: 'branch', x: 0, y: 0 }] };
view.message({ type: 'preview', payload: focusPayload });
view.painted.length = 0;
view.click('series-none');
assert.ok(!view.painted.some(([text]) => text === 'Zed'));
view.message({ type: 'preview', payload: focusPayload, focusMission: 0 });
assert.ok(view.painted.some(([text, x, y]) => text === 'Zed' && Math.abs(x - 800) < 100 && Math.abs(y - 800) < 100),
    'locating a node reveals its hidden series and centers it on the canvas');

const formatted = { ...focusPayload, nodes: [{ ...nodes[0], title: { value: 'First\\n@FRA' } }] };
const formattedView = createRenderer(readFileSync(join(extension, 'media/renderer.js'), 'utf8'));
formattedView.message({ type: 'preview', payload: formatted });
assert.ok(formattedView.painted.find(([text]) => text === 'First')[2] <
    formattedView.painted.find(([text]) => text === '@FRA')[2], 'escaped newline puts the tag on the next line');
formattedView.painted.length = 0;
formattedView.message({ type: 'assets', textures: { '@FRA': flagUrl } });
assert.ok(formattedView.images.some(([image, _x, _y, width, height]) => image.src === flagUrl && width === height && height > 0));
assert.ok(formattedView.painted.every(([text]) => text !== '@FRA'));
formattedView.painted.length = 0;
formattedView.message({ type: 'options', showTextures: false });
assert.ok(formattedView.painted.some(([text]) => text === '@FRA'), 'texture visibility restores the text fallback');
const fourth = panelClass.refresh(client);
pending[3].resolve({ ...formatted, documentVersion: document.version });
await fourth;
await new Promise(resolve => setImmediate(resolve));
assert.equal(messages.find(message => message.type === 'assets')?.textures['@FRA'], flagUrl);

const joinPath = (...parts) => parts.join('/');
const webResources = { cspSource: 'https://preview.test', asWebviewUri: path => 'https://preview.test/' + path };
// Exercise the event panel's HTML, text-only fallback, and source navigation.
{
    const htmlLocation = { uri: 'file:///mod/localisation/a.yml', range: { start: { line: 3, character: 2 }, end: { line: 3, character: 5 } } };
    const eventLocation = { ...htmlLocation, uri: 'file:///mod/events/a.txt' };
    const received = {};
    const listen = name => callback => { received[name] = callback; return { dispose() { delete received[name]; } }; };
    const panel = { visible: true, viewColumn: 2, webview: { ...webResources, html: '', onDidReceiveMessage: listen('message') },
        onDidDispose: listen('close'), onDidChangeViewState: listen('visible'), reveal() {}, dispose() { received.close(); } };
    const uri = value => ({ toString: () => value });
    let opened;
    const api = { ...vscode, Uri: { parse: uri, joinPath }, ViewColumn: { One: 1, Beside: -2 },
        Position: class { constructor(line, character) { Object.assign(this, { line, character }); } },
        Range: class { constructor(start, end) { Object.assign(this, { start, end }); } },
        workspace: { ...vscode.workspace, openTextDocument: async uri => ({ uri }), onDidChangeTextDocument: listen('edit') },
        window: { createWebviewPanel: () => panel, visibleTextEditors: [], showTextDocument(doc, options) { opened = { doc, options }; } } };
    const exports = {};
    const card = { kind: 'event', event: { id: 'a.1', titleKey: 'a.t', title: { value: '§G<Title>§!' },
        descKey: 'a.d', desc: { value: 'Description' }, conditionalDesc: eventLocation,
        sources: { 'a.t': htmlLocation, 'a.d': htmlLocation }, options: [] } };
    const store = new Store();
    store.textureFile = async () => ({ url: 'data:image/png;base64,chrome', width: 656, height: 223 });
    const imports = id => {
        if (id === 'vscode') return api;
        if (id === './fonts') return realRequire(join(extension, 'out/preview/fonts.js'));
        if (id === '../assets/workspace') return { workspaceAssets: () => store };
        if (id === '../assets') return realRequire(join(extension, 'out/assets.js'));
        if (id === '../hover/cards') return realRequire(join(extension, 'out/hover/cards.js'));
        if (id === '../localisation/transparent') return { openTextDocumentForNavigation: async uri => ({ uri }) };
        return realRequire(id);
    };
    runInNewContext(readFileSync(join(extension, 'out/preview/event.js'), 'utf8'),
        { exports, require: imports, setTimeout, clearTimeout });
    const controller = new exports.EventPreviewPanel(() => ({ sendRequest: async () => ({ version: 1, card }) }), 'ext', panel, { render: html => html, listen: panel.webview.onDidReceiveMessage });
    await controller.show({ kind: 'event', id: 'a.1', location: eventLocation });
    assert.ok(panel.webview.html.includes('font-src https://preview.test;'));
    assert.ok(panel.webview.html.includes('href="https://preview.test/ext/media/fonts/preview.css"'));
    assert.ok(panel.webview.html.includes(`body{font-family:${expectedFamily};`));
    assert.ok(!panel.webview.html.includes('</style><script>'));
    assert.ok(panel.webview.html.includes('&lt;Title&gt;'));
    assert.ok(panel.webview.html.includes('Conditional description'));
    const generation = Number(panel.webview.html.match(/generation:(\d+)/)[1]);
    await received.message({ generation, index: 1 });
    assert.equal(opened.doc.uri.toString(), htmlLocation.uri);
    assert.equal(opened.options.selection.start.line, 3);
    await received.message({ generation, index: 2 });
    assert.equal(opened.doc.uri.toString(), eventLocation.uri);

    card.cardAssets = { backgroundTop: { path: '/top' }, backgroundMiddle: { path: '/middle' } };
    card.event.desc.value = '§GFirst @FRA\\n\\nSecond @ZZZ§!\\n' + 'long text\\n'.repeat(900) + 'Last description line';
    card.event.options.push({ nameKey: 'a.opt', name: { value: 'Continue' } });
    await controller.show({ kind: 'event', id: 'a.1', location: eventLocation });
    assert.ok(panel.webview.html.includes('style="color:#2cab32">&lt;Title&gt;'));
    assert.ok(panel.webview.html.includes('style="color:#18701a">First </span><img class="loc-flag" alt="@FRA"'));
    assert.match(panel.webview.html, /\n\nSecond <\/span><span style="color:#18701a">@ZZZ/,
        'blank lines and missing flag text survive formatting');
    assert.ok(panel.webview.html.includes('repeat-y'), 'long events keep their game background');
    assert.ok(panel.webview.html.indexOf('Last description line') < panel.webview.html.indexOf('Continue'));
    controller.dispose();
    assert.equal(received.message, undefined);
}

// Exercise event preview game-font selection (vanilla vic_29s / vic_18_black / vic_18
// and Chinese zh-hans-24 / zh-hans-16) and the client bitmap canvas renderer.
{
    const eventLocation = { uri: 'file:///mod/events/f.txt', range: { start: { line: 0, character: 0 }, end: { line: 0, character: 1 } } };
    const locLocation = { ...eventLocation, uri: 'file:///mod/localisation/f.yml' };
    const panel = { visible: true, viewColumn: 2, webview: { ...webResources, html: '', onDidReceiveMessage: () => ({ dispose() {} }) },
        onDidDispose: () => ({ dispose() {} }), onDidChangeViewState: () => ({ dispose() {} }), reveal() {}, dispose() {} };
    const eventSettings = { 'preview.gameFonts': true };
    const api = { ...vscode, Uri: { joinPath, parse: value => ({ toString: () => value }) }, ViewColumn: { One: 1, Beside: -2 },
        Position: class { constructor(line, character) { Object.assign(this, { line, character }); } },
        Range: class { constructor(start, end) { Object.assign(this, { start, end }); } },
        workspace: {
            getConfiguration: () => ({ get: (key, fallback) => eventSettings[key] ?? fallback }),
            openTextDocument: async uri => ({ uri }),
            onDidChangeTextDocument: () => ({ dispose() {} }),
        },
        window: { createWebviewPanel: () => panel, visibleTextEditors: [], showTextDocument() {} } };

    function makeRaster(id, lineHeight, base, codePoints, shaded = false) {
        const width = Math.max(2, codePoints.length * 4);
        const height = 4;
        const pixels = new Uint8Array(width * height * 4);
        const chars = new Map([[32, { x: 0, y: 0, width: 0, height: 0, xOffset: 0, yOffset: 0, xAdvance: 4 }]]);
        codePoints.forEach((cp, index) => {
            const x0 = index * 4;
            for (let y = 0; y < 4; y++) {
                for (let x = 0; x < 3; x++) {
                    // White stroke on columns 0..1; optional baked black shadow on column 2.
                    const fill = shaded && x === 2 ? [0, 0, 0, 128] : [255, 255, 255, 255];
                    pixels.set(fill, (y * width + x0 + x) * 4);
                }
            }
            chars.set(cp, { x: x0, y: 0, width: 3, height: 4, xOffset: shaded ? -1 : 0, yOffset: 0, xAdvance: 8 });
        });
        return { id, lineHeight, base, chars, kernings: new Map([['65:66', -1]]), atlas: { width, height, pixels } };
    }

    const latinCodes = [...'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789!@<>'].map(c => c.codePointAt(0));
    const cjkCodes = [...'测试标题正文选项国'].map(c => c.codePointAt(0));
    const vic29s = makeRaster('english', 29, 21, latinCodes, true);
    const vic18 = makeRaster('english', 18, 13, latinCodes, false);
    const zh24 = makeRaster('chinese', 24, 19, [...latinCodes, ...cjkCodes], false);
    const zh16 = makeRaster('chinese', 16, 12, [...latinCodes, ...cjkCodes], false);
    let enableChinese = true;
    const requestedFonts = [];
    const store = new Store();
    store.textureFile = async () => ({ url: 'data:image/png;base64,chrome', width: 656, height: 223 });
    store.loadNamedFontRaster = async (name, variant) => {
        requestedFonts.push(`${name}:${variant}`);
        if (variant === 'english') return name === 'vic_29s' ? vic29s : vic18;
        if (!enableChinese) return undefined;
        return name === 'vic_29s' ? zh24 : zh16;
    };

    const card = {
        kind: 'event',
        cardAssets: { backgroundTop: { path: '/top' }, backgroundMiddle: { path: '/mid' }, optionButton: { path: '/opt' } },
        event: {
            id: 'font.1',
            titleKey: 'font.1.t', title: { language: 'english', value: '§GTitle§!' },
            descKey: 'font.1.d', desc: { language: 'english', value: 'AB @FRA\\n\\n@ZZZ' },
            sources: { 'font.1.t': locLocation, 'font.1.d': locLocation, 'font.1.a': locLocation },
            options: [{ nameKey: 'font.1.a', name: { language: 'english', value: 'Accept' } }],
        },
    };
    const exports = {};
    const imports = id => {
        if (id === 'vscode') return api;
        if (id === './fonts') return realRequire(join(extension, 'out/preview/fonts.js'));
        if (id === '../assets/workspace') return { workspaceAssets: () => store };
        if (id === '../assets') return realRequire(join(extension, 'out/assets.js'));
        if (id === '../hover/cards') return realRequire(join(extension, 'out/hover/cards.js'));
        if (id === '../localisation/transparent') return { openTextDocumentForNavigation: async uri => ({ uri }) };
        return realRequire(id);
    };
    runInNewContext(readFileSync(join(extension, 'out/preview/event.js'), 'utf8'),
        { exports, require: imports, setTimeout, clearTimeout });
    const controller = new exports.EventPreviewPanel(() => ({ sendRequest: async () => ({ version: 1, card }) }), 'ext', panel, { render: html => html, listen: panel.webview.onDidReceiveMessage });

    // 1. English event uses vic_29s (shaded) for title and vic_18 for desc/options, without decoding Chinese fonts.
    await controller.show({ kind: 'event', id: 'font.1', location: eventLocation });
    assert.deepEqual(requestedFonts, ['vic_29s:english', 'vic_18_black:english', 'vic_18:english']);
    const payloadMatch = panel.webview.html.match(/renderEventBitmapPreview\((\{[\s\S]*?\}),restoreScroll\);/);
    assert.ok(payloadMatch, 'game fonts embed the bitmap preview payload');
    const englishData = JSON.parse(payloadMatch[1]);
    assert.equal(englishData.blocks.length, 3);
    const titleFont = englishData.fonts[englishData.blocks[0].font];
    const descFont = englishData.fonts[englishData.blocks[1].font];
    const optFont = englishData.fonts[englishData.blocks[2].font];
    assert.equal(titleFont.lineHeight, 29);
    assert.equal(titleFont.shaded, true);
    assert.equal(englishData.blocks[0].defaultColor, '#ffffff');
    assert.equal(descFont.lineHeight, 18);
    assert.equal(descFont.shaded, false);
    assert.equal(englishData.blocks[1].defaultColor, '#000000');
    assert.equal(optFont, descFont, 'desc and option share the deduplicated vic_18 subset payload');
    assert.equal(englishData.blocks[2].defaultColor, '#ffffff');
    assert.equal(englishData.flags.FRA, flagUrl);

    // 2. Chinese event uses zh-hans-24 for title and zh-hans-16 for desc/options.
    requestedFonts.length = 0;
    card.event.title = { language: 'english', value: '§G测试标题§!' };
    card.event.desc = { language: 'english', value: '测试正文 @FRA' };
    card.event.options = [{ nameKey: 'font.1.a', name: { language: 'english', value: '测试选项' } }];
    await controller.show({ kind: 'event', id: 'font.1', location: eventLocation });
    assert.ok(requestedFonts.includes('vic_29s:chinese'));
    assert.ok(requestedFonts.includes('vic_18_black:chinese'));
    assert.ok(requestedFonts.includes('vic_18:chinese'));
    const chineseData = JSON.parse(panel.webview.html.match(/renderEventBitmapPreview\((\{[\s\S]*?\}),restoreScroll\);/)[1]);
    assert.equal(chineseData.fonts[chineseData.blocks[0].font].lineHeight, 24);
    assert.equal(chineseData.fonts[chineseData.blocks[1].font].lineHeight, 16);
    assert.equal(chineseData.fonts[chineseData.blocks[2].font].lineHeight, 16);

    // 3. Chinese event without Chinese font mod falls back cleanly to HTML instead of mixing English-only fonts.
    enableChinese = false;
    await controller.show({ kind: 'event', id: 'font.1', location: eventLocation });
    assert.ok(!panel.webview.html.includes('renderEventBitmapPreview('), 'missing Chinese fonts degrade to HTML');
    assert.ok(panel.webview.html.includes('测试标题'));

    // 4. Default settings skip all bitmap loading, even with a Chinese mod installed.
    enableChinese = true;
    delete eventSettings['preview.gameFonts'];
    eventSettings['preview.fontFamilies'] = [];
    requestedFonts.length = 0;
    card.event.title = { language: 'english', value: 'Plain' };
    await controller.show({ kind: 'event', id: 'font.1', location: eventLocation });
    assert.deepEqual(requestedFonts, []);
    assert.ok(panel.webview.html.includes('body{font-family:var(--vscode-font-family, sans-serif);'));
    assert.ok(!panel.webview.html.includes('renderEventBitmapPreview('));

    // 5. Execute media/event.js directly in a mock DOM/Canvas environment:
    //    verify multiplicative shadow-preserving tinting, flags, blank lines, system fallback, and tall slicing.
    const slots = new Map();
    const drawCalls = [];
    const fillTextCalls = [];
    let multipliedPixels = null;
    class MockCanvas {
        constructor() {
            this.width = 0;
            this.height = 0;
            this.className = '';
            this.style = {};
            this._pixels = null;
        }
        getContext() {
            const self = this;
            return {
                setTransform() {},
                measureText: text => ({ width: text.length * 7 }),
                drawImage(source, sx, sy, sw, sh, dx, dy, dw, dh) {
                    if (self.width <= 16 && self.height <= 16 && source.src && source.src.startsWith('data:image/png')) {
                        // Seed the tiny offscreen glyph canvas with one white stroke pixel and one baked black shadow pixel.
                        self._pixels = new Uint8ClampedArray([255, 255, 255, 255, 0, 0, 0, 128, 255, 255, 255, 255]);
                        return;
                    }
                    drawCalls.push({ canvas: self, source, sx, sy, sw, sh, dx, dy, dw, dh });
                },
                getImageData() { return { data: self._pixels }; },
                putImageData(data) { multipliedPixels = [...data.data]; },
                fillRect() {},
                fillText(text, x, y) { fillTextCalls.push({ canvas: self, text, x, y }); },
            };
        }
    }
    const makeSlot = id => {
        const host = { children: [], replaceChildren(...kids) { this.children = kids; } };
        const classes = new Set();
        const slot = {
            classes, host,
            classList: { add: c => classes.add(c), remove: c => classes.delete(c) },
            querySelector: sel => sel === '.bm-canvas-host' ? host : null,
        };
        slots.set(id, slot);
        return slot;
    };
    for (const id of [0, 1, 2, 3]) makeSlot(id);
    const evWindow = { devicePixelRatio: 1 };
    const evDoc = {
        body: {},
        querySelector: sel => {
            const m = sel.match(/^\[data-bm="(\d+)"\]$/);
            return m ? slots.get(Number(m[1])) : null;
        },
        createElement: () => new MockCanvas(),
    };
    runInNewContext(readFileSync(join(extension, 'media/event.js'), 'utf8'), {
        window: evWindow,
        document: evDoc,
        getComputedStyle: () => ({ fontFamily: 'sans-serif', color: 'rgb(255, 255, 255)' }),
        Image: class {
            constructor() { this.complete = true; this.naturalWidth = 32; this.naturalHeight = 32; }
            set src(value) { this._src = value; this.onload?.(); }
            get src() { return this._src; }
        },
    });
    let paintedDone = false;
    const tallBlock = {
        id: 3, font: englishData.blocks[1].font, width: 512, minHeight: 0, align: 'left', valign: 'top',
        defaultColor: '#000000', padY: 0,
        segments: [{ text: 'A\n'.repeat(200) + '★', color: null }],
    };
    evWindow.EventBitmapPreview.renderEventBitmapPreview(
        { ...englishData, blocks: [...englishData.blocks, tallBlock] },
        () => { paintedDone = true; },
    );
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(paintedDone, true, 'onPainted callback fires after atlases settle');
    for (const id of [0, 1, 2, 3]) {
        assert.ok(slots.get(id).classes.has('bm-ready'), `slot ${id} upgrades to bitmap canvas`);
    }
    assert.deepEqual(
        multipliedPixels?.slice(0, 8),
        [44, 171, 50, 255, 0, 0, 0, 128],
        'shaded vic_29s §G tints white stroke to #2cab32 while preserving baked black shadow',
    );
    assert.ok(drawCalls.some(call => call.source.src === flagUrl), 'inline @FRA flag draws on bitmap canvas');
    assert.ok(slots.get(3).host.children.length >= 2, 'tall descriptions slice across multiple canvases');
    assert.ok(fillTextCalls.some(call => call.text === '★'), 'missing glyphs fall back to system fillText');
    console.log('event preview game font checks passed');
}

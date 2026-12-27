import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import onig from 'vscode-oniguruma';
import tm from 'vscode-textmate';
import { colourRuns, foreground, localisationColours } from '../out/localisationColours.js';
import format from '../media/loc-format.js';

const require = createRequire(import.meta.url);
await onig.loadWASM(readFileSync(require.resolve('vscode-oniguruma/release/onig.wasm')));
const grammar = JSON.parse(readFileSync(new URL('../syntaxes/localisation.tmLanguage.json', import.meta.url)));
const scriptGrammar = JSON.parse(readFileSync(new URL('../syntaxes/eu4.tmLanguage.json', import.meta.url)));
const registry = new tm.Registry({
  onigLib: Promise.resolve(onig),
  loadGrammar: async name => [grammar, scriptGrammar].find(g => g.scopeName === name) ?? null,
});
const script = await registry.loadGrammar(scriptGrammar.scopeName);
for (const [line, expected] of [
  ['a = one; ignore = yes', ['; ignore = yes']],
  ['! ignored', ['! ignored']],
  ['[[!PARAM] a != yes ] # tail', ['# tail']],
  ['name = "a!b;c#d" ! end', ['! end']],
]) {
  const comments = script.tokenizeLine(line, tm.INITIAL).tokens
    .filter(t => t.scopes.some(scope => scope.startsWith('comment.line.')))
    .map(t => line.slice(t.startIndex, t.endIndex));
  assert.deepEqual(comments, expected, line);
}
const language = await registry.loadGrammar(grammar.scopeName);
let state = tm.INITIAL;
function tokenize(line) {
  const result = language.tokenizeLine(line, state);
  state = result.ruleStack;
  assert.equal(state.depth, 1, 'an unfinished value must not bleed onto the next line');
  return result.tokens.map(t => [line.slice(t.startIndex, t.endIndex).trim(), t.scopes.at(-1)]);
}
function contains(tokens, spelling, type) {
  assert(tokens.some(([text, scope]) => text === spelling && scope === type + '.localisation'),
    JSON.stringify({ spelling, type, tokens }));
}

contains(tokenize('\uFEFFl_english:'), 'l_english', 'entity.name.type');
tokenize(' 123:0 "未闭合的§Y颜色和引号');
const card = ' card_1.tt:0 "§O[From.GetTarotCardId1]§!" # §Rcomment';
const tokens = tokenize(card);
contains(tokens, 'card_1.tt', 'variable.other.property');
contains(tokens, '0', 'constant.numeric');
contains(tokens, '§O', 'markup.other.attribute');
contains(tokens, '§!', 'markup.other.attribute');
contains(tokens, '[From.GetTarotCardId1]', 'variable.language.scope');
contains(tokens, '# §Rcomment', 'comment.line.number-sign');
for (const line of [' 123_name:0"test"', ' $key: "test"', ' test:"test"', ' test: unquoted']) {
  contains(tokenize(line), line.trim().split(':')[0], 'variable.other.property');
}
const escaped = tokenize(' key:0 "test\\" $a.b|Y$ [unfinished" # ]');
contains(escaped, '\\"', 'constant.character.escape');
contains(escaped, '$a.b|Y$', 'variable.parameter');
contains(escaped, '# ]', 'comment.line.number-sign');
const flags = tokenize(' card:0 "§Y@FRA§! [[Root.GetName] person@example.org"');
contains(flags, '@FRA', 'variable.other.country');
assert(!flags.some(([s, type]) => s === '[Root.GetName]' && type.startsWith('variable.language')));
const nested = ' test:0 "Before "§Y[Root.GetName]§!" §Gafter§!" # "§R[Root.Ignore]"';
const quoted = tokenize(nested);
contains(quoted, '[Root.GetName]', 'variable.language.scope');
contains(quoted, '§G', 'markup.other.attribute');
contains(quoted, '# "§R[Root.Ignore]"', 'comment.line.number-sign');
registry.dispose();

const runs = line => colourRuns(line).map(r => [line.slice(r.start, r.end), r.code]);
assert.deepEqual(runs(nested), [['[Root.GetName]', 'Y'], ['after', 'G']]);
assert.deepEqual(runs(card), [['[From.GetTarotCardId1]', 'O']]);
assert.deepEqual(runs(' 1:0 "😀§Y甲§R乙§!丙§!未着色"'), [['甲', 'Y'], ['乙', 'R'], ['丙', 'Y']]);
assert.deepEqual(runs(' 1: "§Y甲\\"乙\\n§! # §G末" # §Rcomment'), [['甲\\"乙\\n', 'Y'], ['末', 'G']]);
assert.deepEqual(runs(' k:0 "§b黑§! §B蓝§!"'), [['黑', 'b'], ['蓝', 'B']]);
assert.deepEqual(runs(' k:0 §Y中§! # §Gcomment'), [['中', 'Y']]);
assert.deepEqual(runs(' # §Ycomment'), []);
assert.deepEqual(runs(' key:0 "§? §! §R未闭合'), [['未闭合', 'R']]);
assert.deepEqual(runs(' next:0 "no colour"'), []);
assert.equal(foreground('#ffbd00', false), '#ffbd00');
assert.notEqual(foreground('#000000', false), '#000000');
assert.notEqual(foreground('#ffffff', true), '#ffffff');
const rules = JSON.parse(readFileSync(new URL('../../../rules/eu4/common/localisation.json', import.meta.url)));
assert.deepEqual(rules.enums.localisation_colours.members.slice().sort(), [...Object.keys(format.GLOBAL_COLORS), '!'].sort());

// Exercise the editor lifecycle with the same registration used in the host.
// Decorations are write-only through the VS Code API, so capture their ranges.
class Disposable {
  constructor(dispose) { this.dispose = dispose; }
  static from(...items) { return new Disposable(() => items.forEach(item => item.dispose())); }
}
const listeners = new Map();
const listen = key => callback => {
  listeners.set(key, callback);
  return new Disposable(() => listeners.delete(key));
};
const lines = Array(120).fill(' card:0 "§Y甲§!"');
lines[100] = card;
const doc = {
  uri: 'pdcloc:///test.yml', languageId: 'localisation', lineCount: lines.length,
  lineAt: i => ({ text: lines[i] }),
};
const decorations = new Map();
const viewport = line => [{ start: { line }, end: { line } }];
const editor = {
  document: doc, visibleRanges: viewport(0),
  setDecorations(style, ranges) { decorations.set(style, ranges); },
};
const styles = [];
let mode = 'adaptive';
const theme = { kind: 2 };
const handler = localisationColours({
  Disposable,
  Range: class { constructor(...args) { this.args = args; } },
  ColorThemeKind: { HighContrast: 3, HighContrastLight: 4 },
  DecorationRangeBehavior: { ClosedClosed: 1 },
  window: {
    visibleTextEditors: [editor], activeColorTheme: theme,
    createTextEditorDecorationType(options) {
      const style = { options, dispose() { this.disposed = true; } };
      styles.push(style);
      return style;
    },
    onDidChangeVisibleTextEditors: listen('editors'),
    onDidChangeActiveColorTheme: listen('theme'),
    onDidChangeTextEditorVisibleRanges: listen('viewport'),
  },
  workspace: {
    getConfiguration: () => ({ get: () => mode }),
    onDidOpenTextDocument: listen('open'),
    onDidChangeTextDocument: listen('change'),
    onDidChangeConfiguration: listen('configuration'),
  },
});
const flush = () => new Promise(resolve => setTimeout(resolve, 65));
const changeMode = value => {
  mode = value;
  listeners.get('configuration')({ affectsConfiguration: key => key === 'paradoxcode.localisation.gameColours' });
};
await flush();
const yellow = styles[0];
assert.equal(yellow.options.color, format.GLOBAL_COLORS.Y);
assert.ok(yellow.options.dark && yellow.options.light);
assert.equal(decorations.get(yellow).length, 11);
editor.visibleRanges = viewport(100);
listeners.get('viewport')({ textEditor: editor });
await flush();
assert.ok(decorations.get(yellow).every(range => range.args[0] >= 90));
const orange = styles.find(style => style.options.color === format.GLOBAL_COLORS.O);
const [range] = decorations.get(orange);
assert.deepEqual(range.args, [100, card.indexOf('['), 100, card.indexOf(']') + 1]);
lines[100] = ' card:0 "plain"';
listeners.get('change')({ document: doc });
await flush();
assert.deepEqual(decorations.get(orange), []);
theme.kind = 3;
listeners.get('theme')();
await flush();
assert.deepEqual(decorations.get(yellow), []);
changeMode('game');
await flush();
const literal = styles.at(-1);
assert.equal(literal.options.color, format.GLOBAL_COLORS.Y);
assert.equal(literal.options.dark, undefined);
assert.ok(decorations.get(literal).length > 0);
changeMode('off');
await flush();
assert.deepEqual(decorations.get(literal), []);
handler.dispose();
assert.ok(styles.every(style => style.disposed));
assert.equal(listeners.size, 0);
console.log('Localisation grammar and editor colours OK');

const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const vscode = require('vscode');

// A background host can route Undo to a stale editor or a DOM input.
// Let the workbench process its focus change before sending a single command.
async function historyStep(document, command) {
  const version = document.version;
  assert.equal(vscode.window.activeTextEditor?.document, document);
  await vscode.commands.executeCommand('workbench.action.focusActiveEditorGroup');
  await vscode.commands.executeCommand('workbench.action.focusStatusBar');
  await new Promise(resolve => setTimeout(resolve, 100));
  assert.equal(vscode.window.activeTextEditor?.document, document);
  await vscode.commands.executeCommand(command);
  const deadline = Date.now() + 3000;
  while (document.version === version && Date.now() < deadline) {
    await new Promise(resolve => setTimeout(resolve, 25));
  }
  assert.ok(document.version > version, command + ' did not update the active document');
}

suite('ParadoxCode VS Code extension host', () => {
  test('activates and contributes the EU4 and Localisation languages', async () => {
    const extension = vscode.extensions.getExtension('paradoxcode.paradoxcode-vscode');
    assert.ok(extension, 'development extension must be discoverable');
    await extension.activate();
    assert.equal(extension.isActive, true);
    const languages = vscode.languages.getLanguages
      ? await vscode.languages.getLanguages()
      : [];
    const eu4 = languages.includes('eu4');
    const localisation = languages.includes('localisation');
    assert.equal(eu4, true, 'eu4 language contribution must be registered');
    assert.equal(localisation, true, 'localisation language contribution must be registered');
  });

  test('opens the packaged modding guide without a workspace file', async () => {
    const extension = vscode.extensions.getExtension('paradoxcode.paradoxcode-vscode');
    await extension.activate();
    const guide = vscode.Uri.from({ scheme: 'paradoxcode-guide', path: '/README.md' });
    const contents = await vscode.workspace.openTextDocument(guide);
    assert.equal(contents.languageId, 'markdown');
    assert.match(contents.getText(), /EU4 模组开发指南/);
    const first = await vscode.workspace.openTextDocument(guide.with({ path: '/01-defines.md' }));
    assert.match(first.getText(), /MAX_CLIENT_STATES/);
    assert.equal(first.isDirty, false);
  });

  test('assigns nested localisation files to the Localisation language', async () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'paradoxcode-localisation-'));
    const file = path.join(root, 'localisation', 'nested', 'test.yml');
    const scriptFile = path.join(root, 'map', 'area.txt');
    const nestedMapScriptFile = path.join(root, 'map', 'lakes', '00_lakes.txt');
    const unknownMapFile = path.join(root, 'map', 'nested', 'test.txt');
    const commonScriptFile = path.join(root, 'common', 'ai_army', 'test.txt');
    const commonBareFile = path.join(root, 'common', 'technology.txt');
    const unknownCommonBareFile = path.join(root, 'common', 'unknown.txt');
    const nestedCommonFile = path.join(root, 'common', 'ai_army', 'nested', 'test.txt');
    const unlistedCommonFile = path.join(root, 'common', 'not_a_script_folder', 'test.txt');
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.mkdirSync(path.dirname(scriptFile), { recursive: true });
    fs.mkdirSync(path.dirname(nestedMapScriptFile), { recursive: true });
    fs.mkdirSync(path.dirname(unknownMapFile), { recursive: true });
    fs.mkdirSync(path.dirname(commonScriptFile), { recursive: true });
    fs.mkdirSync(path.dirname(commonBareFile), { recursive: true });
    fs.mkdirSync(path.dirname(nestedCommonFile), { recursive: true });
    fs.mkdirSync(path.dirname(unlistedCommonFile), { recursive: true });
    fs.writeFileSync(file, 'l_english:\n  test_key:0 "Test"\n', 'utf8');
    fs.writeFileSync(scriptFile, 'test = { }\n', 'utf8');
    fs.writeFileSync(nestedMapScriptFile, 'test = { }\n', 'utf8');
    fs.writeFileSync(unknownMapFile, 'test = { }\n', 'utf8');
    fs.writeFileSync(commonScriptFile, 'test = { }\n', 'utf8');
    fs.writeFileSync(commonBareFile, 'test = { }\n', 'utf8');
    fs.writeFileSync(unknownCommonBareFile, 'test = { }\n', 'utf8');
    fs.writeFileSync(nestedCommonFile, 'test = { }\n', 'utf8');
    fs.writeFileSync(unlistedCommonFile, 'test = { }\n', 'utf8');
    try {
      const document = await vscode.workspace.openTextDocument(vscode.Uri.file(file));
      assert.equal(document.languageId, 'localisation');
      const scriptDocument = await vscode.workspace.openTextDocument(vscode.Uri.file(scriptFile));
      assert.equal(scriptDocument.languageId, 'eu4');
      const nestedMapDocument = await vscode.workspace.openTextDocument(
        vscode.Uri.file(nestedMapScriptFile),
      );
      assert.equal(nestedMapDocument.languageId, 'eu4');
      const unknownMapDocument = await vscode.workspace.openTextDocument(vscode.Uri.file(unknownMapFile));
      assert.notEqual(unknownMapDocument.languageId, 'eu4');
      const commonScriptDocument = await vscode.workspace.openTextDocument(vscode.Uri.file(commonScriptFile));
      assert.equal(commonScriptDocument.languageId, 'eu4');
      const commonBareDocument = await vscode.workspace.openTextDocument(vscode.Uri.file(commonBareFile));
      assert.equal(commonBareDocument.languageId, 'eu4');
      const unknownCommonBareDocument = await vscode.workspace.openTextDocument(
        vscode.Uri.file(unknownCommonBareFile),
      );
      assert.notEqual(unknownCommonBareDocument.languageId, 'eu4');
      const nestedCommonDocument = await vscode.workspace.openTextDocument(vscode.Uri.file(nestedCommonFile));
      assert.notEqual(nestedCommonDocument.languageId, 'eu4');
      const unlistedCommonDocument = await vscode.workspace.openTextDocument(vscode.Uri.file(unlistedCommonFile));
      assert.notEqual(unlistedCommonDocument.languageId, 'eu4');
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  test('exposes the user-facing commands and settings', () => {
    const commands = vscode.commands.getCommands(true);
    return commands.then((available) => {
      for (const command of [
        'paradoxcode.preview.open',
        'paradoxcode.preview.refresh',
        'paradoxcode.preview.pickMissionIcon',
        'paradoxcode.workspace.search',
        'paradoxcode.workspace.manageDependencies',
        'paradoxcode.workspace.format',
        'paradoxcode.workspace.showStatus',
        'paradoxcode.game.selectDirectory',
        'paradoxcode.indexing.refresh',
        'paradoxcode.indexing.rebuild',
        'paradoxcode.diagnostics.fixAll',
        'paradoxcode.diagnostics.export',
        'paradoxcode.diagnostics.validateWorkspace',
        'paradoxcode.guide.search',
        'paradoxcode.localisation.encode',
        'paradoxcode.localisation.decode',
        'paradoxcode.localisation.selectLanguage',
        'paradoxcode.server.install',
        'paradoxcode.server.select',
        'paradoxcode.server.restart',
        'paradoxcode.logging.open',
        'paradoxcode.logging.setLevel',
        'paradoxcode.configuration.open',
        'paradoxcode.configuration.inspect',
        'paradoxcode.workspace.refreshLoadedFiles',
        'paradoxcode.workspace.inspectFile',
        'paradoxcode.workspace.filterFiles',
      ]) {
        assert.ok(available.includes(command), `missing command ${command}`);
      }
      const config = vscode.workspace.getConfiguration('paradoxcode');
      assert.equal(typeof config.get('preview.zoomSensitivity'), 'number');
      if (process.env.PDC_COMPLETION_SERVER) {
        assert.equal(config.inspect('server.path').workspaceValue, process.env.PDC_COMPLETION_SERVER);
        assert.equal(config.inspect('indexing.reindexIdleSeconds').workspaceValue, 15);
        assert.equal(config.inspect('diagnostics.scope').workspaceValue, 'openFiles');
      }
      assert.equal(config.get('diagnostics.scope'), 'openFiles');
      assert.equal(config.get('indexing.reindexIntervalMinutes'), 0);
      assert.equal(config.get('indexing.reindexIdleSeconds'), 15);
      assert.deepEqual(config.get('workspace.excludeFiles'), []);
      assert.deepEqual(config.get('workspace.excludeDirectories'), []);
      assert.equal(config.get('server.installPolicy'), 'auto');
      assert.equal(config.inspect('vanilla.mode').defaultValue, 'auto');
      assert.equal(config.get('preview.refreshMode'), 'always');
      assert.equal(config.get('preview.showExternalPrerequisites'), true);
      assert.equal(config.get('preview.showDiagnostics'), true);
      assert.deepEqual(config.get('preview.fontFamilies'), ['Preview Latin', 'Preview Chinese']);
      assert.equal(config.get('preview.gameFonts'), false);
      assert.equal(config.get('preview.chineseFontMod'), '');
      assert.equal(config.get('hover.texturePreview'), true);
      assert.equal(config.get('hover.missionCard'), true);
      assert.equal(config.get('hover.eventCard'), true);
      assert.deepEqual(config.get('diagnostics.rules'), {});
      assert.deepEqual(config.get('localisation.language'), 'english');
      assert.equal(config.get('localisation.encodingMode'), 'automatic');
      assert.ok(available.includes('paradoxcode.localisation.openDecoded'));
      assert.deepEqual(config.get('completion.sourceLayers'), [
        'project',
        'dependencies',
        'vanilla',
      ]);
      assert.equal(config.get('indexing.profile'), 'balanced');
    });
  });

  test('marks assignment and empty-block completions for a follow-up retrigger', () => {
    const {
      attachFollowupCompletionTrigger,
      shouldTriggerFollowupCompletion,
      FOLLOWUP_COMPLETION_TRIGGER_COMMAND,
    } = require('../../out/completion.js');
    const item = { insertText: 'national_focus = ' };
    assert.equal(shouldTriggerFollowupCompletion(item), true);
    attachFollowupCompletionTrigger(item, 'file:///tmp/events/test.txt');
    assert.deepEqual(item.command, {
      title: 'Trigger follow-up completion',
      command: FOLLOWUP_COMPLETION_TRIGGER_COMMAND,
      arguments: [{ uri: 'file:///tmp/events/test.txt' }],
    });

    const link = { insertText: 'Monarch.' };
    attachFollowupCompletionTrigger(link, 'pdcloc:///tmp/localisation/test.yml', true);
    assert.equal(link.command.command, FOLLOWUP_COMPLETION_TRIGGER_COMMAND);

    const block = { insertText: { value: 'country_event = {\n\t$0\n}' } };
    assert.equal(shouldTriggerFollowupCompletion(block), true);
    attachFollowupCompletionTrigger(block);
    assert.equal(block.command.command, FOLLOWUP_COMPLETION_TRIGGER_COMMAND);

    const parameterSnippet = { insertText: { value: 'apply = {\n\tamount = $1\n\t$0\n}' } };
    assert.equal(shouldTriggerFollowupCompletion(parameterSnippet), false);
    attachFollowupCompletionTrigger(parameterSnippet);
    assert.equal(parameterSnippet.command, undefined);

    const existing = { insertText: 'foo = ', command: { title: 'keep', command: 'keep' } };
    attachFollowupCompletionTrigger(existing);
    assert.deepEqual(existing.command, { title: 'keep', command: 'keep' });
  });

  test('contributes the detailed Getting Started walkthrough', async () => {
    const extension = vscode.extensions.getExtension('paradoxcode.paradoxcode-vscode');
    assert.ok(extension, 'development extension must be discoverable');
    const walkthrough = extension.packageJSON.contributes?.walkthroughs?.find(
      (entry) => entry.id === 'paradoxcode.gettingStarted',
    );
    assert.ok(walkthrough, 'Getting Started walkthrough must be contributed');
    const step = (id) => walkthrough.steps.find((item) => item.id === id);
    assert.deepEqual(step('prepareServer').completionEvents, ['onContext:paradoxcodeServerReady']);
    for (const [id, mode] of [['vanillaData', 'auto'], ['checkIndex', 'cacheOnly']]) {
      assert.equal(step(id).when,
        `paradoxcodeServerReady && !paradoxcodeVanillaReady && config.paradoxcode.vanilla.mode == ${mode}`);
      assert.deepEqual(step(id).completionEvents, ['onContext:paradoxcodeVanillaReady']);
    }
  });

  test('server accessor reports an unavailable client', async () => {
    const { acquireServerClient, serverExecutable, setServerClient } = require('../../out/server/client.js');
    const previous = await acquireServerClient(5_000).catch(() => undefined);
    const executable = serverExecutable();
    setServerClient(undefined);
    try { await assert.rejects(
      acquireServerClient(10),
      (error) => error instanceof Error && error.name === 'ServerUnavailableError'
        && /not running/.test(error.message),
    ); } finally { setServerClient(previous, executable); }
  });

  test('default mission files keep normal views and decoded-path helpers remain compatible', async () => {
    const root = process.env.PDCLOC_HOST_WORKSPACE;
    assert.ok(root, 'the host runner must open the fixture workspace (npm run test:host)');
    const file = path.join(root, 'missions', 'EDG_FDMMissions.txt');
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, 'missions = {}\n', 'utf8');
    try {
      const extension = vscode.extensions.getExtension('paradoxcode.paradoxcode-vscode');
      assert.ok(extension, 'development extension must be discoverable');
      await extension.activate();
      // The bare-path launch arg opens the folder asynchronously; wait for it
      // so the eligibility check (getWorkspaceFolder) cannot race window startup.
      const fixtureUri = vscode.Uri.file(file);
      const deadline = Date.now() + 10_000;
      while (Date.now() < deadline && !vscode.workspace.getWorkspaceFolder(fixtureUri)) {
        await new Promise((resolve) => setTimeout(resolve, 250));
      }
      assert.ok(
        vscode.workspace.getWorkspaceFolder(fixtureUri),
        'the fixture workspace folder must be open before the pdcloc eligibility check',
      );
      const decoded = vscode.Uri.file(file).with({ scheme: 'pdcloc' });
      const document = await vscode.workspace.openTextDocument(fixtureUri);
      assert.equal(
        document.languageId,
        'eu4',
        'ordinary mission files must keep the EU4 language',
      );
      assert.equal(
        document.uri.scheme,
        'file',
        'the default workflow must use the ordinary file URI',
      );
      const { logicalPath } = require('../../out/preview/panel.js');
      assert.equal(
        logicalPath({ uri: decoded }),
        'missions/EDG_FDMMissions.txt',
        'decoded mission views must resolve to the workspace-relative logical path',
      );
      const { relativeDiagnosticPath } = require('../../out/extension.js');
      assert.equal(
        relativeDiagnosticPath(decoded),
        'missions/EDG_FDMMissions.txt',
        'diagnostic ignore patterns must match decoded views by logical path',
      );
    } finally {
      fs.rmSync(path.join(root, 'missions'), { recursive: true, force: true });
    }
  });
  test('decoded localisation exposes scoped completions, hover, diagnostics and definitions', async function () {
    if (!process.env.PDC_COMPLETION_SERVER) this.skip();
    const root = process.env.PDCLOC_HOST_WORKSPACE;
    const script = path.join(root, 'customizable_localization', 'pdc_cards.txt');
    const file = path.join(root, 'localisation', 'replace', 'pdc_cards_l_english.yml');
    for (const f of [file, script]) fs.mkdirSync(path.dirname(f), { recursive: true });
    fs.writeFileSync(script, 'defined_text = { name = GetPdcCard text = { localisation_key = pdc_card } }');
    const source = 'l_english:\r\n pdc_card:0 "Card"\r\n pdc_tip:0 "提示§O[From.GetPdcCard]§! [Root.Monarch.GetNmae] [Ro]"\r\n';
    fs.writeFileSync(file, source);
    const scriptDoc = await vscode.workspace.openTextDocument(vscode.Uri.file(script));
    const uri = vscode.Uri.file(file).with({ scheme: 'pdcloc' });
    const doc = await vscode.workspace.openTextDocument(uri);
    await vscode.window.showTextDocument(doc);
    assert.equal(doc.languageId, 'localisation');
    const at = marker => doc.positionAt(doc.getText().indexOf(marker) + marker.length);
    const until = Date.now() + 15_000;
    let item;
    while (Date.now() < until) {
      const list = await vscode.commands.executeCommand('vscode.executeCompletionItemProvider', uri, at('From.GetPdc'));
      item = list?.items.find(i => i.label === 'GetPdcCard');
      if (item && vscode.languages.getDiagnostics(uri).some(d => doc.getText(d.range) === 'GetNmae')) break;
      await new Promise(resolve => setTimeout(resolve, 150));
    }
    assert.ok(item, 'scripted localisation should be available in decoded views');
    assert.equal(doc.getText(item.range.replacing ?? item.range), 'GetPdcCard');
    assert.ok(vscode.languages.getDiagnostics(uri).some(d => doc.getText(d.range) === 'GetNmae'));
    const scopeList = await vscode.commands.executeCommand('vscode.executeCompletionItemProvider', uri, at('] [Ro'));
    const rootScope = scopeList.items.find(i => i.label === 'Root' && i.insertText === 'Root.');
    assert.equal(rootScope?.command?.command, 'paradoxcode.triggerCompletion');
    const definitions = await vscode.commands.executeCommand('vscode.executeDefinitionProvider', uri, at('From.GetPdc'));
    assert.ok(definitions.some(d => (d.uri ?? d.targetUri).fsPath.endsWith('pdc_cards.txt')));
    const hovers = await vscode.commands.executeCommand('vscode.executeHoverProvider', uri, at('Root.Mon'));
    const markdown = hovers.flatMap(h => h.contents).map(c => c.value ?? '');
    assert.ok(markdown.some(s => s.includes('Monarch')), JSON.stringify(markdown));
    const waitForCallWarning = async expected => {
      const deadline = Date.now() + 5000;
      while (Date.now() < deadline) {
        const found = vscode.languages.getDiagnostics(uri).some(d => doc.getText(d.range) === 'GetPdcCard');
        if (found === expected) return;
        await new Promise(resolve => setTimeout(resolve, 80));
      }
      assert.fail('Script edits should refresh diagnostics of the unedited localisation document');
    };
    for (const [before, after] of [['GetPdcCard', 'GetPdcDeck'], ['GetPdcDeck', 'GetPdcCard']]) {
      const edit = new vscode.WorkspaceEdit();
      const start = scriptDoc.positionAt(scriptDoc.getText().indexOf(before));
      edit.replace(scriptDoc.uri, new vscode.Range(start, start.translate(0, before.length)), after);
      assert.ok(await vscode.workspace.applyEdit(edit));
      await waitForCallWarning(after === 'GetPdcDeck');
    }
    if (scriptDoc.isDirty) await scriptDoc.save();
    assert.equal(fs.readFileSync(file, 'utf8'), source, 'display features never change the backing file');
    await vscode.commands.executeCommand('workbench.action.closeActiveEditor');
  });

  test('translated commands follow unsaved name changes in another decoded file', async function () {
    if (!process.env.PDC_COMPLETION_SERVER) this.skip();
    const root = process.env.PDCLOC_HOST_WORKSPACE;
    const script = path.join(root, 'common', 'estates', 'pdc_council.txt');
    const translation = path.join(root, 'localisation', 'pdc_council_l_english.yml');
    const usage = path.join(root, 'localisation', 'pdc_council_events_l_english.yml');
    for (const file of [script, translation]) fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(script, 'estate_pdc_council = { icon = 1 }');
    fs.writeFileSync(translation, 'l_english:\n estate_pdc_council:0 "议会"\n');
    fs.writeFileSync(usage, 'l_english:\n pdc_seat:0 "[Root.Get议会Name] [Root.Get内阁Name]"\n');
    await vscode.workspace.openTextDocument(vscode.Uri.file(script));
    const open = file => vscode.workspace.openTextDocument(vscode.Uri.file(file).with({ scheme: 'pdcloc' }));
    const names = await open(translation);
    const doc = await open(usage);
    await vscode.window.showTextDocument(doc);
    async function check(expected) {
      const deadline = Date.now() + 5000;
      while (Date.now() < deadline) {
        const warnings = vscode.languages.getDiagnostics(doc.uri).map(d => doc.getText(d.range));
        if (warnings.length === 1 && warnings[0] === expected) return;
        await new Promise(resolve => setTimeout(resolve, 80));
      }
      assert.fail('Expected an unknown-command warning on ' + expected);
    }
    await check('Get内阁Name');
    for (const [from, to] of [['议会', '内阁'], ['内阁', '议会']]) {
      const start = names.positionAt(names.getText().indexOf(from));
      const edit = new vscode.WorkspaceEdit();
      edit.replace(names.uri, new vscode.Range(start, start.translate(0, from.length)), to);
      assert.ok(await vscode.workspace.applyEdit(edit));
      await check('Get' + from + 'Name');
    }
    if (names.isDirty) await names.save();
    await vscode.commands.executeCommand('workbench.action.closeActiveEditor');
  });

  test('YML modes switch live and preserve game bytes across automatic and manual saves', async function () {
    if (!process.env.PDC_COMPLETION_SERVER) this.skip();
    const folder = path.join(process.env.PDCLOC_HOST_WORKSPACE, 'localisation', 'replace');
    fs.mkdirSync(folder, { recursive: true });
    const file = path.join(folder, 'mode_l_english.yml');
    const plain = 'l_english:\r\n key:0 "';
    const original = Buffer.from(plain + '"\r\n');
    const game = Buffer.from('\uFEFF' + plain + '\x10-N\x10ýV"\r\n');
    fs.writeFileSync(file, original);
    const uri = vscode.Uri.file(file);
    const config = vscode.workspace.getConfiguration('paradoxcode.localisation');
    try {
      await vscode.window.showTextDocument(await vscode.workspace.openTextDocument(uri));
      const until = Date.now() + 10_000;
      while (vscode.window.activeTextEditor?.document.uri.scheme !== 'pdcloc' && Date.now() < until) {
        await new Promise(resolve => setTimeout(resolve, 50));
      }
      const editor = vscode.window.activeTextEditor;
      assert.equal(editor.document.uri.scheme, 'pdcloc');
      assert.deepEqual(fs.readFileSync(file), original);
      assert.ok(await editor.edit(edit => edit.insert(editor.document.positionAt(plain.length), '中国')));
      assert.deepEqual(fs.readFileSync(file), original);
      assert.ok(await editor.document.save());
      assert.deepEqual(fs.readFileSync(file), game);
      const script = path.join(process.env.PDCLOC_HOST_WORKSPACE, 'ordinary.txt');
      fs.writeFileSync(script, '# script');
      const txt = await vscode.window.showTextDocument(vscode.Uri.file(script));
      assert.ok(await txt.edit(edit => edit.insert(new vscode.Position(0, 8), ' 中文')));
      await new Promise(resolve => setTimeout(resolve, 900));
      assert.equal(vscode.window.activeTextEditor.document.uri.scheme, 'file');
      assert.equal(txt.document.isDirty, true);
      assert.equal(fs.readFileSync(script, 'utf8'), '# script');
      assert.ok(await txt.document.save());
      assert.equal(fs.readFileSync(script, 'utf8'), '# script 中文');
      await config.update('encodingMode', 'manual', vscode.ConfigurationTarget.Workspace);
      await vscode.commands.executeCommand('paradoxcode.localisation.decode', uri);
      const raw = vscode.window.activeTextEditor;
      const readable = plain + '中国"\r\n';
      assert.equal(raw.document.uri.toString(), uri.toString());
      assert.equal(raw.document.getText(), readable);
      assert.ok(raw.document.isDirty);
      assert.deepEqual(fs.readFileSync(file), game);
      assert.equal(fs.existsSync(file + '.pre-transcode.bak'), false);
      await historyStep(raw.document, 'undo');
      assert.equal(raw.document.getText(), game.toString().slice(1));
      await historyStep(raw.document, 'redo');
      assert.equal(raw.document.getText(), readable);
      assert.ok(await raw.document.save());
      const savedReadable = Buffer.from('\uFEFF' + readable);
      assert.deepEqual(fs.readFileSync(file), savedReadable);
      assert.ok(await raw.edit(edit => edit.insert(raw.document.positionAt(readable.length), '# 中')));
      await vscode.commands.executeCommand('paradoxcode.localisation.encode', uri);
      assert.equal(raw.document.getText(), game.toString().slice(1) + '# \x10-N');
      assert.deepEqual(fs.readFileSync(file), savedReadable);
      assert.ok(await raw.document.save());
      assert.deepEqual(fs.readFileSync(file), Buffer.concat([game, Buffer.from('# \x10-N')]));
      assert.equal(fs.existsSync(file + '.pre-transcode.bak'), false);

      // A plain UTF-8 buffer supplies the game BOM as part of its undoable edit.
      const noBom = path.join(folder, 'utf8_l_english.yml');
      fs.writeFileSync(noBom, readable);
      await vscode.commands.executeCommand('paradoxcode.localisation.encode', vscode.Uri.file(noBom));
      const encodedDoc = vscode.window.activeTextEditor.document;
      assert.ok(encodedDoc.isDirty);
      assert.equal(fs.readFileSync(noBom, 'utf8'), readable);
      assert.ok(await encodedDoc.save());
      assert.deepEqual(fs.readFileSync(noBom), game);
      assert.equal(fs.existsSync(noBom + '.pre-transcode.bak'), false);
      // Restore automatic mode on a plain script. An active YML would open
      // pdcloc asynchronously and could replace the next test's editor.
      await vscode.window.showTextDocument(vscode.Uri.file(script));
    } finally {
      await config.update('encodingMode', undefined, vscode.ConfigurationTarget.Workspace);
    }
  });

  test('TXT warnings leave native editors, pending edits and original bytes alone', async function () {
    const commands = await vscode.commands.getCommands(true);
    for (const old of ['paradoxcode.localisation.encodeSelection', 'paradoxcode.localisation.decodeSelection']) {
      assert.ok(!commands.includes(old), old);
    }
    const root = process.env.PDCLOC_HOST_WORKSPACE;
    const file = path.join(root, 'native.TXT');
    const original = Buffer.concat([
      Buffer.from('# 中文\r\nname = "'), Buffer.from([0x10, 0x2d, 0x4e, 0x10, 0xfd, 0x56]), Buffer.from('"\r\n'),
    ]);
    fs.writeFileSync(file, original);
    const doc = await vscode.workspace.openTextDocument(vscode.Uri.file(file), { encoding: 'utf8' });
    const editor = await vscode.window.showTextDocument(doc);
    assert.ok(doc.getText().includes('\uFFFD'));
    assert.equal(doc.isDirty, false);
    assert.equal(doc.uri.scheme, 'file');
    assert.equal(vscode.window.activeTextEditor.document, doc);
    const before = doc.getText();
    assert.ok(await editor.edit(edit => edit.insert(new vscode.Position(0, 0), '# pending\r\n')));
    assert.equal(doc.isDirty, true);
    await historyStep(doc, 'undo');
    assert.equal(doc.getText(), before);
    assert.equal(doc.isDirty, false);
    assert.deepEqual(fs.readFileSync(file), original);
    assert.equal(fs.existsSync(file + '.pre-transcode.bak'), false);
  });

  test('an unsupported TXT encoding has a neutral diagnostic and no automatic repair', async function () {
    if (!process.env.PDC_COMPLETION_SERVER) this.skip();
    const folder = path.join(process.env.PDCLOC_HOST_WORKSPACE, 'events');
    fs.mkdirSync(folder, { recursive: true });
    const file = path.join(folder, 'broken_escape.txt');
    const original = '# broken \x10\r\n';
    fs.writeFileSync(file, original);
    const client = await require('../../out/server/client.js').acquireServerClient(30_000);
    const result = await client.sendRequest('pdc/transcodeDecode', { path: file });
    assert.deepEqual(result, { eligible: false }, 'this client must opt out of TXT conversion');
    const editor = await vscode.window.showTextDocument(vscode.Uri.file(file));
    const doc = editor.document;
    const marker = () => vscode.languages.getDiagnostics(doc.uri).find(d =>
      (d.code?.value ?? d.code) === 'encoding.unsupported-script');
    const deadline = Date.now() + 12_000;
    while (Date.now() < deadline && !marker()) await new Promise(resolve => setTimeout(resolve, 100));
    const diagnostic = marker();
    assert.ok(diagnostic, 'missing unsupported encoding diagnostic');
    assert.equal(diagnostic.message, 'ParadoxCode does not support this encoding.');
    assert.equal(diagnostic.source, 'ide');
    assert.equal(doc.getText(diagnostic.range), '\x10');
    assert.equal(vscode.window.activeTextEditor.document, doc);
    assert.equal(doc.uri.scheme, 'file');
    assert.equal(doc.isDirty, false);
    assert.equal(fs.readFileSync(file, 'utf8'), original);
  });

  test('shares one preview across event hovers, mission prerequisites and GUI controls', async function () {
    this.timeout(90_000);
    if (!process.env.PDC_COMPLETION_SERVER) { this.skip(); return; }
    const root = process.env.PDCLOC_HOST_WORKSPACE;
    const client = await require('../../out/server/client.js').acquireServerClient(30_000);
    const { MissionPreviewPanel } = require('../../out/preview/panel.js');
    const { GuiPreview } = require('../../out/preview/gui.js');
    const make = async (relative, text) => {
      const file = path.join(root, relative);
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, text);
      return vscode.workspace.openTextDocument(vscode.Uri.file(file));
    };
    const source = await make('events/action_preview.txt', 'country_event = {\n id = preview_host.1\n title = host_preview_title\n desc = { trigger = { always = yes } desc = host_preview_desc }\n option = { name = host_preview_ok }\n}\n');
    let loc = await make('localisation/host_preview_l_english.yml', '\uFEFFl_english:\n host_preview_title:0 "Title One"\n host_preview_ok:0 "OK"\n');
    const caller = await make('events/call_preview.txt', 'country_event = { id = preview_host.2 immediate = { country_event = { id = preview_host.1 } } }\n');
    const upstream = await make('missions/action_target.txt', 'host_tree = { slot = 2 host_upstream = { position = 1 } }\n');
    const missions = await make('missions/action_ref.txt', 'ref_tree = { slot = 1 host_dependent = { position = 1 required_missions = { host_upstream } } }\n');
    // Two opaque pixels form a two-frame sprite sheet.
    fs.mkdirSync(path.join(root, 'gfx/interface'), { recursive: true });
    const header = Buffer.alloc(18);
    header[2] = 2;
    header[12] = 2;
    header[14] = 1;
    header[16] = 32;
    header[17] = 0x28;
    fs.writeFileSync(path.join(root, 'gfx/interface/host.tga'),
      Buffer.concat([header, Buffer.from([0, 0, 255, 255, 0, 255, 0, 255])]));
    const gfx = await make('interface/host_preview.gfx', 'spriteTypes = { spriteType = { name = "GFX_host_preview" texturefile = "gfx/interface/host.tga" noOfFrames = 2 } }\n');
    const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
    const wait = async predicate => {
      const deadline = Date.now() + 15000;
      while (!predicate() && Date.now() < deadline) await delay(50);
      assert.ok(predicate(), JSON.stringify({ calls, pages: pages.map(p => p?.title), layouts,
        ready: !MissionPreviewPanel.waitingForRenderer, tab: MissionPreviewPanel.panel?.visible, target: MissionPreviewPanel.target }));
    };
    const calls = [];
    const pages = [];
    const layouts = [];
    const send = client.sendRequest;
    const post = MissionPreviewPanel.post;
    const guiPost = GuiPreview.prototype.post;
    let guiRenderer;
    const controls = [];
    GuiPreview.prototype.post = function (message) {
      guiRenderer = this;
      if (this.ready) controls.push(message);
      return guiPost.call(this, message);
    };
    client.sendRequest = function (type, ...args) {
      const method = typeof type === 'string' ? type : type.method;
      if (['pdc/eventPreview', 'pdc/hoverCard', 'pdc/missionPreview'].includes(method)) calls.push(method);
      const task = send.call(this, type, ...args);
      if (method === 'pdc/eventPreview') task.then(r => pages.push(r?.card?.event), e => pages.push({ error: String(e) }));
      return task;
    };
    MissionPreviewPanel.post = function (panel, msg) {
      if (msg.type === 'preview' && msg.focusMission !== undefined) layouts.push(msg.payload.nodes[msg.focusMission].id);
      if (msg.type === 'error' || msg.type === 'empty') layouts.push(msg.message);
      return post.call(this, panel, msg);
    };
    const hoverAt = async (doc, word) => {
      await vscode.window.showTextDocument(doc);
      const pos = doc.positionAt(doc.getText().lastIndexOf(word) + 1);
      const hovers = await vscode.commands.executeCommand('vscode.executeHoverProvider', doc.uri, pos);
      return hovers.flatMap(h => h.contents).map(c => c.value || '');
    };
    const action = (parts, command) => {
      const prefix = 'command:' + command + '?';
      const text = parts.find(p => p.includes(prefix));
      assert.ok(text, 'missing action ' + command + ' in ' + parts.join(' '));
      const args = text.slice(text.indexOf(prefix) + prefix.length).split(')', 1)[0];
      return JSON.parse(decodeURIComponent(args))[0];
    };
    try {
      await hoverAt(source, 'always');
      assert.deepEqual(calls, []);
      const eventHover = await hoverAt(caller, 'preview_host.1');
      const event = action(eventHover, 'paradoxcode.previewEvent');
      assert.equal(event.title, 'Title One', JSON.stringify(eventHover));
      const complete = eventHover.find(text => text.includes('command:paradoxcode.previewEvent?'));
      assert.ok(complete.includes('| Field | Text |'));
      assert.ok(complete.includes('[title](command:paradoxcode.localisation.openHoverSource?'));
      assert.ok(complete.includes('| desc | Missing localisation |'), complete);
      assert.ok(!complete.includes('| Language |'));
      assert.match(complete.trimEnd().split('\n').at(-1), /^Defined in \[events\/action_preview\.txt\]/);
      const titleLink = action(eventHover, 'paradoxcode.localisation.openHoverSource');
      assert.equal(vscode.Uri.parse(titleLink).fragment, 'L2,2');
      await vscode.commands.executeCommand('paradoxcode.localisation.openHoverSource', titleLink);
      const titleEditor = vscode.window.activeTextEditor;
      assert.equal(titleEditor.document.uri.scheme, 'pdcloc');
      assert.equal(titleEditor.document.uri.fsPath, loc.uri.fsPath);
      assert.equal(titleEditor.selection.active.line, 1);
      assert.equal(titleEditor.selection.active.character, 1);
      // Edit the same decoded buffer that navigation opened in automatic mode.
      loc = titleEditor.document;
      await vscode.window.showTextDocument(loc, { preview: false });
      assert.ok(eventHover.some(text => text.replaceAll('&nbsp;', ' ').includes('Title One')), JSON.stringify(eventHover));
      assert.equal(vscode.Uri.parse(event.location.uri).fsPath, source.uri.fsPath);
      const missionHover = await hoverAt(missions, 'host_upstream');
      const m = action(missionHover, 'paradoxcode.locateMission');
      assert.ok(missionHover.some(text => text.includes('command:paradoxcode.locateMission?') && text.includes('\n\nDefined in ')));
      assert.equal(vscode.Uri.parse(m.location.uri).fsPath, upstream.uri.fsPath);
      assert.deepEqual(calls, [], 'ordinary and action hovers must not request cards');
      await vscode.commands.executeCommand('paradoxcode.previewEvent', event);
      await wait(() => pages.some(p => p?.id === event.id && p.conditionalDesc && p.title?.value === 'Title One'));
      const edit = new vscode.WorkspaceEdit();
      const start = loc.positionAt(loc.getText().indexOf('Title One'));
      edit.replace(loc.uri, new vscode.Range(start, start.translate(0, 9)), 'Title Two');
      assert.ok(await vscode.workspace.applyEdit(edit));
      await wait(() => pages.some(p => p?.title?.value === 'Title Two'));
      await vscode.commands.executeCommand('paradoxcode.locateMission', m);
      await wait(() => layouts.includes('host_upstream'));
      const panel = MissionPreviewPanel.panel;
      assert.match(panel.webview.html, /src="[^"]*\/media\/shell\.js"/);
      const gui = await make('interface/preview.gui', [
        'guiTypes = { windowType = { name = "main" size = { x = 800 y = 600 }',
        '  iconType = { name = "portrait" spriteType = "GFX_missing" }',
        '  instantTextBoxType = { name = "title" text = host_preview_title }',
        '  guiButtonType = { name = "ok" quadTextureSprite = "GFX_host_preview" frame = 2 }',
        '} }',
      ].join('\n'));
      const editor = await vscode.window.showTextDocument(gui, vscode.ViewColumn.One);
      await wait(() => controls.some(m => m.type === 'gui'));
      assert.equal(guiRenderer.panel, panel, 'GUI and mission previews share one webview');
      const layout = controls.find(m => m.type === 'gui');
      assert.equal(layout.nodes[1].parent, 0);
      assert.equal(layout.nodes[2].text, 'Title Two');
      assert.equal(layout.sprites.GFX_missing, undefined);
      assert.equal(layout.sprites.GFX_host_preview.frames, 2);
      assert.equal(layout.sprites.GFX_host_preview.width, 2);
      assert.match(layout.sprites.GFX_host_preview.url, /^data:image\/png;base64,/);
      editor.selection = new vscode.Selection(2, 6, 2, 6);
      await wait(() => controls.some(m => m.type === 'guiHighlight' && m.index === 2));
      await guiRenderer.jump(1, gui.version);
      await wait(() => editor.selection.active.line === 1);
      const count = controls.length;
      await vscode.commands.executeCommand('paradoxcode.preview.refresh');
      await wait(() => controls.slice(count).some(m => m.type === 'gui'));
      const events = await make('events/second_preview.txt',
        'country_event = { id = second.1 }\nprovince_event = { id = second.2 }\n');
      const eventEditor = await vscode.window.showTextDocument(events, vscode.ViewColumn.One);
      await wait(() => panel.webview.html.includes('id="preview-events"') && panel.webview.html.includes('second.1'));
      eventEditor.selection = new vscode.Selection(1, 6, 1, 6);
      await wait(() => pages.some(p => p?.id === 'second.2'));
      await vscode.commands.executeCommand('paradoxcode.preview.open', { kind: 'mission' });
      await wait(() => MissionPreviewPanel.panel === panel && !MissionPreviewPanel.waitingForRenderer);
      await hoverAt(gfx, 'GFX_host_preview');
      assert.ok(calls.includes('pdc/hoverCard'), 'direct sprite hovers retain texture lookup');
    } finally {
      client.sendRequest = send;
      GuiPreview.prototype.post = guiPost;
      MissionPreviewPanel.post = post;
      guiRenderer?.panel.dispose();
      MissionPreviewPanel.dispose();
      if (loc.isDirty) await loc.save();
    }
  });

  test('applies live preferences, resets and index commands in the same session', async function () {
    if (!process.env.PDC_COMPLETION_SERVER) return this.skip();
    this.timeout(60000);
    const { acquireServerClient } = require('../../out/server/client.js');
    const client = await acquireServerClient(30000);
    const settings = () => vscode.workspace.getConfiguration('paradoxcode');
    const target = vscode.ConfigurationTarget.Workspace;
    const update = (key, value) => settings().update(key, value, target);
    const waitFor = async (workers, language) => {
      const until = Date.now() + 10000;
      while (Date.now() < until) {
        const result = await client.sendRequest('pdc/workspaceSummary');
        if (result.maxWorkers === workers && result.language === language) {
          assert.equal(await acquireServerClient(500), client);
          assert.equal(Object.values(result.filesByRoot).reduce((a, b) => a + b, 0), result.fileCounts.total);
          return;
        }
        await new Promise(resolve => setTimeout(resolve, 80));
      }
      assert.fail('live settings did not reach the running server');
    };
    try {
      await update('indexing.maxWorkers', 3);
      await update('diagnostics.scope', 'off');
      await update('localisation.language', 'french');
      await waitFor(3, 'french');
      await vscode.commands.executeCommand('paradoxcode.indexing.refresh');
      await vscode.commands.executeCommand('paradoxcode.diagnostics.validateWorkspace');
      await waitFor(3, 'french');
      await vscode.commands.executeCommand('paradoxcode.workspace.showStatus');
      await vscode.commands.executeCommand('paradoxcode.workspace.showStatus');
      // Tab groups arrive asynchronously from the workbench after createWebviewPanel.
      const statusTabs = () => vscode.window.tabGroups.all.flatMap(group => group.tabs).filter(tab =>
        tab.input instanceof vscode.TabInputWebview && tab.input.viewType.includes('paradoxcode.workspace'));
      const deadline = Date.now() + 5000;
      while (!statusTabs().length && Date.now() < deadline) await new Promise(resolve => setTimeout(resolve, 50));
      const tabs = statusTabs();
      assert.equal(tabs.length, 1, 'status opens a reusable workspace overview');
      await vscode.window.tabGroups.close(tabs);
      for (const [name, command] of [['workspace', 'workspace.showStatus'], ['settings', 'configuration.inspect']]) {
        await vscode.commands.executeCommand('paradoxcode.' + command, { format: 'json' });
        const doc = vscode.window.activeTextEditor.document;
        assert.equal(doc.uri.scheme, 'paradoxcode-report');
        assert.equal(doc.isDirty, false);
        const report = JSON.parse(doc.getText());
        if (name === 'workspace') {
          assert.equal(report.maxWorkers, 3);
          assert.equal(report.language, 'french');
        } else {
          assert.deepEqual(report['paradoxcode.indexing.maxWorkers'], { value: 3, source: 'workspace' });
        }
      }
      await vscode.commands.executeCommand('workbench.action.closeActiveEditor');
    } finally {
      await update('indexing.maxWorkers', undefined);
      await update('diagnostics.scope', 'openFiles');
      await update('localisation.language', undefined);
    }
    await waitFor(8, 'english');
  });

  test('adds and removes a dependency across server restarts without stale preview assets', async function () {
    if (!process.env.PDC_COMPLETION_SERVER) return this.skip();
    this.timeout(60000);
    const { acquireServerClient } = require('../../out/server/client.js');
    const { workspaceAssets } = require('../../out/assets/workspace.js');
    const dependency = fs.mkdtempSync(path.join(os.tmpdir(), 'paradoxcode-host-layer-'));
    const setDependencies = value => vscode.workspace.getConfiguration('paradoxcode')
      .update('workspace.dependencies', value, vscode.ConfigurationTarget.Workspace);
    const sprite = () => workspaceAssets().spriteTexture('host_layer_icon')?.textureFile;
    async function waitForLayer(previous, expected) {
      const deadline = Date.now() + 20000;
      while (Date.now() < deadline) {
        const client = await acquireServerClient(1000).catch(() => undefined);
        if (client && client !== previous && sprite() === expected) {
          const { roots } = await client.sendRequest('pdc/workspaceFiles', { view: 'roots' });
          const dep = roots.find(root => root.kind === 'dependency' && root.name === 'fixture');
          if (expected) {
            assert.ok(dep, 'the server must use the configured dependency ID');
            assert.equal(dep.source, 'live');
            assert.equal(dep.writable, false);
            assert.ok(dep.order < roots.find(root => root.kind === 'project').order);
          } else assert.equal(dep, undefined);
          return client;
        }
        await new Promise(resolve => setTimeout(resolve, 80));
      }
      assert.fail('timed out waiting for the dependency change to reach the server and the preview');
    }
    try {
      fs.mkdirSync(path.join(dependency, 'events'));
      for (const name of ['a', 'b', 'c']) {
        fs.writeFileSync(path.join(dependency, 'events', name + '.txt'), 'country_event = { id = fixture_' + name + '.1 }\n');
      }
      fs.mkdirSync(path.join(dependency, 'interface'));
      fs.writeFileSync(path.join(dependency, 'interface', 'fixture.gfx'),
        'spriteType = { name = "host_layer_icon" texturefile = "gfx/fixture.dds" }\n');
      const before = await acquireServerClient(10000);
      assert.equal(sprite(), undefined);
      await setDependencies([{ id: 'fixture', path: dependency }]);
      const added = await waitForLayer(before, 'gfx/fixture.dds');
      const inventory = params => added.sendRequest('pdc/workspaceFiles', params);
      const { roots } = await inventory({ view: 'roots' });
      const dep = roots.find(root => root.name === 'fixture');
      const listing = { view: 'directory', rootId: dep.id, path: 'events', filter: 'readOnly', limit: 2 };
      const page = await inventory(listing);
      assert.equal(page.total, 3);
      assert.equal(page.nextOffset, 2);
      const last = await inventory({ ...listing, offset: page.nextOffset, revision: page.revision });
      assert.equal(last.nextOffset, null);
      assert.deepEqual([...page.files, ...last.files].map(file => file.logicalPath),
        ['events/a.txt', 'events/b.txt', 'events/c.txt']);
      await setDependencies(undefined);
      await waitForLayer(added, undefined);
    } finally {
      if (vscode.workspace.getConfiguration('paradoxcode').inspect('workspace.dependencies').workspaceValue !== undefined) {
        await setDependencies(undefined);
      }
      fs.rmSync(dependency, { recursive: true, force: true });
    }
  });

  test('replays completion through the editor after Unicode and CRLF edits', async function () {
    this.timeout(120_000);
    const server = process.env.PDC_COMPLETION_SERVER;
    if (!server) { this.skip(); return; }
    const root = process.env.PDCLOC_HOST_WORKSPACE;
    const samples = [];
    try {
      const { acquireServerClient } = require('../../out/server/client.js');
      await acquireServerClient(30_000);
      const definition = path.join(root, 'common', 'scripted_effects', 'completion_host.txt');
      const file = path.join(root, 'events', 'completion_host.txt');
      fs.mkdirSync(path.dirname(definition), { recursive: true });
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(definition, 'host_embed = { $BODY$ }\n');
      const source = '# 中文😀\r\ncountry_event = { immediate = { host_embed = { BODY = "add_pre" } } }\r\n'
        + 'country_event = { immediate = { add_prestige = 1 } }\r\n'.repeat(2000);
      fs.writeFileSync(file, source);
      const definitionDocument = await vscode.workspace.openTextDocument(definition);
      await vscode.window.showTextDocument(definitionDocument);
      const document = await vscode.workspace.openTextDocument(file);
      await vscode.window.showTextDocument(document);
      const offset = source.indexOf('add_pre');
      let width = 'add_pre'.length;
      const request = async () => vscode.commands.executeCommand(
        'vscode.executeCompletionItemProvider', document.uri, document.positionAt(offset + width),
      );
      const deadline = Date.now() + 30_000;
      let initial;
      do {
        initial = await request();
        if (initial?.items.some((item) => (typeof item.label === 'string' ? item.label : item.label.label) === 'add_prestige')) break;
        await new Promise((resolve) => setTimeout(resolve, 100));
      } while (Date.now() < deadline);
      assert.ok(initial?.items.some((item) => (typeof item.label === 'string' ? item.label : item.label.label) === 'add_prestige'));
      for (let index = 0; index < 30; index++) {
        const prefix = 'add_prestige'.slice(0, 1 + index % 11);
        const edit = new vscode.WorkspaceEdit();
        edit.replace(document.uri, new vscode.Range(document.positionAt(offset), document.positionAt(offset + width)), prefix);
        const started = performance.now();
        assert.equal(await vscode.workspace.applyEdit(edit), true);
        width = prefix.length;
        const result = await request();
        const elapsedMs = performance.now() - started;
        assert.ok(result?.items.some((item) => (typeof item.label === 'string' ? item.label : item.label.label) === 'add_prestige'), `missing completion after edit ${index}`);
        samples.push({ prefix, elapsedMs, items: result.items.length, version: document.version });
      }
      if (process.env.PDC_COMPLETION_REPORT) {
        fs.mkdirSync(path.dirname(process.env.PDC_COMPLETION_REPORT), { recursive: true });
        fs.writeFileSync(process.env.PDC_COMPLETION_REPORT, JSON.stringify({ samples, platform: process.platform, vscode: vscode.version, limits: 'Editor command through middleware and LSP; excludes suggest-widget painting.' }, null, 2));
      }
    } finally {
      fs.rmSync(path.join(root, 'events', 'completion_host.txt'), { force: true });
      fs.rmSync(path.join(root, 'common', 'scripted_effects', 'completion_host.txt'), { force: true });
    }
  });

});

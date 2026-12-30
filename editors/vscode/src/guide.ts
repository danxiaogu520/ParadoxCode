import * as vscode from 'vscode';

const scheme = 'paradoxcode-guide';

interface Topic extends vscode.QuickPickItem {
    file: string;
    line: number;
}

// Section boundaries come from the packaged Markdown. Keep line offsets so a
// search result can open directly at its heading even when keys are repeated.
function topics(chapters: Map<string, string>): Topic[] {
    const items: Topic[] = [];
    for (const [file, text] of chapters) {
        const lines = text.split('\n');
        const chapter = lines[0].replace(/^# /, '');
        const entry = { file, label: chapter, line: 0 };
        if (file === 'README.md') {
            items.unshift(entry);
            continue;
        }
        const number = file.slice(0, 2);
        items.push({ ...entry, description: number });
        let section = '';
        let index = 0;
        for (let line = 1; line < lines.length; line++) {
            const heading = lines[line];
            if (heading.startsWith('## ')) section = heading.slice(3);
            if (!heading.startsWith('### ')) continue;
            let end = line + 1;
            while (end < lines.length && !/^(##|---)/.test(lines[end])) end++;
            const id = number + '-' + String(++index).padStart(2, '0');
            items.push({
                file, line,
                label: heading.slice(4).replaceAll('`', ''),
                description: id + ' · ' + chapter + ' · ' + section,
                detail: lines.slice(line + 1, end).join(' ').replace(/[`*]/g, '').trim(),
            });
        }
    }
    return items;
}

export function registerModdingGuide(context: vscode.ExtensionContext): void {
    let loaded: Map<string, string> | undefined;
    async function chapters() {
        if (!loaded) {
            const uri = vscode.Uri.joinPath(context.extensionUri, 'out', 'eu4-guide.json');
            const bytes = await vscode.workspace.fs.readFile(uri);
            const content: Record<string, string> = JSON.parse(Buffer.from(bytes).toString('utf8'));
            loaded = new Map(Object.entries(content));
        }
        return loaded;
    }
    context.subscriptions.push(
        vscode.workspace.registerTextDocumentContentProvider(scheme, {
            async provideTextDocumentContent(uri) {
                return (await chapters()).get(uri.path.slice(1));
            },
        }),
        vscode.commands.registerCommand('paradoxcode.openModdingGuide', async () => {
            const choice = await vscode.window.showQuickPick(topics(await chapters()), {
                placeHolder: vscode.l10n.t('Search the EU4 guide by topic or script key'),
                matchOnDescription: true,
                matchOnDetail: true,
            });
            if (!choice) return;
            const uri = vscode.Uri.from({ scheme, path: '/' + choice.file });
            const selection = new vscode.Range(choice.line, 0, choice.line, 0);
            await vscode.window.showTextDocument(uri, { selection });
        }),
    );
}

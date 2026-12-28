<p align="center">
  <img src="https://raw.githubusercontent.com/danxiaogu520/ParadoxCode/main/editors/vscode/media/paradoxcode.png" width="88" height="88" alt="ParadoxCode">
</p>
<h1 align="center">ParadoxCode</h1>
<p align="center">
  <strong>Europa Universalis IV modding in VS Code</strong><br>
  Write scripts, follow references and preview your changes without leaving the editor.
</p>
<p align="center">
  <a href="https://github.com/danxiaogu520/ParadoxCode/blob/main/editors/vscode/GUIDE.md">User guide</a> ·
  <a href="https://github.com/danxiaogu520/ParadoxCode/blob/main/editors/vscode/REFERENCE.md">Settings and commands</a> ·
  <a href="https://github.com/danxiaogu520/ParadoxCode">GitHub</a> ·
  <a href="https://github.com/danxiaogu520/ParadoxCode/blob/main/README.zh-CN.md">简体中文</a>
</p>

![Illustration of an EU4 script alongside its localised event window](https://raw.githubusercontent.com/danxiaogu520/ParadoxCode/main/.github/assets/event.png)

*Event preview example.* Hover an event ID and choose **Preview Event**. Click an option
such as **Set sail!** to open its localisation entry. Edit the translation and watch the
preview update.

## Setup

The platform-specific extension includes the language server. You can start editing
without installing Rust or downloading a separate server.

1. Open your mod’s root folder, the one containing `common/` or `events/`. Trust the workspace if you trust its contents.
2. Open a script or localisation file. If discovery misses EU4, choose your game installation in the **Start using ParadoxCode** walkthrough.
3. Open an event, mission or GUI file. Run **ParadoxCode: Open Preview to the Side** from the Command Palette.

Working offline or over SSH? [Choose the VSIX for the machine running the extension](GUIDE.md#setup).

## Preview

| Open a file | Try this in the preview |
| --- | --- |
| [Events](GUIDE.md#event-preview) | Switch between events in a file. Click a title or option to jump to its translation. |
| [Mission trees](GUIDE.md#mission-tree-preview) | Search by title or ID, trace prerequisites and jump to a mission’s definition. |
| [Game interfaces](GUIDE.md#gui-preview) | Choose a country tag, switch panels and simulate visibility or progress. |

Pin the preview to keep a window in view while you edit another file.

## Search

Select a name or phrase and run **ParadoxCode: Search**. Look up definitions, rules,
localisation or full text. Filter results by mod, dependency or base game to
[trace overrides](GUIDE.md#workspace-and-dependencies) when a change seems to have no effect.

## Scripts and localisation

- **Check scripts as you type.** Hover a trigger to inspect its scope, follow a reference to its definition or review [diagnostics](../../crates/ide/DIAGNOSTICS.md) in the Problems panel.
- **Look up game behaviour.** [Read notes in the editor](GUIDE.md#rule-documentation) on hooks, Lua settings, scripted helpers and UI names. Run **ParadoxCode: Search the EU4 Modding Guide (Chinese)** to find worked examples offline.
- **Complete dynamic text.** Type `[Root.Monarch.` in a localisation value to see commands available for the ruler. Hover the segments of `[Root.Monarch.GetName]` to [inspect the command chain](GUIDE.md#localisation-text).
- **Edit Chinese translations.** [Automatic encoding](GUIDE.md#transparent-localisation-chinese) displays readable Chinese in managed YML files and saves in EU4dll format.

## Help and feedback

[Explore the user guide](GUIDE.md) · [Troubleshoot setup](GUIDE.md#troubleshooting) · [Report an issue](https://github.com/danxiaogu520/ParadoxCode/issues/new/choose) · [Read the changelog](../../CHANGELOG.md)

ParadoxCode is an independent [MIT-licensed](LICENSE) project. It is not affiliated with
or endorsed by Paradox Interactive. Game files and artwork are not included.

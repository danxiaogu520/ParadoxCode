<p align="center">
  <img src="editors/vscode/media/paradoxcode.png" width="100" height="100" alt="ParadoxCode">
</p>
<h1 align="center">ParadoxCode</h1>
<p align="center">
  <strong>Language tools for Europa Universalis IV modders</strong><br>
  Edit scripts, trace references and preview events in VS Code.
</p>
<p align="center">
  <a href="https://github.com/danxiaogu520/ParadoxCode/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/danxiaogu520/ParadoxCode?color=167A78"></a>
  <a href="https://github.com/danxiaogu520/ParadoxCode/actions/workflows/quick-ci.yml"><img alt="CI" src="https://github.com/danxiaogu520/ParadoxCode/actions/workflows/quick-ci.yml/badge.svg?branch=main"></a>
  <a href="https://marketplace.visualstudio.com/items?itemName=paradoxcode.paradoxcode-vscode"><img alt="Visual Studio Marketplace" src="https://img.shields.io/badge/VS_Code-Marketplace-2374B9"></a>
  <a href="LICENSE"><img alt="MIT" src="https://img.shields.io/badge/license-MIT-EDB538"></a>
</p>
<p align="center">
  <a href="https://marketplace.visualstudio.com/items?itemName=paradoxcode.paradoxcode-vscode"><strong>Install for VS Code</strong></a> ·
  <a href="editors/vscode/GUIDE.md">User guide</a> ·
  <a href="https://github.com/danxiaogu520/ParadoxCode/releases">Releases</a> ·
  <a href="README.zh-CN.md">简体中文</a>
</p>

![Illustration of the voyage.1 script alongside its localised event, A New Horizon](.github/assets/event.svg)

*Event preview illustration.* Hover an event ID such as `voyage.1` and choose **Preview Event**. Click **Set sail!** in the preview to open the `voyage.1.a` localisation entry.

## Quick start

Install from [Visual Studio Marketplace](https://marketplace.visualstudio.com/items?itemName=paradoxcode.paradoxcode-vscode) or run the following command with the VS Code CLI.

```sh
code --install-extension paradoxcode.paradoxcode-vscode
```

1. Open your mod’s root folder in VS Code, the one containing `common/` or `events/`. Trust the workspace if you trust its contents.
2. Open a script and click **ParadoxCode** in the status bar. Check startup progress, choose your EU4 installation or verify a read-only index.
3. Select an event ID and run **ParadoxCode: Search** from the Command Palette to find its definition across your mod, dependencies and the base game.

See [setup and troubleshooting](editors/vscode/GUIDE.md#setup) for VSIX installation. For other editors, connect the [Rust language server](crates/pdc/README.md#other-editors) over stdio.

## Inside the editor

- **Trace overrides.** Right-click a file in [ParadoxCode Resources](editors/vscode/GUIDE.md#workspace-status-and-resources) and choose **Inspect File Layers and Compare** to see which mod wins or open a side-by-side diff.
- **Check scripts as you edit.** Use completions and rule hovers, inspect [diagnostics](crates/ide/DIAGNOSTICS.md) in the Problems panel and rename symbols in writable mod files.
- **Look up game behaviour.** Read [scope and timing notes](editors/vscode/GUIDE.md#rule-documentation) on individual hooks, check Lua settings by table, or try examples from the [EU4 modding guide (中文)](rules/eu4-guide/README.md).
- **Find text by what players see.** Search for a translated phrase, open its localisation key and follow references back to the script.
- **Explore mission trees.** Hover a prerequisite in `required_missions` and choose **Locate in Mission Tree** to centre the tree on that mission.

> **[New in 0.9.0](CHANGELOG.md)** · Large EU4 projects open faster and use less memory. Completions and diagnostics arrive sooner after edits, and formatting large files takes less time.

## Documentation

| Topic | Guides |
| --- | --- |
| VS Code | [Settings and commands](editors/vscode/REFERENCE.md) · [Dependencies](editors/vscode/GUIDE.md#workspace-and-dependencies) · [Previews](editors/vscode/GUIDE.md#preview) |
| EU4 rules | [Modding guide (中文)](rules/eu4-guide/README.md) · [Rule packages](rules/README.md) · [Language semantics](crates/rules/LANGUAGE.md) |
| Development | [Architecture](CONTRIBUTING.md#architecture) · [Repository tools](crates/tools/README.md) · [Performance measurements](crates/tools/README.md#performance-measurements) |
| Project | [Changelog](CHANGELOG.md) · [Governance](GOVERNANCE.md) · [Release process](RELEASING.md) |

## Contributing

[Report a bug or suggest a feature](https://github.com/danxiaogu520/ParadoxCode/issues). To build, test or submit a change, start with the [contributor guide](CONTRIBUTING.md). Report vulnerabilities privately through the [security policy](SECURITY.md).

---

ParadoxCode is an independent [MIT-licensed](LICENSE) project **not affiliated with or endorsed by Paradox Interactive**. Europa Universalis IV and Paradox Interactive are trademarks of their respective owners. Game files, local caches and external rule corpora are excluded from distribution.

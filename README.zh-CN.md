<p align="center">
  <img src="editors/vscode/media/paradoxcode.png" width="100" height="100" alt="ParadoxCode">
</p>
<h1 align="center">ParadoxCode</h1>
<p align="center">
  <strong>《欧陆风云 IV》模组开发工具</strong><br>
  在 VS Code 中编写脚本、追踪引用、预览事件。
</p>
<p align="center">
  <a href="https://github.com/danxiaogu520/ParadoxCode/releases/latest"><img alt="最新版本" src="https://img.shields.io/github/v/release/danxiaogu520/ParadoxCode?color=167A78"></a>
  <a href="https://github.com/danxiaogu520/ParadoxCode/actions/workflows/quick-ci.yml"><img alt="CI" src="https://github.com/danxiaogu520/ParadoxCode/actions/workflows/quick-ci.yml/badge.svg?branch=main"></a>
  <a href="https://marketplace.visualstudio.com/items?itemName=paradoxcode.paradoxcode-vscode"><img alt="Visual Studio Marketplace" src="https://img.shields.io/badge/VS_Code-Marketplace-2374B9"></a>
  <a href="LICENSE"><img alt="MIT" src="https://img.shields.io/badge/license-MIT-EDB538"></a>
</p>
<p align="center">
  <a href="https://marketplace.visualstudio.com/items?itemName=paradoxcode.paradoxcode-vscode"><strong>安装 VS Code 扩展</strong></a> ·
  <a href="editors/vscode/GUIDE.md">使用指南</a> ·
  <a href="https://github.com/danxiaogu520/ParadoxCode/releases">下载发行版</a> ·
  <a href="README.md">English</a>
</p>

![事件预览示意图，左侧为 voyage.1 脚本，右侧为本地化后的事件窗口 A New Horizon](.github/assets/event.svg)

*事件预览示意图。* 将鼠标悬停在 `voyage.1` 这样的事件 ID 上，选择 **预览事件**。在预览中点击 **Set sail!**，即可跳转到 `voyage.1.a` 对应的本地化条目。

## 快速开始

从 [Visual Studio Marketplace](https://marketplace.visualstudio.com/items?itemName=paradoxcode.paradoxcode-vscode) 安装扩展，或使用 VS Code 命令行安装。

```sh
code --install-extension paradoxcode.paradoxcode-vscode
```

1. 在 VS Code 中打开模组根目录，也就是包含 `common/` 或 `events/` 的那一层。确认来源可靠后，信任该工作区。
2. 打开脚本后，点击状态栏里的 **ParadoxCode**，查看服务器和索引状态。根据提示选择 EU4 安装目录或检查只读索引。
3. 选中一个事件 ID，在命令面板中运行 **ParadoxCode: 搜索**，查找它在当前模组、依赖模组和原版游戏中的定义。

手动安装 VSIX 和故障排查见[安装指南](editors/vscode/GUIDE.md#setup)。使用其他编辑器时，可通过标准输入输出接入 [Rust 语言服务器](crates/pdc/README.md#other-editors)。

## 编辑器功能

- **排查覆盖关系**。在[ParadoxCode 资源](editors/vscode/GUIDE.md#workspace-status-and-resources)里右键文件，选择**查看文件覆盖关系与对比**，确认当前生效的版本，或并排对比两个模组的文件。
- **边写边检查**。通过补全和悬停提示查看规则，在“问题”面板中查看[诊断信息](crates/ide/DIAGNOSTICS.md)，也可以在可写的模组文件中重命名符号。
- **查游戏机制**。在钩子或具体的 Lua 键上[悬停查看说明](editors/vscode/GUIDE.md#rule-documentation)，核对作用域、执行时机和数值单位。命令面板中的 **ParadoxCode: 搜索 EU4 模组开发指南** 可离线查阅[中文示例](rules/eu4-guide/README.md)。
- **从译文反查脚本**。用玩家看到的一段文字搜索本地化条目，再通过键名查找引用它的脚本。
- **定位前置任务**。将鼠标悬停在 `required_missions` 中的任务 ID 上，选择在任务树中定位，即可将对应节点移到视图中央。

> **[0.9.0 更新](CHANGELOG.md)** · 大型 EU4 项目打开更快，内存占用更低。编辑后能更快看到补全和诊断结果，大文件格式化也更快。

## 文档导航

| 主题 | 入口 |
| --- | --- |
| VS Code | [设置与命令](editors/vscode/REFERENCE.md) · [工作区与依赖](editors/vscode/GUIDE.md#workspace-and-dependencies) · [预览](editors/vscode/GUIDE.md#preview) |
| EU4 规则 | [模组开发指南](rules/eu4-guide/README.md) · [规则包](rules/README.md) · [语言语义](crates/rules/LANGUAGE.md) |
| 开发 | [项目架构](CONTRIBUTING.md#architecture) · [开发工具](crates/tools/README.md) · [性能测量](crates/tools/PERFORMANCE.md) |
| 项目维护 | [变更日志](CHANGELOG.md) · [治理约定](GOVERNANCE.md) · [发布手册](RELEASING.md) |

## 参与贡献

欢迎[报告问题或提出功能建议](https://github.com/danxiaogu520/ParadoxCode/issues)。编译、测试和提交改动请参阅[贡献指南](CONTRIBUTING.md)。安全漏洞请按照[安全政策](SECURITY.md)私下报告。

---

ParadoxCode 是采用 [MIT 许可证](LICENSE)的独立开源项目，**与 Paradox Interactive 无关联，也未获得其背书**。相关游戏与品牌商标归各自权利人所有。项目不分发游戏文件、本地缓存或外部规则语料。

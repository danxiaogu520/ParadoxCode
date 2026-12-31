# Localisation and terminology

本指南规定翻译风格与跨组件译名。UI 原文来自源码中的 `vscode.l10n.t` 和 manifest 文案键；
[bundle.l10n.zh-cn.json](bundle.l10n.zh-cn.json) 与 [package.nls.zh-cn.json](../package.nls.zh-cn.json)
保存译文。Webview 文案由 [i18n.ts](../src/i18n.ts) 提供，i18n 契约校验其 fallback 同步。
设置与命令参考从 manifest 和 NLS 原文生成，不手写默认值或命令目录。
修改文案后运行 `npm --prefix editors/vscode run check`。

## 保留英文（不翻译）

| 英文 | 说明 |
| --- | --- |
| ParadoxCode | 产品名 |
| pdc | 语言服务器 crate 名；发行二进制为 `paradoxcode` |
| EU4 | Europa Universalis IV 的通用缩写 |
| EU4dll | 汉化转码库，透明转码的底层机制名 |
| Problems 面板 / 视图 | VS Code 界面元素名，官方中文界面同样显示英文 |
| owner/name | 发布仓库的形式描述 |

## 统一译法

| 英文 | 中文 | 语境 |
| --- | --- | --- |
| Vanilla | 原版 | 游戏原版数据与符号（Vanilla index → 原版索引；Vanilla symbols → 原版符号）。UI 不再保留 "Vanilla" 英文写法 |
| Mod / mod | 模组 | 一律译"模组"，不保留 Mod |
| sprite | 图像 | `.gfx` 引用名级别的资源（sprite name → 图像名）。与 texture 区分 |
| texture | 贴图 | `texturefile` 指向的位图文件（贴图图片、任务树纹理） |
| icon | 图标 | 任务 `icon` 字段语义（任务图标） |
| mission | 任务 | mission tree → 任务树；mission preview → 任务预览 |
| series | 系列 | 任务树的系列（槽位列） |
| slot | 槽位 | 任务树槽位编号 |
| localisation | 本地化 | localisation key → 本地化键 |
| dependency | 依赖 | 依赖模组、依赖索引缓存 |
| workspace | 工作区 | |
| language server | 语言服务器 | |
| diagnostics | 诊断 | |
| walkthrough | 分步引导 | VS Code Walkthrough（不再用"新手引导"） |
| live scan | 实时扫描 | 依赖加载策略之一 |
| persistent index cache | 持久索引缓存 | `.pdcindex` |
| loaded files | 已加载文件 | 侧栏视图 |
| checksum sidecar | 校验和 sidecar | SHA-256 摘要文件 |
| transparent transcoding / transparent encoding | 透明转码 / 透明编码 | |
| decoded view | 解码视图 | `pdcloc://` 视图 |
| raw view / raw form | 原始视图 / 原始形态 | 磁盘上的转码形态 |
| peek | 窥视 | 窥视原始转码形态（临时切换） |
| escape marker / escape triplet | 逃逸标记 / 逃逸三元组 | EU4dll 编码单元 |
| whole-file form | 全文转码形态 | 注释、标识符和字符串均参与转码 |
| encode / decode | 编码 / 解码 | 手动转码命令动词 |
| follow-up completion | 后续补全 | 补全项插入后再次请求建议列表 |
| vanilla index cache | 原版索引缓存 | |

## 内部沟通专用（不出现在 UI）

| 英文 | 中文 | 说明 |
| --- | --- | --- |
| sweep | 全量扫描 | 本地 Vanilla 诊断/性能扫描工具（`tools audit sweep`） |
| golden | 黄金对拍 | `golden_gfx_sprite_semantics` 基准测试 |
| Conclusion | （保留英文） | PR/main 的远端必需检查名 |
| zone | 区 | 脚本区 / 本地化区（script/localisation zone isolation） |
| contract test | 契约测试 | 具体项目以 `package.json` 中的脚本为准 |

## 服务端消息和规则说明

VS Code 在 LSP `initialize.locale` 中发送显示语言。Rust 服务端每次初始化时选择一次语言。
`zh`、`zh-CN`、`zh-Hans` 和其他 `zh` 变体共用简体中文译文，其余语言和未提供语言时使用英文。
更改 VS Code 显示语言并重新加载窗口后生效。`paradoxcode.localisation.preferredLanguages` 只影响游戏文本。

- 固定字符串用 `lang.pick("English", "中文")`。带参数的文案用 `text::localized!(lang, "…", "…", args)`，两个格式串都由 Rust 编译器检查。切换语序时可以使用 `{1}`、`{0}`。
- 从当前 `AnalysisSnapshot` 读取 `ui_language()`。持久化语法树只保存错误类型和源码片段，避免将会话语言写入缓存。
- 诊断代码、脚本标识符、路径、修复内容和协议字段保持稳定。游戏文本和用户注释保留原文。客户端读取 `pdc/ready` 的 `vanillaReady` 判断原版索引状态。
- 悬停、补全和搜索共用[规则说明译文](../../../rules/i18n/eu4/zh-CN/docs/)。每条记录为 `["英文原文", "中文译文"]`，缺少译文时显示英文。中文界面也可用英文原文搜索。修改规则说明时请同步更新译文，保留反引号内的脚本示例。
- [规则分类标题](../../../rules/i18n/eu4/zh-CN/contexts.json)按类别名翻译。运行 `cargo test -p game --test rule_documentation` 检查标题、说明和代码示例。
- 在仓库根目录运行 `cargo test -p pdc --lib tests::i18n` 验证语言选择、诊断和快速修复。

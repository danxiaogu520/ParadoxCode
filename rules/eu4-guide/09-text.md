# 动态文本、成就与前端资料

[指南目录](README.md) · EU4 1.37.5

用条件分支生成本地化时，把具体情况放在前面，再决定缺省时返回通用文字还是空串。

相关规则 · [`custom_locs`](../eu4/common/custom_locs.json) · [`localisation`](../eu4/common/localisation.json) · [`achievement`](../eu4/common/achievement.json)

**给动态文本留一个空回退**　在 `customizable_localization` 中定义下面的国家文本，在本地化字符串里用 `[Root.ExampleWarLabel]` 调用。调用方的 `Root` 要指向国家。

```text
defined_text = {
    name = ExampleWarLabel
    random = no
    text = {
        trigger = { is_at_war = yes }
        localisation_key = example_war_label
    }
    text = { localisation_key = "" }
}
```

为各语言提供 `example_war_label`。战争时使用这个键，和平时走第二项，输出空串。把无条件项放到最前面会遮住战争分支。

## 自定义文本与名称

### `defined_text.random` 与空输出

需要在第一个匹配处停止时，显式设 `random = no`。把特殊条件排在通用回退之前，用 `localisation_key = ""` 可以有意不输出文字。

### `building_<id>_desc`

建筑名称是必需项，说明文字可选。以 `building_<id>_desc` 为描述键。原版大学有实际描述，其他建筑有些只留了范例。

### `GetEventAdvisorName` 等事件顾问文本

这组 `defined_text` 按 `advisor_events_adm` 等国家标记选择名字。调用方需按本次顾问设置标记，事件结束后清理，避免下一次读到旧值。生成异教顾问用的是另一组标记。

### 阶层显示名与回退

原版 `GetNobilityOrFallbackName` 在有该阶层时取动态国家名，否则回到基础本地化键。朝鲜事件另选标记和单独字符串来绕过直接使用阶层占位符的限制。不要把这条特例推广为全局禁止嵌套。

### 动态任务、开局面板和多语言插入点

任务标题和描述都能拆成自定义本地化。开局面板把 DLC 段落插入外层文本，示例要求段尾保留换行。法文还用专门触发器区分动态标签与词形。人格描述应避开对君主性别或头衔的固定假设。

## 开局、成就与前端

### `historial_lucky` 选择顺序

多个候选都达标时，原版将文件中的排列顺序作为选择优先级。整理文件时保留相对位置。

### 成就的地图与属国过滤

绑定固定大洲或省份的成就可在 `possible` 明确排除随机新世界。判断哪些国家算作玩家控制时，原版分别处理直接属国、下一层属国、朝贡例外。这里只是成就写法示例，不能当作 `is_subject_of` 自带递归的依据。

### `dlc_metadata` 的跨文件引用

分类的声明顺序影响显示，`index` 用于按分类排序。`default_category` 和每个 DLC 的 `category` 都要引用已定义分类，`name` 要与 DLC 文件一致。关闭示意图也会关闭对应提示。另查图标、推荐、依赖和隐藏条件。此文件供前端读取，编辑器不扫描该目录。

### `GetReligionNoun` 支持的作用域与缺失分支

原版允许从国家或省份取宗教名词。当前定义明确列出 26 个宗教分支，未提供无条件兜底，包括原版 `hussite` 和 `dreamtime` 在内的其他信仰没有对应分支。新增宗教时要核对这种自行枚举的动态文本及其引用的本地化键。

---

[地图、随机新大陆与教程](08-map.md) · [指南目录](README.md) · [调用原版脚本库](10-library.md)

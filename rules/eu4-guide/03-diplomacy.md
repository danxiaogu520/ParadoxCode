# 定义属国、外交行动与和约

[指南目录](README.md) · EU4 1.37.5

先确定双方是谁，再检查属国属性、条件和费用。界面能显示行动、玩家能提出行动、对方愿意接受是三项检查。

相关规则 · [`subject_types`](../eu4/common/subject_types.json) · [`diplomatic_actions_new`](../eu4/common/diplomatic_actions_new.json) · [`peace_treaties`](../eu4/common/peace_treaties.json) · [`casus_belli_and_war_goals`](../eu4/common/casus_belli_and_war_goals.json)

**继承后覆盖**　在 `common/subject_types` 的新属国类型中，先从已加载的 `vassal` 复制，再改自己的设置。下面是字段片段。

```text
copy_from = vassal
can_be_annexed = no
modifier_subject = clear
```

这会关闭外交吞并并清空继承来的属国修正列表。需要保留原有修正并追加奖励时，去掉最后一行。单独核对 `count` 和 `is_potential_overlord`。

## 复制和扩展属国

### `subject_types.copy_from`

先写 `copy_from`，再写要覆盖的值。放在它之前的赋值可能被复制操作覆盖。`count` 与 `is_potential_overlord` 不会复制。`modifier_*` 默认追加，需替换时先用 `clear`。

### `subject_types` 顶层名称与引用

自定义类型可以新增，用 `new_diplomatic_actions` 等入口使其可达。删除或重命名原生类型仍可能破坏代码依赖。原版用空块前向声明以支持相互引用。检查重复定义时要保留这种用法。

### `has_colonial_parent` / `has_overlords_ruler`

旧触发器会看属性。殖民领和前殖民领判定关联前者，`is_lesser_in_union`、`junior_union_with`、`senior_union_with`、`years_in_union_under` 关联后者。仿制属国应检查这些开关，单改类别名不够。

### 朝贡类属国与独立外交脚本

注释提示同步两个触发器，但其中一个旧名已变。实际应查 `is_subject_other_than_tributary_trigger` 和 `is_free_or_tributary_trigger`，保持两侧对新类型的归类一致。

### `subject_type_upgrades.can_upgrade_trigger`

在属国上检查升级条件，`FROM` 是宗主。普通属国条件也取这个方向。`is_potential_overlord` 单独在候选宗主上检查。

### `opinion_cost_instead_of_favors_cost`

**需要实测的细节**　开关默认 `no`。原版说明显式写 `yes` 可强制使用好感作为代价，即使启用了 Leviathan。测试时要分别检查安装和未安装该 DLC 的两组结果，避免把默认开关值当成实际付款方式。

## 行动与 AI 接受度

### `diplomatic_actions.condition.tooltip`

某一 `condition` 的 `allow` 失败时才显示该条件的自定义提示。省略提示会显示实际条件。扩展内建行动时可叠加多个 `condition`，`effect` 至多一个。自建外交行动另有独立入口。

### `new_diplomatic_actions.is_visible` / `is_allowed` / `on_accept` / `on_decline`

普通触发和效果从发起方看，`FROM` 为接收方。可见、可点击、需对方同意是三个不同判断。强制执行的原版案例无需依赖对方的收信图标。

### `static_actions` / `alert_index` / `alert_tooltip`

`static_actions` 是保留项。索引取自 `messageicons.dds` 帧。原版另提示设置代码会引用 `callaction` 的 10。`requestpeace` 会改写索引并占用 18、23–26，`enforce_peace` 在包围网领袖路径另用 27，`sharemap` 的提示也有特殊处理。不能把表面空洞全分配给新行动。

### `new_diplomatic_actions.ai_will_do`

**需要实测的细节**　这里填写 AI 条件。旧示例称 AI 从不主动发送，但同一文件也有实际的 AI 触发条件。要判断具体行动是否会发起，还要观察游戏是否调度该行动。

### `variable_arithmetic_trigger` / `ai_acceptance.add_entry`

算术条件先执行所有 `export_to_variable`，再按顺序处理其余运算与条件。计算接受度时，每一项先测 `limit`，失败就跳过整项，成功则在末尾读取本项 `ai_value`。

### `check_variable`

原版事件在普通条件中也使用此检查。示例中只许放进算术触发器的批注不能推广到普通变量。对局部临时值要另查可见范围。

## 和约、宣战理由和国家关系

### `peace_treaties` 的谈判双方

脚本和约默认 `THIS` 为取得方，`FROM` 为让出方。仅能用谈判双方，不能把任意第三国或省份设为条款目标。能按省份计价不代表可选指定省份为目标。

### `<id>_desc` / `CB_ALLOWED_<id>` / `PEACE_<id>`

描述可以使用方括号表达式。`CB_ALLOWED` 使用普通文本。`PEACE` 支持 `$TAKER$`、`$TAKERS$`、`$GIVER$` 和 `$GIVERS$`，按取得方和让出方替换。

### `cb_types` ↔ `wargoal_types.peace_options`

原版注释称列表顺序通常影响 AI 求和时的优先级。`ROOT` 为进攻者，`FROM` 为目标。应保留作者顺序，不能解释为严格无条件的选择顺序。

### `wargoal_types.badboy_factor` / `po_subjugate_vassal`

已启用的选项按对应基值应用 AE 与威望倍率。征服附庸有专用选项，原注说明它为特定 CB 提供固定费用和可用性。旧注的 `defines.txt` 应对照现行 `defines.lua`。

### `opinion_modifiers` 的内置区

标有 `HARD` 的内置条目不可随意移除或改名。`consort_regent_marriage_ties` 在界面归到 `consort_marriage_ties` 项下。不要把整份文件所有自建键都视为保留字。

### `great_power_<x>` 与列强余效

可扩展到 `NDiplomacy.NUM_OF_GREAT_POWERS`。最后一档还给最近跌出列强的国家。提高列强数应同步补齐各档修正。

### `add_power_projection` / `mission_rewards_power_projection`

原版建议普通任务奖用此 ID。固定状态、一次性增减后衰减、每月累计、永久条目各有独立路径。数值可能再按收入占比、经济影响、私掠份额、发展度等加权。

---

[界面按钮、政体与 AI](02-government.md) · [指南目录](README.md) · [阶层、议程与议会](04-estates.md)

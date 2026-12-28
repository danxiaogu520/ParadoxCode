# 界面按钮、政体与 AI

[指南目录](README.md) · EU4 1.37.5

自定义按钮要同时核对脚本名、控件名和宿主窗口。政体机制还要从改革中引用，并检查交互显示条件、资源和冷却。

相关规则 · [`custom_gui`](../eu4/common/custom_gui.json) · [`governments_and_reforms`](../eu4/common/governments_and_reforms.json) · [`ai_army`](../eu4/common/ai_army.json) · [`gui`](../eu4/interface/gui.json)

**分段奖励的写法**　把下面这段放到 `common/government_mechanics` 的某个 `powers` 条目内。先确认该资源的取值范围包含两个端点。

```text
scaled_modifier = {
    start_value = 0.125
    end_value = 2.5
    extend_beyond_value = no
    modifier = { discipline = 0.05 }
}
```

分别测 `0.125`、`2.5` 和 `2.501`。超过上端点后，这一段不再维持满额纪律加成。如果希望继续维持，使用 `yes`。

## 从窗口到脚本

### `custom_gui` 与 `interface/*.gui`

脚本的 `name` 必须匹配界面控件。按钮、文本和图标本身还要设 `scripted = yes`。控件必须放在受支持的宿主窗口下，中间可以隔多层普通子窗口。

### `custom_button` / `custom_icon` / `custom_shield` 的 `ROOT` 与 `FROM`

`FROM` 是点击国。`province_window`、`buildings_window`、`state_window` 的 `ROOT` 是所点省份，外交和任务面板是选中国家，`TradeNodeInterface` 是节点贸易中心省份。其余原版示例面板多为 `ROOT = FROM`。应由宿主推断，不能把所有按钮固定为玩家国家。

### `countrydiplomacyview` / `countrydecisionsview`

示例把外交窗口拼成 `countrydiplimacyview`，决议文件写成单数 `countrydecisionview.gui`。实际窗口和文件分别用 `countrydiplomacyview`、`countrydecisionsview.gui`。引用检查应以生效的界面定义为准。

### `custom_button.frame` / `custom_icon.frame`

多个 `frame` 按顺序取首个满足条件的条目。无条件分支放末尾。图标另可读 `frame_variable`，示例没说明两者并用的优先级。

### 任务分支按钮与 AI

原版预览按钮限制了人类玩家，并要求在按钮解锁时为 AI 提供事件等价入口。做互斥任务路线时要检查 AI 能否走到选择逻辑。

## 政体资源与交互

### `government_abilities` 与 `available`

在改革的 `government_abilities` 列表中引用机制，再由机制的 `available` 判断可用性。只建机制文件不会让改革自动获得该机制。

### `unfreeze_government_power` / `has_government_power`

`unfreeze_government_power` 恢复政体点数的变化。`has_government_power` 的 `value` 是最低门槛，等于或超过它都通过。

### `scaled_modifier.extend_beyond_value`

正向和反向缩放共用读取器，都支持这个开关，默认 `yes`。设为 `no` 后，数值超过满额端点就不再延续满额效果，可以用来分段发放奖励。

### `scaled_modifier` / `reverse_scaled_modifier` / `range_modifier`

正向按进度，反向按剩余比例，区间型含两个端点，在范围内全额生效。缩放项可重复，与有序区间的端点要求不同。正向进度的起止相等时只有恰好等于端点才全额。各修正按千分位相乘并向零截断。

### `development_scaled_monthly_growth` / `monarch_power`

月增量按国家发展度除以 `NCountry.COUNTRY_DEVELOPMENT_SCALE` 缩放，原版分母 600。`monarch_power` 选择加入的君主能力种类，省略即不加这部分。基础月增量默认 0。

### `on_max_reached` / `on_min_reached` / `is_good`

抵达机制进度上下端点有各自效果。`is_good` 描述高数值是否有益。注释没有说明连续停在端点是否重复触发，不应承诺单次执行。

### `monthly_<power>` / `<power>_gain_modifier`

新增 `power` 自动产生两种修正，分别影响月增量和 `add_government_power` 收益。两者各自需要本地化和图标。

### `interactions.gui` / `cost` / `cooldown_token`

交互缺省界面为 `government_interaction_type`，自定义模板须保留游戏要填的子控件。`cost` 是门槛且点击后扣除。默认用交互 ID 独立冷却，共用 `token` 可联动，年数按按钮指定。扩容前检查界面。

## 名称、改革与固定入口

### `government_names.*.trigger`

按列表顺序取第一个匹配的称号组。特殊文化、宗教组合应排在宽泛兜底前，否则条目语法正确也不会被选中。

### `access_to_prussian_militarization_flag`

原版为模组预留第一阶段入口。该旗标只是标签或改革条件的替代项，仍受 Domination 与二、三阶段排除条件限制。普鲁士任务的升级分支还单独要求 `prussian_monarchy`，设二阶段标记后调用 `regenerate_government_mechanics`。

### `has_no_religion_specific_government_available`

新增宗教专属改革时同步检查此脚本触发器的排除清单，避免通用 `strengthen_clergy_reform` 同时开放。它是原版可替换脚本。

### `scripted_functions` / `is_possible_hre_province`

这些入口由游戏按特定场景调用，自定义同级名字不保证有调用者。`can_add_province_to_hre` 还调用 `is_possible_hre_province`。`can_have_colonial_nations` 涉及殖民母国及首都殖民区的硬编码判定，单改 `condition` 不足以推断完整结果。

## AI、顾问和将领

### `ai_army.province` / `eval_add` / `eval_multiply`

军队选择分值最低的省。增加分数会降低吸引力。`active` 对应总体倾向，交战国名单、领土变化、跨年、开局和读档后的首个 AI 日更新才重算。原版建议用 `ai_army_tick`，选军队后用 `mapmode` `armyeval` 检查。

### `ai_attitudes` / `ai_personalities`

态度名可以供触发器和效果引用，行为由引擎决定。原版 AI 人格也有固定调用者，新增或改名不能保证会被游戏调度。统治者和将领的性格属于另一套系统。

### `advisor_type.ai_will_do`

顾问选择比较带随机扰动的优先级。注释给出原优先级乘 [1, 2) 的随机数，所以基础权重略高仍可能落选。与生成用的 `chance` 分开解释。

### `leader_personalities` / `LEADER_GAIN_PERSONALITY_BASE_CHANCE`

原版描述每位将领只持有一个特质，战后机会以基础百分比乘获得的军事传统，修正仅作用于该将领所率部队。此处不要沿用统治者人格上限。

## 交互条件与数值精度

### 政体交互的 `potential` 与 `trigger`

交互先检查 `potential`，未通过时不提供原因。通过后再检查资源、冷却和 `trigger`。把可见性条件写在 `potential`，需要解释禁用原因的条件放在 `trigger`。

### `powers.min` / `max` / `default`、`interaction.cost` 与区间端点

原版模板用整数举例，但进度上下限、初值、交互费用和正反向缩放区间的端点都按千分位定点数读取。可以用 0.125 这样的值。读取精度与机制允许的进度区间仍需分开检查。

---

[修改 Defines](01-defines.md) · [指南目录](README.md) · [定义属国、外交行动与和约](03-diplomacy.md)

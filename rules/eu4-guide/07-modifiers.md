# 静态修正、文化与国家资源

[指南目录](README.md) · EU4 1.37.5

静态修正的数值需要连同缩放基准一起看。可以在对应名称上悬停，查看原版如何使用该项。

相关规则 · [`types`](../eu4/core/types.json) · [`modifier`](../eu4/core/modifier.json) · [`modifiers_consolidated`](../eu4/common/modifiers_consolidated.json) · [`cultures`](../eu4/common/cultures.json)

**区分年度增量和当前值**　以下是一项可放在 `common/event_modifiers` 的国家修正。把它授予使用正统性的国家，再分别观察年度变化与当日总值。

```text
example_dynasty = {
    legitimacy = 1
}
```

这里的 `1` 加在年度变化上。若在效果中立即改变当前值，用 `add_legitimacy = 1`。`common/static_modifiers` 里的 `legitimacy` 块则根据当前正统性计算其他加成。

## 预留键与缩放基准

### `static_modifiers` 的名称与空块

引擎按特定键取静态修正，缺失可能记入错误日志。原版为模组保留空的 `resource_depleted`、`gov_rank_4` 至 `gov_rank_10` 等条目。空块本身不证明废弃或可删。

### `development` / `local_autonomy_multiplicative`

发展度带来的陆军上限、海军上限和水手受自治度影响，后两者在非港口由程序置零。自治度乘法项中的陆海军上限修正被标作阶层代码的兼容占位，不能仅靠表面数字推算。

### `same_culture_group` / `culture.primary`

文化联合体有同组文化税收惩罚例外，`primary` 指向文化独立叛军优先考虑的国家。原版税率注释与赋值有出入，保留适用条件，数值以生效定义为准。

### `tolerance` / `intolerance`

正、负宗教容忍分两张表，注意负值方向。异端和异教判定会把国家值与本地值相加，再受各自容量上限约束。真信仰分支另算，不能套同一上限。

### `positive_mandate` / `negative_mandate`

默认 50 为分界，向 100 或向 0 分别达到正、负整套效果。不能把整套负效果乘到所有低于满值的国家。

### `legitimacy` / `horde_unity` / `devotion` / `meritocracy` / `low_meritocracy`

这些静态块以 50 为参照，低贤能块取反方向。`corruption` 则按当前腐败除以 100。不要把静态块名与同名年度增量修正混为一谈。

### `papal_influence` / `church_power` / `fervor` / `karma` / `negative_piety`

教廷影响力、教会力量和热情分别有按资源量缩放的静态块，业力按正负分开。神秘主义取虔诚的负向一侧。`guru_teaching` 每条教诲应用一次。

## 发展度、治理容量与议席

### `country_development` / `land_forcelimit` / `naval_forcelimit`

发展度按 `COUNTRY_DEVELOPMENT_SCALE` 归一。陆海上限块按每 100 单位一份。按原版免费将领系数 1.25 计算，每 80 点上限对应 1 个名额。

### `states_in_hre` / `free_cities_in_hre` / `occupied_imperial`

皇帝按首都在帝国内的非自由市成员和自由市分别取得奖励。另有按帝国内非核心省份计的项。改成员奖励时避免重复计算自由市。

### `over_governing_capacity_modifier` / `under_governing_capacity_modifier` / `reverse_under_governing_capacity_modifier`

三者分别按超出量、已用比例和未用比例缩放。超额 100% 时第一项全额，刚好满容量时后两项分别是全额和零。

### `average_[overseas_]subject_liberty_desire` / `average_global_autonomy`

正向平均值在 100% 时满额，`reverse` 版本此时归零。海外属国按双方首都所在洲不同筛选。另有 `liberty_desire` 静态块为高独立倾向属国提供外交关系位。

## 操练、属国与 AI

### `maintained_forts` / `drilling_armies` / `scaled_trade_league_leader`

各自按合时代要塞相对总发展度、正在操练的兵力占上限比例、贸易联盟成员数缩放。其中操练兵力比例和单团操练度另算。

### `regiment_drill_modifier` / `army_drill_modifier`

单团战斗修正按该团操练度除以 `ARMY_DRILL_MAX`。军队移动读取按兵力加权的平均操练度。开启操练不会立刻给满额伤害，混编时也不能直接平均团数。

### `allow_mercenary_drill`

佣兵团自身或雇主国家提供许可均可。军队至少有一个合格团才通过这一层，之后还查科技、控制、领袖和移动等。按钮亮起不保证全军每团都能获得操练效果。

### `overlord_daimyo_different_isolationism` / `overlord_sword_hunt`

前者由代码并入 `overlord_daimyo_same_isolationism`，后者按每个属国计。避免按独立图标或单一国家加成预估总效果。

### `ai_nation` / `is_great_power`

原版解释了对 AI 额外外交官及将领位的补偿目的，移除会影响 AI 保留短期可用资源。列强静态块还注明人权 DLC 条件，具体版本授权需核验。

## 隐藏用途和外部引用

### 贸易效率、生产效率的静态联动

原版把 `VOC` 舰可用比例和殖民定居机会分别与贸易效率、生产效率挂钩。按百分比换算，不能把表中 0.2 直接当作每一点增加 20%。

### `pronoia_amount_check` / 空事件修正

有些不可选派系与隐藏影响力键专为导出数值保留。也有空事件修正只承担计时。不能靠没有可见属性判定引用无效。

### 河口修正 ↔ `has_river_estuary_trigger`

新增河口类型要同步省份脚本触发器中的枚举清单。仅复制事件修正不会自动让所有检查识别该河口。

### `province_triggered_modifiers` / `submission_to_emperor`

省份触发修正要先通过效果附加到省份，再按条件激活。另一个国家触发修正的原版注释表明，仅满足 `submission_to_emperor` 的 `potential` 就会影响 AI 加入帝国的意愿，不能假定所有 `potential` 只控制展示。

### `custom_country_colors.flag_color` / `textures`

旗色在代码里从 0 开始，紧随行尾的人工编号从 1 开始。原版要求新纹理追加到末尾，插队会改变已有索引含义。

---

[宗教、叛军、人物与理念](06-religion.md) · [指南目录](README.md) · [地图、随机新大陆与教程](08-map.md)

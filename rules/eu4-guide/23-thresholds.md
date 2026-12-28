# 阈值、日期与汇总公式

[指南目录](README.md) · EU4 1.37.5

优先测试恰好等于阈值、刚跨过阈值和空集合三种情况。数值在中间步骤可能按千分位截断。

相关规则 · [`trigger`](../eu4/core/trigger.json) · [`modifier`](../eu4/core/modifier.json) · [`effect`](../eu4/core/effect.json)

例如，下面两个条件合在一起，只允许 1500 年 1 月 1 日通过。把它们放在已有的条件块里，游戏还要实际在这一天求值。

```text
is_date = 1500.1.1
NOT = { is_date = 1500.1.2 }
```

## 均值、年份和关系

### `average_autonomy_above_min`

国家触发器，比较各领有省份当前自治度高出本省最低值的平均百分点是否 ≥ 参数。先用本省上下限夹住原值，再减该省下限，求和后按拥有省份数除，保留千分位。两省分别高出 10 和 30 点时平均 20，原版俄国互动写 20 即满足。读取国家缓存。

### `average_effective_unrest`

国家触发器。每个领有省的叛乱度先与零取大，再合计除以拥有省份数，比较是否 ≥ 整数参数。两省为 −4 和 +6 时，这一均值是 3，普通 `average_unrest` 是 1。负叛乱度省仍计入分母。

### `ruler_consort_marriage_length`

需要有效配偶及可用婚姻日期。取当前年份减婚姻起始年份，再比较是否 ≥ 整数，起始年份不大于 2 时失败。它不核对月日，跨年即可增加一。需要严格周年时用独立日期条件。

### `trade_league_embargoed_by`

在当前国家所属贸易联盟的成员列表中逐一检查。只要参数国家对其中一个成员有禁运关系就返回真，空列表失败。可与只查单国的 `trade_embargo_by` 区分。若只想测盟主，另限盟主身份。

## 改革进度和自治度

### `reform_progress_growth_building` 与 `monthly_reform_progress_building`

计算国家月度改革进度时，`reform_progress_growth_building` 从各属省读修正，乘对应省发展度，再把乘积之和除以全国发展度。`monthly_reform_progress_building` 则累加各省固定值。假设两省发展度为 10、30，在前者给 0.20 时加权项约为 0.05，在后者给同样的值则约为 0.15。该路径读取省份修正，直接给国家同名值的效果尚需确认。

### 月度改革进度的两次倍率计算

正常有发展度时，基础月额约为 `GOVERNMENT_REFORM_YEARLY_BASE_PROGRESS` ÷ 12 × 100 ÷ (100 + 平均自治度)。基础月额和上一条建筑加权项分别乘 (1 + `reform_progress_growth`)，再加 `monthly_reform_progress` 与各省 `monthly_reform_progress_building` 之和，整体乘 (1 + `monthly_reform_progress_modifier`)。中间多次定点截断。这描述取得月增量的路径，宗教等还可能阻止入账。

### `local_autonomy_above_min`

取限幅后的自治度，减去本省最低自治度，再与参数作 ≥ 比较。国家版 `average_autonomy_above_min` 则会汇总各省份的差值。

## 日期、收入与作用域

### `is_date`、`is_month`、`is_year`

`is_date` 检查当前日期是否大于或等于给定日期。单写 `is_date = 1500.1.1` 在次日仍然成立。只要一天可同时写 `NOT = { is_date = 1500.1.2 }`。`is_month` 从 0 起算，`is_year` 也用 ≥ 比较。

### `current_income_balance`

在有效国家作用域下比较收支余额 ≥ 给定阈值。参数取国家时，用同一套余额计算取得对方的值。测试宜覆盖恰好等于和高出一点。

### `num_of_provinces_owned_or_owned_by_subjects_with` 及 `non_sovereign` 版

两者先收本国省份，再递归检查属国。带 `non_sovereign` 的版本在每层按属国类型的 `is_voluntary` 过滤，跳过一个分支也会跳过它的所有后代。每个省份通过全部子条件后计一，达到 `value` 就返回真。州计数走不同流程。

### `remove_fow` 和 `has_removed_fow` 使用 `ROOT`

记录保存在当前国家与 `ROOT` 解析出的国家之间。当前或根为省份时有所有者路径。月份加到当前日期，同一对象只更新到更晚日期。`has_removed_fow` 接受布尔值，检查对应记录是否严格晚于今天。嵌套时 `ROOT` 与 `PREV` 可能不同，当前地图上能看见什么也不足以证明该记录存在。

---

[作战、领袖与佣兵](22-warfare.md) · [指南目录](README.md) · [更新顺序、随机数与 AI](24-timing.md)

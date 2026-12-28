# 内建触发器的判断条件

[指南目录](README.md) · EU4 1.37.5

同名、近义和反向写法可能共用一条判断路径。比较前先查作用域、单位和是否包含等号。

相关规则 · [`trigger`](../eu4/core/trigger.json) · [`modifier`](../eu4/core/modifier.json)

**检查当前需要的兵种**　以下是国家作用域的条件片段。原版在哥萨克政体机制里用这个条件提高 AI 权重。

```text
needs_regiment_type = cossacks
```

游戏把参数与国家当前记录的需求类别比较。1.37.5 读取器接受 `mercenary` 和 21 个特殊类别，包含 `cawa`、`streltsy`、`revolutionary_guard` 和 `man_of_war` 等。名称区分大小写。能被读入的类别未必会被 AI 请求。若想查询已有数量，应使用 `num_of_special_units`。

**查询比较对象**　`tech_difference = 2` 对各科技类别分别计算当前国减 `ROOT` 的等级差，再求和。若 `ROOT` 为没有国家标签的省份，使用其所有者。差值为 2、1、−1 时合计为 2，条件通过。

**识别叛军派系**　`is_rebel_type` 需要当前作用域携带实际派系。省份条件 `has_rebel_faction = REB` 取 `ROOT` 的派系与该省的派系比较。若只想查占领状态，另查控制权。

## 地图、关系和布尔值

### `map_setup`

使用四个完整名称。`map_setup_normal`、`map_setup_historical`、`map_setup_random`、`map_setup_custom` 依次对应地图设置值 0 至 3。编辑器会拒绝自行拼出的其他后缀。

### `steers_trade_to` 与 `receives_trade_steering_from`

这两个名字在本版分别与 `gives_military_access_to`、`receives_military_access_from` 落到相同的创建、求值及提示路径。前者查当前国的通行权关系列表中有无目标，后者对调双方。不要按字面承诺能判断贸易引导。建议用仅有军事通行权、仅有贸易引导的两组存档复测。

### `defensive_pact_with` 与 `truce_with`

两个词在 1.37.5 进入同一分支，都检查双边停战状态。正反提示使用 `HAS_TRUCE_WITH` 和 `HAS_NO_TRUCE_WITH`。需要防御性外交关系时应另查相关条件。

### `receives_trade_power_from`

国家作用域，给出另一国家。检查指定国的贸易力转移关系列表中是否有当前国，即当前国为接收方。与相邻的引导贸易键使用不同关系表。不能由这个布尔条件得出转移比例。

### 八个布尔触发器的 = `no`

**需要实测的细节**　`is_in_important_war`、`ai_wants_raise_cossack`、`ai_wants_raise_rajput`、`uses_devotion`、`uses_horde_unity`、`uses_legitimacy`、`uses_meritocracy`、`uses_republican_tradition` 共用一段读取和求值逻辑。在有效国家作用域中，`yes` 与 `no` 分别读为 1 和 0，最后用无符号的“实际值 ≥ 参数”比较。静态推断写 `no` 可能恒真。把 `yes`、`no`、`NOT = { 同键 = yes }` 放进同一存档对照后再依赖结果。不要类推到其他布尔键。

### `is_in_important_war`、`ai_wants_raise_cossack` 与 `uses_legitimacy` 的正向含义

前者走重要战争判定，涉及战况及属国关系，不能简化为正在战争。哥萨克键调用 AI 的兵种优先选择，并检查首选类别。正统性键检查该政体实际使用的机制，排除游牧、奉献、贤能、共和等分支，再检查君主制。它不比较当前正统性点数。

## 国家状态与科技

### `cb_on_religious_enemies`、`cb_on_government_enemies`、`cb_on_primitives`、`cb_on_overseas`

四个国家触发器分别检查同名内建布尔修正是否生效，再与 `yes` 或 `no` 比较。它们本身不判断目标的宗教、政体、原始状态或海外位置，更不保证对特定对象已经有宣战理由。目标条件要在 CB 脚本中另写。

### `is_tutorial_active` 与 `invasion_nation`

前者与全局教程活动位比对，原版用于屏蔽灾难。后者比较当前国的专用入侵国家标志，原版用于 AI 个性加权。不要按字面把它当成任意进攻方。后者标志的全部写入路径尚未逐一追踪。

### `num_custom_nation_provinces`

作至少 `N` 省的整数比较，数据来源随阶段变化。设计态按国家查自定义国家设计表并数省份，另一分支取实际国家拥有的省份数。不要描述成始终只数由创建器新增的省份。

### `is_primitive` 与 `primitives`

这两个名称走相同的构造和求值路径。国家的原始状态受宗教改革、政体规则和功能条件影响，仅凭科技组或大陆无法判断。

### `neighbors_tech_discount`

任一科技类别达到门槛即通过。逐表读取国家邻国科技费用修正，取其相反数后与参数作 ≥ 比较。原版 0.05 要求至少 5% 的折扣，符号不要写反。科技表加载时会拼接表名和 `_cost_modifier`，这也解释了规则表中的三个额外科技费用键。

## 中心、思潮与计数

### `num_of_centers_of_reformation`

块内给 `religion` 和整数 `count`。在世界级宗教记录中取两个中心计数之和，与 `count` 做 ≥ 比较。计数范围超出本国，不能直接当作某一种中心的单独计数。两项各自覆盖哪些来源尚需验证。

### `provincial_institution_progress`

省份块中 `which` 指定思潮，`value` 给整数进度点，取该思潮索引的省内进度与 `value` × 1000 比较，含等号。原版 `value = 20` 表示 20%，满值写 100。不要与国家接纳比例或 0 至 1 的比率混用。

### `num_of_non_tributary_subjects` 与 `is_voluntary`

只统计关系有效且类型未启用 `is_voluntary` 的直接属国。数量达到阈值即通过。判据不同于能否送贡。原版有 `is_voluntary = no` 同时 `can_send_tribute = yes` 的例子。新增朝贡类属国时应同步检查这两项及脚本触发器。

### `num_of_owned_states_with`、`num_of_states_owned_or_owned_by_non_sovereign_subjects_with`

按国家的州记录迭代，每州以该国在对应地区的第一个自有省份执行子条件，通过一次加一，最后比较 ≥ `value`。长名还遍历 `is_voluntary` 关闭的直接属国各自的州。这里不会为同地区每个省都执行条件，也不应换成按地图地区去重计数。

### `region_for_scope_province`

从当前省份找到所在 `region`，依次将子条件放到各成员省求值。省略 `type` 默认 `any`，任一省满足即通过。`type = all` 碰到不满足即失败。无可遍历成员时 `all` 为真，`any` 为假。

**省份集合从哪里来**

| 写法 | 实际遍历范围 |
| --- | --- |
| `any_capital_province` | 在地图上检查各国的首都省份。只检查本国首都时用 `capital_scope`。 |
| `all_claimed_provinces` | 遍历当前国家有宣称的省份，列表为空也会通过。要确认确实有宣称，另加 `any_claimed_province`。 |
| `every_tribal_land_province` | 部落领地可能包含无人定居的省份。要区分归属，可在 `limit` 里检查 `owned_by = PREV` 或 `is_empty = yes`。 |
| `every_target_province` | 读取根作用域保存的目标省份列表。1.37.5 的执行循环没有检查外层 `limit`，需要逐省判断时，把效果放进带 `limit` 的 `if`。 |
| `random_target_province` | 从同一目标列表抽取。默认单次抽取和 `amount = 1` 的路径都跳过外层 `limit`。显式传入 `type` 且 `amount` 大于 1 时才先筛选候选。抽到后再用 `if` 判断可以阻止执行，条件失败不会重抽。 |

上述目标列表的行为来自 1.37.5 的执行路径。移植到其他调用点前，先确认调用方填入了目标列表。空列表会让 `all_target_province` 通过，`any_target_province` 则会失败。

## 收入、政体与殖民

### `share_of_starting_income`

把当前合资格收入之和与已保存的开局基准乘脚本倍率比较，两者都必须为正，且当前 ≥ 目标。原版 5 指至少五倍。只汇总部分收入栏，不能直接用国库余额、净收益或所有收入项之和替代。

### `is_monarchists_in_power` 与 `has_states_general_mechanic`

前者和 `is_orangists_in_power` 进入同一路径。先要求有该机制，再看阵营值是否严格大于零。没有机制时前者即使写 `no` 也不通过。单独检查机制可用后者，阵营数值的两种命名也共用实现。

### `expelling_minorities` 与 `expelling_minorities_from`

前者用在派出少数族裔的城市，检查是否存在关联省份。后者用在接收人口的未成市殖民地，参数给派出省。原版先保存来源省事件目标，再用后者匹配殖民地。写反方向会导致筛选不到。

### `can_establish_order`

**需要实测的细节**　要求当前省份有对应州，并检查属主和州能否设修会，另有经宗主判断的分支。原版单独排除已有特定修会。直接求值路径未见比较输入布尔值，`no` 与 `NOT` 包裹 `yes` 的等价性存疑。还需在有资格及无资格的州各实测一次。

## 人物、船只与独立倾向

### `is_revolutionary`

检查当前政体及其改革提供的革命属性。省份有革命传播、国家成为革命目标各有独立条件。政体更替后要重新判断。

### `hired_for_months`

雇佣兵团作用域。按当前年、月和雇佣起始年、月换算月份编号作差，再比较 ≥ 参数。跨到下一个月就会改变结果，并不等待满 30 天。原版把它与 `template` 放在 `any_hired_mercenary_company` 内。

### `has_advisor_type_in_pool`

提供一个顾问类型 ID，检查本国候选池中是否有该类型的顾问。候选人可以尚未任职。顾问姓名、等级和君主点数类别都不能替代类型 ID。

### `has_spare_flagship_capacity`

将 `max_flagships` 对应值转为整数容量。现有舰队中计入的旗舰和相关在建旗舰之和严格小于容量才有余位。造舰检查按建造国标记识别项目，还可能遍历属国省份。只查 `has_flagship` 会漏在建项目。

### `has_liberty_desire_modifier`

用独立倾向临时修正的定义键匹配该国当前列表。检查是否存在，不比较数值或剩余时长。原版例为 `bestowed_gifts`。与一般国家事件修正、独立倾向阈值检查分开。

---

[统一度、宗教互动与传教](16-faith.md) · [指南目录](README.md) · [内建效果与议席奖励](18-effects.md)

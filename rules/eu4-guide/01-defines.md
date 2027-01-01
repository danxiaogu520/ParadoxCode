# 修改 Defines

[指南目录](README.md) · EU4 1.37.5

改动前先核对完整分区名、单位和读取精度。这里省略共同前缀 `NDefines`。名称中的星号表示一组键，实际写入时要换成具体名称。

相关规则 · [`defines`](../eu4/common/defines.json)

下面是两个独立的覆盖示例。写在模组的 `common/defines/*.lua` 中，按需选择相应行。修改全球名额时还要检查已有标签分配和开局兼容性。

```lua
NDefines.NGame.MAX_CLIENT_STATES = 80
NDefines.NDiplomacy.MAX_CLIENT_STATES = 12
```

第一行把全局仆从国标签池设为 80，第二行把单个国家的仆从国上限设为 12。想把单国上限调到 12，只写第二行即可。

## 全局容量与早期配置

### `NGame.MAX_CLIENT_STATES` 与 `NDiplomacy.MAX_CLIENT_STATES`

两个分区都登记了同名键。`NGame` 默认为 100，参与国家对象分配，限制仆从国标签池。`NDiplomacy` 默认为 10，限制单一国家的仆从国数。原版 `00_dummy.lua` 将后者改为 20 的示例有效，不能因前者同名就替换分区。

### `NGame.MAX_GOVERNMENT_REFORMS_PER_TIER`

原值 16 是界面容量保护。增加每层改革数前先扩充 GUI 对应位置，单改这个整数有崩溃风险。16 不能当作任何模组都不可更改的上限。

### `NEconomy.CARAVAN_FACTOR`

商队力量计算需要用发展度除以这个值，必须避开 0。即使数值格式正确，分母也可能无效。

### `NGame` 中的七个标签池

殖民领、仆从国、阶层国家、联邦国家、贸易城市、自定义国家和观察者各有名额。1.37.5 读取后会把每项限制在 0 到 100，写成 105 也只能分到 100。这个范围只适用于上述七项。

动态标签从 `00` 开始编号。下表按原版启动时的默认名额列出范围。

| 国家类型 | `NGame` 中的键 | 默认名额 | 默认范围 |
| --- | --- | ---: | --- |
| 殖民领 | `MAX_COLONIAL_NATIONS` | 75 | `C00`–`C74` |
| 仆从国 | `MAX_CLIENT_STATES` | 100 | `K00`–`K99` |
| 阶层国家 | `MAX_ESTATE_COUNTRIES` | 50 | `E00`–`E49` |
| 联邦国家 | `MAX_FEDERATION_COUNTRIES` | 20 | `F00`–`F19` |
| 贸易城市 | `MAX_TRADING_CITIES` | 75 | `T00`–`T74` |
| 自定义国家 | `MAX_CUSTOM_COUNTRIES` | 75 | `D00`–`D74` |
| 观察者 | `MAX_OBSERVERS` | 10 | `O00`–`O09` |

LSP 会列出 `F00`–`F99` 和 `T00`–`T99`。例如 `F20` 至少要有 21 个联邦名额。即便预留了名额，也要先用 `exists = F20` 确认当前存档里有这个国家。单个国家能设立的仆从国数量另看 `NDiplomacy.MAX_CLIENT_STATES`。

### `NGame.AGE_USHER_IN_TIME` / `GREAT_POWER_FRENZY_*`

时代过渡、列强竞争升温用月。`START` 是最迟起始日期，`QUICKSTART` 允许过强阵营触发提前开始。

### `NGame.SIZE_LIMIT_FOR_ISLANDS` / `DAYS_BEHIND_*`

岛屿大小阈值以像素计。联机按最慢玩家落后的游戏天数分别降速或暂停。

### `NGame.RNW_MERC_COMPANY_*`

随机新大陆按区域生成佣兵。发展度系数、骑炮占比各有上下界，随机名称需要成套 `RANDOM_MERCENARY_NAME` 加序号的本地化。

## 外交、国家和经济

### `NDiplomacy.UNCONDITIONAL_SURRENDER_MONTHS`

投降后影响和平呼声的等待月数，负值关闭这项机制。

### `NDiplomacy.AE_PROVINCE_CAP` / `PEACE_COST_DEMAND_PROVINCE`

单省发展度上限同时用于侵略扩张与战争分数费用。索取省份的基础费用也供吞并使用。调整这两项会影响多个和平条件。

### `NDiplomacy.PO_*` / `ALLY_*`

和平选项基值从胜方视角定义，败方通常反向，逐项检查例外。`PO_RETURN_CORES_AE` 限胜方附庸收回核心。非共同参战方有独立费用与 AE 倍率。

### `NDiplomacy.MONTHS_BEFORE_TOTAL_OCCUPATION` / `MIN_RELATIONS_TO_*`

仅占领战争领袖就达到 100 分有开战时长门槛。结盟与支持独立的最低好感要求检查双方。

### `NCountry.CORE_LOSE_PRIMARY_CULTURE_TAG` / `MAX_NATIONALISM` / `MIN_NATIONALISM`

核心丧失期限以年计，主文化代表国的 -1 表示永不丧失。后两项限制脚本增减的额外分离主义，不约束征服来源。

### `NCountry.HIGH_LIBERTY_DESIRE` / `REBEL_ARTILLERY_INCREASE_LEVEL_2_SIZE`

独立倾向阈值也用于警报。叛军第二档炮兵比例增量独立计算，不能与第一档相加。

### `NCountry.PARLIAMENT_SCALED_MODIFIER_DEFAULT_PERCENTAGE` / `ESTATE_PRIVILEGES_MAX_CONCURRENT`

议题所指阶层不存在时，缩放改用兜底比例。修改阶层并发特权数还要检查 `NAI.ESTATE_MAX_PRIVILEGES`，AI 有单独目标。

### `NEconomy.INFLATION_FROM_PEACE_GOLD` / `MISSIONARY_MAINTENANCE_DEVELOPMENT_CAP`

前者按取得金额折合的月收入计算，卖省也用。后者截断用于传教维护费的计费发展度。

## 军队、船只与佣兵

### `NMilitary.SLACKEN_MIN_AP` / `SLACKEN_MAX_MP_PERCENTAGE` / `MERCENARY_REINFORCE_COST_MULTIPLIER`

专业度下限与人力占比各有自动关闭条件。默认占比 0.95 表示 95%，两项分别用 −1 取消对应检查。佣兵增援在原版 −1.0 配置下免费。相同数字在不同键下含义不同。

### `NMilitary.*_REGIMENT_MANPOWER_COST` / `*_SHIP_SAILORS_COST`

陆军招募按千人，船只消耗水手按人。佣兵后备人力系数还要乘每团 1,000，混用会相差三个数量级。

### `NMilitary.INFANTRY_BREAKTHROUGH` / `CAVALRY_BREAKTHROUGH`

0 至 1 的试验性概率，击败前排后有机会把后方炮兵拉到前排。原版两项为零，注释不能证明非零配置在此版本可用。

### `NMilitary.OVERRUN_FACTOR*` / `MIN_RECRUIT_TIME_MODIFIER`

可撤离和不可撤离战斗用不同碾压倍数，注释要求整数。招募时间下限是基础时间的倍数。

### `NMilitary.*_SUPPRESSION`

步骑炮每团镇压值还要与 `friendly_regiments` 静态修正联动，省份有总上限。只调兵种数值可能得不到预期叛乱度。

### `NMilitary.WARDEC_COBELLI_FOR_*`

九个开关分别控制盟友、包围网、信仰守护者、保障、皇帝、宗主、贸易联盟、部落联盟和警告能否因共同参战方的关系让其他国家加入战争。关闭时只对主目标生效。

### `NMilitary.MINIMUM_MERCENARY_HIRE_PRICE` / `LOOTED_RECOVERY`

雇佣价格修正下限为零才允许免费。劫掠恢复按每月分数表示，转百分比须乘 100。

## AI、图形和开局

### `NAI.AI_USES_HISTORICAL_IDEA_GROUPS`

0 时按 `ai_will_do` 选理念组。自定义或随机开局不用历史组，即便改变此开关也要单独测试。

### `NAI.AI_BUY_PROVINCE_*` / `VASSAL_BUY_ANY_PROVINCE`

两组过扩门槛面向属国和非属国，计入待购省份，当前过扩为零时有例外。附庸购买宗主省份的兴趣另受开关控制。

### `NAI.DEVELOPMENT_CAP_BASE` / `DEVELOPMENT_CAP_MULT`

AI 判断省份是否已超过开发目标时，取固定门槛和原始发展度乘倍率两者较大者。

### `NAI.DIPLOMATIC_ACTION_RANDOM_FACTOR` / `*_SCORE`

随机因子是相对权重，1 对应一半，2 对应三分之二。发起有最低门槛，断绝则要低于另一门槛。

### `NAI.PEACE_TERMS_*`

过度扩张相关的 `MIN_MULT` 对应 99%，`MAX_MULT` 对应 0%，核心省例外。`EMPEROR_RELEASE_PRINCE` 是加数。缺适用宣战理由、相邻性和兴趣也有路径限制。

### `NAI.*_STRENGTH_FACTOR_*` / `COMBAT_PIP_IMPORTANCE`

这些系数服务于 AI 估算。士气约按 1.32 次幂，伤害类按 0.34 次幂，训练有单独近似。火力与冲击分阶段，士气点两阶段都计。改变展开中心须一起重算系数。

### `NAI.FOREIGN_MINISTER_*` / `*_BASE_AI_DESIRE`

`FOREIGN_MINISTER_IGNORE_DISTANCE_BASE` 和 `FOREIGN_MINISTER_BASE_PROVINCE_COUNT` 先缩小每天要评估的外交对象范围。多项预算决策会按预算与成本之比调整意愿。还款另扣其他贷款并考虑贷款笔数。

### `NGraphics.CARTESIAN_TO_HAVERSINE_DISTANCE_PROPORTION`

0 为球面距离，1 为平面距离，中间插值。名称容易让人把端点理解反。`DRAW_BORDERS_CUTOFF` 和 `DRAW_MAP_NAMES_CUTOFF` 则被标成标准构建未用，需复核。

### `NFrontend.TIME_FROZEN` / `NReligion.CONVERSION_ZEAL_DURATION`

开场镜头应留非零停顿，否则画面可见前动画就已开始。宗教转换保护期按日计。两者的单位不能从数字类型推出。

### `NReligion.APPOINT_CARDINAL_*` / `SIKH_GURU_MAX_CHANCE`

枢机任命费用分别受全球人数、目标国人数及最低成本控制。上师机会值表示掷骰面数，需先换算才能得到概率。

### `NNationDesigner.IDEAS_*`

同一类别占比过高会产生惩罚。各理念可以在脚本里单独指定等级成本和最高等级，未指定时才用这里的默认值。

## 读取表与重复项

### 写在原版 Lua 中却未确认生效的 13 个键

**需要实测的细节**　以下键会收到 `schema.unknown-field`。1.37.5 的读取表没有对应条目，静态检查也未发现同名独立字符串。仍可能存在动态读取或改名，先通过单键对照验证实际效果，再决定是否依赖它们。

- `NDefines.NDiplomacy.MARCH_BASE_DEVELOPMENT_CAP`
- `NDefines.NDiplomacy.PO_ANNEX_PRESTIGE`
- `NDefines.NCountry.NUM_PARLIAMENT_ISSUES`
- `NDefines.NCountry.PS_DEMAND_NON_WARGOAL_PROVINCE`
- `NDefines.NCountry.LIBERTY_DESIRE_GREAT_POWER_VASSAL`
- `NDefines.NCountry.RAZE_PROVINCE_CONQUERED_TIME_LIMIT_MONTHS`
- `NDefines.NEconomy.EMBARGO_MERCANTILISM_EFFICIENCY`
- `NDefines.NEconomy.LARGE_COLONIAL_NATION_LIMIT`
- `NDefines.NEconomy.EXPELLING_MINORITY_COLONIST_COST_FACTOR`
- `NDefines.NEconomy.USE_COLONIZER_RELIGION_ON_COLONY_COMPLETION_WITH_COLONIST`
- `NDefines.NEconomy.USE_COLONIZER_CULTURE_ON_COLONY_COMPLETION_WITH_COLONIST`
- `NDefines.NMilitary.BASE_COST_MODIFIER`
- `NDefines.NMilitary.HUSSARS_MANPOWER_COST_MODIFIER`

### `START_YEARLY_INFLATION` / `MAPMODE_RELIGIOUS_LEAGUE_RELIGION_G`

这两个完整键在原版各写了两次，两次的值相同。按完整键检查覆盖顺序，不要把重复的 `G` 自行改成一个未登记的颜色键。

## 国家状态和地图

### `NCountry.CLEAR_PROVINCE_*_ON_CLEAR_OWNER`

把省份拥有者清为无主时，变量、旗标、保存的名字各有独立开关。默认三项均为 1，原注指示把对应项改为 0 可保留。普通两国之间直接割让应单独验证，不能把所有权变化一概视为清空。

### `NCountry.CIRCUMNAVIGATION_PROVINCE_1` 至 `_6`

环球航行有外交科技要求和六个具体海区 ID。第 3、4、5 项的注释重复写夏威夷，实际 1697、1398、1446 分别对应夏威夷海岸、苏禄海和非洲之角。改图时按定义和本地化核对六个 ID。

### `NGraphics.RIVER_MEMORY_BUFFER`

原版建议扩张河流数据时一并增大缓冲区。默认值 250000 的精确计量单位未由注释给出，不能直接当作最大河流条数。

### `NCountry.ADVISOR_MIN_DEFAULT_AGE` / `ADVISOR_MAX_DEFAULT_AGE` / `SCRIPTED_ADVISOR_DISCOUNT`

脚本生成顾问未指定年龄时的默认界限是 18、60。`discount = yes` 读取费用倍率，默认 0.5。最低任期之后的死亡机会参数越大，日死亡概率越低。

### `NEconomy.BANKRUPTCY_BUILDING_DESTRUCTION_THRESHOLD`

破产只追溯最近若干年建成的建筑，默认 5 年。0 明确关闭这项拆除机制。定制建筑和破产连锁效果时，应分别考虑原生拆除和脚本拆除。

### `NGui.DELAY_ACCEPT_EVENT` / `DELAY_ACCEPT_CALL_TO_ARMS`

正值按现实秒数短暂禁用事件选项、应召按钮，默认各 0.5 秒。相邻的 `AUTO_SELECT_EVENT_MONTHS` 按游戏月计算。联机界面和暂停行为应区别处理。

## 外交、和约与属国

### `NDiplomacy.CONDOTTIERI_MIN_DURATION` 与 `NAI` 的参战值

协议最短期也是预付且不可取消期。AI 对实际参战另有按月衰减、警告和解约门槛，原注说明衰减计算不按团数归一。君主特质、邻国与是否对阵玩家的送兵限制各有开关。

### `NDiplomacy.TRADE_LEAGUE_MIN_PRESTIGE_*`

维持领袖与接任领袖的威望门槛不同，默认分别是 −50 和 20。另有按对领袖好感决定 AI 退盟的门槛。

### `NDiplomacy.DISHONORABLE_PEACE_MONTHS` / `DISHONORABLE_PEACE_WARSCORE`

开战后早期单独媾和看个人战争分数。默认高于 −10 且仍在 12 个月窗口内会触发声望处罚。把月数设为 0 可禁用。拒绝应召的声望惩罚常量也被这里引用。

### `NDiplomacy.FAVOR_GAIN_*` / `TRUST_PENALTY_FOR_NO_LAND`

分地人情受战争分数费用、实分相对参战贡献影响。支援战争的人情比较贡献与实力。少分地的信任处罚会随差额变化，另有单独媾和的处罚。

### `NDiplomacy.GREAT_PROJECT_WARSCORE_COST_MODIFIER` / `DEFENDER_AE_MULT`

每个大工程带来的分数成本增量按注释相加，默认两个增 66%。防守方侵略扩张倍率有 `mutual` 宣战理由例外，移植 CB 时要检查。

### `NDiplomacy.DIPLOANNEX_LIBERTY_THRESHOLD` / `AGITATE_FOR_LIBERTY_RATE`

附庸独立倾向达到门槛就会令外交吞并进度为零。煽动独立期间的增量与结束后向零回落共用月速率。临时独立倾向另有 `MONTHLY_LIBERTY_DECREASE`。

### `NDiplomacy.THREATEN_WAR_*` / `BREAK_ALLIANCE_*`

同盟相对实力达到起点才计算相应接受度斜率，正项限 +100。威胁战争的包围网项限 −1000。拆盟的怨恨另有 −100 下限和按月持续期。

### `NDiplomacy.AUTODIPLO_TARGET_NEIGHBOURS_*` / `SPY_DISCOVERY_COOLDOWN_MONTHS`

自动外交官既会放弃关系过差者，也会跳过已改善到上限者，后者看已经改善的量。间谍行动失败后的冷却针对对应国家，单位月。

### `NCountry.CONTRIBUTE_TO_CAPITAL_MIN_DEV_RATIO` 与 `EXPLOIT_ADM_INCOME`

按原版说明，向宗主首都贡献发展度时，属国发展度要大于宗主发展度乘该系数，默认系数为 0.5。剥削税基所得的 60 表示月收入份数，240 是另一个按月计算的冷却期。

## 国家结算和军队编制

### `NCountry.YEARS_UNTIL_BROKEN` / `REBEL_BREAK_*_SET`

叛军持续占据首都至国家崩溃按年计。崩溃后的稳定与厌战参数是直接设置的目标值，按增减量使用会调错方向。

### `NCountry.RAZE_UNREST_DURATION` / `DEBT_LIMIT_*`

焚掠造成的叛乱度和对前拥有者的负面关系修正共用年限。三类君主点数负债下限只针对允许透支的行为，外交默认 −999，行政与军事默认 −100。

### `NCountry.LAGGINGTECH_CORRUPTION` / `INNOVATIVENESS_ENABLE_*`

科技不平衡腐败按最高与最低等级差计年增量。创新度惩罚分成任一科技落后即罚，以及按落后类别逐项累计两个开关，另查领先状态。

### `NCountry.REVOLUTION_EMBRACE_MIN_*` 与 `REVOLUTIONARY_ZEAL_SUPPORT_REBELS*`

接纳革命的传播门槛按州发展度计算，另有国家发展度门槛。通过战争支持他国叛军与普通支持叛军的热情收益分别按发展度乘不同系数。

### `NEconomy.GOLD_MINE_DEPLETION_CHANCE` / `CAPITAL_MAX_AUTONOMY`

金矿枯竭机会按每年、每个超过阈值的生产等级考虑。仅凭注释不宜把 0.1 写成固定年概率。首都自治度还有独立上限，默认 0。

### `NMilitary.ARMY_DRILL_SKILL_MONTHS` / `MINIMUM_DRILL_DECAY_MODIFIER`

前者在满陆军上限训练时表示平均多久提升能力，0 关闭。衰减修正下限需允许负数，超过 −100% 的衰减才可能变成训练增长。同时核对实际衰减的上下界。

### `NMilitary.REGULAR_LEADER_POWER` / `EXPLORER_LEADER_POWER` / `FORT_FLIPPING_TIME`

将军与提督使用普通档，征服者与探险家用探索档。两者影响总点数。影响区内堡垒恢复无人干预的省份控制权按天计。

## AI 的预算和行动时点

### `NAI.ACCEPTABLE_BALANCE_*` / `MAX_CAV_PERCENTAGE` / `NOMINAL_ARMY_SIZE_MULTIPLIER`

友军已交战时会替代进攻倍率。骑兵比例是动态计算后的上限。名义军队规模只改变每支部队的期望编制，不直接扩大总招募量。

### `NAI.POWERBALANCE_DISABLE_VERSUS_*` / `GREAT_POWER_ACTIONS_DISABLE_VERSUS_PLAYER`

将 AI 或玩家选为均势威胁分别有开关。避免直接损害玩家的列强行动是另一项。原注限定直接目标，间接参战等关系要单独考虑。

### `NAI.DEFICIT_SPENDING_MIN_MONTHS*` / `BUDGET_STEAL_THRESHOLD`

赤字支出按储备能覆盖的月亏损数控制。默认一般 6 个月，和平且无叛军、无厌战时 48 个月。预算跨项挪用看优先级倍数，训练预算看结余。

### `NAI.ADVISOR_BUDGET_THRESHOLD` / `MAX_BUILDING_COST_INCOME_MONTHS`

顾问雇用看是否负担得起增加后的维护费。解雇另有负债条件。存在便宜方案时，AI 会放弃为超出若干月收入的建筑存钱。贸易公司投资另看国库相对费用倍数。

### `NAI.PEACE_TIME_*` / `PEACE_STALLED_WAR_*`

战时计时影响有最大月数，顽固期内外倍率不同，后段只作用于正战争热情。过去一年战争分数变化不超过 3 即满足原注的停滞标准，停滞时长再削减正热情。

### `NAI.DIPLOMATIC_ACTION_*` 的替代与惯性

伪造宣称的皇帝倍率不与普通神罗内倍率叠乘。贸易力量要求有共同节点价值门槛，同盟另改门槛。更换联邦时新分数需要比现有方案好到一定程度。

### `NAI.INVADING_BRAVERY` / `INVADING_MAX_AWAY_RATIO` / `MIN_DAYS_AFTER_TRUCE_ENDS`

海上入侵先比较守方实力与进攻方实力之比，外派上限按实力比例计算。选运输船时还会考虑距离、现有任务和本土舰队。停战结束后 AI 宣战另等若干天，默认 5 天。

### `NAI.FORT_MAINTENANCE_CHEAT` / `FORCE_MARCH_ALWAYS_SIZE`

**需要实测的细节**　原注把前者标为曾在原版启用的维护费优待，当前值 0。后者虽有值 10000，注释注明逻辑停用。两项都需区分登记、当前值与是否实际执行。

## 宗教、创建器与特殊建设

### `NReligion.AUTHORITY_FROM_DEVELOPMENT` / `SACRIFICE_COOLDOWN`

权威收益乘受自治度影响的发展度。献祭来自同一国家的统治者或继承人共用按年冷却，造成的独立倾向按人物身份分别设定。

### `NReligion.EXPEL_RELIGIOUS_MINORITY_THRESHOLD`

**需要实测的细节**　原注把 −0.1 描述为驱逐宗教少数人口的最低改宗机会。实际资格路径还检查宗教狂热与省份状态，现有材料不足以据此单独断言可驱逐。需在门槛上下比较。

### `NNationDesigner.DEFAULT_MALE_CHANCE` / `ALL_MALE_MALE_CHANCE`

**需要实测的细节**　创建器按开局统治者和继承人的性别组合给出默认概率。`ALL_MALE_MALE_CHANCE` 的名称和数值指向男性概率，旁注却写女性。可用两人均男性、均女性和混合三组对照检查生成结果。

### `fixed_capital` 与 `NCountry.PLAYER_CAN_MOVE_FIXED_CAPITAL`

固定首都限制生效时，位于指定省的国家不能迁走，首都在其他省份的国家只能迁回。`PLAYER_CAN_MOVE_FIXED_CAPITAL` 非零时，人类玩家跳过这项限制，默认值为 1。仍要检查其他迁都条件，费用计算也要单独核对。

### `NCountry.SIBERIAN_FRONTIER_DAILY_BASE` / `SIBERIAN_FRONTIER_DAILY_RANGE`

键名写 `DAILY`，同行注释提醒按月。在正常建设、拥有者匹配且没有特殊加速时，增长分支检查传入日期的零基月内日序是否为 1，即当月 2 日。正范围下增量为 `BASE` 加随机数对 `RANGE` 的余数，默认 5 到 15，`RANGE` 为 0 时只加 `BASE`。该分支最后将人口限制在 0 到 1000。不要与按年错开的 `on_siberian_pulse` 混用。

---

[指南目录](README.md) · [界面按钮、政体与 AI](02-government.md)

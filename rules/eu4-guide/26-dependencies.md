# 移植原版内容时的配套修改

[指南目录](README.md) · EU4 1.37.5

原版条件经常分散在多个文件里。复制一个奖励时，沿着定义、预览、执行和清理四处找引用。

相关规则 · [`types`](../eu4/core/types.json) · [`events`](../eu4/events.json) · [`estates`](../eu4/common/estates.json) · [`buildings`](../eu4/common/buildings.json)

**把显示的奖励和实际写入分开检查**　将以下片段放在国家事件的选项效果中。

```text
tooltip = { add_prestige = 2 }
hidden_effect = { add_prestige = 2 }
```

上面一行生成提示，下面一行实际执行。让国家威望远离上限，点击后应只增加 2。移植时若只保留上面一行，玩家能看到奖励，实际数值不会增加。

## 固定省份、DLC 和按钮

### 柏林省份 50 与 `have_berlin_wall`

炮击围城时，执行路径在有围城对象时把目标省份 ID 与 50 比较，命中后设置国家标记 `have_berlin_wall`。成就 219 的 `happened` 读取该标记。改图只换历史、名字或成就文本，会让检查继续指向旧编号。

### `is_janissary_modifier` 与 Cradle of Civilization

**需要实测的细节**　选择器出现就生效，存在多个时以最后一个兵种选择器为准。原版还警告缺少该 DLC 时可能忽略选择器，使维护费等变成全局效果。读入选择器的行为已确认。要判断缺失 DLC 的影响，需关闭 DLC，比较普通团和禁卫军的实际维护费。

### `government_interaction_button` 的占位图

原版说明按钮初始化需要有效的 `quadTextureSprite`，否则可能触发断言。随后互动图标会覆盖占位图。只有互动独用对应资源时才显示资源条和边框。换皮应保留初始化所需的资源。

### `hidden_size_of_window_without_rights_of_man`

属国页缺少 Rights of Man 时，会用这个隐藏控件的 `sprite` 替换 `background`。改窗口尺寸或背景要同时维护两份，并在关闭 DLC 后复查。

### `courthouse` 和 `town_hall` 的首都地区条件

法院和市政厅在建造方的首都所在地区都把 AI 权重乘以 0。原注用法院统称这一限制。实际写法在 `ai_will_do` 的 `modifier` 里切到 `area_for_scope_province`，按 `is_capital_of = FROM` 判断。它限制 AI 选择，玩家建造资格另查。

## 和约、政体与脚本库

### `po_claim_norwegian_throne` 与 `po_claim_elector_role`

两个和约都按脚本战争的特定前提设计。挪威案例为保留联统形式，先检查 `NOR` 与 `FROM` 的关系，再独立并重建联统。选侯案例要求对方是皇帝、己方有选侯属国，再随机挑一个合格属国移走选侯身份。移用前应重写允许条件和目标选择。

### `native_sponsor_scope` 与迁徙副作用

原住民改革先安置未被持有的部落土地，再确认赞助国存在，执行 `on_native_government_change_effect`、更换政体、接纳对方思潮，最后扣 350 改革进度。作者用这套顺序避开迁徙逻辑。数值属于这一项改革。

### `restore_country_name_effect` 与 `clear_primary_cult_bonus`

前者只在有 `is_hanseatic_league_flag` 时调用 `restore_country_name` 并清标记，其他改名流程直接调用可能无效。后者仍有定义，但原版作者已标为废弃。

### `complex_dynamic_effect` 与 `combined_effect` 的参数名

普通版按 `if` 和 `else_if` 顺序取首个满足的奖励，最多十组。`_without_alternative` 版逐项执行。第八组预览读取 `eighth_*`，实际执行和合并判断读取 `eigth_*`。第九组都用 `nineth_*`。可选的 `combined_effect` 同时展开十组条件。即使只传少数组，也要检查合并分支缺参，并对照预览和实际发奖。

### `create_new_internal_consort_effect`

国家效果要求 Rights of Man 且尚无配偶，来源国家用 `ROOT`。原版明确提醒，需要在多个选项中分别展示不同随机配偶时，避免反复调用这个包装效果。

## 特权、继承和战争

### `apply_estate_monopoly_modifier` 与 `remove_estate_monopoly_modifier`

在省份作用域传入 `privilege`。授予端检查拥有者特权并拼接 `$privilege$_mod`，持续时间 −1，撤销端按同样的名字移除。原版部分垄断特权因 AI 不易退出而置零权重，恢复 AI 选择前要检查撤销和到期事件。

### `define_ruler` 与继位危机的重入

议会派叛军在 `define_ruler` 前设置 `no_new_succession_crisis_if_pretender_rebels`，完成后立即清除。继位事件把这个国家旗标放进否定条件，避免立新君时再生成一轮觊觎者。异步转发时要重新考虑旗标存续期。

### `sheik_ul_islam_effect` 的延迟事件去重

短期连续继位时，先检查并设置 `had_sheikh_ul_islam_event`，再把 `muslim_school_events.2` 以 `days = 45`、`random = 7` 排队，由事件清标记。若重写触发条件导致事件不再执行，应补查队列失效后的清理路径。

### `burgundian_succession_crisis` 的隐藏状态

这个持续时间 −1 的隐藏修正既调整生育，也作为勃艮第继承事件的条件。为调整生育移除整个修正会同时阻断依赖它的事件。

### `on_battle_won_unit_effect` 的损失分母

奥斯曼衰败分支先检查统治者带队及 `land_units_lost` 至少为 1，避免全歼场景误减衰败。击杀与损失各除以 1000 后，损失再加 1 才作除数。这个保护会改变所有比例，例如各 1000 人时结果为 0.5。

## 提示、条件与事件时序

### `set_in_empire` 与永久退出神罗

瑞士事变注明脚本退出时皇帝不会自动得到相关宣称。事件先遍历仍在帝国的自有省份并为皇帝添加宣称，再执行退出并设 `permanently_left_hre_flag`。`can_join_hre` 单独读取此旗标，永久限制需要配套条件。

### 延迟事件、`immediate` 与玩家点击间隔

继位后投递的事件需要为摄政、篡位或政体变化准备备用描述。引用顾问前应重查是否在职。玫瑰战争把关键状态推进到 `immediate`，避免玩家在选项未点时先击败叛军，破坏灾难流程。

### 展示作用域与实际奖励的目标

匈牙利事件为了提示效果故意调整 `tooltip` 内的目标，东吁任务为无天命机制者提供手写提示，阿拉伯任务借 `capital_scope` 让省修正可见。检查实际获益者应继续看 `hidden_effect` 和后续事件。

### `monument_triggered_highest_tier_event_flag` 的粒度

注释按单个大工程描述去重，实际以 `type = any`、`tier = 3` 选择省份并设置省旗标。多个项目同省时会共享这道门槛。项目搬迁后是否还能触发要继续检查目标省的状态和其他条件。

### `shalosh_regalim_modifier` 的两份提示

原版把本地生产效率 0.1 藏在事件效果中。改数值时同时核对畜牧省的 `passover_tooltip` 和谷物省的 `shavuot_tooltip`。两处都单独写持续时间 365 天。

## 工业化、宗教和议题

### `province_viable_for_industrialization_events_trigger`

工业化事件头注说与首都陆路相连或同洲，当前触发器实际检查首都所在地区或与首都同洲，另要求建州、启蒙 100 及 `NOT = { devastation = 1 }`。工业化正反两个脚本触发器均跳过运河和农业革命旗标，新加分支需单独处理。

### `task_requirements` 的替代成功路径

拉杰普特议程为简化常见提示，选择性显示把目标省改为本国文化的要求。如果目标文化已被拥有者接纳，另一分支也可判为完成。移植任务时应保留分支和自动完成检查。

### `reform_religion_button` 与 `flavor_inc.28` 要同步修改

印加宗教改革互动实际加 25 点 `divine_authority`、减 1 稳定度、加 3650 天的修正并在首都产生规模 3 的觊觎者叛军。隐藏调用的事件选项在 `tooltip` 内另写一遍供显示。只改事件中的 `tooltip` 不会改动结算，只改按钮会使提示过时。规模 3 是叛军规模参数，不能按 3 个团解释。

### `BYZ_western_flank` 分级修正与手写差值

等级说明、隐藏替换和升级提示是三处数据。第二级到第三级稳定度花费由 −5% 变为 −15%，对异端传教强度由 +1% 变为 +2%。原版手写的是变化量 −10、+1 个百分点。改任一级后要重算前后两条提示，并核对旧修正是否移除。

### `guarantee_religious_tolerance` 与 `parlaments.99`

选取议题时重置标记，从与国教不同的属省中标记一省。结算依标记是否仍在己方省份选择泛用或具体提示。成功定位时加 3650 天修正，并让隐藏省份事件在 3649 天后清标记。原注指出该事件服务于本地化。移植时须一起检查时长、延迟、重复选择和旧事件的清理对象。

### `papal_subjugation` 的否定条件与文本

原版在有无 Emperor 的两个分支里都写成切到 `PAP` 后再取反 `is_part_of_hre`，并标为本地化所需。逻辑重写即使得到相同布尔值，生成的国家名与否定提示也可能不同。应对两个 DLC 分支分别看提示。

---

[本地化文件、图集与界面绑定](25-interface.md) · [指南目录](README.md) · [行军、建设与存档测试](27-testing.md)

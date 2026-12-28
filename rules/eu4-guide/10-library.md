# 调用原版脚本库

[指南目录](README.md) · EU4 1.37.5

本章介绍 1.37.5 原版实现。覆盖同名脚本后，参数大小写、作用域和副作用都可能变化。先跳到实际定义，再逐项核对调用。

相关规则 · [`types`](../eu4/core/types.json) · [`effect`](../eu4/core/effect.json) · [`trigger`](../eu4/core/trigger.json)

**换国后的调用顺序**　这两行属于国家效果，适用于使用原版换国脚本和任务树的模组。先完成标签变更，再执行下面的步骤。

```text
swap_non_generic_missions = yes
on_change_tag_effect = yes
```

第一行重新选择任务，第二行调用原版脚本库做后续清理。若模组替换了 `on_change_tag_effect`，先跳到当前工作区的定义，确认仍然需要这一步。

## 参数、预览与换国

### `scripted_trigger` / `scripted_effect` 的参数展开

参数既可拼进标识符，也能替换左侧作用域键。报错时可比对 `error.log` 中的展开结果。大规模使用主要增加加载和编译工作，展开后的触发器、循环和效果仍有执行成本。

**从参数名查到实际效果**

在编辑器中把指针放到调用处的参数名或定义里的 `$参数$` 上。先确认生效的同名脚本，再核对每处展开结果。以下三个例子都来自原版。

| 容易混淆的写法 | 调用时要检查什么 |
| --- | --- |
| `grant_estate_10_crown_land` 与 `estate_has_exempt_from_seize_land_privilege` | 前者自己拼接 `estate_`，传 `burghers`。后者检查完整 ID，传 `estate_burghers`。 |
| `GER_unlock_reform_based_on_certain_culture` 的 `reform` | 条件块检查有没有传参数。只解锁时省略该参数，写 `reform = no` 也会展开施行改革的效果。 |
| `create_new_culture_group` 的 `culture2` 至 `culture20` | 这些分支将国家主流文化、君主与配偶切换到带 `_new` 的文化，继承人收到的却是原 ID。测试时分别检查每个人的文化。 |

### `swap_non_generic_missions` → `on_change_tag_effect`

原版要求先切换任务树，再调 `on_change_tag_effect`。后者还会还原国名和颜色、移除与标签绑定的修正、更新目标并清理分支预览标记。只交换调用顺序就可能留下旧按钮。此处是原版包装效果的约定。

### `simple_dynamic_effect` 与 `without_alternative`

普通版预览检查两组条件，但实际执行只检查 `first_limit`，失败直接执行第二套效果。两套条件都失败时依然走第二套。`without_alternative` 才逐项独立判断，两者都满足可叠加。注释报告事件可能不触发，需另测，不能据此禁止所有嵌套事件。

### 长的动态任务条件与奖励

原版将过长条件或奖励提取为具名触发器和效果，再传入短参数。文件头笼统说 512 字符，实际单个未引号词与带引号文本的安全上限不同，按字节核算。不要限制整个任务体大小。

## 顾问和作用域传递

### `check_if_non_state_advisor_effect`

国家事件在 `immediate` 设置候选标记，再调用 `generate_advisor_of_type_and_semi_random_religion_effect`，最后在 `after` 用 `erase_advisor_flags_effect` 清理。三个 `chance_of_*` 是按地区处理的权重，原版示例 85、5、15 无需凑成 100。国教与非国教顾问类型可分别传入，内部生成函数依赖前序状态。传入 `skill` 和 `scaled_skill` 中的一个即可。两个参数各有独立的条件块，同时传会调用两次内部生成函数。

### 缩放顾问与军事顾问

固定类型和信仰、带费用倍率、传递详细姓名和位置分别有生成入口。`generate_scaled_military_advisor_of_religion_effect` 读取之前选类型时设置的标记，原版注明需先执行 `pick_type_of_military_advisor`。`define_and_hire_grand_vizier` 直接雇用顾问，费用倍率为 2，模板里同一项 `min_age` 展开了两次。

### `move_capital_effect` / `prev_move_capital_effect`

两者都在目标省执行，前者迁 `ROOT` 国的首都，后者迁 `PREV` 国的首都。还会检查帝国归属，并可能移出帝国或调整关系。多嵌一层作用域会改变 `PREV`。

### `add_loot_from_province_effect` / `add_loot_from_rich_province_general_effect`

前者假定 `ROOT` 是国家、`FROM` 是被掠夺省份。通用版从省份作用域调用，通过 `LOOTER` 传入掠夺方的作用域，例如 `owner`。复制到另一个 `on_action` 前须核对这三个角色。

## 省份、叛军和奖励

### 省修正续期与移除革命

`add_or_extend_province_modifier_effect` 按是否已存在选择新增或延长，参数为 `MODIFIER` 和 `DURATION`。`remove_revolution_from_province_effect` 同时设置 5475 天隐藏修正，直接清除革命标志不会自动复制这一步。

### `spawn_small_scaled_rebels` / `spawn_large_scaled_rebels`

必传 `type`。领袖按保存名 `saved_name`、`leader` 加 `leader_dynasty` 或 `no_defined_leader` 三种方式选一。实现用了多段参数存在性判断，混传可能生成多批叛军。

### `set_great_project_tier_1` / 2 / 3

包装效果用于将低等级项目升到指定级别。等于或高于目标时不做事，用它无法降级。项目类型用 `type` 指定。

### `add_accepted_culture_or_dip_power_stated`

原版只展开到十个文化槽的比较，`free` 分支还需要 `free_slot_for_<culture>` 修正。头注释声称支持 `value` 参数，正文未引用它，显示的补偿分支固定给 100 外交点。十槽是此脚本的限制，不能据此限制游戏全局。

### `pick_best_tags`

`scale` 和 `event_target_name` 必填，可加 `global_trigger` 和 `scope`，默认遍历 `every_country`。注释只列 1、2、3，正文还转发并分支处理 4、5、10。输出为带数字后缀的事件目标，并设置排除标记。

## 资源结算与内容解锁

### `transfer_treasury` 与贸易收入包装效果

`transfer_treasury` 在付款方作用域按单位扣减传入变量并处理余数，调用前需复制要保留的金额。它与 `add_years_of_trade_income`、`add_inflation_scaled_to_trade` 以及宗教好感增删效果都隐藏部分执行细节，应另写提示说明金额、比例或对象。

### `unlock_estate_privilege`、`unlock_church_aspect`、`unlock_government_reform`

包装效果分别拼接 `unlock_privilege_<id>_tt`、`unlock_church_aspect_<id>_tt`、`unlock_<id>_tt`。还会写国家标记。新增内容需同时准备提示键及检查这些标记的可用性条件，不能假设写入标记就会直接授予改革。同名参数 `effect_tooltip` 的行为取决于封装。`unlock_estate_privilege` 把片段放进 `tooltip`，`unlock_decision` 却直接执行片段。若只想展示决议奖励，要在后者的实参中再包一层 `tooltip`。`allow_baseline_invite_scholar` 中的 `religious_school_modifier` 也只供预览。

### `unlock_merc_company` 的本地化与标记

效果显示 `unlock_<id>_tt`，国家和全局判断的实际提示分别用 `has_unlocked_<id>` 和 `has_globally_unlocked_<id>`，触发器注释沿用了效果的键名。`global` 额外写全局标记，`free_merc` 分支本身只显示带 DLC 条件的提示。配套 `lock_merc_company` 示例被整段注释，不提供现成功能。

### `unlock_estate` / `has_unlocked_estate` / `has_enabled_estate`

普通解锁写 `unlocked_<id>_flag`，仍会因革命等条件消失，`show_conditions` 可显示不可用提示。要求永久启用时原版检查另一套 `enables_<id>_flag`，禁用又是 `disables_<id>_flag`。

## 阶层、议会和战斗

### `each_estate_effect` 与收地叛军

每个存在的阶层同时接受公共 `effect` 和该阶层的专用参数，例如 `brahmins_effect`。收地禁叛包装可按阶层或 `all` 调用，判断还要考虑 `seizing_land_no_rebels_from_<estate>` 政府属性。自建阶层需补枚举分支、标记和提示键。原版的 `qizilbash_effect` 和 `ghulams_effect` 都误用 `eunuchs_effect` 作展开条件。只传本阶层的参数会跳过专用效果。复制模板时让各分支检查自己的参数名。

### `on_secondary_religion_change_estate_privileges_effect`

**需要实测的细节**　原版作者记录，在遍历自有省份时通过 `owner` 比较 `secondary_religion` 与 `PREV` 没有得到预期结果，因此改发 `passive_effects_events.10` 更新。复现时要保留调用链和作用域层次，其他位置的 `PREV` 应单独判断。

### `has_not_bribe_blocking_debate_active` / `num_of_issues_passed`

议案奖励哪种资源，就通过相同 `type` 的包装触发器检查是否应排除支付该资源的贿赂。新增类别需对应具名判断。已通过议案数的检查还受 DLC 和议会条件限制，缺失时可传 `alternative_trigger`。

### 胜仗计数与时代能力扩展点

`count_won_battles_and_reward_at_end` 设计给 `on_battle_won_country`，先检查 `counting_flag` 再递增。另一套 `num_of_battles` 读不同变量，新增阈值需配 `has_won_at_least_<amount>_battles`。时代能力由 `on_age_ability_taken_<age>` 分发，四个空实现是扩展点。

## 触发器与计费差异

### 工场、补给上限与学者判断

`has_manufactory_no_custom_tooltip_trigger` 和 `root_can_build_manufactory_here_trigger` 有意排除部分新工场。`highest_supply_limit_in_area` 比较同一地区内 `ROOT` 拥有的其他省，允许并列。学者首都判断则要求 `FROM` 国家存在并由 `ROOT` 已发现其首都。

### `calculate_trade_goods_price` 的注释公式过时

仅针对这组殖民选商品效果。设计说明写金币乘 5、行政成本乘 25，当前函数把金币计数因子乘 10 再乘基础值，行政成本从基础值减 2.5 后乘 5，满足条件再乘自身计数。购买和提示另有门槛，不能将设计公式写成通用贸易价格规则。

### `scaled_estate_land_share_reduce_effect` 的分段方向

虽然模板名带 `reduce`，实际分支有增有减。国家总发展度低于 50 调 `take_estate_land_share_large`，传 −3。50 至不足 100 调 `give_estate_land_share_medium`，传 +2。达到 100 调 `give_estate_land_share_small`，传 +1。可用 49、50、99 和 100 四组发展度检查方向。实际份额还受分配规则影响。

### `has_completed_all_reforms_trigger` 与 `has_final_tier_reforms_trigger`

两者显示相同提示，但前者判断发放改革进度是否仍有用，要求没有 Emperor。只检查最后一层要用后者。两者均写死君主制 11、共和及神权 13、原住民 5、部落 6，扩展改革层级或新增政体后不会自动跟着变化。

## 循环计数和目标选择

### `distribute_development` 的 `limit` 和次数

国家模板按 `type` 构造 `add_base_<type>`，每轮在符合可选 `limit` 的随机属省上加 1。循环每轮都增加 `<type>_loop`，计数在选省块之外。没有合格省时也会消耗轮次。`amount` 代表尝试次数。默认提示还依赖 `<type>_<amount>`，需要时另传 `tooltip`。

### `for`、`for_variable_amount`、`change_ruler_stat`、`change_heir_stat` 共用 `ForLoopCounter`

前两种是脚本封装，分别由 `amount` 或变量名初始化。在当前作用域中重设同一个计数器，每轮先做 `effect` 再扣 1。改人物能力也写这个名字。同作用域嵌套时内层可能覆盖外层剩余次数。另建变量或拆开操作，勿依赖块内自动隔离。

### `create_units_of_type` 与 `create_units_of_type_in_province`

从国家调用前者，传 `province` 并让 `PREV` 指回所属国。从省份调用后者，传 `who`，在该国家的循环里通过 `PREV` 回到省份。二者都传 `unit_type`、`amount`，在隐藏效果里借用 `for`。自定义提示的主体和地点也须随调用方向调整。

### `select_biggest_country_of_region` 的抽样与副作用

按首都所在 `region` 筛选，从总发展度 1000 向下按百点寻找第一个可用分档，在该档随机选国。若都达不到 100，则在该区首都候选中随机选。成功路径保存 `selected_biggest_country_of_region`，并给调用方设 `mal_visit_foreign_capital`。不能保证取到严格最大值。

## 份额、传统与贸易政策

### `transfer_crownland_share` 与 `transfer_percentage_crownland_share`

两者都检查转出和接收阶层是否存在。固定量版用 `amount` 逐点扣给。比例版先逐点试扣，再全部加回，然后把测得的整点份额乘 `amount`，再逐点转移。小于 1 的尾数不再转移。比例调用用 0.5 表示一半。不要把两个模板的 `amount` 互换。

### `add_army_tradition_or_mil_power` 超额补偿

原注说补到 100，实际每轮在低于 99.9 时加 1 陆军传统，否则给 3 军事点。`amount` 与 `value` 为两套独立的存在性分支，任传一种即可。同时传两者会分别执行。内部还使用共享循环计数器。

### `unlock_trading_policy`、`lock_trading_policy` 与 `enable_trading_policy`、`disable_trading_policy`

解锁和上锁改变 `locked_trading_policy_<id>`。启用和禁用则互斥维护 `enabled_` 与 `disabled_` 两个标记。以原版传播宗教为例，`potential` 查禁用，`can_select` 查上锁。单做解锁不会让禁用项重新显示，自定义政策也要主动读取相应标记。

### `set_trade_power_requirement_of_propogate_religion` 的消费端

保留效果名和标记里的 `propogate` 拼写。`value` 只用于拼标记和文案。原版 `can_select` 与 `can_maintain` 分别枚举 5 到 45 的五点步长，按从低到高的 `if` 链读取。传其他数字不会自动新增阈值。若旧低值标记未清，新高值可能不会生效。

## 议题、地产与工场

### `issue_effect_scaling_with_estate_influence` 与 `unlock_issue`

英式议会且目标阶层存在时，按 20、40、60、80 的影响力分界选择五档，否则走 `fallback_effect`。解锁议题时没有议会会得到三类各 25 点，之后仍写 `unlocked_issue_<id>`。授予与查询提示分别是 `unlock_issue_<id>_tt`、`unlocked_issue_<id>_tt`。

### `estate_action`、`estate_action_off_cooldown` 与 `estate_action_off_shared_cooldown`

行动模板调用按后缀拼出的具体效果。两种冷却都看 `<action>_flag` 是否未设或已经达到 `days`。共享版使用单独的提示键，还依赖调用方传入同一标记名。新增自定义天数要补 `CAN_USE_ESTATE_ACTION_EVERY_<days>` 或 `CAN_USE_SHARED_ESTATE_ACTION_EVERY_<days>`。

### `add_development_from_building`、`add_development_from_upgrading_or_building` 与 `remove_development_from_building`

在省份作用域读取 `FROM` 国的 `improve_development_on_buildings_built` 标记。通过 `built_dev_<building>` 防止重复奖励，升级时检查旧建筑标记选择 `upgrade_value`。移除时按负值回扣、保底为 1 并清除标记。新增建筑要同步检查汇总清单。

### `is_trade_node_province` 与 `is_in_persian_trade_node`

通用与欧洲、印度、非洲、美洲版本都使用明确的 `province_id` 表。波斯节点任务判断则按 `area` 列举。重划节点、改省号或拆分地区时，修改 `tradenodes` 之外还要核对这些任务专用触发器。

### `has_valuable_resource`、`has_wharf_trade_goods` 和 `is_eligible_for_trade_good`

贵重资源模板只判断 `gold`。七类工场各自列举商品，新增工场或商品不会自动进入旧清单。商品可选性还要求省份当前生产另一种商品，并检查按名字拼成的 `is_not_eligible_for_trade_good_<id>`。

## 延迟事件和任务预览

### `succession_culture_religion_effect` 的延时去重与过期条件

满足新君主反应条件时先设 `had_culture_religion_reaction_event_flag`，再排入 `culture_religion_events.2`，传 `days = 75` 和 `random = 7`。标记在事件 `immediate` 中才清。事件还为等待期间改为摄政、改政体或文化宗教重新相符准备了后备描述。替换事件时应保留清理和失效分支。

### `can_have_center_of_reformation_trigger` 的 `RELIGION`

省份触发器要求 `RELIGION` 与将要生成的宗教改革中心信仰一致。省份现有信仰另有白名单。任意相邻中心会阻止生成，同一地区的查重则用传入信仰。不要把参数填成候选省的原信仰。原版还在 `will_get_center` 和初始事件两处调用。

### `set_center_level_2_center_of_trade` 的替代奖励

1.37.5 的这个省份模板在没有一级贸易中心时设为二级。已经达到二级时改给 2 基础生产，其他情况提升一级。拜占庭任务在预览中调用它，旁注还提到覆盖。其他模组中应查看最终生效的同名定义。

### `select_current_missions_MAL` 是有意留空的入口

马里选择函数保留名称和空块，以维持任务预览系统的完整性。同文件桑海版本才读取路线标记并执行具体效果。清理脚本前要查这些扩展入口的引用。

---

[动态文本、成就与前端资料](09-text.md) · [指南目录](README.md) · [事件、任务、决议与历史](11-events.md)

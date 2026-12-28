# 国家结算与属国互动

[指南目录](README.md) · EU4 1.37.5

强制执行的脚本与用户界面的按钮可能经过不同检查。设计自定义动作时，要明确哪些门槛需要重新判断。

相关规则 · [`scripted_functions`](../eu4/common/scripted_functions.json) · [`governments_and_reforms`](../eu4/common/governments_and_reforms.json) · [`subject_types`](../eu4/common/subject_types.json)

**检查治理容量是否达到八成**　在国家条件中使用下面的比例。

```text
governing_capacity_percentage = 0.8
```

若已用 320，上限 400，恰好达到阈值。写成 `80` 会要求完全不同的比例。若模组允许上限为零，还要检查下面的特殊返回值。

## 入口、理念与改革

### `scripted_functions.condition` 的组合与 43 个入口

逐条检查。每一条 `potential` 成立的 `condition` 都必须满足自己的 `allow`。一条通过无法抵消另一条的拒绝。1.37.5 固定查找的 43 个名称与原版的 43 个顶层定义对应，包括 `will_demand_annexation`、`can_leave_hre` 和 `can_join_hre`。另写同级名称不会自动获得调用入口。

### `remove_idea` 只接受本组最后取得的理念

引擎保存每组已买数量，前 `N` 个算作已拥有。移除时先比较第 `N` 项，无法用这一效果挖掉中间一项。移除最后一个已学理念后该组仍占槽。要放弃整组可查 `remove_idea_group`。判定完成也应看该组实际长度。

### `idea_group.trigger`、`can_buy_idea`、`free`

选组检查组条件、是否已选和可用槽位。购买组内理念检查资源与 `can_buy_idea`。计算槽位时只在首组为 `free` 时扣除首组，别假定额外的 `free` 组也都不占槽。

### 政体改革与等级的交互条件

正常界面选新层要满足 `potential`、`trigger`、下一层位置和改革进度，换已开层另查改选消耗。手动升等级还检查被联统、属国、神罗、发展度、威望、固定等级等。编写强制 `add_government_reform` 或 `set_government_rank` 时要另外决定哪些玩家限制应由脚本重查。

## 政策、阶层和资源

### `policy.allow` 与王冠领地互动的冷却

政策按类别保存激活项。启用失败的提示会把 `allow` 与已经激活、数量达到上限分别列出。出售头衔、召开议会和收回领地也有单独的冷却检查，光改 `trigger` 不足以让按钮亮起。

### 议程消失与 `invalid_trigger`

任务完成、失败或超时、被判无效分别走自己的效果，最后都会清空进行中槽位。移除阶层也能释放原作用域。用完成效果设置成功标记，别用提前结束推断成功。

### `parliament_bribe.effect` 的付款方与直接通过门槛

贿赂的代价由效果本身实现。绑定对象虽为议席省份，执行该效果时使用国家作用域。支付后重数支持席位，支持席位 × 150 ÷ 总席位达到 100 即走直接通过路径，三席中两席足够。此处只描述支付后的检查。

### `legitimacy`、`horde_unity`、`devotion` 与 `republican_tradition` 静态块

前一组的实际缩放是 (当前值 − 50) ÷ 100，0 至 100 对应 −0.5 至 +0.5。50 时本次贡献为零。普通共和国用传统 ÷ 100 及互补比例分别缩放两块。贤能制另有低值分支。原注省略比例单位，按原数直接乘会差百倍。

### `legitimacy` 的联统读取与政体资源

联统次级国在上级为君主制时，正统性取值路径可递归读取上级。天朝政体优先读贤能，普通共和传统也需排除贤能制。区分触发器读值、年度增量和静态加成三件事。

## 修正与属国

### `extend_country_modifier` 的到期判定

续期只在算出的结束日期更晚时更新已有记录。永久日期被过期清理跳过。修正在结束日前消失也可能来自显式移除，不能把“找不到修正”直接当成计时器自然结束。

### `governing_capacity_percentage`

比较值来自已用治理容量 × 1000 ÷ 容量上限，按千分位表示。上限为零时返回特殊值 −1。修改科技基础容量或清空所有加成时，应特测零上限。

### `subject_types` 互动名及持续状态

本版只有 41 个固定互动对象。开放某互动还要通过宗主、当前从属关系、类型许可、启动或取消与当前状态相符、互动自身条件等检查。改类型列表能调整可用性，不能仅靠新字符串创建执行逻辑。

### `HIGH_LIBERTY_DESIRE` 与 `divert_trade`

单项先按 `MIN/MAX_LIBERTY_DESIRE_INFLUENCE` 限幅，求和后再按 `MIN/MAX_LIBERTY_DESIRE` 限幅，达到 `HIGH` 即算不忠。`divert_trade` 通过 DLC 和类型许可后，自身条件没有冷却或忠诚门槛，开启时却会修改独立倾向。

### `can_send_tribute` 的 DLC、种类与冷却

启用天命 DLC 且类型允许后使用固定的无、现金、行政、外交、军事、人力六种取值。新属国类型也能接入，无法靠脚本扩展贡品枚举。界面会拒绝无收益的非空种类和一个月冷却内的更改。

### `TRIBUTE_BASE_*` 的年额与取整

现金由月收入项之和乘 12 再乘比例。君主点将总发展度乘对应比例，加入宗主的 `monarch_power_tribute` 后向下取整并受 `TRIBUTE_MAX_MONARCH_POWER` 限制。人力由有效上限 ÷ 120 与 `MIN_MONTHLY_MANPOWER` 取大，再乘比例和年度单位换算系数。年度预估截去不足一整单位的部分。

---

[内建效果与议席奖励](18-effects.md) · [指南目录](README.md) · [继承、顾问、帝国与成就](20-characters.md)

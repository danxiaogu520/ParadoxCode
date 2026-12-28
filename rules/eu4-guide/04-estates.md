# 阶层、议程与议会

[指南目录](README.md) · EU4 1.37.5

检查一个按钮时，分别记录它出现的条件、可以点击的条件、执行后的状态和 AI 选择权重。

相关规则 · [`estates`](../eu4/common/estates.json) · [`parliaments`](../eu4/common/parliaments.json) · [`edict`](../eu4/common/edict.json)

**从小数得到议程权重**　下面这段放在 `common/estate_agendas` 的议程里。假设议程已经通过候选筛选。

```text
selection_weight = {
    factor = 0.5
    modifier = {
        factor = 3
        is_at_war = yes
    }
}
```

和平时 `0.5` 向上取整得到 1。战争时先乘 3 得到 `1.5`，再向上取整得到 2。最终抽中率还取决于其他候选与选择顺序。

## 土地、特权与 AI

### `estate_crown_land.range_from` / `range_to`

领地奖励区间含下限、不含上限。原版 [30, 50) 有意不提供奖励，50 已进入下一档。检查档位时允许有意留空的区间。

### `estate_privilege.ai_will_do`

权重高于 `NAI.ESTATE_PRIVILEGE_GRANT_THRESHOLD` 才尝试授予，低于 `REVOKE_THRESHOLD` 才尝试撤销。原版 9.99 与 5.01 之间是保持区，最后一格两个阈值还要一起上移 3。

### `estate` `interactions` / `ai_suppose_full_maintenance`

引擎提供此假设性事件目标。原版注释称，假设满维护时评分高于原分且超过 50，AI 会提高维护并等到假设不再增加评分。调 `seize_land` 权重时应比较两次结果。

### `seize_land` 与阶层事件

交互里的资格分支应与 `estate_privileges_and_agendas_events.2.a` 同步。第一天还涉及 `theocracy.1` 冲突检查。这些是原版内容依赖，不宜变成跨模组通用规则。

### 影响力、忠诚度与 `has_reform`

拉杰普特阶层注释建议把排除条件放在 `has_reform` 之前，帮助政府改革识别相关修正。保留为排序建议，未证明任何逻辑等价改写都改变实际收益。

### `estates_preload` / `estate_special`

忠诚度、影响力修正有专用预载表。原版用永不激活的占位阶层支撑脚本修正，以免改变其他阶层忠诚。不能仅因 `trigger` 永假就判为废项。

## 议程抽取与清理

### `estate_agendas.selection_weight` 的小数

示例说初始因子小于 1 会被忽略。实际抽取路径先读千分位基数、逐个乘符合条件的修正，最后才把正的非整数权重向上取整，零跳过。如 0.5 × 3 得 2，不能断言“先钳到 1”。仅针对这一选择器。

### `start_estate_agenda` 的权重边界

**需要实测的细节**　根据 1.37.5 的静态分析，此路径对随机数取余，然后逐项扣减权重，剩余值小于或等于零即选中。若两项权重均为 1，余数 0 和 1 都会落在首项。仍需用固定顺序的候选和真实议程事件验证缓存的影响。不要外推到 `random_list`。

### `start_estate_agenda` / `pre_effect`

原版议程事件用效果从通过 `can_select` 的候选中选择，进行中的议程保存本身的作用域与 `pre_effect` 选出的目标。命令检查另会拒绝已有议程的国家，不能假设直接执行效果也走完整命令检查。

### `max_days_active`

“20 年”是当前默认配置，实际对应 `NCountry.ESTATE_AGENDA_DEFAULT_MAX_ACTIVE_DAYS` 的 7,300 天。即将到期警报另提前 1,095 天，两者能分开调。

### 议程中使用 `superregion`

**需要实测的细节**　原版商人议程记录了直接切换到 `india_superregion` 时的加载顺序问题。该处改为在 `any_province` 内判断 `superregion`。其他读取阶段能否直接切换要分别验证。

## 议题、法令与派系

### `can_select` / `is_valid` / `can_revoke`

特权界面会列出合法项及已经授予项。授予命令还查重复、负担能力、领地和阶层限制。撤销有独立检查。不能把 `can_select` 为真解释为一定能点，也不能保证脚本强制授予跑相同检查。

**阶层摄政的特权与年限**

原版事件 `estate_regency_events.2` 先确认存在阶层摄政，再要求该阶层影响力至少为 70、忠诚度低于 90。`estate_led_regency_influence` 和 `estate_led_regency_loyalty` 都按点数比较。摄政者或阶层缺失时读数可能为 0，所以只写否定的忠诚度条件也可能通过。

`set_estate_led_regency_privilege` 接受 `random` 或特权 ID。前者从通过筛选的候选中挑选，后者先按名称查找。两条路径都检查特权是否在摄政阶层的列表里。其他阶层的特权即使存在，也不会因此授予。

**年限需要实测。** 在 1.37.5 的读取路径中，`has_estate_led_regency` 省略 `duration` 时跳过年限判断。传入非负整数时，游戏用当前日期减去 `inauguration`，再取年份，要求结果小于传入值。取年份的函数会扣掉日历纪元偏移。把日期差当作日期送入这个函数，结果可能为负。需要严格限定两年时，可以在你控制的摄政开始事件设置国家标记，用 `had_country_flag` 检查是否已满 730 天，并在摄政结束时清理标记。

### `parliament_issue.category`

原版议题旁说明同类别再次入选的可能性降低 90%。这是模板的设计提示，尚未复核适用轮次和实际计算式，不应据此禁止重复类别。

### `state_edicts.notify_trigger`

警报要求本国在州内拥有的省份全部符合条件，判断时 `ROOT` 是国家，`FROM` 是逐个检查的省份。颁布和撤销的回调反过来以省份为 `ROOT`、发起国为 `FROM`。

### `state_edicts.ai_will_do`

“约 10”是原版示例的经验值，维护费与经济状况都会影响选择。`NAI.EDICT_VALUE_THRESHOLD` 及赤字、低收入倍率另有定义。不能把示例数当作通用下限。

### `factions` 的特殊用途

天命 DLC 开启时原天朝派系开局会被中华帝国机制替代。`pronoia_amount_check` 仅用于导出数值，`allow` 永假是有意设计。

### `edict_feudal_de_jure_law` 的不满度与 AI 阈值

原版的地方叛乱度修正是 −5。AI 权重同时用 1 和 5 划分省份，分别判断已启用和未启用、全部与任一。改镇压数值时要同步审查多个分支，不能假定权重会读取修改后的修正值。

---

[定义属国、外交行动与和约](03-diplomacy.md) · [指南目录](README.md) · [贸易、科技、思潮与建筑](05-economy.md)

# 宗教、叛军、人物与理念

[指南目录](README.md) · EU4 1.37.5

同一个 `FROM` 在常规传播中心和贸易政策里指向不同对象。移植原版段落时先确认调用入口，再确定候选范围。

相关规则 · [`religions_and_related`](../eu4/common/religions_and_related.json) · [`rebel_types`](../eu4/common/rebel_types.json) · [`ideas_and_native_advancements`](../eu4/common/ideas_and_native_advancements.json) · [`personalities`](../eu4/common/personalities.json)

**查普通宗教中心的来源国**　下面是 `common/religious_conversions` 中普通中心的字段片段。希望来源省的所有者持有 118 号省时，候选权重翻倍。

```text
trading_policy = no
target_province_weights = {
    factor = 1
    modifier = {
        factor = 2
        FROM = { owner = { owns = 118 } }
    }
}
```

改成 `trading_policy = yes` 后，`FROM` 已经是实施政策的国家。相同的持有条件应写成 `FROM = { owns = 118 }`。

## 宗教传播与界面

### `religious_conversions.target_province_weights`

权重求值时 `THIS`、`ROOT` 都是候选省。普通中心的 `FROM` 是来源省，在里面要用 `owner` 才能切到来源国。原版祆教中心直接写了 `FROM = { owns = PREV }`，但 `owns` 需要国家作用域和数字省份编号。`trading_policy = yes` 的路径改用同贸易节点的候选，`FROM` 是实施国，并跳过距离检查。

### `defender_of_faith.range_from` / `range_to` / `same_faith_modifier`

等级的计数范围含下限、不含上限。同信仰修正也覆盖信仰守护者本人。设计本人额外奖励时注意叠加。

### `orthodox_icons.ai_will_do`

原注给 AI 启用圣像的门槛约为 1 减当前牧首权威（按比例）。权威 60% 时门槛约 0.4。原文对等号不一致，先不写死边界。

### `flags_with_emblem_percentage` / `flag_emblem_index_range`

动态随机国家使用旗徽图集，百分比默认 0，单个宗教可以覆盖宗教组。修改图集后要检查两层配置及其引用的帧号。

### `religion_sub_modifier`

**需要实测的细节**　宗教学派示例称设为 `no` 会在宗教面板隐藏图标。此项可见于事件修正和 `modifier_properties`。在学派本体是否读取仍需核对，移植前先查它所在的层级。

### `shamanism` 等历史 ID

拜物教保留 `shamanism` 内部 ID 是为了兼容存档。改显示名称优先改本地化，改内部 ID 应考虑现有存档和引用。

## 叛军和人物

### `rebel_types.defect_delay`

按整数月读取。独立分支把月数直接加到基准日期。省份叛投时，若相对所有者首都属于海外，先乘 1.5 再截为整月。例如填 60，对应 60 或 90 个月。叛军类型、目标和占领条件仍须成立。圣公会写 120，但 `defection` 和 `independence` 都是 `none`，仅凭时间无法判定会叛投。

### `independence` / `defection` / `area = nation_rebel_tag`

原版民族主义叛军在生成省份的文化找不到合适国家时不会生成。独立目标、所求省份与行动区域相关。旧模板的枚举清单没有列全，要对照现行叛军定义。

### `resilient` / `unit_transfer` / `general` / `dynasty`

分别检查战败后保留与达成诉求后转移效忠。`general` 允许领军者，`define_ruler` 的 `rebel` 参数可让叛军领袖成为新君主。`dynasty` 与起义王朝相关，`reinforcing` 会提供双倍增援。

### `rebel_types._documentation` 与 `spawn_chance`

围城胜利、谈判、诉求和移动评估的作用域各不相同。部分叛军只由事件生成，自然生成权重为零时也要保留它们的定义。

### `immortal` / `immortal_personality`

**需要实测的细节**　原版注释称此处的 `immortal = 1` 用于显示图标。加载器还会按 `immortal_personality` 这个名字专门登记。先分开验证这两个条件，不能承诺给任意人格加数字就能长生。

### `ruler_personalities` 的获得时间

常规首项在 15 岁，额外项按即位后 10 年、再间隔 15 年，默认再获两项。这些数字来自 `MAX_EXTRA_PERSONALITIES`、`FIRST_EXTRA_PERSONALITY` 和 `YEARS_PER_EXTRA_PERSONALITY`，另受互斥和资格影响。

### `heir_chance` 与后宫机制

原版灾难注释特意避开 `heir_chance`，原因是后宫制度有自己的继承人机制。其他特殊继承制度仍需逐个核对。

## 理念组与自定义配置

### `ignore_coring_distance` / `ab_no_distance_for_core`

原版专门压低部分 AI 的选择概率，原因是和平取地依赖造核距离约束。授予无限距离时同时检查 AI 能否到达所得省份。

### `idea_group.ai_will_do`

国家 `ROOT`。历史配置下权重为零仍是原注说明的排除条件。正常权重选组还受历史开关及自定义、随机开局影响。宗教改革文件的同名旧注不能直接套用普通理念权重。

### `colonial = yes` 与理念组

**需要实测的细节**　理念与宗教改革的旧模板都说这个键提高 AI 花点的优先级。当前版本是否仍读取尚未确认。移植时要检查它会不会被当作一条新理念。

### 国家理念优先级 / `free`

原版安排特定国家或特殊条件组在前，群体组随后，默认组最后，另有历史兼容文件。`free` 被标为加载即授予。大亚美尼亚与普通亚美尼亚、诺斯优先项是检查广泛触发器遮蔽特例的样本。

### 单条理念 `effect` / `removed_effect`

单条理念也可挂获得、移除效果。原版还提示部分机制分散在 `on_actions`。移植理念时同时查调用链，旧版本的经济理念示例需按现版脚本核实。

### `custom_ideas` 的等级成本

**需要实测的细节**　文件头给二次公式及旧默认，实际例子有 `level_cost_2` 等逐级值，Defines 另有 `IDEAS_LEVEL_COST_1` 至 10。先核实优先级与截断方式，不能照抄旧公式作现行唯一算法。

### 自定义旗舰理念

**需要实测的细节**　原版注释掉数种旗舰限定或固定量修正，注明无效。作为兼容性测试清单保留，勿直接据此禁用这些修正在所有上下文的使用。

---

[贸易、科技、思潮与建筑](05-economy.md) · [指南目录](README.md) · [静态修正、文化与国家资源](07-modifiers.md)

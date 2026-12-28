# 省份归属、海峡与贸易范围

[指南目录](README.md) · EU4 1.37.5

修改领土后要分别检查修正保留、核心、宣称和控制权。更换首都或主贸易港时，两个位置对范围条件的影响也不同。

相关规则 · [`effect`](../eu4/core/effect.json) · [`trigger`](../eu4/core/trigger.json) · [`default_map`](../eu4/map/default_map.json) · [`trade_consolidated`](../eu4/common/trade_consolidated.json)

**已有修正续期，首次获得时添加**　先在 `common/event_modifiers` 定义 `example_admin`，例如使用[上一章](14-provinces.md)的示例。随后在省份效果里写入下面的分支。

```text
if = {
    limit = { has_province_modifier = example_admin }
    extend_province_modifier = { name = example_admin duration = 90 }
}
else = {
    add_province_modifier = { name = example_admin duration = 90 }
}
```

第一次获得时从当天起算 90 天。如果原本还剩 30 天，续期后约剩 120 天。需要易主后保留时，在首次添加的分支选择 `add_permanent_province_modifier`。

**选择邻省**　以下差异在部落领地和跨国地区尤其重要。

| 写法 | 实际候选 |
| --- | --- |
| `any_neighbor_province` | 直接相邻且有常规或部落归属的省份。从国家出发时排除本国常规领地。 |
| `all_neighbor_province`、`every_neighbor_province` | 需要常规所有者。只有部落归属的邻省可能通过上一行的检查，却不进入这一行的遍历。 |
| `any_empty_neighbor_province`、`every_empty_neighbor_province` | 邻接的无常规所有者陆地，跳过不可通行地形。具体国家能否殖民仍需另查。 |
| `every_province_in_state` | 起点须有州。只遍历同一州地区内与起点同属主的省份，起点也可能被选中。 |
| `any_neighbor_country`、`every_neighbor_country` | 读取国家邻国列表。共享海区要另作判断。 |

## 易主、建筑与宣称

### `extend_province_modifier` 与跨易主保留

先找已生效的同名修正，不存在就返回。非负天数按每天 24 小时加到原结束日期，仅在新日期更晚时写回。续期不会改变易主时的保留设置。负值走特殊日期分支，不宜用来缩短期限。需要跨易主保留时，首次添加就用 `add_permanent_province_modifier`。

### `add_province_modifier` 与 `add_permanent_province_modifier` 的重复添加

两条添加路径都先检查同一个修正定义是否存在。已存在就跳过插入，不刷新时长，也不能靠再加同名永久修正切换易主保留位。原版的 `add_or_extend_province_modifier_effect` 正是区分新增与续期。普通和永久添加的区别是易主时的保留位，仍可显式移除。

### `add_building` 与 `obsolete` 链

脚本直接加建筑也经过项目完工逻辑。沿废弃建筑链清掉已存在的旧级，按目标槽写入建筑和建造者，空定义和已占用目标槽不会重复写。一次升级能清除多个旧级，写脚本回调时应区分替换、拆除和实际排队完工。

### `add_permanent_claim` 与 `is_permanent_claim`

临时和永久宣称共享成员表，升级已有宣称可以成功但不会再插一条成员记录。永久性检查还看历史中该国日期不晚于 1.1.1 的 `add_claim`。做历史或存档检查时，仅凭当前宣称列表无法区分两者。

## 省份条件与海峡

### `unrest`、`add_unrest`、`add_nationalism`

`unrest` 取与省份窗口相同的计算结果，合计具名动乱、国家项、宗教项和本地基础等，殖民地返回零。具名动乱、存储的基础值和最终显示值要分开。民族主义字段以整数年计。

### `supply_limit` 的观察者

触发器按省份所有国的军队计算。地图提示按玩家当前查看的国家计算。同一省不同国家看见的数值可以不同，写军队检查时别把地图悬停当成触发器实参。

### `is_overseas` 与 `OVERSEAS_DISTANCE`

触发器用省份所有国的首都，首都为空时不符合。先排除同一地理分组和指定连通情形，再比地图距离，比较含临界值。距离门槛读 `OVERSEAS_DISTANCE`，先截断到整数单位。连通分组的全部生成规则仍需核实。

### `adjacencies.csv` 的 `Type` 和 `Through`

邻接读入遇已有连接更新类型和途经省，新增则双向写入。`sea` 是海峡，`river` 是河流，`impassable` 阻断，`canal` 是运河。无法识别的类型进入普通邻接分支。海峡 `Through` 为 0 时海军封锁检查直接跳过，改图时应显式核对海区 ID。

### 陆军过海峡与封锁

过海峡用部队的军事归属国，和所有国可能不同。两端都由该国控制时跳过封锁判定，另有关系豁免。检查途经海区内非撤退且有船的敌对舰队。仅在邻接文件写 `sea` 不能保证被封锁。

## 贸易范围和节点读数

### `trade_range` 与 `same_home_trade_node_as`

商人和 `trade_range` 使用的范围检查先比较首都与目标省所属的贸易节点，同节点直接通过。`same_home_trade_node_as` 比较两国主贸易港所在节点。移动主贸易港而保留首都时，这两个条件使用不同基准。

### `subject_types.extend_trading_range`

属国类型的布尔开关让宗主计算贸易距离时可纳入该属国的核心城市。比较路径与直线距离的较小值，对符合贸易城市规则的一方使用 `TRADING_CITY_TRADING_RANGE_BOOST`，最后将距离截断到整数，与上限作含等号的比较。原版联统、仆从国、殖民领等有启用例。不能从该开关直接推断海军补给的全部借港关系。

### `trade_range_modifier` 同时影响海军补给

贸易距离和海军补给距离都读取 `trade_range_modifier`。贸易范围用科技基础，海军补给用 `NAVAL_SUPPLY_RANGE`，各乘以 1 加同一修正。寻找补给港还需要己方核心城市、属主控制、港口等条件。

### `trade_node_value`、`province_trade_power` 与界面份额

节点触发器读当前节点价值，窗口按流入加本地产出减流出显示。省贸易力触发器读省级已存值，界面份额另算转入、转出和上下限，总量为零时份额为零。即时修改后不保证各缓存同步，调试时标明观察时点。

### `has_trader`、`has_merchant` 与交易政策初始化

两个触发器都看节点内国家的商人存在位，PIR 有特判。商人收集和引导是另外的任务字段，主节点可以无商人收集。商人抵达时也会调用政策设置逻辑初始化默认值，所以初始有政策不能证明玩家曾主动选择。

---

[宗教传播、自治度与省份建设](14-provinces.md) · [指南目录](README.md) · [统一度、宗教互动与传教](16-faith.md)

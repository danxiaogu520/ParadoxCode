# 内建效果与议席奖励

[指南目录](README.md) · EU4 1.37.5

写效果前先确定接收结果的对象。取值来源和变量写回位置可以不同，议席收益也要按资源选择计算基准。

相关规则 · [`effect`](../eu4/core/effect.json) · [`history`](../eu4/history.json) · [`parliaments`](../eu4/common/parliaments.json)

下面这段放在同一个效果作用域里执行，`example_score` 最终是 3，`example_rate` 仍为 1.5。第二个 `which` 用来读另一个变量。若想乘一个常量，改用 `value = 1.5`。

```text
set_variable = { which = example_score value = 2 }
set_variable = { which = example_rate value = 1.5 }
multiply_variable = { which = example_score which = example_rate }
```

## 变量运算与写回

### `set_variable`、`multiply_variable`、`subtract_variable` 的变量操作数

第一个 `which` 指定写入变量，第二个 `which` 从另一变量读取。`value` 只读数字。比如 `multiply_variable = { which = score which = rate }` 把乘积写回 `score`。把变量名放到 `value` 会收到 `value.invalid-number`。乘法将两个千分位整数的乘积除以 1000，向零截断。

### `divide_variable` 的零分母

分母为零时，引擎先记错误，再把分母换成最小正单位 0.001，继续执行定点除法。按这条路径推算，范围内的 2 ÷ 0 会写入 2000。未设值的变量也可能读成零。写入 0 只通过了数值格式检查，执行前仍要检查分母非零。

### `export_to_variable` 的读写作用域

`who` 与 `with` 参与计算取值，数字常量忽略二者。结果保存在调用作用域。例如在国家 `A` 中从国家 `B` 取值，写回的变量仍在 `A`。`trigger_value:` 和 `modifier:` 各有可导出的值范围，不能对任意脚本名取值。1.37.5 的命名值中，74 种可从国家读取，11 种可从省份读取，`religion` 和 `tolerance_to_this` 两边都有。`ADM` 读君主行政能力，`years_of_income` 读合计月收入的 12 倍。人物文化和宗教导出的是编号，人或对应对象无效时可返回 -1。`manpower_percentage` 满一半时为 0.5，上限为零时这条路径给出 -0.001。

## 议席奖励

### `add_prestige_scaled_to_seats` 与 `add_government_power_scaled_to_seats`

两者都汇总议席所在省份的发展度，按该总和占国家非海外发展度的比例缩放。政体点还要经过政体资源变更流程。即使同为三席，设在高发展度省份也可能得到更多。

### `add_years_of_manpower_scaled_to_seats` 与 `add_years_of_sailors_scaled_to_seats`

按席位省份各自提供的人力、水手汇总，并计入对应的全国固定项。人力另有神罗相关项。折算年额会除以 `MAX_MANPOWER` 或 `MAX_SAILORS`，再乘脚本年数。调这两个 Defines 也会改变议会收益，避免设为零。

### `add_years_of_tax_scaled_to_seats`

按席位省份的税收汇总，计算中包含限幅后的自治度，再按给定年数换算。同样席位数也会因辖区税基、自治度不同而改变收益。

## 跨作用域效果

### `add_canal`、`remove_canal` 还需要 `FROM`

两个效果都在省份执行，还要能从 `FROM` 取得有效国家。取不到会走报错或跳过路径。运河工程 `on_built`、`on_destroyed` 可作范例，移动到普通省份事件时要复查调用链。

### `add_active_fervor`、`remove_active_fervor`

分别在尚未启用和已经启用时改变狂热焦点。脚本添加时关闭手动启用的扣费标志，不应由此推断免去持续消耗。

### `add_local_autonomy_no_authority_effect`

调用普通自治度变更流程时关掉了两个标志，绕过 `AUTHORITY_FROM_AUTONOMY` 对权威值的联动。适合只想调整省份自治度的政体效果。其他自治度限制仍要单独考虑。

### `create_named_ship`

指定类型和名字，在调用省份为其所有者创建舰船。调用国与省份所有者不同时要先核对受益者，别直接用发出事件的国家。

### `create_succession_crisis`

分别解析 `attacker`、`defender`、`target` 三个国家并进入 `create_succession_war` 路径。王位归属目标和交战双方是三个不同参数，保存事件目标时应分别命名。

### `end_incident`

处理国家的神道教事变。命中活动项时移除它，并写入结束列表。神罗帝国事变的选项结算另有流程。

### `join_trade_league`、`transfer_trade_power` 的双方

原版汉萨事件在成员国作用域执行，参数 `ROOT` 指向另一方。加入贸易联盟与转移贸易力走各自的关系检查再执行，参数是目标国。例中脚本另作 DLC 分支，不能由效果名称推断转移百分比或必定成功。

---

[内建触发器的判断条件](17-triggers.md) · [指南目录](README.md) · [国家结算与属国互动](19-countries.md)

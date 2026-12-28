# 钩子的作用域与时序

[指南目录](README.md) · EU4 1.37.5

同名钩子可能合并多个文件。先确认游戏何时调用它、提供哪些对象，再决定逻辑应该写在钩子效果、事件还是选项中。

相关规则 · [`events`](../eu4/events.json) · [`effect`](../eu4/core/effect.json) · [`defines`](../eu4/common/defines.json)

**分别标记征募省份和征募国家**　在测试模组的 `common/on_actions` 中放入以下钩子，征募一次恰瓦兵，再核对两个标记的位置。

```text
on_cawa_raised = {
    set_province_flag = example_recruitment_site
    FROM = { set_country_flag = example_raiser }
}
```

省份标记由 `THIS` 写入。国家标记沿这次征募提供的 `FROM` 写入，避免假定它必定等于省份所有者。重复测试前先清掉上一次的标记。

## 合并、换届与创建

### 同名 `on_action` 合并与触发时序

同名钩子第一次定义的 `events` 保留重复 ID，后续定义只把尚未出现的 ID 追加到累积列表。`random_events` 逐项追加，重复权重和 ID 都保留，ID 为 0 表示不发事件。分发先选出并提交事件，再执行内嵌效果。玩家可能稍后才选择选项。新建名字还需要游戏中的调用入口。

### `on_secondary_religion_change` 的扣费与写入顺序

从宗教界面切换到不同副宗教时，正常命令路径会先按 `NReligion.CHANGE_SECONDARY_PRESTIGE_HIT` 调整威望，再分发钩子，最后写入新的副宗教。不要重复扣费，内嵌效果也不宜假定新值已经写好。原版借另一个隐藏事件更新宗教文化，未测该事件的实际结算时点。

### `on_federation_leader_change` 的候选与 `FROM`

国家月更时，联邦凝聚力更新后若不大于零，就会选择领袖。`THIS` 与 `ROOT` 为候选国，`FROM` 指原领袖。比较非负最大人力，只有严格更大才替换。并列正值保留先遇到者，均非正时保留原领袖。原版根据两国是否相同选择解散或换领袖。

### 21 个特殊兵种 `on_*_raised` 的 `FROM`

普通团和特殊兵种走同一分发选择器的不同分支。这 21 个特殊兵种入口的 `THIS`、`ROOT` 都是省份，`FROM` 单独提供国家。国家的具体身份要按生成入口核对，不能套用佣兵的 `ROOT`。

`on_banner_raised`、`on_caravel_raised`、`on_carolean_raised`、`on_cawa_raised`、`on_cossack_raised`、`on_galleass_raised`、`on_galleon_raised`、`on_geobukseon_raised`、`on_hussars_raised`、`on_janissaries_raised`、`on_mamluks_raised`、`on_man_of_war_raised`、`on_marine_raised`、`on_musketeer_raised`、`on_qizilbash_raised`、`on_rajput_raised`、`on_revolutionary_guard_raised`、`on_samurai_raised`、`on_streltsy_raised`、`on_tercio_raised`、`on_voc_indiamen_raised`。

### `on_harmonized_<宗教或组>` 的动态名称

**需要实测的细节**　同组按宗教，异组按宗教组。月更完成和谐化后按字符串查找钩子。本版构造完整名字的代码受一次性初始化保护，后续复用同一地址。静态证据提示连续和谐化不同目标可能仍查首个名字。需同进程依次触发两种目标、反转顺序再测，先不把异常写成保证。

### `on_leader_recruited` 与四类领袖专属钩子

创建领袖命令先把通用钩子放入分发列表，再按类型加入将军、提督、征服者或探险家钩子并顺序执行。把同一奖励在通用和专属钩子都写一次，有重复发放风险。只核对了这条创建命令。

## 事件链与脉冲日历

### `country_event` / `province_event` 的直接与延迟调用

立即调用 `country_event` 要有有效国家，另建作用域并把调用上下文接为 `FROM`，检查目标事件条件后才提交。有延迟时先放进国家的延迟队列，不能靠当前状态保证日后触发。`province_event` 用省份并由其拥有者接收，涉及无主省或换主时需单测。

### 自触发事件链与 `FROM` 深度

事件作用域保存和复制会跟随 `ROOT`、`FROM`、`PREV` 的非自身链接。直接互调而持续加深 `FROM` 会让命令序列化的状态越来越大。链条要有终止条件，重复业务宜用明确状态与脉冲重新进入，延迟一天本身不证明上下文会重置。

### `on_monthly_pulse` 与 `on_yearly_pulse` 的具体日期

设 I 为国家标签内部索引，Y 为公历年份，日序从 0 起。月脉冲在月内日序等于 I 对本月天数取余时入队。年脉冲在年内日序等于 (I + Y + 30k) 对 365 取余时入队。无后缀 `k = 0`，`_2` 到 `_5` 对应 1 到 4。不同国家分散执行，年初或每月 1 日统一检查会漏掉。

### `on_bi_yearly_pulse` / `on_thri_yearly_pulse` / `on_four_year_pulse` / `on_five_year_pulse`

以年脉冲公式为基础，取余前再分别加 69、94、130、167 天。两年组只在偶数年，三年组只在能被 3 整除的年份。四年和五年组分别要求年份与国家内部索引对 4 或 5 同余。两年组共五档，其余三组各四档。改开局日不重置这些周期。

### 国家脉冲的事件与内嵌效果分阶段处理

国家周期钩子会先组成一张列表，遍历它收集可投递事件。每日国家更新先提交收集到的事件，稍后另遍历整张列表执行内嵌效果。即使两个脉冲同日命中，也不要依赖第一个钩子的内嵌效果改变第二个钩子的本轮候选。日期匹配还受国家和世界状态的前置检查限制。

### `on_overextension_pulse` / `OVEREXTENSION_THRESHOLD` / `OVEREXTENSTION_POLL_*`

国家过扩必须严格超过阈值，刚好等于阈值不进入。间隔使用超出量、`POLL_CHANGE` 和 `POLL_BASE` 分步千分位截断，最后限制在 30 至 365 天，按余数错开。默认阈值 1.0、变化率 0.05、基数 365，过扩值 2.0 推得间隔 346 天。原注“每百分比”容易令倍率差 100 倍。两个 `POLL` 键中多出的 `T` 必须保留。

## 省份、时代和标记清理

### `on_colonial_pulse` / `on_siberian_pulse`

省份需已有定居人口且尚未建城。年内日序从 0 起，等于 (年份 + 省份 ID) 对 365 取余才走这条路径。随后遍历省内对象，发现类型返回值 9 则改用西伯利亚脉冲，否则用普通殖民地脉冲。两者共用调用点，单次匹配只选一项。

### `on_conquistador_empty` / `on_conquistador_native`

两个征服者钩子用陆军所在省作 `THIS`，军队所属国作 `FROM`。分支检查省份拥有者标签是否有效，无主选 `empty`，有主选 `native`。此处没有用原住民人口数分支。原版两套七城事件池还各有抽空权重。

### `on_revoke_estate_land*` 与 `on_grant_estate_land`

原版撤地的省份修正持续 5475 天。普通版还按阶层忠诚等条件分支，AI 版简化。两个 `post` 各写入 25 自治度，授地时清掉修正。这些旧入口仍登记在册，但自然触发点尚未确认，不能直接套用到现代王冠收地。

### `on_center_of_trade_upgrade` / `on_center_of_trade_downgrade`

同一条贸易中心操作可以分发不同的升降级钩子，省份是当前目标。原版分别按拥有者旗标和国家修正独立增减基础生产，两项同时成立会叠两次。注意降级时读取的是届时的拥有者和状态。

### `on_new_age` / `on_mandate_reform_passed` 的脚本副作用

新时代钩子按国家执行事件和时代修正清理，还调用设置全局时代旗标的脚本。每国执行的钩子里新增全局奖励要防重复。天朝改革的清朝分支虽用名为 `reduces_autonomy_everywhere_by_5` 的旗标，当前执行量为 −10。

### `on_five_year_pulse_4` 与顾问事件的残留旗标

这次脉冲检查 `advisor_events_adm`、`advisor_events_dip`、`advisor_events_mil` 三个国家标记，设置已满 720 天才清除。这是清理遗漏的后备机制，达到 720 天时不一定立即执行。事件本身的冷却时间需另外设置。

---

[事件、任务、决议与历史](11-events.md) · [指南目录](README.md) · [参数展开、变量与标记](13-scripting.md)

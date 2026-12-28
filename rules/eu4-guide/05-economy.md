# 贸易、科技、思潮与建筑

[指南目录](README.md) · EU4 1.37.5

先查作用域，再看默认选择和价格公式。调整商品或建筑时，记得核对只列举了部分原版项目的脚本。

相关规则 · [`trade_consolidated`](../eu4/common/trade_consolidated.json) · [`technologies`](../eu4/common/technologies.json) · [`institutions`](../eu4/common/institutions.json) · [`buildings`](../eu4/common/buildings.json)

**同时检查投资国与省份**　在 `common/tradecompany_investments` 的一项投资内写入以下条件。

```text
allow = {
    is_city = yes
    ROOT = { is_at_war = no }
}
```

城市条件在选出的省份上检查，和平条件在投资国上检查。调试时在同一地区准备两个属主相同、条件不同的省份，交换点击顺序，核对实际选用的省份。

## 投资、商品和科技

### `trade_company_investment.allow`

`ROOT` 是投资国。`THIS` 取地区省份列表中第一个属于投资国的省份，它可能与点击省份、地区首省都不同。检查战争状态应在 `ROOT` 中写 `is_at_war = yes`。在地区没有本国省份时还要另测后备路径。

### `trade_company_investment.cost` / `upgrades_to`

地区内要查同一投资链，升级成本按基础价扣除已升级前级的价格后再受国家修正影响。投资名还会以投资国处理 `Root.GetAdjective`。

### `trading_policies` 文件顺序与 `potential`

默认选择第一个对本国满足 `potential` 的贸易政策，选择时没有再次检查 `can_select`。原版排在最前的 `maximize_profit` 自身也有禁用条件。重排或插入政策都会影响默认项。默认选择、列表过滤和节点校验的时点要分别检查。

### `tradegoods` ↔ `prices`

增加商品时同步在 `common/prices` 中定义价格，缺省价格为 1.0。若启用 `goldtype`，还要核对收入和通胀规则。

### `technology.txt` 的 `groups` / `tables` 与 `technology` 顺序

先定义组，后列科技表。追加等级放在原末尾之后，等级按各君主点数类别中的出现次序识别。中间插入需逐项复核后续科技引用与本地化。

### `nation_designer_cost` ↔ 初始思潮

原版以开局思潮条件为科技组的自定义国家成本定价。改思潮历史触发条件时一起核对设计器费用，并准备相关图像。

### `ahead_of_time` / `technology.effect`

`ahead_of_time` 是该类科技领先时的修正。军事表旧注说没有加成，实际已有 `monthly_russian_modernization` 等。行政表还留有研究完成时 `effect` 的注释示例，未确认当前读取支持，暂不作为合法语法。

## 思潮、工场和建设

### `any_friendly_coast_border_province`

原版思潮注释把隔一个海区的省份也算入相邻范围。友好指同一所有者或正关系。测试沿海传播时应同时安排陆地接壤和隔海两组省份。

### `institution.start_chance` / `force_potential`

先通过 `can_start`，再按百分制机会判断。启用 `force_potential` 后，未通过 `potential` 的条目会被隐藏。

### `institution.ai_will_do` 与接纳资格

原注把 AI 支付意愿与上月常规收入乘因子联系，贷款和长期目标有例外。另据接纳命令检查，思潮须已出现、拥有它的发展度占比至少 10%，要求验资时还看国库。AI 估价与玩家资格要分开说明。

### `building.manufactory` ↔ 脚本触发器

改商品分配后同步核对 `has_manufactory_trigger`、`has_manufactory_no_custom_tooltip_trigger`、`has_no_manufactory_trigger`、`root_can_build_manufactory_here_trigger`。列举具体建筑的版本注明不含 1.30 新增厂。

### `building.ai_will_do` / `trigger` / `previous`

**需要实测的细节**　AI 估价乘以权重，权重 0 会阻止 AI 建造。同一份原版文件把 0.01 分别写成年收益和月收益，单位仍需复核。旧模板的 `trigger`、`previous` 不能直接替代当前建造和保留条件。

## 大工程、雇佣与 AI 估价

### `great_project.date` / `starting_tier`

历史建成日期影响选择较晚开局时项目是否已经存在。初始级别也适用于游玩过程中首次建成。原版运河可从 3 级开始，不能统一假设为 0。

### `regiments_per_development` / `max_size`

这是按发展度折算团数的系数，还受最小与最大规模限制。0.02 对应每 50 点一团。另一例的 0.03、上限 40 与行尾“每 10 点一团、100 封顶”自相矛盾，不宜照抄。

### 特殊兵种 `*_BASE_COST_MODIFIER`

拉杰普特和哥萨克两项当前值均为 1.5，行尾却写成两倍。革命卫队另有完整前缀的 2.0 项。应从实际赋值取数值，把注释只作为用途线索。

### `marketplace`、`trade_depot` 与 `stock_exchange` 的权重补偿

市场、贸易仓库、证券交易所三个等级的 `ai_will_do` 都取 1.5。原注解释这样做是为补偿 AI 主要估算己方收益、没有把对手的贸易损失计入这项估值。它给出了权重设计的理由，不能当成其他建筑的固定系数或已核验的全局 AI 公式。

---

[阶层、议程与议会](04-estates.md) · [指南目录](README.md) · [宗教、叛军、人物与理念](06-religion.md)

# 地图、随机新大陆与教程

[指南目录](README.md) · EU4 1.37.5

先检查地图分组是否唯一，再查位图、调色板、坐标系和界面依赖。教程旧说明中的功能需要与现行章节对照。

相关规则 · [`areas_regions_etc`](../eu4/map/areas_regions_etc.json) · [`default_map`](../eu4/map/default_map.json) · [`random_world`](../eu4/map/random_world.json) · [`tutorial`](../eu4/tutorial.json)

**固定随机新大陆的生成种子**　在模组中保留完整的 `map/random/tweaks.lua`，只改 `RandomWorld.options` 表内的 `seed` 行。下面给出该表内的一行。

```lua
seed = 314159,
```

比较河流宽度或海岸线参数时，保持地图、其余参数和这个正整数不变，每次重新生成地图。`seed` 在这里属于 `RandomWorld`，不要写进 `NDefines`。

## 省份分组和地形

### `area` / `region` / `superregion` 的唯一性

省份只应隶属一个 `area` 和一个 `region`，`region` 只能属于一个 `superregion`。原版明确取消海区的大小限制，不宜拿陆区大小经验去校验海区。适合在整张地图合并后查重。

### `random_new_world_region` / 废弃 `area`

原版要求随机新世界的 `region` 排在文件最前，空定义也要留下。`area` 文件尾部的空块用于兼容其他脚本引用，自动排序、清理空块都可能破坏地图。

### 海洋 `superregion` 与海军驻防

按原版设计，AI 会按海洋大区规划基地，在有非本土存在的大区尽量各放一支舰队。拆分大区也可能改变海军调度。

### `terrain.color`、`tree.color` 与地形名称

两处 `color` 都填对应位图的调色板索引。图形地形的 `type` 指向地形类别。树木层的 `terrain` 要按实际类别名核对，例如原版填 `forest`，而对应图形项叫 `forest_12`、`forest_13` 和 `forest_14`。`snow` 是永久积雪特例，自动分配还依赖 `default.map` 中列出的树木索引。

### `trade_winds` 的重载

以海省 ID 为键，数值是角度。0 指向右方，逆时针递增。可以试用原版提示的 `reloadtradewinds` 命令检查改动，调试命令是否可用取决于运行环境。

## 随机新大陆与单位外观

### RNW 场景、地块约束

在 `RNWScenarios.txt` 中，`min_provinces` 看连成一片的陆地，使用 `names` 时要配 `unique = yes`。另在地块文件里，`restrict_to_north_edge` 需要 `do_not_rotate`。编辑器不扫描地块目录，须另查配对。

### RNW 生成参数

在 `map/random/tweaks.lua` 中，正 `seed` 固定生成种子。`overlapping_sea_province_search_width` 给出查找相交海省的右边界。河宽上下限用颜色索引。`sq_dist_diff` 限制下一个河像素到起点的距离相对于上一步的下限，原注写百分比，量纲仍需验证。`costal_limiter` 为零时只在沿海网格加沿海省，水省像素过少时合并。树种数需与后续表一致，另有高度和高差限制。

### `sprite_packs_order`

默认优先级为 0，更大的数先适用。原版建议图形文化用 0，多个或单个文化组用 10 或 20，主流文化用 30 或 40，国家标签用 50 或 60，更具体例外用 70 以上。可自定中间值，避免当作枚举。

## 固定控件与图形资源

### `specific_governments_list` / `modifiers_box_x`

政体列表从 `specific_governments_list_position` 取位置，交互及权力窗口由程序加入。修正框从 `modifiers_box_1` 起连续编号且至少一个。改一般 `listbox.position` 或随意改控件名可能无效。

### DLC 图标、Tab 顺序与字体

前端 DLC 图标要求 `legacy_lazy_load = no`。原版前端的输入框用逆序声明安排 Tab 焦点，消息过滤按钮的字体名会自动追加 `_black`。都只适用于相应界面。

### `positionType` 的专用单位

国家面板的大屏参数用 `x` 表示最低屏高，`y` 表示列表增量和底部按钮位移。`build_merc_max_slots` 只读 `y` 表示槽数。广告动画时长只读 `x`，单位毫秒。`ButtonMenu_offset_5` 用 `x` 作触发阈值、`y` 作距中心偏移。

### `news_banner` 的布局

新闻条由程序放在底部居中，按钮尺寸要匹配纹理，放大会造成偏移。属于特定窗口的布局提示。

### `textcolors` 的使用惯例

原版英文中 `W` 常为默认色，`G`、`R`、`g`、Y 分别表示正面、负面、不可用和中性，`O` 表示分支任务，`V` 表示调试，`J` 对应免职业度消耗的佣兵。沿用这些含义便于读者理解，不强制限制自定义颜色。

### `FX` 与 Defines 的连接

光照、冬季强度、边界、港口船只、阴影方向和相机最小高度在着色器里有指向 Defines 的重载提示。`pdxmesh` 的骨骼矩阵还标出寄存器预算。它们适合作为跨文件导航线索，着色器不在当前脚本规则范围。

## 教程与地图坐标

### 教程 `country` 与窗口控件名

旧 `read.me` 警告省略 `country` 可能崩溃，当前十章都显式指定。旧例写 `save.eu3` 和 `title_text`，当前章节加载 `.eu4`，`hints.gui` 要求 `tutorial_page_title` 与 `tutorial_page_text`。优先保留实际控件名。当前版本是否会因缺省国家崩溃仍需验证。

### 教程 `page.effect` / `trigger`

旧说明把 `effect` 放在显示页面时执行，`keep_window_open` 和 `keep_window_closed` 的强制期到本页结束。`trigger` 完成页面，可指定跳转页且可有多条分支。`pauseable` 控制能否切换暂停，`pause` 控制状态，`speed` 和 `max_speed` 给出的范围为 1 至 5。

### 教程相机与选取判定

旧说明中 `lock_camera_to_box` 的地图平面是 XZ，Y 为缩放，`reset_lock_box` 用于复原。`zoom_in` 判断小于，`zoom_out` 判断大于。旧版说明把直接设置 `zoom` 和 `lock_zoom` 标成未实现，但现行章节已出现 `zoom`，需分版本测试。`embarked` 对陆军表示上船，对海军表示离港。

### 教程队列、开图与 AI

旧说明允许按省或 `all` 清理三种建造队列。`discover_province` 支持全开、全关或切换指定省。选择与建造判断还支持 `any`。AI 变化注明需解除暂停才生效。

### 教程窗口与按钮生命周期

旧说明允许页面覆盖章节默认项，位置和 GUI 坐标相加，切换朝向可能移除原坐标。`extra_window` 可设为不跟随父窗口隐藏并保留到本页结束。按钮动作包括 `close`、`continue`、`minimize`，旧版 `tooltip` 注明未显示。

### `positions.txt` 的平面坐标与地图像素

原点在省份图左下角。第一数向右增加，第二数向上增加，按 `provinces.bmp` 像素计。相机用 `x`、`z` 表示这两轴，`y` 是高度。原版 5632 × 2048 图上，斯德哥尔摩首对坐标为 (3085, 1723)，巴黎为 (2842, 1494)。若用左上原点的零基像素行读取同一图，整数行号为图高减 1 再减第二坐标。保留原表中的小数位置。

---

[静态修正、文化与国家资源](07-modifiers.md) · [指南目录](README.md) · [动态文本、成就与前端资料](09-text.md)

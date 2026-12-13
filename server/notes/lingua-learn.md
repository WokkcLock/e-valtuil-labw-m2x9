# 1.epub处理

## 1. 库表设计

lingua的抽象层级为

* 项目：一个项目是一个单独的数据库 `.lg` 结尾的文件。这主要是在一个项目中共享术语表等。可以简单理解为一个项目就是一个系列作品。最简单的：系列小说。

* `assets`表：每行对应一本epub。

```sql
CREATE TABLE assets (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  path TEXT NOT NULL UNIQUE,      -- 外层工程资产路径，例如 "macaron.epub"
  file_type TEXT NOT NULL,        -- "EPUB"
  sort_order INTEGER NOT NULL,    -- 工程内文件排序
  data BLOB NOT NULL,             -- 整本原始 .epub 字节经 Zstd 压缩后的 BLOB
  original_size INTEGER NOT NULL,
  compressed_size INTEGER NOT NULL
);
```



* `items`表：可以理解为是从epub中读取的解析单元。

```sql
CREATE TABLE items (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  data TEXT NOT NULL              -- 完整 Item JSON 字符串
);
```

`data`是`json`字符串。

```json
{
  "src": "小佐内笑了。",
  "dst": "",
  "name_src": null,
  "name_dst": null,
  "tag": "OEBPS/Text/ch01.xhtml",
  "row": 2000042,
  "file_type": "EPUB",
  "file_path": "macaron.epub",
  "status": "NONE",
  "extra_field": {
    "epub": {
      "mode": "block_text",
      "doc_path": "OEBPS/Text/ch01.xhtml",
      "block_path": "/html[1]/body[1]/div[1]/p[43]",
      "is_nav": false,
      "src_digest": "9f86d081..."
    }
  }
}
```



`assets`和`items`中间并无直接关系。`assets`只是一个单纯的存储`epub`的表工具。 (老实说真的是抽象设计)



## 2.epub处理流程

`epub`感觉是一个很有年代感的存储格式了，写入的方言和解析的方式有非常多种。导致解析难度不低，要处理各种情况。这里只是简单贴一下`lingua`是怎么做的。



> #### **1. 解包与读取骨架（`read_from_stream`）**
>
> 1. 把 `.epub` 字节流当 ZIP 打开，先读 `META-INF/container.xml` 找到 OPF 路径（缺了直接判坏包）。
> 2. 解析 OPF（L473-L568），抽出 4 样包级结构：    
>     - `manifest`（资源路径映射）
>     - `spine_paths`（按阅读顺序排列的正文 XHTML 列表）
>     - `nav_path`（EPUB3 导航目录）与 `ncx_path`（EPUB2 `toc.ncx` 目录）
>     - `dc:title`（书籍标题，也会抽成一条可翻译 `Item`，写回时同步更新 XHTML `<title>`）
>
> #### **2. 三段式容错解析（专治各种野路子烂 EPUB）**
>
> 源码：L602-L639
>
> - 对每个 XHTML 文档，先试**严格 XML 解析**；
> - 失败了，把 CDATA 之外的 HTML 命名实体（如 ` `、`—`）转成数字实体再试 XML；
> - 还失败，回退到 **HTML 容错解析（`xmlMode: false`）**；
> - 对 NCX 目录单独做裸 `&` 自动转 `&` 修复。
>
> #### **3. 给 DOM 树生成稳定路径（防写回漂移）**
>
> 源码：L305-L365
>
> - 遍历整棵 DOM 树，给每个节点分配不依赖命名空间前缀的 1-based 同名兄弟路径，例如：`/html[1]/body[1]/div[1]/p[43]`。
>
> #### **4. 核心：3 种 AST 抽取模式（解决内联标签、日文注音、脏 HTML 三大痛点）**
>
> 源码：L111-L150 · L735-L803
>
> 先跳过 `head / script / style / code / pre / rt` 等不可译子树，再按块级标签 `BLOCK_TAGS`（`p / h1~h6 / div / li / td / th / figcaption / dt / dd` 等）自底向上切出 3 种翻译单元：
>
> | 模式                           | 适用场景                                                     | 怎么抽取 `src`                                               | 写回时怎么还原                                               |
> | ------------------------------ | ------------------------------------------------------------ | ------------------------------------------------------------ | ------------------------------------------------------------ |
> | **`slot_per_line`**（最常规）  | 普通叶子块（不含 `<ruby>`），例如 `<p>他<em>猛地</em>推开门</p>` | 抽每个元素的 `text` 和元素后的 `tail` 文本槽，按 `\n` 拼成 `src`；在 `parts` 数组记下每个槽的 `{slot, path}` | 译文按行分配写回对应 `text`/`tail` 槽，**完好保留原段落里的 `<em>`/`<span>` 等内联标签与样式** |
> | **`block_text`**（日轻核心！） | 含 `<ruby>` 注音的叶子块，例如 `<p><ruby>小佐内<rt>おさない</rt></ruby>笑了</p>` | **自动剥离 `rt / rp / rtc` 注音**，只把干净可见正文拼成一整句（`小佐内笑了`） | 写回时解除 `<ruby>` 容器并删掉日文注音（同时保留注音节点里可能挂着的 `id`/`name` 锚点），把整句译文写入首个文本槽 |
> | **`text_run`**（脏排版兜底）   | 非叶子容器里散落的裸正文，例如 `<div>第一句<br/>第二句<img .../>第三句</div>` | 以 `<br>`、`<img>`、`<a>`、块级标签、锚点为边界，切出兄弟节点半开区间 `[start, end)`，记录 `container_path + start + end` | 写回前先把区间绑定成真实 DOM 节点引用（防双语插入改索引），再原位替换该片段 |
>
> #### **5. 全局排序 `row` 分段编码 + SHA-1 防错位校验**
>
> 源码：L99-L106 · L881-L924
>
> - 正文 spine 第 `k` 个文件第 `i` 条 → `row = k * 1_000_000 + i`（每章预留 100 万行号空间，保证全书自然顺序）；
> - `nav` 导航页 → `8_000_000_000 + i`；`opf dc:title` 书名 → `8_500_000_000`；`toc.ncx` 目录 → `9_000_000_000 + i`；
> - 同时对抽取出的原文算一个 `src_digest`（SHA-1），回写前二次核对，防定位漂移写错段落。

# 2. 术语提取阶段
主要任务: 整理出术语表，解决同人多名，同词多义等问题。

## 2.1 术语提取的整体流程

<img src=".assets/image-20261209175748493.png" alt="image-20261209175748493" style="zoom:67%;" />

## 2.2 术语库表格式

在数据库中的存储格式，json呈现仅供参考。

```json
{
  "id": "g_001",
  "fp": "c3d4...",
  "sort": 0,
  "src": "セラ",
  "dst": "塞拉",
  "info": "女性角色（王女）；仅指该角色时采用，命中普通词如「セラミック」时按语境正常翻译",
  "case_sensitive": false
}
```

* `fp`: 乐观锁的指纹。术语提取采用了，**乐观锁** + **整体替换** 的形式，在实际过程中会使用多个修改过程，每个修改会产生一个单独的文件，并对`item`逐条进行了关锁核对，整体替换。agent会将相关修改计划记录为文件，然后再整体提交。
* `src`, `dst`: 原文和译文
* `info`：适用的场景用于让大模型进行判断。
* `case_sensitive`：大小写是否敏感

其他略

## 2.3 harness

> `skill`
>
> 核心 `glossary` skill
>
> * `glossary/SKILL.md`：总入口，强制先加载 writing-guide/SKILL.md（确立译名风格与判据优先级）。
> * `glossary/references/extract.md`：定义整个“自启发循环”工作流、种子账本与交付验收标准。
> * `glossary/references/rule.md`：定义收录资格、实体/名称/规则分离、4 个字段（`src`/`dst`/`info`/`case_sensitive`）规范、词根合并与冲突消歧判据。
> * `glossary/references/scripts.md`：定义 3 个机械取证脚本的精确输入输出契约。
>
> 通过`skill` 驱动 `agent` 进行术语提取工作。





> `tools`
>
> 
>
> **核心工具**：`workspace_run`，运行`js`脚本，由agent现场编写js脚本执行。 linggua没有提供 `bash` 取而代之的是一个`js`脚本的运行工具。通过`electron`宿主执行js脚本完成工作。
>
> **优点**：
>
> * 脚本传入后。宿主可以给脚本 `import` 其他文件以扩展`js`能力。
> * 把具体能力是如何实现的对`agent`隐藏。并且整体上可以限制`agent`能力。
> * 跨平台，不同平台下`shell`环境不一样，但是`js`环境相对好保持一致
>
> 注入能力包括
>
> * `@lg/project`：`queryItemContexts`（拉邻近语境）、`inspectSources`（识别导入文件/游戏引擎）、`generateFiles`（生成最终译文/双语导出产物）；
> * `@lg/search`：联网搜索（查作品背景、专名梗）；
> * `@lg/npm` / `@lg/uv`：操作共享 Node/Python 环境执行第三方工具；
> * `@lg/pdf` / `@lg/image` / `@lg/media` / `@lg/generic`：PDF 渲染打印、图片绘字与 OCR、音视频处理、通用包解包封包；
> * 全局 `ws`：`ws.emitImage`（把原稿图发给多模态模型看）、`ws.doing`（推送进度条）、`ws.acquireResource("gpu"|"models")`（跨工程资源锁）。
>
> 
>
> 其他工具：
>
> * `workspaceapply`：数据库提交工具，乐观整体替换
> * `ask_user`：询问用户，某些不确定的点。举例是一个翻译可能台版和大陆版翻译不同，由用户决定。



具体的主要调度过程还是由agent完成调度的。这里主要看一下`harness`设计



## 2.5 流程环节说明

下面的 `2.A` 有实际的流程例子。但是这里的话还是介绍一下流程中国呢的一些关键部分。。配合上面 `2.1`的流程图。

* **采样**：由`js`脚本完成，就是让 agent 从至少 3 个不连续区域采样读原文。三部分，至少采纳`200`个item。采样的得到的信息参考下面

    ```json
    {
      "item_id": 42,
      "fp": "a1b2...",
      "src": "セラ王女は…",
      "dst": "",
      "name_src": "",
      "name_dst": "",
      "file_path": "ch01.xhtml",
      "row_number": 42,
      "status": "NONE"
    }
    ```

    `fp`: 乐观锁。 `name_src, name_dst`: gal场景下，说话人的翻译。再小说翻译场景下不使用

* **种子**：`agent`会维护一个种子账本(有点类似diagnose中的证据)。记录在采样文章中分析出的需要追踪的线索。

    ```json
    {
      "completedRounds": 2,
      "seeds": {
        "1": [
          { "pattern": "全书检索「小佐内」...", "consumed": true },
          { "pattern": "全书检索「堂島」「健吾」...", "consumed": true },
          { "pattern": "全书检索「高校」「ハンプティ」...", "consumed": true }
        ],
        "2": [
          { "pattern": "全书检索「知里」「堂島知里」，核验姐姐角色身份与称谓覆盖", "consumed": false },
          { "pattern": "核验「ハル」全部命中，区分店名与普通词，决定加条件info还是收窄为全称", "consumed": false }
        ]
      }
    }
    // 1，2代表轮次，pattern即待追查线索，consumed就是该种子是否被消费
    ```



## 2.6 **停止条件**

防止`agent`干活不认证的早停的措施，虽然也是写在`skill`里的软约束就是了。

硬性条件

* 没有任何没被消费的种子
* 轮数大于等于2：因为初始是没有种子的，得至少采样一次才能得出种子。

交付前验收

1. 调查完整**：实际调查范围与证据相符，所有发现的对象都有明确结论（收录 / 排除 / 未决）；未决对象必须保留记录，不能悄悄丢弃。
2. **关系可信**：范围内已确认实体与关系全部入图；检查过重复节点、错误连线、关系冲突、译名分歧，并复核孤立实体是否漏查了关联线索。
3. **规则成立（双向硬验收）**：
   - **对象覆盖**：每个应收录实体都由安全规则（直接 / 条件 / 精确分支）覆盖，合并拆分后的去向可追溯；
   - **命中安全**：基于 `matchLiterals` 的**完整位置证据**（`matches_complete: true`），每条规则的全部命中均已分类——目标用法采用固定译名，碰撞普通词时要么有可由局部语境判断的 `info` 条件说明、要么已收窄边界/拆分分支/开启 `case_sensitive: true`。
4. **成果一致**：**对象台账 + 实体关系图 + 规则方案 + 对象到规则的覆盖对应**四者同源一致，节点和连线都能回溯到原文证据。

> 只要验收里发现任何遗漏、冲突或未分类命中，**禁止交付**，必须追加新种子回到下一轮循环。

## 2.7 交付清单

来源：[extract.md#L111-L123](file:///Users/Admin/CtData/code/git_pro/agent_pro/LinguaGacha/builtin/skills/glossary/references/extract.md#L111-L123) · [system.md#L41-L52](file:///Users/Admin/CtData/code/git_pro/agent_pro/LinguaGacha/builtin/system.md#L41-L52)

以下：仅 数据库 中的 **术语表** 会被后续流程使用，其他仅做展示。

1. **Mermaid 实体关系图**
   - **数量上限**：最多 **3 张图**，每张**不超过 10 个实体节点**，优先展示关键关系；
   - **拆分方式**：按家族、组织或命名体系拆图；跨图出现的同一实体必须保持同名；
   - **内容口径**：节点用简短译名（必要时保留原名/别名），无关系的已确认实体保留孤立节点，未确认关系不入图；严格遵守无交互/无内联样式的纯净 Mermaid 语法。

2. **术语表(数据库)：`changes/glossary/*.jsonl` → `workspace_apply`**
   - 合并所有轮次定稿的增删改清单，输出提交简报后调用 `workspace_apply({})`（经 Schema、乐观锁 `fp` 与审批门闩后单事务落库），并核对最终回执。

3. **附上 2 类本地可追溯材料链接**
   - **种子账本链接**：`work/TASKNAME-seeds.json`（完整记录每轮探索轨迹与消耗状态）；
   - **业务工作材料链接**：`work/` 下的各轮命中证据、对象台账与规则覆盖表。

4. **结构化文字汇报（强制包含 4 项事实）**
   - **范围与覆盖口径**：清楚区分哪部分做了「程序全量扫描」、哪部分做了「AI 实际阅读」、哪部分完成了「实体判断」；
   - **主要发现与规则策略**：收录/取舍依据，采用了哪些最短安全词根，保留了哪些精确分支（若无术语也要交代调查依据）；
   - **4 组分开统计的量化数字**：已确认 **实体数**、**名称形式数**、**身份未明候选数**、最终 **规则数**（明确区分实体与规则不是 1:1）；
   - **结果核对与未决事项**：如实汇报任务完成或受阻状态、未决项及缺失事实，并严格区分**“拟议方案”**与**“`workspace_apply` 实际写入结果”**。

## 2.A 术语提取完整流程例子

Analyzed quality.ts:L1-70

### 1. 关于种子：有“初始种子”吗？

**没有系统写死的固定初始种子**，而是按两种启动场景动态产生：

1. **全书冷启动（最常见：用户说“帮我提取全书术语”）**：
   - 开始时**一颗种子都没有**，`work/TASKNAME-seeds.json` 甚至还不存在。
   - 按照 [extract.md](file:///Users/Admin/CtData/code/git_pro/agent_pro/LinguaGacha/builtin/skills/glossary/references/extract.md#L47-L58) 的**循环入口**规则：第 1 轮必须从**至少 3 个不连续的内容区域**分散采样，由 AI 读完采样片段后**现场孵化出第一批种子**。
   - 换句话说，**“3 区域分散采样”就是用来替代初始种子的冷启动引擎**。
2. **带问题启动 / 增量整理（例如用户说“把瓦伦家族的人名和称谓核一下”，或已有术语表里有疑似遗漏）**：
   - 用户明确指定的问题、已有 `glossary/entries.jsonl` 的旧规则、或 `project-knowledge.md` 里的线索，可以直接充当第 1 轮的**起始探查线索**；但只要范围涉及全书整理，仍会结合分散采样防止“只盯一棵树漏了整片林”。

### 2. 完整具体案例：从“采样 → 种子 → 取证 → 改数据库”走一遍

假设我们新导入了一本 5 章、共 1,800 条 `items` 的日文小说 `macaron.epub`（当前数据库里 `glossary` 为 0 条），你对 Agent 说：**“帮我提取全书术语表”**。

#### Step 0：加载 SOP 与探底（还没碰书的正文）
1. Agent 调 `read_skill` 依次读完 `writing-guide`、`glossary/references/extract.md`、`rule.md`、`scripts.md`。
2. 调 `workspace_run` 读 `project_meta.json`，得知全书 5 个文件（`ch01.xhtml` ~ `ch05.xhtml`）、1,800 条 `items`、0 条已有术语。

#### Round 1（入口轮次：冷启动采样 → 孵化第一批种子）
此时没有种子账本，触发**循环入口**。

1. **执行 3 区域分散采样**：Agent 调 `workspace_run`，写一段 JS 从 `items/entries.jsonl` 的**前、中、后 3 个不连续区域**各抽 40 条（例如 `ch01` 第 1~40 条、`ch03` 第 800~840 条、`ch05` 第 1650~1690 条）打印出来。
2. **AI 阅读 120 段样本，发现首批线索**：
   - `ch01` 看到：`小佐内さん`、`小鳩くん`、`パティスリー・ハンプティ・ダンプティ`（甜品店）
   - `ch03` 看到：`堂島健吾`、`健吾`、`小佐内ゆき`
   - `ch05` 看到：`船戸高校`、`瓜野`
3. **提炼第一批种子（暂不改库！）**：AI 判断这些名字在全书里可能还有简称、同姓亲属或同类专名，把它们变成可机械追查的种子，通过 `workspace_run` 落盘到 **`work/glossary-extract-seeds.json`**：
   ```json
   {
     "completedRounds": 1,
     "seeds": {
       "1": [
         { "pattern": "全书检索「小佐内」，核验小佐内ゆき/小佐内さん身份、固定译名及词根覆盖安全", "consumed": false },
         { "pattern": "全书检索「堂島」「健吾」，核验是否同人，并追查是否有同姓家族成员", "consumed": false },
         { "pattern": "全书检索「高校」「ハンプティ」，核验店名变体并扩展同类校名/店名", "consumed": false }
       ]
     }
   }
   ```
   > 此时：**数据库 0 改动**，Round 1 结束。

#### Round 2（消耗种子：全量脚本取证 + 语境判断 + 衍生新种子）
1. **读账本**：发现第 `"1"` 轮有 3 个 `consumed: false` 的种子。
2. **机械全量扫描 + 拉邻近语境**：Agent 调 `workspace_run`，把 3 个种子合并成一次脚本批量取证：
   - 调 `matchLiterals(items(), { patterns: [...] })` **流式扫完 1,800 条**，拿回每个词的精确命中次数、UTF-16 区间、`matches_complete: true` → 存盘 `work/r2-evidence.json`；
   - 调 `@lg/project` 的 `queryItemContexts(items(), targetIds)` 批量拿到命中条目**同文件前后 ±2 段**的上下文 → 存盘 `work/r2-contexts.json`，stdout 只输出精炼摘要给 AI 看。
3. **AI 基于证据逐个判断，并发现意想不到的新线索**：
   - **种子 1（小佐内）**：
     - 用 `deriveCommonLiteralRoots(["小佐内ゆき", "小佐内さん"])` 算出公共词根 `小佐内`，复核全书 186 处命中，0 误伤普通词；
     - 查 `@lg/search` 发现中文译名有“小佐内由纪（台版官方）”和“小佐内雪（民间）”分歧 → 调 `ask_user` 弹窗让你拍板，你选了“小佐内由纪”；
     - **暂定草稿规则**：`小佐内ゆき -> 小佐内由纪` + `小佐内 -> 小佐内`（备注：女性角色，覆盖 `小佐内さん` 等称谓）。
   - **种子 2（堂島 / 健吾）**：
     - 全量扫 `堂島` 命中 45 处，翻邻近语境发现第 4 章突然冒出 **`堂島知里`**（堂岛健吾的姐姐）！
     - 结论：绝不能把 `堂島` 绑定成“堂岛健吾”，必须把角色名和姓氏分开；同时把“核验 `知里` 全书语境与译名”提炼成**新种子**！
   - **种子 3（高校 / ハンプティ）**：
     - 扫 `高校` 顺藤摸瓜挖出 **`船戸高校`** 和 **`木良高校`** 两所学校；
     - 假设顺带发现某甜品简称 **`ハル`** 既指店名又撞了普通词“春（ハル）”——触发边界检查，提炼为**新种子**去查能否靠局部语境消歧或收窄词形。
4. **更新种子账本并写盘**：
   ```json
   {
     "completedRounds": 2,
     "seeds": {
       "1": [
         { "pattern": "全书检索「小佐内」...", "consumed": true },
         { "pattern": "全书检索「堂島」「健吾」...", "consumed": true },
         { "pattern": "全书检索「高校」「ハンプティ」...", "consumed": true }
       ],
       "2": [
         { "pattern": "全书检索「知里」「堂島知里」，核验姐姐角色身份与称谓覆盖", "consumed": false },
         { "pattern": "核验「ハル」全部命中，区分店名与普通词，决定加条件info还是收窄为全称", "consumed": false }
       ]
     }
   }
   ```
   > **检查停止条件**：虽然 `completedRounds = 2` 达标了，但 `"2"` 里还有未消耗种子 → **不能停，继续 Round 3**（数据库依然 0 改动）。

#### Round 3（清零剩余种子 + 全局冲突验收）
1. 跑脚本对 `知里`、`ハル` 做 `matchLiterals` + `queryItemContexts` 取证：
   - 确认 `堂島知里 -> 堂岛知里`、`知里 -> 知里` 无误伤；
   - 发现 `ハル` 碰撞普通词太多且局部难区分 → 放弃短词根，收窄为安全全称。
2. **最终集合机械关系检查**：把所有拟议候选喂给 `analyzeRelations(candidates)`，检出 `小佐内ゆき` `contains` `小佐内`、`堂島健吾` `contains` `堂島`、`船戸高校` 与 `木良高校` `shared_root("高校")`，逐一确认这些包含关系都是有意保留的安全精确分支，无冲突冗余。
3. **更新账本**：把 `"2"` 的 2 个种子全改为 `"consumed": true`，本轮无新种子，`completedRounds` 变为 `3`。
   - 满足全部 3 个退出条件（目标完成 + 种子清零 + `completedRounds >= 2`）→ **跳出循环，进入改库阶段！**

#### 最终阶段：写变更清单 → `workspace_apply` 真正改数据库

这一步是**读写隔离**的核心，严格分两动作（源码：[paths.ts](file:///Users/Admin/CtData/code/git_pro/agent_pro/LinguaGacha/src/backend/agent/workspace/paths.ts#L34-L62)、[quality.ts](file:///Users/Admin/CtData/code/git_pro/agent_pro/LinguaGacha/src/domain/quality.ts#L19-L24)、[schema.ts](file:///Users/Admin/CtData/code/git_pro/agent_pro/LinguaGacha/src/backend/agent/workspace/schema.ts#L191-L235)）：

1. **动作 A（写意图文件，还不是真改库）**：Agent 调最后一次 `workspace_run`，把审核通过的术语逐行写入 `changes/glossary/creates.jsonl`（`sort: -1` 表示追加到末尾）：
   ```json
   {"src":"小佐内ゆき","dst":"小佐内由纪","info":"女性角色，主角之一，小鸠的互惠搭档","case_sensitive":false,"sort":-1}
   {"src":"小佐内","dst":"小佐内","info":"女性角色小佐内由纪的姓氏，覆盖小佐内さん等称谓","case_sensitive":false,"sort":-1}
   {"src":"堂島健吾","dst":"堂岛健吾","info":"男性角色，小鸠小学同学，新闻部成员","case_sensitive":false,"sort":-1}
   {"src":"堂島知里","dst":"堂岛知里","info":"女性角色，堂岛健吾之姐","case_sensitive":false,"sort":-1}
   {"src":"堂島","dst":"堂岛","info":"堂岛健吾与堂岛知里姐弟的姓氏","case_sensitive":false,"sort":-1}
   {"src":"船戸高校","dst":"船户高中","info":"主角们就读的高中","case_sensitive":false,"sort":-1}
   {"src":"木良高校","dst":"木良高中","info":"作品中出现的另一所高中","case_sensitive":false,"sort":-1}
   ```
   > 如果是**修改/删除已有旧术语**，则会另外生成 `changes/glossary/updates.jsonl` 或 `deletes.jsonl`，并且每行**必须原样带上从快照里读到的 `id` 和指纹 `fp`**（乐观锁，防止提取期间用户手改过那条规则）。

2. **动作 B（调 `workspace_apply({})` 原子落库）**：
   - 宿主后端接管，读取 `changes/glossary/*.jsonl`；
   - **硬校验**：逐行过 TypeBox Schema 检查（比如 `src` 不能为空白、`case_sensitive` 必须布尔值）、检查 `fp` 乐观锁、检查同批重复冲突；
   - **用户审批**：如果软件开启了手动审批，界面弹出审核卡片显示“即将新增 7 条术语”，你点“批准”；
   - **单事务写入 SQLite**：宿主把 7 条规则在一个事务内写入 `.lg` 工程数据库，并递增工程修订号（下次 `workspace_run` 时只读快照 `glossary/entries.jsonl` 会自动重导刷新）；
   - **返回回执**：`{"status": "applied", "applied": {"glossary": {"created": 7}}, "rejected": [], "destroyed": false}`。

3. **最终回复**：Agent 在对话框里先输出实体关系 Mermaid 图（小鸠—小佐内—堂岛姐弟），再附上 `work/glossary-extract-seeds.json` 和取证文件链接，汇报扫描范围、词根策略和未决项。

整条链路最妙的一点可以一句话记住：**“采样 + 种子”解决的是如何不靠暴力通读全文、又不错漏后文与边界碰撞；而“循环期间全在 `work/` 打草稿、收尾统一写 `changes/` 再 `workspace_apply`”解决的是过程可随时中断重来、数据库只在最后一步经校验后原子变更。**



# 3.翻译引擎

在前一个术语阶段算是一个 `agent` 工程。本阶段是一个纯粹的 `prompt` 工程。

```
入口 (UI / 校对页 / CLI / Agent)
  │  BatchTranslationService 冻结 model + config + quality_snapshot(含术语表)
  ▼
1. 目标准备 (prepare_translation_targets)
  │  正常情况下：翻译所有条目中状态为 None的条目 (翻译完成后会转化为translate)；
  |  重翻模式: 会传入item_id，此时会无视status，重新翻译指定的item_id.
  ▼
2. 精确规划切块 (TranslationPlanner + PlanningWorkerPool)
  │  独立线程算精确 token/行数 + TokenCountCache 同文复用
  │  按 3 条边界打包：token 上限(默认~768) / 行数上限 / 严禁跨文件
  │  沿原序挂载只读前文 precedings 与后文 followings
  ▼
3. 并发调度与配额池 (TranslationPipeline + BatchRequestPool)
  │  双队列：retry_queue（重试块）永远优先于 queue（新块）
  │  自适应并发(4→16，遇429降到1) + 令牌桶 + 阶梯冷却(15s/30s/60s)
  ▼
4. 单块微流水线 (TranslationWorkUnitRunner · worker_threads)
  │  ① 动态激活术语：只提取本块原文命中的术语子集
  │  ② 译前管线：资源引用临时投影 → 保护控制符分析 → 译前替换
  │  ③ 拼 Prompt：system(稳定指令+JSONL协议) + user(前后文+命中术语+输入)
  │  ④ 单次请求 + 容错解码：剥离 <why> → 逐行 jsonrepair 解析 → 按 id 对齐
  │  ⑤ 译后管线：逐行恢复保护符与首尾空白 → 译后替换 → 还原资源引用
  ▼
5. 有限收敛重试 (plan_translation_retry)
  │  成功条目照常入队落库；失败子集去掉前后文对半拆块(最多2轮)→ 拆单条再试1次
  ▼
6. 聚合落库 (500ms 批量提交窗口)
   每 500ms 把完成的条目合并写一次 .lg SQLite 并推进度，随时停都不丢已翻成果
```



# 4.重新翻译

`linggua`支持，用户对术语表进行微调。就会产生重翻的需求。

**修改术语表不会自动清空或静默重翻旧译文**（避免用户微调一个词意外触发全书重翻烧钱）。

它的完整闭环靠的是 **「校对页实时重算 `GLOSSARY` 警告 → 精准筛选受影响条目 → 4 种粒度的修正/重翻入口」**：

1. **自动定位受影响条目（0 Token）**
    - 校对页订阅了 `quality` 分区修订（proofreading-page-state-contract.ts）。
    - 比如你把术语 `小佐内ゆき` 从 `小佐内雪` 改成 `小佐内由纪` 并保存后，校对器自动用新术语表重新核对已译条目：凡是原文含 `小佐内ゆき`、但旧译文里没出现 `小佐内由纪` 的条目，会自动亮出 **`术语未落实（GLOSSARY）`** 警告，并在筛选器里精确归到 **`未落实的术语`** 明细列表下（zh-CN/proofreading-page.ts）。
2. **提供 4 种修正 / 重翻方式（从零成本到全自动）**：
    - **① 校对页精准勾选 + 批量「重新翻译」（最常用）**：    
        - 在「校对」页点「筛选」→ 在「未落实的术语」里**只勾选你刚改的那一条具体术语** → 全选命中的这几十条 → 点 **「重新翻译」**；
        - 前端调用 `/api/batch-translation/start` 发送 `{ operation: "retranslate", scope: { kind: "items", item_ids } }`（use-proofreading-batch-actions.ts）；
        - 批量翻译引擎带着**最新术语表 + 原书完整前后文**只重翻这几十条；并且因为目标只是在内存副本里临时标 `NONE`（translation-targets.ts），**哪怕某条重翻失败，旧译文也完好保留不会被清空**。
    - **② 零 Token 原地批量替换（纯换名最优解）**：    
        - 如果只是把 `小佐内雪` 换成 `小佐内由纪`、不涉及人称/语气重写，根本不用花钱重翻：直接在校对页用**「查询 / 替换（支持正则）/ 全部替换」**一把把旧译名替换成新译名，0 Token、秒完成。
    - **③ 单条编辑重翻 / 清空并重置状态**：    
        - 点开单条编辑弹窗里直接有 **「重新翻译」** 按钮（只重翻当前 1 条）；也可以对选中条目执行 **「清空并重置状态」** 回退为 `NONE`，留到下次统一续翻。
    - **④ 交给 Agent 自动处理**：    
        - 直接在对话框跟 Agent 说“我刚改了术语表，把受影响的条目修一下/重翻一下”：Agent 刷新快照读最新的 `items/warnings.jsonl`（里面每条都带 `glossary_applications` 的 `applied: false` 明细），筛出受影响的 `item_ids` 后，要么直接局部修译文提交，要么调用 `batch_item_translation({ item_ids: [...] })` 拉起同一套 `retranslate` 流水线（batch-translation-service.ts#L88-L92）。



# 术语端到端的具体例子

直接拿 extract.md 和 rule.md 里的真实案例 セラ（塞拉） 走一遍全链路：

第一步：Agent 提取与边界验证（Stage 0）
分散采样：Agent 先从至少 3 个不连续区域采样读原文，发现了 セラ、セラ王女、セラ殿，以及长得像的 セラ教団。
脚本全书取证（而不是盲猜）：Agent 把 セラ 记入种子账本 work/*-seeds.json，跑内置脚本 deriveCommonLiteralRoots 提公共词根，再跑 matchLiterals 全书扫描 セラ 的所有命中位置，并用 queryItemContexts 拉前后文核实：
确认 セラ / セラ王女 / セラ殿 是同一位女性角色（王女），后面的 王女/殿 模型自己就能正常翻，所以用最短词根 セラ 一条覆盖即可；
确认 セラ教団 是无关组织，单独拆出一条，不硬合并；
抓出边界误伤：全书扫描时发现 セラ 意外命中了普通词 セラミック（陶瓷）！Agent 确认句内语境能轻松区分，于是把消歧条件写进 info。
落库结果（用户审批后存入工程）：
```json
{
  "src": "セラ",
  "dst": "塞拉",
  "info": "女性角色（王女）；仅指该角色时采用，命中普通词如「セラミック（陶瓷）」时按语境正常翻译",
  "case_sensitive": false
}
```
第二步：批量翻译时动态激活与注入（Stage 1 → Stage 2）

假设翻译到某一个 768 token 的小块，里面有这么一条：

```json
{"id": 2, "text": "セラ王女はセラミックの杯を手に取った。"}
```
按块动态激活（translation-runner.ts）：Worker 用编译好的字面匹配器扫本块原文，发现命中 セラ，只把命中的这几条塞进本块 Prompt（全书其他几百条没出现的术语统统不发，既省 Token 又降噪）。
注入 User Prompt（format_glossary_entry 格式化为单行）：
```text
术语表（根据语境与术语说明采用）<术语原文> -> <术语译文> #<术语说明>:
セラ -> 塞拉 #女性角色（王女）；仅指该角色时采用，命中普通词如「セラミック（陶瓷）」时按语境正常翻译
```
模型翻译输出：模型读懂了 # 后的条件，既稳稳译对角色名和女性代词，又不会把陶瓷错翻成“塞拉米克”：
```json
{"id": 2, "text": "塞拉公主端起了陶瓷酒杯。"}
```
第三步：译后 0 Token 质检核对（Stage 4）

落库后，proofreading-evaluator.ts 自动跑 evaluate_glossary_applications：
只要原文含 セラ，程序就检查译文里有没有出现 塞拉；
如果模型把「塞拉公主」翻漂成了「莎拉公主」，立刻触发 GLOSSARY 警告标红；
如果某句原文里只有「陶瓷（セラミック）」没有塞拉公主，程序也会抛出一条启发型 GLOSSARY 警告，但审校规则明确写了「条件不适用时，警告不代表译文有误」，复核确认即可跳过。


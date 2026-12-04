# sci-git

**Version Control for Scientific Reasoning.**

Git preserves the evolution of files. sci-git preserves the evolution of scientific understanding and judgment.

## 快速试用

从本仓库运行 `cargo install --path . --locked`，然后在任意已有 Git 工作区执行以下命令。示例中的模型预测和波形现象仅用于演示记录方式。

```powershell
sci-git init
sci-git add claim model-decay '线性化模型预测振荡衰减'
sci-git add claim waveform-growth 'PSCAD 波形中振荡幅值增长'
sci-git add judgment pll-lead '值得先扫查锁相环带宽'
sci-git link growth-vs-decay waveform-growth challenges model-decay --reason '核对限幅动作及扰动幅值'
sci-git trace model-decay
sci-git context model-decay --explore --json
sci-git edit model-decay --scope '限幅未动作的小扰动工况' --reason '补记线性化条件'
sci-git check
sci-git tui
```

- `add` 由研究者指定稳定 ID，默认状态为 `proposed`。变更状态或修订硬约束时，用 `--reason` 留下理由。
- 用 `--source` 添加待核验的仓库相对路径或外部 URI。已有精确定位时，用 `--source-json` 提交 `repository` 引用的 `path` 和可选 `commit`、`blob`、`locator`，或 `external` 引用的 `uri` 和可选 `locator`。`verified` 由记录者填写，`commit` 和 `blob` 使用完整 Git 对象 ID。
- 用平时的 Git 命令提交 `.sci-git/`。`sci-git show model-decay --at <ref>` 读取历史记录，`sci-git diff <ref-a> <ref-b>` 比较研究状态。
- `note '振荡可能与锁相环带宽有关'` 随手记录待检验论点，加 `--judgment` 记录暂定判断。`challenge <质疑方> <被质疑方> --reason '核对限流动作'` 记录矛盾。`cite <论点ID> results/grid.out --loc '0.5–1 s'` 挂上待核验依据。三条命令默认打印 ID，使用 `--json` 可得到完整记录。
- TUI 按 `n` 写一条待检验论点，`Enter` 保存，`Esc` 取消。按 `l` 查看关系，`Enter` 跳到对端，`Backspace` 返回，`?` 查看全部快键。

## 认识准入与交接

格式 2 的陈述、适用工况、理由各以 256 个 Unicode 字符为上限，要求单行正文。完整波形、表格和批量试验结果通过 `cite` 引用。`check --json` 中的 `blocking` 标明需要修正的记录，其他条目供研究者复核。格式 1 可继续读取。`sci-git migrate` 更新格式标记，保留原始记录，之后用 `sci-git check` 定位要修订的条目。

- `note` 和普通 `add claim` 默认记录 `conjecture`，可以暂时没有依据。用 `cite` 附上波形文件和定位，再用 `edit <ID> --origin observation` 记录观察。接受观察需要可定位的仓库内依据。外部文献引用默认待核验。
- 将推断暂存为猜想，用 `link <关系ID> <推断ID> depends_on <前提ID> --reason '推导理由'` 补充前提，再用 `edit <推断ID> --origin inference` 确认其来源属性。
- 用 `disposition closed <论点ID> <判断ID> '本工况已有充分依据' --scope '跌落 20%' --reason '波形和重复试验一致' --source waveform.out --loc '0.5–1 s' --reopen-when '同工况出现相反波形'` 记录局部闭合。`disposition deferred` 记录可继承的搁置理由。用 `disposition reopened ... --previous <原判断ID> --trigger <有依据的反例ID> --reason '复测出现相反结果'` 显式重开，也可直接附上来源和定位。`trace` 和 `context` 会显示当前判断和适用工况。
- `check --base <基线ref>` 会提示同一来源出现新增引用、论点及相关判断保持稳定的情况。复核时问清预期结果或相反结果分别能改变什么。

### 正式约束的审批

打开 `sci-git tui`。按 `c` 新建硬约束，用 `Tab` 切换陈述、适用工况和理由，按 `Enter` 保存提议。选中后按 `a`，核对陈述和工况，填理由并回车确认。按 `e` 修改时，修改后的版本作为提议重新保存。格式 1 的工作区可在 TUI 按 `m` 升级。

工作区里的 TUI、`show`、`find`、`trace` 和 `context` 会直接使用本机确认。确认记录留在该工作区的 Git 管理目录，与当时确认的内容对应。其他记录的新提交可以照常读取这条约束，约束本身改动后需要重新确认。命令行的 `add --class constraint` 仍可供 Agent 提出建议。

如果项目需要独立发布审核，由审核者在其控制的 checkout 中确认候选内容并用 Git SSH 签名，再运行 `sci-git check --base <可信基线ref> --at <候选ref> --allowed-signers <独立公钥名单>`。历史快照的 `show`、`trace` 和 `context` 同样可用 `--at` 和 `--allowed-signers` 验证签名。本机确认的信任范围是当前工作区。签名、公钥名单、可信基线和发布权限由独立审核方控制。

## 本地文献检索

RSworks 的 OpenAlex 和 CNKI 适配器现在由 `sci-git search` 直接调用。先从源码仓库给本机 Python 3.11+ 安装适配器。

```powershell
cargo install --path . --locked
python -m pip install ./search
```

随后在 Git 研究工作区用 `sci-git init` 初始化。OpenAlex 从调用进程读取 `OPENALEX_API_KEY`。CNKI 在本机打开 Edge，遇到验证时在浏览器内完成。`--runtime-config` 可读取已有的本机 RSworks 运行配置 YAML，`SCI_GIT_PYTHON` 可指定装有适配器的虚拟环境解释器。

```powershell
sci-git search run --source openalex --query 'grid-following inverter current limiting oscillation' --limit 10 --json
sci-git search run --source cnki --query "SU='并网变流器' AND SU='限流'" --limit 10 --abstracts 3
sci-git search import 'D:/Works/RSworks/literature-agent/runs/<任务ID>/<运行目录>'
sci-git search show <运行ID> --json
sci-git cite <论点ID> --run <运行ID> --record <论文ID> --loc 'Fig. 4'
sci-git trace <论点ID>
```

`run` 和 `import` 都可用 `--node` 标记发起检索所关联的论点或判断。运行记录保存在 `git rev-parse --absolute-git-dir` 对应目录下的 `sci-git/search/`，包括查询、来源、状态和论文记录。部分完成会保留已取得的结果，全部失败也会保存运行记录并返回非零状态。历史导入读取旧运行的 `manifest.json` 和 `records.jsonl`。

`cite` 只将选中的元数据和检索出处写入 `evidence/search/`，并用带内容哈希的 `SourceRef` 挂到指定论点或判断上，状态为待核验。用普通 Git 命令提交所选证据和 `.sci-git/` 记录。凭据、浏览器配置和未经选用的检索结果留在本机。

## 1. 为什么做

Agent 的执行能力正在快速提升，已经可以使用 PSCAD、MATLAB、Visio 等专业工具。真正的瓶颈是科研认识无法持续积累，工程判断与研究品味不稳定：

- 为了降低数值误差，无视计算代价、实时性和实际可用性，盲目引入复杂 ODE、MPC 或其他求解方法。
- 大量仿真、生成图表并归档，却没有提炼可继承的认识；新会话又重复实验。
- 提出缺乏机制洞察的平庸 idea，以术语组合代替实质贡献。
- 阅读论文停留在摘要与关键词，未理解关键机制、推导、假设和代价。

sci-git 是独立于模型的科研论证基础设施，而非科研工作台、文献管理器或 Agent 框架。它让研究者和 Agent 在不同会话、模型与时间之间积累、检查、修订和继承科研认识。

## 2. 不变量：原生居民只有论点与判断

- **Claim**：关于研究对象的可陈述认识，例如假设、理论结论、实验发现、文献中的机制与适用条件。
- **Judgment**：对认识或方案的评价、选择、拒绝、约束或研究原则，记录为什么这样判断及其适用范围。工程目标、复杂度权衡、研究品味与导师反馈均可由它表达。

论文、数据、仿真、代码、图表是外部资源；它们不是需要另建管理子系统的原生居民。未解决的问题可表现为待检验的论点或尚未完成的判断。不要为每种科研活动创造新的核心对象类型。

论证关系是一等公民，但不是第三类科研认识。关系必须允许记录理由和依据。由论点与判断构成的网络才是项目的研究状态。

Git 管理时间与版本；sci-git 管理论证语义。历史后继不等于科学上更正确，项目接受也不等于客观真理。

### 发现自由：管理认识，而不是规定思考过程

科研认识至少可以通过三种不同路径产生：

- 闭环迭代：观察 → 分析 → 提炼 → 猜想 → 验证 → 结论，再循环。
- 第一性原理：观察 → 发现矛盾 → 追查本质 → 找到核心问题。
- 啊哈式发现：观察与积累 → 暂时搁置 → 突然出现新的联系或办法。

三种路径在架构上具有同等地位，不预设其成功率，也不要求彼此排斥。sci-git 不得将闭环迭代固化为唯一合法的科研流程。发现可以非线性、非结构化，认识的积累与使用则需要明确的状态、依据和历史。

五项原则：

- **Freedom of Discovery（发现自由）**：不规定论点或判断必须如何产生，不强制每次探索都有明确假设、预定目标或完整闭环。
- **Deferred Justification（延迟论证）**：猜想和直觉可以先于依据存在；允许孤立、无引用的 proposed 节点，随后再补充论证。接受结论时才要求与其性质相称的可追溯理由。
- **Preservation of Uncertainty（保留不确定性）**：保存竞争性论点、异常现象、尚未解释的矛盾、失败尝试和不完整的论证；冲突不是结构错误，不强制立即解决。
- **Revisable Judgment（可修订的判断）**：科研经验是思考的起点，不是终点。区分硬约束、偏好和经验判断；偏好可以有理由地偏离，经验判断可以被新认识修正。硬约束的变更须明确记录，不得通过静默忽略来规避。
- **Serendipity（偶然发现）**：让不同时间、不同研究分支形成的认识有机会重新相遇；不要让上下文恢复永远局限于当前最相关的论证链。保存可供未来重新组合的认识，而非声称能够模拟人的潜意识或保证灵感。

**认识产生时允许混乱，认识积累时保持秩序，认识使用时尊重依据，认识演化时保持自由。**

## 3. 最小内核（Rust，v0.1）

以下为可直接实现的初始方案；保持简单，允许在验证后调整格式。

### 数据模型

- Node：稳定 ID、kind（claim/judgment）、statement、scope（成立或适用条件）、status（proposed/accepted/rejected/superseded）、sources（依据引用）、可选作者。重要的接受、拒绝和修订理由必须可追溯。不能仅凭 AI 生成就自动标记 accepted。proposed 节点允许 sources 为空、没有 Link；未完成的论证是合法状态。Judgment 应能表达硬约束、偏好与经验判断的区别（例如可选分类或明确的文本约定，先不引入新的对象类型）。
- Link：稳定 ID、from、to、kind（supports/challenges/depends_on/informs/supersedes）、reason、可选 sources。supports/challenges/informs 从依据指向目标；depends_on 从依赖者指向被依赖者；supersedes 从新对象指向旧对象。
- SourceRef：轻量引用而非原生节点；支持仓库相对路径与固定 Git 版本/内容哈希、外部 URI/DOI 与可用的页码、公式、图表或数据定位。区分已检查的依据与待核验的引用，不伪造不可获得的细节。

同一语义对象的修订沿用 ID；实质改变命题含义时创建新 ID 并连接旧对象。保留反例和被拒绝的方案，默认上下文不将它们呈现为有效结论。搁置的猜想可以保留为 proposed，无需强制归档、删除或推进；相互冲突的节点可以并存。

### 存储

```text
research-project/
  .git/
  .sci-git/
    format.json
    nodes/<id>.json
    links/<id>.json
  src/
  data/
  papers/
```

Git 跟踪这些小型结构化文件，提供 commit、branch、merge、checkout、remote 和历史。不另造 revision 引擎、对象数据库或同步协议。研究文件可以在 Git 之外，只需提供可定位、可核验的引用。

使用稳定序列化、原子单文件写入、明确的错误与格式版本。读操作不改变工作区；写入前检查输入和引用，禁止路径逃逸与 ID 冲突。不自动 stage/commit，不修改 Git 历史。节点的历史版本由 (Git ref, ID) 定位，不在对象里写入包含它自身的 commit 哈希。

固定历史证据仍是历史事实；当前文件内容发生变化时，只标记其对当前研究的适用性需要复核，不自动否定论点。允许存在相互质疑等关系环；遍历必须终止。

### CLI

单个 Rust binary + 小型可测试 core library。CLI 是适配层而非研究架构。先调用已有 Git 命令，不重写 Git，不依赖模型 API。命令名可调整，核心操作不可缺失：

| 命令 | 功能 |
| --- | --- |
| `sci-git init` | 在现有 Git 工作区初始化格式 |
| `sci-git add / edit / link` | 记录、修订论点与判断并建立有理由的关系 |
| `sci-git show / find` | 按 ID 或文本查询，支持状态过滤 |
| `sci-git trace <id>` | 展开依据、依赖、反例与相关判断 |
| `sci-git context <id-or-query>` | 输出有限、任务相关、可溯源的研究上下文 |
| `sci-git diff <ref-a> <ref-b>` | 比较两份 Git 快照中的节点与关系变化 |
| `sci-git check` | 检查结构一致性、失效引用，并提示论证缺口、冲突迹象及证据版本变化 |

默认查询工作区，历史查询通过明确的 Git ref；输出提供人类可读文本与 JSON。context 先使用 ID/文本匹配、关系遍历、状态过滤和明确的数量/深度预算；保留命中的依据、反例、约束和未决事项，标记截断及待复核内容。不要求 embedding、向量数据库或 LLM 才能运行。

context 支持两种检索意图：Focused 优先恢复当前任务的依据、约束、反例与历史判断；Exploratory 在有限预算内主动呈现未解释现象、竞争性论点、搁置猜想及关系较远的潜在线索。可先用简单、可复现的状态筛选、图距离与多样性抽样实现探索视图，显式指定历史 ref 时可读取其他分支。标记来源、版本及认识状态，不将探索线索冒充已证实联系。具体参数与排序策略由 dogfood 决定，不为此引入额外存储或复杂推荐系统。

## 4. 科研工作协议

以下是科研认识积累的指导原则，而非必须按顺序执行的工作流。协议依靠论点与判断，不另造管理模块，不强制 Agent 在发现前完成论证：

- **工程方案**：先读取目标与已有判断；说明新增复杂度的收益与代价，区分离线高精度参考模型与部署算法。精度不能悄悄替代工程目标。
- **实验**：开展针对性实验时先查询已有认识及其证据，说明可能改变的判断；也允许观察性、探索性实验尚无明确假设。获得有意义的结果后提炼 Claim、反例、异常或修订，引用原始结果。允许没有新结论，不强制每次实验产出论点。不要把文件归档当作认识积累。
- **文献**：提炼问题、核心机制、关键推导、成立条件、验证范围、代价与可迁移思想；关联原文位置。只读摘要时明确其证据范围，不声称掌握全文。
- **Idea**：允许迭代、第一性原理与直觉跳跃等发现路径；可以先记录没有依据的猜想，再逐步追问其机制和贡献。评估方案时利用此前的 Judgment，但允许挑战经验判断；避免堆砌专有术语。保留否定理由及适用条件。
- **会话**：开始时按任务恢复相关论证与判断，也可以主动探索历史认识；自由开展研究，在形成值得继承的认识时记录，适当时机更新研究状态并由 Git 正常提交。不要求每次会话都产生新结论或提交。

结构校验与科研审查必须分离：非法格式、重复 ID、悬空关系、路径逃逸等属于结构错误；依据不足、论证冲突、证据变化等属于待审查事项，不能仅因其存在就拒绝保存合法的猜想或未完成的研究状态。对 accepted 状态可提示检查接受理由，但程序不判定科学真伪。科研品味、论证是否成立、复杂度是否值得，需要人类或 Agent 审查。sci-git 提供上下文和检查依据，不假装是科学真理判定器。Agent 不主动遵守协议时，单靠 Git 也无法约束其行动。

## 5. 实现顺序与验收

1. **Core**：Node、Link、SourceRef、存储、基本校验；测试往返序列化、稳定 ID、坏引用、非法路径、重复 ID、保留历史判断；无依据且孤立的 proposed 节点、冲突与不完整论证必须能够保存并读回。
2. **Reasoning**：查询、trace、有限 context；测试反例、约束、被拒绝方案、关系环、截断及确定性输出；分别验证聚焦与探索检索，保留未决与搁置认识并标记状态，不把旧否定方案当成当前结论。
3. **Git semantics**：历史读取、语义 diff、证据变化与依赖影响提示；测试分支切换、历史快照、修改证据、未提交文件与普通 Git merge 后的校验。
4. **实际试用**：用真实工科任务跨会话交接，让没有历史聊天的接手者通过 sci-git 和原始依据恢复结论、理由、未决问题、否定方案与工程约束，并继续工作。留意哪些内容在交接后仍需口头解释，以及观察、第一性原理追问和先有猜想后补依据的研究路径是否都能自然记录。

优先完成最短的工程闭环：记录 → 查询 → 恢复 → 修订 → Git 提交。这是软件验收路径，不是科研发现必须遵循的流程。使用 cargo test 验证每一步，保持错误透明，保留少量真实示例。先正确、精悍、可用，再扩展。

## 6. 克制

不迁移 Artex 应用层；不做 GUI、图表编辑器、文献库、实验调度器、仿真接口、MCP、网络服务、自动语义合并或自研版本控制。避免预设庞大的 ontology、抽象层与依赖树；只有真实需求出现时才增加机制。

**sci-git 的规模由论证的复杂性决定，而不是由科研活动的多样性决定。** 不增加发现流程引擎、强制科研审批或自动创新评分；发现自由不是新增模块，而是数据模型、校验与检索应共同满足的语义约束。

不让实验止于数据，不让阅读止于摘要，不让创新止于术语组合，不让数值精度取代工程目标，不让科研认识随会话结束而消失。

// 湖北省审计厅 2026 年度数据审计创新案例（GB/T 9704 + 精装出版级专著 Typst 排版）
#import "typst_diagrams.typ": fig-arch, fig-workflow, fig-security

#let ink       = rgb("#191C20")
#let ink-muted = rgb("#525B66")
#let navy      = rgb("#13263A")
#let accent    = rgb("#1B3B5F")
#let gold      = rgb("#8B6B43")
#let rule-l    = rgb("#D4DCE4")
#let paper     = rgb("#F7F8FA")

#let font-title = ((name: "Libertinus Serif", covers: "latin-in-cjk"), "FZXiaoBiaoSong-B05S", "Songti SC")
#let font-body  = ((name: "Libertinus Serif", covers: "latin-in-cjk"), "FZFangSong-Z02S", "FangSong")
#let font-h1    = ((name: "Avenir Next", covers: "latin-in-cjk"), "FZHei-B01S", "Hiragino Sans GB")
#let font-h2    = ((name: "Libertinus Serif", covers: "latin-in-cjk"), "Kaiti SC", "FZKai-Z03S")
#let font-lead  = ((name: "Libertinus Serif", covers: "latin-in-cjk"), "Songti SC")
#let font-sans  = ((name: "Avenir Next", covers: "latin-in-cjk"), "Hiragino Sans GB")
#let font-tbl   = ((name: "Libertinus Serif", covers: "latin-in-cjk"), "Songti SC")
#let font-mono  = ((name: "JetBrainsMono NFM", covers: "latin-in-cjk"), "Hiragino Sans GB")

#set page(
  paper: "a4",
  margin: (top: 37mm, bottom: 35mm, left: 28mm, right: 26mm),
  footer-descent: 38%,
  footer: context align(center)[
    #text(font: font-tbl, size: 12.5pt, fill: ink)[— #counter(page).display() —]
  ],
)

#set text(
  font: font-body,
  size: 15.8pt,
  fill: ink,
  lang: "zh",
  region: "cn",
  cjk-latin-spacing: auto,
)
#set par(
  leading: 12.2pt,
  spacing: 12.2pt,
  justify: true,
  first-line-indent: (amount: 2em, all: true),
)
#set figure(supplement: none, numbering: none)

// GB/T 9704 严谨四级层次
#let h1(t) = block(breakable: false, sticky: true, above: 16pt, below: 8pt)[
  #par(first-line-indent: (amount: 2em, all: true))[
    #text(font: font-h1, size: 16pt, fill: ink)[#t]
  ]
]
#let h2(t) = block(breakable: false, sticky: true, above: 13pt, below: 6pt)[
  #par(first-line-indent: (amount: 2em, all: true))[
    #text(font: font-h2, size: 16pt, weight: "bold", fill: ink)[#t]
  ]
]
#let lead(a, b) = par(first-line-indent: (amount: 2em, all: true))[
  #text(font: font-lead, weight: "bold", fill: ink)[#a]#b
]

// 出版级核心流程规范卡片（取代冗长伪代码，让评委三秒看懂核心机理）
#let flowbox(title, steps) = block(
  breakable: false,
  width: 100%,
  above: 12pt,
  below: 14pt,
)[
  #set par(first-line-indent: 0pt, leading: 0.85em, justify: true)
  #line(length: 100%, stroke: 1.2pt + navy)
  #v(5pt)
  #text(font: font-sans, size: 11pt, weight: "semibold", fill: navy)[#title]
  #v(5pt)
  #line(length: 100%, stroke: 0.5pt + rule-l)
  #v(6pt)
  #for (idx, pair) in steps.enumerate() [
    #if idx > 0 [
      #v(4pt)
      #line(length: 100%, stroke: 0.3pt + rgb("#E2E8F0"))
      #v(5pt)
    ]
    #grid(
      columns: (38mm, 1fr),
      column-gutter: 10pt,
      align: top,
      text(font: font-sans, size: 9.8pt, weight: "semibold", fill: accent)[#pair.at(0)],
      text(font: font-tbl, size: 10.4pt, fill: ink)[#pair.at(1)],
    )
  ]
  #v(6pt)
  #line(length: 100%, stroke: 1.2pt + navy)
]

// GB/T 9704 + 国家正式案例出版物融合体系（全篇风格高度统一，杜绝割裂感）
#let modspec(no, title, content, ops, high) = block(
  breakable: false,
  width: 100%,
  above: 10pt,
  below: 8pt,
)[
  #set par(first-line-indent: (amount: 2em, all: true), leading: 11.8pt, spacing: 8pt, justify: true)
  #line(length: 100%, stroke: 0.45pt + rule-l)
  #v(6pt)
  #par(first-line-indent: (amount: 2em, all: true))[
    #text(font: font-h1, size: 15.8pt, fill: ink)[#title。]
  ]
  #v(3pt)
  #par(first-line-indent: (amount: 2em, all: true))[
    #text(font: font-lead, weight: "bold", fill: ink)[【模块内容】]#content
  ]
  #par(first-line-indent: (amount: 2em, all: true))[
    #text(font: font-lead, weight: "bold", fill: ink)[【操作方式】]#ops
  ]
  #par(first-line-indent: (amount: 2em, all: true))[
    #text(font: font-lead, weight: "bold", fill: ink)[【特色亮点】]#high
  ]
]

// 出版级附录代码清单（支持完整呈现且紧跟附录标题不留白页）
#let codebox(title, lang, body) = block(
  breakable: true,
  width: 100%,
  above: 10pt,
  below: 12pt,
)[
  #set par(first-line-indent: 0pt, justify: false)
  #block(breakable: false, sticky: true, width: 100%, above: 0pt, below: 0pt)[
    #line(length: 100%, stroke: 1.1pt + navy)
    #v(4pt)
    #text(font: font-sans, size: 10.6pt, weight: "semibold", fill: navy)[#title]
    #v(4pt)
    #line(length: 100%, stroke: 0.45pt + rule-l)
  ]
  #block(
    breakable: true,
    width: 100%,
    above: 0pt,
    below: 0pt,
    fill: paper,
    stroke: (bottom: 1.1pt + navy),
    inset: (x: 9pt, y: 7pt),
  )[
    #set par(first-line-indent: 0pt, leading: 5.4pt, spacing: 2.8pt, justify: false)
    #show raw.line: it => grid(
      columns: (15pt, 1fr),
      column-gutter: 6pt,
      align(right)[#text(font: font-mono, size: 7.8pt, fill: rgb("#94A3B8"))[#it.number]],
      it.body,
    )
    #text(font: font-mono, size: 8.6pt, fill: ink)[#raw(body, lang: lang, block: true)]
  ]
]

// 出版级原生矢量插图
#let gbfig(fig-body, cap) = block(breakable: false, width: 100%, above: 12pt, below: 14pt)[
  #figure(
    fig-body,
    caption: [#v(4pt)#text(font: font-h1, size: 11pt, fill: ink)[#cap]],
  )
]

// ==================== 首页庄重公文题头（纯中文国标气韵，无装饰性副栏） ====================
#align(center)[
  #set par(first-line-indent: 0pt, leading: 11pt, justify: false)
  #text(font: font-title, size: 22pt, fill: ink)[轻量化分析型数据库赋能基层审计]\
  #v(3pt)
  #text(font: font-title, size: 22pt, fill: ink)[——Aurry 的设计、实现与应用]
  #v(12pt)
  #text(font: font-body, size: 15.8pt, fill: ink)[宋天祥    联系电话：（请填写）]\
  #v(3pt)
  #text(font: font-body, size: 15.8pt, fill: ink)[（请填写所在单位）]
]
#v(14pt)

#h1[一、案例简介]

基层审计面对的并非规范的线上数据库，而是分散在数十个单位的 Excel、WPS 表格、导出文本与加密压缩包。数据格式受限、遇脏数据中断、百万行台账卡顿以及涉密数据难以使用智能辅助，制约着基层核查效能。为此，本案例研发了单文件免安装的桌面分析型数据库软件 Aurry。程序内嵌 DuckDB 列式分析引擎，压缩分发包约 24.4 MB，零外部依赖，支持整文件夹容错导入、千万行流畅筛选、固定列对照、中文拼音排序、修改前逐行对比及五层本地脱敏防护。在多乡镇补贴核查与百万级财政明细分析中，导表耗时由小时级缩至十秒级，部署简便，适合在基层审计机关推广。

#h1[二、审计思路]

基层财政、惠农、社保与投资台账普遍来源分散，常混杂 WPS 表格、伪装网页表格、编码乱码文本与加密文件，手工逐一转换导入耗时易错；传统电子表格超百万行即难以承载，且长数字易转为科学计数法。立足基层审计现场条件与保密纪律，本案例确立四项设计原则：一是单文件绿色部署，免除数据库运维与环境配置；二是导入环节容错优先，单表异常单独提示而不中断整批作业；三是将固定列、条件筛选、列分布统计与修改预览融入直观界面，降低分析门槛；四是将离线运行与本地脱敏内建于软件底层，确保敏感原值不出本机。

#h1[三、应用成效]

经多轮脱敏测试与业务场景验证，Aurry 在基层审计中取得扎实成效：一是数据归集效率大幅提升，80 余份跨乡镇补贴台账整文件夹拖入并按列名自动合并，耗时由以往一至二小时缩短至十秒级，单表异常不再引发整批返工；二是大表查疑顺畅稳定，普通 8 GB 内存办公终端即可流畅浏览与筛选 200 万至 1,000 万行财政明细，借助固定列、单列分布图与修改前对比，可快速锁定重复申领、超标准发放与大额异常支出线索；三是部署恢复极简，程序压缩包约 24.4 MB，随拷随用；四是合规底线稳固，支持纯离线运行，公网脱敏与防篡改日志全程可查。

#h1[四、创新点]

与重型数据库及传统电子表格相比，本案例的创新体现在四方面：一是体量轻便与分析能力兼顾，单文件免安装运行，零外部依赖即可在普通办公电脑上流畅处理千万行宽表；二是容错优先的整文件夹零向导导入，兼容 16 种常见格式，自动跳过合并标题行、支持加密表批量试密码，并强制锁定身份证号与银行卡号为文本；三是贴合中文审计习惯的交互设计，支持中文拼音排序、左侧固定多列、双击表头看统计分布以及更新删除前逐行红绿对照；四是提供纯离线、内网直连与公网自动脱敏三种模式，并可将核查步骤固化为本地命令离线复跑。

#h1[五、实施步骤]

#h2[（一）项目背景与审计目标]

随着审计全覆盖深入推进，基层审计项目涉及的电子数据规模持续攀升。一个财政、惠农或社保审计项目，往往需要汇集数十个单位、上百份电子台账，单张明细动辄数百万行。受限于现场办公终端配置、驻点网络条件与人员专业背景，传统数据处理方式普遍存在四类现实制约：

一是格式繁杂、容错不足。被审计单位报送的数据兼具 Excel、金山 WPS（.et/.ett）、业务系统导出的伪装网页表格（后缀为 .xls 实为 HTML）、不同编码的 CSV/TXT 及加密表格。部分数据库工具支持格式有限，常需人工逐份转换；一旦批次中夹杂空表、乱码或加密文件，导入过程往往整体报错中断。

二是长数字易失真、多表汇总繁琐。常规电子表格打开文本数据时，18 位身份证号、银行卡号及前导零编号极易转为科学计数法或丢失前导零，直接影响后续关联核对；跨乡镇、跨年度台账列序不一，手工拼接既易错位，又难以保留每行数据的原始出处。

三是大表难以承载、修改缺乏保护。电子表格超过百万行便卡顿甚至崩溃，数十上百列的宽表横向翻页后无法同步对照单位与姓名；而在传统数据库中直接执行更新或删除语句缺乏修改前预览，条件疏漏极易误损底稿数据。

四是智能辅助与保密要求难以兼顾。基层人员普遍希望借助自然语言辅助编写查询或清洗规则，但审计台账密集包含姓名、身份证号、手机号与银行卡号，直接发往公网大模型存在泄密风险；若完全放弃辅助分析，则周期性台账核对仍需大量重复劳动。

基于上述实际需求，本案例致力于构建一款体量轻便、容错稳健、交互直观且安全可控的桌面分析工具，使基层审计人员在普通办公电脑上即可规范完成从多源采集、大表核查到脱敏取证的全流程作业。

#h2[（二）关键设计思路与核心流程]

#lead[1\. 单文件轻量化架构与终端内存适配。][Aurry 将桌面界面、DuckDB 列式分析引擎与本地清洗脚本引擎统一编译为单一可执行程序，压缩分发包约 24.4 MB（解压后单文件 63.1 MB），无需安装 Python、Java 或独立数据库服务，拷贝至办公终端即可运行。针对基层普遍配备的 8 GB 内存电脑，程序启动时依据宿主机物理内存自动限定分析引擎资源上限，并将大表排序产生的临时数据隔离写入系统临时目录，退出软件即自动清理，既避免大查询拖慢整机，也防止主数据库文件体积虚增。]

#lead[2\. 读写分离调度与任务即时中止。][为避免大表导出或后台统计阻塞界面操作，软件采用读写分离调度机制：建表、导入、数据修改等写操作按序串行执行以保障库文件完整；界面浏览筛选、独立文件导出与后台分析查询则分别走独立只读通道，彼此互不干扰。任一查询、全表检索或导出任务在执行期间均可点击停止按钮或按 ESC 键即时中止，不影响数据完整性。]

#lead[3\. 容错优先的整文件夹导入流程。][针对基层台账格式杂、标题乱、夹杂加密表的现实特征，软件将导入过程规范为“目录扫描与容错解析 → 表头探测与防变形规范 → 人工预览确认入库”三个环节（见流程 1），确保个别异常文件仅作局部提示，有效数据优先入库。]

#flowbox("流程 1  容错优先的整文件夹零向导导入流程", (([01  目录扫描与格式容错], [自动扫描拖入目录及下一级子目录，跳过隐藏文件与临时锁文件；ZIP 压缩包自动兼容中文文件名；Excel 与 WPS 表格先辨别真实格式，自动解析伪装网页表格；遇旧版私有 .et 记录转存提示并继续，遇加密表先以已存密码静默解锁，未解开者归入待解锁清单，不中断整批作业。]), ([02  表头探测与防损规范], [自动识别中文编码与文本分隔符，跳过报表合并大标题行并定位真实表头（预览页支持手工微调）；识别身份证号、银行卡号、11 位以上长数字及前导零编号，一律强制锁定为文本类型；兼容「YYYY年MM月DD日」等常见中文日期格式。]), ([03  人工预览与按需入库], [所有候选表均先呈现在预览区供抽查复核；支持导入为独立物理表，或对超大 CSV、Parquet 建立零拷贝外部视图；勾选多张同类表开启「合并导入」时，按列名自动对齐汇总并可追加「来源表」溯源列。]),))

#lead[4\. 千万行大表按需加载、固定列与中文拼音序。][面对数百万乃至上千万行、数百列宽表，传统全量载入方式极易耗尽内存。Aurry 仅读取当前屏幕可见的行块与列组，横向滚动宽表时同步保持左侧固定列与右侧可视列即时渲染，并在排序环节自动为含汉字文本启用中文拼音序（见流程 2）。]

#flowbox("流程 2  千万行大表按需加载、固定列与中文拼音排序", (([01  固定区与滚动区划分], [按当前表记忆的固定列清单，将姓名、单位、证件号等关键列常驻于行号右侧，水平滚动条自固定区右缘起算；当固定列总宽过大时自动适度限宽，确保右侧数据区始终清晰可见。]), ([02  按需分块动态加载], [表格视口仅挂载当前屏幕可见的数十行，并按需仅向底层引擎投影固定列与右侧当前可见列，大幅降低宽表读取开销；快速拖动滚动条时自动节流，松手瞬间精准落点并预读相邻页。]), ([03  中文拼音排序与空值置底], [自动判定文本列是否包含汉字，含汉字列按标准中文拼音序排列，不再出现编码乱序；支持按住 Shift 叠加多列排序，空值统一排至末尾，贴合审计核对习惯。]),))

#lead[5\. 五层本地脱敏与数据安全防护机制。][围绕审计现场“离线可用、内网可控、公网不泄密”的纪律要求，软件在本地数据通道内建五层防护机制（见图 1）：第一层网络边界管控支持完全离线（零对外连接）及内网白名单直连；第二层格式特征脱敏在公网模式下仅传递字段结构特征与大致范围，高密档可启用自动生成的模拟假表调试逻辑；第三层发前自动替换在请求发出前对身份证号、手机号、银行卡号、姓名与单位名执行保格式替换与代号化，结果返回后在本地自动还原，临时密钥退出即清零；第四层查询审查自动拦下试图逐字探测敏感列或小分组反推个人的查询；第五层防篡改日志将每笔外发与拦截记录串联校验码入库，支持随时对照核验与报告归档。]

#gbfig(fig-security(), "图 1  Aurry 五层本地脱敏与数据安全防护机制")

#h2[（三）Aurry 软件结构与核心功能操作说明]

Aurry 软件自底向上由本地存储层、数据处理层、安全与辅助层、界面操作层四层构成（见图 2），整体编译为单一桌面程序，拷入办公终端即可直接运行。

#gbfig(fig-arch(), "图 2  Aurry 轻量化数据分析软件总体结构")

参照产品操作手册标准，以下逐项细化八大功能模块的模块内容、操作方式与特色亮点：

#modspec("01", "1. 模块一：工作区与多库管理", [提供临时内存库、本地单文件库（.duckdb）与外挂参考库三种工作模式；左侧树状目录按分区归类展示全部数据表，支持表名、列名与拼音双检索，并内置会话级回收站。], [双击软件默认进入纯净临时内存库，拖入文件即可核查；需留存成果时点击顶栏「存盘」转存为本地 .duckdb 文件；点击左上角数据库名称可新建、打开或外挂往年参考库（支持只读与可写切换）；点击表名前箭头可原位展开全部字段，误删表可点击「还原表」逐张找回。], [启动不自动暴露历史敏感库，关闭未存盘内存库时自动弹窗提醒；外挂参考库便于跨年度、跨项目联合比对，且图形界面默认禁止直接改删外挂库，保护公共基础数据。])

#modspec("02", "2. 模块二：多格式整文件夹容错导入与密码管理", [兼容 Excel、WPS 表格（.et/.ett）、CSV/TXT、Parquet、JSON 与 ZIP 共 16 种常见格式，支持整文件夹两层目录扫描、剪贴板粘贴建表及加密表格批量解锁。], [将单个文件、多份表格或整文件夹拖入窗口（或点击「导入」、输入 /paste）进入预览区；核对样本后可微调表头行号、修改表名与分区、选择重名策略（自动重命名/覆盖/按列名追加），勾选多张同类表开启「合并导入」即可汇总；遇加密表可在待解锁区单个输入或一次粘贴多个候选密码批量配对。], [自动处理中文编码乱码与伪装网页表格，个别异常或加密文件独立归类而不中断整批作业；强制将证件号、银行卡号与前导零编号锁定为文本；多表合并按列名自动对齐并可附带「来源表」字段。])

#modspec("03", "3. 模块三：大表翻阅、固定列、筛选排序与列分布统计", [面向百万至千万行明细及上百列宽表，集成按需加载表格、左侧固定多列、11 种常用列筛选写法、中文拼音与多列叠加排序、全表流式搜索、宽表定位列及单列分布统计图表。], [点击表头图钉图标（或右键菜单）固定关键列，底部状态栏可一键取消全部固定；点击表头漏斗输入筛选条件（支持区间、中文「万/亿」、空值、前后缀与排除）；点击排序箭头切升降序，按住 Shift 叠加多列排序；按 Ctrl+F / ⌘F 搜全表或按拼音跳列；双击表头在右侧查看空值率、分布直方图与汇总指标，点击柱条即可下钻筛选。], [高频核查操作全部图形化完成，契合日常表格使用习惯；全表搜索首行命中即刻显示，随时可点击停止保留已有结果；支持矩形框选复制并直接粘贴至 Excel。])

#modspec("04", "4. 模块四：SQL 编辑与修改前逐行对比", [内置 DuckDB SQL 编辑区，支持标准分析语句、窗口函数及跨表跨库关联，提供表名列名提示、语法高亮、一键格式化及更新/删除前对比预览。], [按 Ctrl+E / ⌘E 或点击顶栏「SQL」展开编辑区，按 Ctrl+Enter / ⌘↵ 执行全部语句或仅执行选中片段；对物理表执行单条 UPDATE 或 DELETE 时，系统先在临时副本试跑，以红绿对照展示受影响总行数及改动前后明细，人工确认后选择「确认生效」「另存为新表」或「取消」。], [修改前先看逐格前后对照，生效后仍保留会话级撤销备份，有效防范条件遗漏导致误改底稿。])

#modspec("05", "5. 模块五：防损多格式导出与敏感列打码", [支持导出 Excel（.xlsx）、CSV（防乱码）、Parquet 与 JSON 四种格式，覆盖当前表快速导出、多表批量导出、按维度列自动拆分导出及脱敏日志导出。], [点击表顶栏「导出」可在「当前筛选结果」与「整张原表」间自由切换；点击侧边栏底部「导出」进入批量导出区，左侧勾选多张表，右侧实时预览前 500 行及打码效果，支持合并为单个多工作表 Excel 或分文件输出至目录；亦可通过底部输入栏按「预算单位」「区县」等字段自动拆表导出。], [导出 Excel 自动冻结首行、开启筛选并适配中文列宽，长数字、前导零编号与以等号开头的文本均按文本防损写出；勾选「涉密列柔化脱敏」即对敏感列不可逆打码，兼顾取证规范与对外保密。])

#modspec("06", "6. 模块六：自然语言问答与全屏对话协作", [底部常驻问答与本地命令栏，可一键切换至全屏对话界面，支持多会话并发、过程步骤留痕、结果统计图表及临时区审阅机制。], [按 Ctrl+K / ⌘K 聚焦底部输入框，用自然语言提问或输入 \@ 引用表名列名，也可直接执行 /import、/paste、/demo 等离线快捷命令；按 Ctrl+J / ⌘J 进入全屏对话，右侧三栏分别呈现当前库表上下文、每步执行的语句与图表产物，以及公网脱敏前后对照；运行中按 ESC 或点停止随时中止。], [切换会话不中断后台分析；开启严格审阅时，生成结果先落入隔离临时区，经审计人员核对抽样后再转入正式表，确保辅助提效与人工把关并重。])

#modspec("07", "7. 模块七：本地脚本固化与离线复跑", [内置零外部依赖的本地脚本引擎，用于执行复杂清洗与多步核对，并支持将核验准确的逻辑固化为个人常用命令，后续离线一键复跑。], [在对话中跑通清洗或对账脚本后，点击结果卡片上的「存为本地脚本」并绑定 /命令（如 /补贴月报核查）；次月收到同结构新台账时，无需联网、不消耗模型额度，直接输入该命令即在本机按既定口径输出疑点表。], [脚本运行于隔离内存环境，无本地磁盘读写与对外联网权限；固化后的核查命令结果确定可复现，便于将骨干经验转化为团队共享模板。])

#modspec("08", "8. 模块八：网络隔离、敏感列管理与合规核验", [在设置中心集中配置网络模式（公网脱敏 / 内网直连 / 完全离线）、三档保护等级、敏感列自动扫描、本地脱敏测试及防篡改外发日志。], [按 Ctrl+, / ⌘, 进入安全设置页：一键切换离线或脱敏模式，维护内网白名单与单位专有敏感词；在敏感列扫描页复核自动识别出的证件号、手机号与银行卡并随时手工改级；在测试页零联网检验脱敏与还原效果；在日志页逐条核对外发记录、校验防篡改并导出合规报告。], [自动结合列名特征与国标校验规则识别常见敏感字段，公网替换密钥退出即清零，全面满足审计现场数据保密与事后核查要求。])

为便于基层审计人员日常查阅，表 1 与表 2 汇总了常用列筛选语法与高频快捷键：

#block(width: 100%, breakable: false, sticky: true, above: 12pt, below: 5pt)[#align(center)[#par(first-line-indent: 0pt)[#text(font: font-h1, size: 11.2pt, fill: ink)[表 1  Aurry 列筛选常用写法速查表]]]]

#block(breakable: true, width: 100%, above: 0pt, below: 14pt)[
  #set par(first-line-indent: 0pt, leading: 7.5pt, justify: false)
  #show table.cell: set block(breakable: false)
  #table(
    columns: (20%, 29%, 20%, 31%),
    inset: (x: 6pt, y: 7.5pt),
    stroke: none,
    table.hline(stroke: 1.2pt + navy),
    table.header(repeat: true, [#text(font: font-sans, size: 10.4pt, weight: "semibold", fill: ink)[筛选意图]], [#text(font: font-sans, size: 10.4pt, weight: "semibold", fill: ink)[输入示例]], [#text(font: font-sans, size: 10.4pt, weight: "semibold", fill: ink)[生效规则]], [#text(font: font-sans, size: 10.4pt, weight: "semibold", fill: ink)[审计实用场景]]),
    table.hline(stroke: 0.6pt + navy),
    [#text(font: font-lead, size: 10.3pt, weight: "bold", fill: ink)[空值 / 非空]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[null、为空 / !null、非空]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[按是否为空过滤]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[定位缺失身份证号或空白摘要记录]], table.hline(stroke: 0.25pt + rgb("#CBD5E1")), [#text(font: font-lead, size: 10.3pt, weight: "bold", fill: ink)[金额与日期区间]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[1万..5万、2025-01-01..2025-12-31]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[闭区间范围筛选]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[支持中文「万」「亿」，起止写反自动纠正]], table.hline(stroke: 0.25pt + rgb("#CBD5E1")), [#text(font: font-lead, size: 10.3pt, weight: "bold", fill: ink)[大小与精确匹配]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[\>=1000、\>2.5万、=某单位、!=异常]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[数值或文本比较]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[!= 自动保留空值行，避免遗漏空白记录]], table.hline(stroke: 0.25pt + rgb("#CBD5E1")), [#text(font: font-lead, size: 10.3pt, weight: "bold", fill: ink)[前后缀与排除]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[^某县、\$有限公司、!测试]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[按开头结尾或排除]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[按地区、单位性质归类或剔除测试数据]], table.hline(stroke: 0.25pt + rgb("#CBD5E1")), [#text(font: font-lead, size: 10.3pt, weight: "bold", fill: ink)[直接输入值]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[金额列输 5000；文本列输 补贴]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[数字精确 / 文本包含]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[日常最快捷写法，多列筛选自动叠加]],
    table.hline(stroke: 1.2pt + navy),
  )
]

#block(width: 100%, breakable: false, sticky: true, above: 12pt, below: 5pt)[#align(center)[#par(first-line-indent: 0pt)[#text(font: font-h1, size: 11.2pt, fill: ink)[表 2  Aurry 桌面工作台常用快捷键一览表]]]]

#block(breakable: true, width: 100%, above: 0pt, below: 14pt)[
  #set par(first-line-indent: 0pt, leading: 7.5pt, justify: false)
  #show table.cell: set block(breakable: false)
  #table(
    columns: (26%, 17%, 22%, 35%),
    inset: (x: 6pt, y: 7.5pt),
    stroke: none,
    table.hline(stroke: 1.2pt + navy),
    table.header(repeat: true, [#text(font: font-sans, size: 10.4pt, weight: "semibold", fill: ink)[常用操作]], [#text(font: font-sans, size: 10.4pt, weight: "semibold", fill: ink)[macOS]], [#text(font: font-sans, size: 10.4pt, weight: "semibold", fill: ink)[Windows / Linux]], [#text(font: font-sans, size: 10.4pt, weight: "semibold", fill: ink)[适用场景]]),
    table.hline(stroke: 0.6pt + navy),
    [#text(font: font-lead, size: 10.3pt, weight: "bold", fill: ink)[聚焦问答栏 / 全屏对话]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[⌘K / ⌘J]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[Ctrl+K / Ctrl+J]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[随时发起问答、执行本地命令或查看记录]], table.hline(stroke: 0.25pt + rgb("#CBD5E1")), [#text(font: font-lead, size: 10.3pt, weight: "bold", fill: ink)[开关侧边栏 / 打开设置]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[⌘\\ / ⌘,]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[Ctrl+\\ / Ctrl+,]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[扩大看表视野，或调整离线与脱敏配置]], table.hline(stroke: 0.25pt + rgb("#CBD5E1")), [#text(font: font-lead, size: 10.3pt, weight: "bold", fill: ink)[全表搜行 / 宽表定位列]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[⌘F]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[Ctrl+F]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[检索全表关键词，或按拼音快跳宽表列]], table.hline(stroke: 0.25pt + rgb("#CBD5E1")), [#text(font: font-lead, size: 10.3pt, weight: "bold", fill: ink)[展开 SQL / 运行 / 注释]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[⌘E / ⌘↵ / ⌘/]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[Ctrl+E / Ctrl+Enter / Ctrl+/]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[支持仅运行鼠标选中的部分 SQL 片段]], table.hline(stroke: 0.25pt + rgb("#CBD5E1")), [#text(font: font-lead, size: 10.3pt, weight: "bold", fill: ink)[复制选区 / 多列叠排]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[⌘C / Shift+点排序]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[Ctrl+C / Shift+点排序]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[矩形复制直接粘贴 Excel；多列叠加排序]], table.hline(stroke: 0.25pt + rgb("#CBD5E1")), [#text(font: font-lead, size: 10.3pt, weight: "bold", fill: ink)[即时中止 / 逐层返回]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[ESC]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[ESC]], [#text(font: font-tbl, size: 10.3pt, fill: ink)[优先停止后台分析与检索，再逐层关闭浮层]],
    table.hline(stroke: 1.2pt + navy),
  )
]

#h2[（四）典型基层审计业务应用场景]

图 3 展示了从批量采集到规范取证的五步标准作业路径，以下通过三类脱敏业务示例说明具体应用过程：

#gbfig(fig-workflow(), "图 3  基层审计数据分析典型作业流程")

#lead[场景一：多乡镇惠农补贴台账汇总与重复申领核查（脱敏示例）。][某民生审计组采集到 12 个乡镇报送的 80 余份补贴台账，混杂 Excel、WPS .et 与加密表，且表头行数和列顺序并不统一。审计人员将整文件夹一次拖入 Aurry：软件自动跳过 2 份空表并给出提示，对其余表格自动定位表头并将 18 位身份证号与银行卡号锁定为文本；加密表通过批量粘贴候选密码一次解开。随后勾选全部工作表开启「合并导入」并附带「来源表」列，十余秒即整合为 18 万余行总表。点击「补贴金额」列筛选超标准记录，再在 SQL 编辑区按身份证号分组计数，迅速锁定跨乡镇重复申领与超标准发放线索，全程未因格式问题中断。]

#lead[场景二：百万级财政预算执行明细核查与异常支出定位（脱敏示例）。][面对 200 万行、80 余列的年度国库集中支付明细 CSV，传统电子表格难以开启。审计人员将其拖入 Aurry 并选择「外部视图直连」，数秒即完成挂载且不占用额外磁盘副本。打开表格后，将「预算单位」「经济分类」「摘要」三列固定在左侧，横向核对数十列字段始终清晰对照；双击「支付金额」表头查看分布直方图，直接点击高额柱条下钻定位大额集中支出，结合「支付日期」排查年末突击列支、按「收款人」拼音排序核对关联收款对象，在普通 8 GB 内存办公笔记本上流畅完成全量初筛。]

#lead[场景三：敏感台账脱敏辅助分析与次月离线复用（脱敏示例）。][某社保与财政交叉核对项目需按多条业务口径清洗对账，原始数据含姓名、身份证号与手机号。审计人员确认处于「公网脱敏 — 严格审计」模式并复核敏感列扫描无误后，用自然语言描述核对口径。发往公网的仅为字段特征与替换后的假值，真实明细始终留在本机；辅助生成的清洗对账脚本先写入临时结果区，经抽样核对准确后一键转正，并固化为 /月度对账 命令。下个周期收到同结构新台账时，在断网环境下直接执行该命令即可复跑出疑点清单，最后勾选脱敏打码规范输出取证底稿。]

#h2[（五）审计成效综述]

总体而言，Aurry 将原本需要部署数据库服务器、手工转换格式并反复编写脚本的多环节工作，整合进压缩包约 24.4 MB 的轻量化单文件桌面软件。经严格代码检查（零警告）与 72 项自动化测试验证，软件在千万行分页加载、200 列宽表固定列、百表批量导入导出及涉密防泄漏测试中表现稳定，切实破解了基层现场数据导不进、大表打不开、核对不顺手与涉密难用智能工具的现实难题。

#h1[六、推广建议]

#lead[1\. 适用范围与推广路径。][Aurry 适用于省、市、县三级审计机关及内审机构三类工作：一是财政预算、惠农补贴、社保医保、国企财务与政府投资等表多量大核查；二是驻点现场临时分析，单文件免安装、随拷随用，查毕按需存盘或清零；三是将骨干成熟核查 SQL 与本地脚本整理为共享模板，在条线内规范复用。]

#lead[2\. 源代码开放验证与信创适配。][响应省厅“提供软件源代码、方便安装测试和验证实际效果”的意见，Aurry 采用 Apache-2.0 开源协议，可完整提供全部 5 个核心模块与 72 项测试用例，便于审阅源码、本地编译并在脱敏数据上实测效能。底层全为开源组件，支持 macOS、Windows 及麒麟、统信 UOS 等信创 Linux 编译部署，内置完全离线与内网直连模式适配涉密内网。]

#lead[3\. 当前边界与使用提示。][当前有三项边界并将持续完善：（1）支持加密 Office 与 WPS 表格，暂不支持直接解压加密 .zip，需先系统解压后拖入；（2）极早期金山私有二进制 .et 需按提示在 WPS 中另存为 .xlsx 后导入；（3）超过 25 万行大表做单表 UPDATE/DELETE 将跳过改前预览，建议先以 SELECT 核验或另存新表。公网问答务必开启「公网脱敏」，导入新数据后及时复核敏感列标注。]

#pagebreak()

#h1[七、附录（仅附电子版）]

以下附录提供常用 DuckDB SQL 核查模板、可固化为本地命令的离线清洗对账脚本，以及 Aurry 开源代码结构与编译验证说明（示例表名与业务字段已全部脱敏）。

#codebox("附录 A  基层审计常用 DuckDB SQL 核查模板", "sql", "-- 附录 A：基层审计常用 DuckDB SQL 核查模板（表名与字段已脱敏）\n\n-- 1. 跨乡镇民生补贴重复申领核查（按身份证号汇总）\nSELECT 身份证号,\n       COUNT(*)                          AS 领取次数,\n       COUNT(DISTINCT 来源表)            AS 涉及乡镇数,\n       ROUND(SUM(补贴金额), 2)           AS 累计金额,\n       STRING_AGG(DISTINCT 来源表, '、') AS 涉及台账\nFROM 乡镇补贴汇总表\nWHERE 身份证号 IS NOT NULL AND TRIM(身份证号) <> ''\nGROUP BY 身份证号\nHAVING COUNT(*) > 1\nORDER BY 累计金额 DESC;\n\n-- 2. 财政预算执行年末集中支付与大额异常筛查\nWITH 单位基准 AS (\n    SELECT 预算单位,\n           AVG(支付金额)         AS 均值,\n           STDDEV_SAMP(支付金额) AS 标准差\n    FROM 预算执行明细表\n    GROUP BY 预算单位\n)\nSELECT m.支付日期, m.预算单位, m.经济分类, m.摘要, m.支付金额\nFROM 预算执行明细表 m\nJOIN 单位基准 b USING (预算单位)\nWHERE m.支付日期 BETWEEN DATE '2025-12-20' AND DATE '2025-12-31'\n  AND m.支付金额 > COALESCE(b.均值 + 3 * b.标准差, 100000)\nORDER BY m.支付金额 DESC;")

#codebox("附录 B  可固化为本地命令的离线清洗对账脚本", "js", "// 附录 B：可固化为本地命令的离线清洗对账脚本（脱敏示例）\n// 说明：运行于本地隔离内存环境，无磁盘读写与联网权限，保存后可断网复跑\n\nconst src = \"乡镇补贴汇总表\";\nconst out = \"疑点_重复及超标补贴清单\";\n\n// 1. 筛查重复申领或超标准记录\nconst rows = aurry.query(`\n  SELECT 来源表, 身份证号, 补贴类别,\n         COUNT(*) AS 领取次数,\n         ROUND(SUM(补贴金额), 2) AS 合计金额\n  FROM \"${src}\"\n  WHERE 身份证号 IS NOT NULL\n  GROUP BY 来源表, 身份证号, 补贴类别\n  HAVING COUNT(*) > 1 OR SUM(补贴金额) > 5000\n  ORDER BY 合计金额 DESC\n`);\n\n// 2. 写入隔离临时结果区，经人工抽查核对后再转入正式表\nconst w = aurry.stageWriter(out, [\n  { name: \"来源表\", type: \"VARCHAR\" },\n  { name: \"身份证号\", type: \"VARCHAR\" },\n  { name: \"补贴类别\", type: \"VARCHAR\" },\n  { name: \"领取次数\", type: \"BIGINT\" },\n  { name: \"合计金额\", type: \"DOUBLE\" },\n]);\nfor (const r of rows) w.append(r);\nw.finish();\n({ 疑点条数: rows.length, 临时表名: out });")

#codebox("附录 C  Aurry 开源代码结构与本地编译验证指引", "sh", "# 附录 C：Aurry 开源代码结构与本地编译验证指引（Apache-2.0 开源）\ncrates/\n├── aurry-proto/    # 通用数据结构、网络与脱敏配置定义\n├── aurry-storage/  # 本地数据库、多格式容错导入、防损导出与审计日志\n├── aurry-core/     # 读写调度、工作区状态管理与修改前预览\n├── aurry-agent/    # 五层本地脱敏、离线脚本环境与多模型适配\n└── aurry-app/      # 桌面界面、大表浏览、固定列、SQL 编辑与安全中心\n\n# 1. 运行全仓严格静态检查（0 警告）与 72 项自动化测试\ncargo clippy --workspace --all-targets -- -D warnings\ncargo test --workspace\n\n# 2. 本地编译单文件发布版本（实测程序 63.1 MB，ZIP 压缩包 24.4 MB）\ncargo build --release -p aurry-app --bin aurry\n./target/release/aurry")

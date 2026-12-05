// Aurry 桌面数据分析软件 · 产品操作手册（中文正式出版物级 Typst 书版）
// 遵循：W3C CLREQ《中文排版需求》· GB/T 7713 · 中国科技图书经典宋黑楷仿四体规范
#import "typst_diagrams.typ": fig-arch, fig-workflow, fig-security

// ==================== 色彩体系（极克制双墨印刷规范，彩屏与黑白打印均佳） ====================
#let ink       = rgb("#1A1D21")   // 正文油墨黑
#let ink-sub   = rgb("#4B5563")   // 辅助灰墨
#let brand     = rgb("#1B365D")   // 典雅黛蓝（书版主墨）
#let ochre     = rgb("#7C5A34")   // 沉稳赭金（细线与章节标点缀）
#let rule-l    = rgb("#CBD5E1")   // 浅灰细线
#let paper-sub = rgb("#F7F8FA")   // 极淡纸纹底色

// ==================== 正统中国出版四体字系 ====================
#let f-display = ((name: "Libertinus Serif", covers: "latin-in-cjk"), "FZDaBiaoSong-B06S", "FZXiaoBiaoSong-B05S", "Songti SC")
#let f-song    = ((name: "Libertinus Serif", covers: "latin-in-cjk"), "Songti SC")
#let f-hei     = ((name: "Libertinus Serif", covers: "latin-in-cjk"), "Hiragino Sans GB", "FZHei-B01S")
#let f-kai     = ((name: "Libertinus Serif", covers: "latin-in-cjk"), "Kaiti SC", "FZKai-Z03S")
#let f-fang    = ((name: "Libertinus Serif", covers: "latin-in-cjk"), "FZFangSong-Z02S", "FangSong")
#let f-mono    = ((name: "JetBrainsMono NFM", covers: "latin-in-cjk"), "Hiragino Sans GB")

// ==================== 全局中文出版排印设定（W3C CLREQ） ====================
#set text(
  font: f-song,
  size: 11pt,
  fill: ink,
  lang: "zh",
  region: "cn",
  cjk-latin-spacing: auto,
)
#set par(
  leading: 0.88em,            // 约 1.72 倍行高，中文长文阅读最舒朗节奏
  spacing: 0.88em,
  justify: true,
  linebreaks: "optimized",    // Knuth-Plass 全局最优断行
  first-line-indent: (amount: 2em, all: true),
)
#set figure(supplement: none, numbering: none)

// 行内精微排印元件
#let kw(body)  = text(font: f-song, weight: "bold", fill: ink)[#body]
#let ui(body)  = text(font: f-hei, size: 10.2pt, fill: ink)[「#body」]
#let code(body) = text(font: f-mono, size: 9.2pt, fill: brand)[#body]
#let key(body) = box(
  fill: rgb("#FAFBFD"),
  stroke: 0.45pt + rgb("#B0BAC5"),
  inset: (x: 3.5pt, y: 1pt),
  outset: (y: 0.6pt),
  radius: 1.2pt,
)[#text(font: f-mono, size: 8.6pt, fill: ink)[#body]]

// 中文书籍编者提示（采用正统仿宋与左竖细线，温润雅致，绝非网页广告盒）
#let tip(label: "说明", body) = block(
  breakable: false,
  width: 100%,
  above: 11pt,
  below: 12pt,
  fill: paper-sub,
  stroke: (left: 1.8pt + brand),
  inset: (left: 13pt, right: 13pt, top: 9pt, bottom: 9pt),
)[
  #set par(first-line-indent: 0pt, leading: 0.85em, spacing: 0.6em, justify: true)
  #text(font: f-hei, size: 9.8pt, weight: "semibold", fill: brand)[#label：]
  #text(font: f-fang, size: 10.6pt, fill: rgb("#262D35"))[#body]
]

// 操作步骤条目（无首行缩进，清晰序号左悬）
#let steps(..items) = block(width: 100%, above: 8pt, below: 10pt)[
  #set par(first-line-indent: 0pt, leading: 0.86em, justify: true)
  #for (idx, item) in items.pos().enumerate() [
    #if idx > 0 [ #v(6pt) ]
    #grid(
      columns: (20pt, 1fr),
      column-gutter: 6pt,
      align: top,
      text(font: f-hei, size: 9.8pt, weight: "semibold", fill: brand)[#str(idx + 1).],
      item,
    )
  ]
]

// GB/T 7713 标准中文三线表（表上居中黑体表题，零竖线，零斑马纹，单元格不截断）
#let booktable(caption, cols, headers, rows, breakable: true) = {
  block(breakable: false, sticky: true, width: 100%, above: 10pt, below: 4pt)[
    #set par(first-line-indent: 0pt, justify: false)
    #align(center)[#text(font: f-hei, size: 10.4pt, weight: "semibold", fill: ink)[#caption]]
  ]
  block(breakable: breakable, width: 100%, above: 0pt, below: 11pt)[
    #set par(first-line-indent: 0pt, leading: 0.8em, justify: false)
    #show table.cell: set block(breakable: false)
    #table(
      columns: cols,
      inset: (x: 6pt, y: 6pt),
      stroke: none,
      table.hline(stroke: 1.2pt + ink),
      table.header(
        repeat: true,
        ..headers.map(h => text(font: f-hei, size: 9.8pt, weight: "semibold", fill: ink)[#h])
      ),
      table.hline(stroke: 0.55pt + ink),
      ..rows.enumerate().map(((ri, r)) => {
        let cells = r.enumerate().map(((ci, c)) => {
          if ci == 0 {
            text(font: f-hei, size: 9.6pt, weight: "medium", fill: ink)[#c]
          } else {
            text(font: f-song, size: 9.8pt, fill: ink)[#c]
          }
        })
        if ri > 0 { (table.hline(stroke: 0.25pt + rgb("#E2E8F0")), ..cells) } else { cells }
      }).flatten(),
      table.hline(stroke: 1.2pt + ink),
    )
  ]
}

// 出版级插图与居中黑体图题
#let bookfig(body, caption) = block(breakable: false, width: 100%, above: 12pt, below: 18pt)[
  #figure(
    body,
    caption: [#v(5pt)#text(font: f-hei, size: 9.8pt, weight: "semibold", fill: ink)[#caption]],
  )
]

// ==================== 第 1 页：素雅精装中文书封（零英文装饰，正统方正大标宋） ====================
#page(
  paper: "a4",
  margin: 0mm,
  header: none,
  footer: none,
)[
  // 顶部极克制出版眉线与素面纸白，体现中国高端出版物的沉静气质
  #pad(x: 28mm, top: 26mm, bottom: 26mm)[
    #line(length: 100%, stroke: 1.6pt + brand)
    #v(5pt)
    #grid(
      columns: (1fr, auto),
      text(font: f-hei, size: 9.5pt, tracking: 1.5pt, fill: brand)[轻量化桌面数据分析工具],
      text(font: f-song, size: 9.5pt, fill: ink-sub)[第四版 · v4.6.0],
    )

    #v(36mm)

    // 左侧黛蓝竖线衬托书名主体，构成经典现代精装书版视觉锚点
    #grid(
      columns: (3.2pt, 1fr),
      column-gutter: 16pt,
      block(width: 3.2pt, height: 52mm, fill: brand),
      [
        #set par(first-line-indent: 0pt, leading: 0.9em, justify: false)
        #v(2pt)
        #text(font: f-display, size: 38pt, fill: ink)[Aurry]
        #v(8pt)
        #text(font: f-display, size: 28pt, fill: ink)[桌面数据分析软件]
        #v(14pt)
        #text(font: f-hei, size: 17pt, tracking: 4pt, fill: brand)[产品操作手册]
      ]
    )

    #v(20mm)

    #box(width: 88%)[
      #set par(first-line-indent: 0pt, leading: 1.05em, justify: true)
      #text(font: f-fang, size: 12pt, fill: ink-sub)[
        面向审计、财务与业务数据分析人员的完整使用指南。全书围绕多格式容错导表、千万行大表交互核查、SQL 修改前逐行对比、防损脱敏导出及五层本地安全防护展开，内容简明扎实，便于现场查阅与直接上手。
      ]
    ]

    #v(1fr)

    // 底部书衣出版信息栏（经典对称三线架构）
    #line(length: 100%, stroke: 0.8pt + ink)
    #v(10pt)
    #grid(
      columns: (1fr, 1fr, 1fr),
      column-gutter: 16pt,
      [
        #set par(first-line-indent: 0pt, leading: 0.85em)
        #text(font: f-hei, size: 8.6pt, fill: ochre)[运行环境]\
        #text(font: f-song, size: 10.2pt, fill: ink)[macOS · Windows · Linux]
      ],
      [
        #set par(first-line-indent: 0pt, leading: 0.85em)
        #text(font: f-hei, size: 8.6pt, fill: ochre)[分发形态]\
        #text(font: f-song, size: 10.2pt, fill: ink)[单文件免安装（约 24.4 MB）]
      ],
      [
        #set par(first-line-indent: 0pt, leading: 0.85em)
        #text(font: f-hei, size: 8.6pt, fill: ochre)[开源许可与年份]\
        #text(font: f-song, size: 10.2pt, fill: ink)[Apache-2.0 · 2026 年]
      ],
    )
    #v(10pt)
    #line(length: 100%, stroke: 1.4pt + ink)
  ]
]

// ==================== 前言与版本说明页（罗马页码 I） ====================
#counter(page).update(1)
#page(
  paper: "a4",
  margin: (top: 30mm, bottom: 28mm, left: 28mm, right: 24mm),
  header: none,
  footer: context align(center)[
    #text(font: f-song, size: 9.8pt, fill: ink-sub)[#counter(page).display("I")]
  ],
)[
  #v(8mm)
  #set par(first-line-indent: 0pt)
  #text(font: f-hei, size: 16pt, weight: "semibold", fill: ink)[编者说明与阅读指引]
  #v(6pt)
  #line(length: 100%, stroke: 1pt + brand)
  #v(12pt)

  #set par(first-line-indent: (amount: 2em, all: true), leading: 0.92em, spacing: 0.92em, justify: true)

  在基层审计、财务对账与政企日常统计工作中，分析人员面对的往往不是规范的线上数据库，而是分散在数十个单位的电子表格、导出文本与加密压缩包。数据导不进、大表打不开、改数怕出错、涉密不敢用智能工具，是现场工作中最常碰到的四类实际困难。Aurry 正是围绕这四个场景研发的单文件桌面数据分析软件，免安装、免运维，拷贝至普通办公电脑即可投入使用。

  本手册对应 Aurry v4.6.0 正式版本，力求用平实准确的语言讲清软件的每一项核心能力与操作路径，供一线业务人员、审计人员及技术支持人员按需查阅。全书共分六章，读者可依实际需要直达对应章节：

  #v(4pt)
  #booktable(
    "表 0-1  全书章节结构与查阅指引",
    (16%, 30%, 54%),
    ("章节", "主题内容", "适用场景与阅读建议"),
    (
      ("第一章", "认识 Aurry 与工作台布局", "初次接触软件，了解总体结构、六大界面与三种数据库模式"),
      ("第二章", "多格式容错导入与加密表", "需要批量收表、解决中文乱码、合并同类台账或解锁加密表格"),
      ("第三章", "千万行大表核查与 SQL", "日常筛选查疑、固定左侧列对照、查看列分布图或执行 SQL 修改"),
      ("第四章", "防损导出与敏感列打码", "向外报送材料、批量导出多表、按单位拆表或对敏感列脱敏打码"),
      ("第五章", "智能协同与五层安全防护", "使用自然语言问答、配置离线或公网脱敏，或固化本地离线脚本"),
      ("第六章", "系统配置、快捷键与排查", "配置大模型接口、维护业务口径、速查快捷键或处理常见使用问题"),
    ),
    breakable: false,
  )

  #v(1fr)
  #block(width: 100%, stroke: (top: 0.6pt + rule-l), inset: (top: 10pt))[
    #set par(first-line-indent: 0pt, leading: 0.8em, justify: false)
    #text(font: f-hei, size: 9.2pt, fill: ink)[文档版本记录]\
    #v(4pt)
    #text(font: f-fang, size: 9.8pt, fill: ink-sub)[
      产品名称：Aurry 桌面数据分析软件　　适用版本：v4.6.0　　开源协议：Apache License 2.0\
      支持平台：macOS（Apple Silicon / Intel）、Windows 10/11、Linux（含国产信创环境源码编译）\
      体量说明：单文件可执行程序实测约 63.1 MB，标准 ZIP 压缩分发包约 24.4 MB，零外部运行时依赖。
    ]
  ]
]

// ==================== 目录页（罗马页码 II） ====================
#page(
  paper: "a4",
  margin: (top: 30mm, bottom: 28mm, left: 28mm, right: 24mm),
  header: none,
  footer: context align(center)[
    #text(font: f-song, size: 9.8pt, fill: ink-sub)[#counter(page).display("I")]
  ],
)[
  #v(4mm)
  #set par(first-line-indent: 0pt)
  #text(font: f-hei, size: 18pt, weight: "semibold", tracking: 6pt, fill: ink)[目　录]
  #v(7pt)
  #line(length: 100%, stroke: 1.2pt + brand)
  #v(12pt)

  #show outline.entry.where(level: 1): it => {
    v(10pt, weak: true)
    link(it.element.location(), grid(
      columns: (1fr, auto),
      gutter: 8pt,
      text(font: f-hei, size: 11pt, weight: "semibold", fill: ink)[#it.body()],
      text(font: f-hei, size: 10.6pt, weight: "semibold", fill: brand)[#it.page()],
    ))
  }
  #show outline.entry.where(level: 2): it => {
    v(4.5pt, weak: true)
    pad(left: 18pt)[
      #link(it.element.location(), grid(
        columns: (auto, 1fr, auto),
        gutter: 6pt,
        text(font: f-song, size: 10.2pt, fill: rgb("#2D3748"))[#it.body()],
        box(width: 1fr, repeat[#text(fill: rgb("#CBD5E1"), size: 9pt)[ .]]),
        text(font: f-song, size: 10pt, fill: ink-sub)[#it.page()],
      ))
    ]
  }
  #outline(title: none, depth: 2)
]

// ==================== 正文页面规范（遵循 CLREQ：内侧订口略宽、镜像奇偶页眉、章首页隐去页眉） ====================
#counter(page).update(1)
#set page(
  paper: "a4",
  margin: (top: 28mm, bottom: 26mm, inside: 28mm, outside: 23mm),
  header-ascent: 28%,
  footer-descent: 32%,
  header: context {
    let pg = here().page()
    let is-ch-start = query(heading.where(level: 1)).any(h => h.location().page() == pg)
    if not is-ch-start {
      let prev = query(heading.where(level: 1).before(here()))
      let ch-title = if prev.len() > 0 { prev.last().body } else { [] }
      set text(font: f-fang, size: 9pt, fill: ink-sub)
      if calc.even(counter(page).get().first()) {
        align(left)[Aurry 桌面数据分析软件 · 产品操作手册]
      } else {
        align(right)[#ch-title]
      }
      v(-6pt)
      line(length: 100%, stroke: 0.45pt + rule-l)
    }
  },
  footer: context {
    align(center)[
      #text(font: f-song, size: 10pt, fill: ink-sub)[— #counter(page).display("1") —]
    ]
  },
)

// ==================== 正统中文图书下沉式章首页（避免重复显示“第一章”） ====================
#let chapter-open(num-cn, title, lead) = {
  pagebreak(weak: true)
  place(hide(heading(level: 1, outlined: true)[第#num-cn 章　#title]))
  block(breakable: false, sticky: true, width: 100%, above: 16mm, below: 14pt)[
    #set par(first-line-indent: 0pt, justify: false)
    #text(font: f-hei, size: 10.5pt, tracking: 4pt, fill: ochre)[第 #num-cn 章]
    #v(6pt)
    #text(font: f-hei, size: 20pt, weight: "semibold", fill: ink)[#title]
    #v(9pt)
    #line(length: 100%, stroke: 1.2pt + brand)
    #v(8pt)
    #text(font: f-fang, size: 10.8pt, fill: ink-sub)[#lead]
  ]
}

// 隐藏默认 H1 样式中重复的章号字样，定制为端庄黑体大标题
#show heading.where(level: 1): it => {
  set par(first-line-indent: 0pt, justify: false)
  let raw-text = it.body
  text(font: f-hei, size: 19pt, weight: "semibold", fill: ink)[#raw-text]
}
#show heading.where(level: 2): it => {
  block(breakable: false, sticky: true, width: 100%, above: 16pt, below: 7pt)[
    #set par(first-line-indent: 0pt, justify: false)
    #text(font: f-hei, size: 13pt, weight: "semibold", fill: brand)[#it.body]
  ]
}
#show heading.where(level: 3): it => {
  block(breakable: false, sticky: true, width: 100%, above: 11pt, below: 5pt)[
    #set par(first-line-indent: 0pt, justify: false)
    #text(font: f-kai, size: 11.6pt, weight: "bold", fill: ink)[#it.body]
  ]
}

// ==============================================================================
// 第一章
// ==============================================================================
#chapter-open(
  "一",
  "产品概览与工作台布局",
  "本章介绍 Aurry 的设计初衷、四层总体结构、主要工作界面与三种数据库运行模式，帮助读者在五分钟内建立清晰的整体认知。",
)

== 1.1 设计初衷与核心能力

日常财务核对与基层审计面对的往往不是规范的线上数据库，而是分散在数十个单位的 Excel 表格、金山 WPS 文件、系统导出文本以及加密压缩包。传统电子表格超过百万行便难以打开，导入多源台账又常因编码乱码、合并大标题或个别加密表而中断；若希望借助大模型辅助分析，敏感台账的保密要求又使人顾虑重重。

Aurry 将列式分析引擎、多格式容错导入、大表交互视图与五层本地脱敏机制编译为单一桌面可执行文件，压缩分发包约 24.4 MB，无需搭建服务器，也不依赖 Python、Node.js 或独立数据库服务。拷贝至普通 8 GB 内存办公电脑即可直接运行，重点解决四项现场难题：第一，按当前屏幕可见范围动态读取数据，支持千万行级、上百列明细表流畅翻阅与筛选；第二，拖入单个文件或整个文件夹即可批量容错入库，个别文件损坏或加密不中断整批任务；第三，导入与导出均自动锁定身份证号、银行卡号及前导零编号为文本，杜绝科学计数法失真与公式误触发；第四，提供完全离线、内网直连与公网发前自动脱敏三种模式，确保敏感数据不出本机，同时可将核验准确的清洗步骤存为本地命令离线复跑。

== 1.2 软件总体结构

Aurry 自底向上分为本地存储层、数据处理层、安全与辅助层、界面操作层四个层次（见图 1-1）。软件在内部实行读写分离机制：表格浏览筛选、文件导出与后台分析各自占用独立只读通道，建表、导入与数据修改按序串行执行。导出百万行大表或执行复杂查询期间，界面仍可流畅浏览其他数据表，耗时较长的任务随时可以中止。

#bookfig(fig-arch(), "图 1-1  Aurry 轻量化数据分析软件四层总体结构")

== 1.3 主要工作界面与切换路径

软件将高频作业划分为六个彼此贯通的界面。启动后默认位于首页或数据表视图，其余二级界面（导入预览、批量导出、全屏对话、设置中心）均支持按 #key[ESC] 键或点击左上角返回按钮原路返回，不丢失当前工作上下文（见表 1-1）。

#booktable(
  "表 1-1  Aurry 六大工作界面与进入方式",
  (18%, 27%, 37%, 18%),
  ("工作界面", "进入方式", "主要用途", "返回方式"),
  (
    ("工作台首页", "启动默认空库，或切换库尚未选表时", "拖入文件导入、载入内置示例表、打开已有本地库", "点击左侧任意表"),
    ("数据表视图", "点击左侧任意表，或导入完成后自动进入", "浏览大表、固定左侧列、筛选排序、列分布图与 SQL 查询", "左侧切表或用顶栏"),
    ("导入预览区", "拖入文件或目录、点「导入」或输 /paste", "核对表清单、微调表头行号、解锁加密表、配置合并入库", "点「取消」或按 ESC"),
    ("批量导出区", "侧边栏底部「导出」或表顶栏导出菜单", "批量勾选多张表、预览打码效果、导出多工作表或分文件", "点「返回」或按 ESC"),
    ("全屏对话区", "按 ⌘J / Ctrl+J 或点底部栏展开按钮", "多会话提问、查阅查询步骤与图表、审核临时表、固化脚本", "点返回或按 ESC"),
    ("设置安全中心", "按 ⌘, / Ctrl+, 或点右上角设置图标", "调整外观字号、配置离线或脱敏模式、管理敏感列与模型", "点返回或按 ESC"),
  ),
  breakable: false,
)

== 1.4 三种数据库模式与左侧目录

双击软件即以空白的 #kw[临时内存库] 启动，不自动恢复上次打开的敏感数据库，兼顾启动速度与现场隐私。初次熟悉界面时，可在首页点击体验示例，或在底部输入框输入 #code[/demo]，即刻生成 3 张中文业务示例表用于演练。点击左上角数据库名称，可在三种工作模式间灵活切换（见表 1-2）。

#booktable(
  "表 1-2  三种数据库工作模式对比",
  (20%, 28%, 28%, 24%),
  ("工作模式", "适用场景", "保存方式", "关闭保护"),
  (
    ("临时内存库", "临时查数、阅后即清，不在磁盘留存副本", "仅驻留内存；需留存时点顶栏「存盘」转为 .duckdb 文件", "库内有表时关闭窗口自动弹窗提醒保存"),
    ("本地单文件库", "跨日连续核查与长期归档的项目", "数据存于单一 .duckdb 文件，导入、修改与退出自动收敛保存", "正常退出即完整保留数据与对话历史"),
    ("外挂参考库", "将往年库或公共基础库挂入联合比对", "保持原库独立，支持只读与可写切换，重开主库自动恢复挂载", "与主库解耦，用毕可随时卸载"),
  ),
  breakable: false,
)

#tip(label: "使用提示")[
  将临时内存库转存为本地单文件库时，已调整的敏感列标注、外挂库清单与当前对话历史会一并保留。为防止误改公共基础数据，图形界面默认禁止对外挂参考库执行删除、重命名或原地修改。
]

界面左侧的库表目录按分区折叠展示全部数据表，按 #key[⌘\\]（Windows / Linux 为 #key[Ctrl+\\]）可随时展开或收起，拖动右侧分隔线可自由调宽。顶部搜索框支持同时按表名、列名、中文全拼及拼音首字母过滤；点击表名前的箭头即可原位展开全部字段与密级标记，单击任意列名右侧数据表即刻滚动定位并高亮。删除物理表后不会立即抹除，而是移入本次会话的临时回收站，点击 #ui[还原表] 即可按顺序找回，软件关闭后回收站自动清空。

// ==============================================================================
// 第二章
// ==============================================================================
#chapter-open(
  "二",
  "多格式容错导入与加密表处理",
  "本章说明软件兼容的 16 种文件格式、整文件夹批量导入流程、表头探测与长数字防变形机制，以及加密电子表格的批量解锁方式。",
)

== 2.1 支持的数据格式与容错边界

将单个文件、多份表格或整个文件夹直接拖入软件窗口（或点击侧边栏底部 #ui[导入]），即可进入导入预览区。针对基层数据来源杂乱的特点，软件确立“个别异常单独提示、有效数据优先入库”的容错策略，各类格式的支持范围与边界见表 2-1。

#booktable(
  "表 2-1  支持导入的文件格式与处理特性",
  (18%, 27%, 55%),
  ("文件类别", "支持扩展名", "处理特性与边界说明"),
  (
    ("电子表格", ".xlsx .xlsm .xls .xlsb .ods .et .ett", "兼容常见 Excel 与 WPS 表格，并可自动解析伪装为 .xls 或 .et 的网页导出表；遇极早期金山私有二进制 .et 时明确提示在 WPS 中另存为 .xlsx 后导入"),
    ("分隔文本", ".csv .tsv .txt", "自动识别中文编码（解决常见 GBK / UTF-8 乱码）与分隔符，大体积文件采用流式直读，保持低内存占用"),
    ("列式与结构化", ".parquet .json .jsonl .ndjson", "原生高速读取，支持存为物理表，也支持以外部视图免复制直连"),
    ("压缩包", ".zip", "自动兼容解码 Windows 压缩包中的中文文件名并提取内部表格与文本；暂不支持加密 ZIP，加密压缩包需先在系统解压后拖入"),
    ("整文件夹", "任意本地目录", "自动扫描当前目录及下一级子目录，忽略隐藏文件与临时锁文件；个别损坏文件仅记录提示，不中断整批导入"),
    ("剪贴板文本", "复制的表格数据", "从网页或表格复制内容后，在底部输入框执行 /paste 即可直接解析建表"),
  ),
)

== 2.2 智能表头探测与长数字防变形

基层单位报送的报表前几行常为居中合并的大标题、制表单位或统计期间。导入时软件自动扫描前部数据行，跳过标题横幅并定位真实字段表头；若少数复杂报表需调整，可在导入预览区直接手工修改表头行号并实时刷新预览。

对于身份证号、银行卡号、统一社会信用代码以及带前导零的编号，常规表格软件极易将其误转为科学计数法或丢弃开头零值，导致后续关联核对失败。Aurry 在识别列类型时，凡列名包含“身份证、证件号、卡号、银行卡、账号、手机、电话、邮编、信用代码、税号、单号、工号”等编号特征，或内容属于 11 位以上长数字、前导零编号、18 位居民身份证格式，均强制锁定为文本类型保存；同时自动识别如 #code[2025年03月15日]、#code[2025/03/15] 等常见中文与斜杠日期写法。

== 2.3 导入预览配置与多表按列名合并

文件拖入后不会盲目写入正式库，而是先呈现在导入预览区供人工复核。确认样本无误后，按需调整以下四项配置即可一键入库：

#steps(
  [#kw[表名与分区归类]：可修改入库后的目标表名，也可按单位、年度或业务条线划分不同分区（Schema），输入新分区名后提交时自动创建。],
  [#kw[重名处理策略]：当库内已存在同名表时，可在「自动重命名（默认，追加 _2、_3）」「覆盖原表」与「按列名追加」三种方式中任选其一。],
  [#kw[物理表与外部视图]：日常台账建议存为独立物理表以脱离源文件；面对超大体积的 CSV 或 Parquet 明细，可选用「外部视图直连」，数秒挂载且不占用双份磁盘空间（源文件移动或删除后视图将失效）。],
  [#kw[多表按列名自动合并]：勾选两张及以上结构相近的工作表并开启 #ui[合并导入]，即便各表列顺序存在差异，软件亦会按列名自动对齐汇总为一张总表，并可勾选自动追加 #ui[来源表] 溯源列，便于查出疑点后直接定位原始报送单位。],
)

== 2.4 加密电子表格解锁

整批拖入文件时，若其中夹杂带打开密码的 #code[.xlsx]、#code[.xls] 或 #code[.et] 文件，软件不会报错打断导入，而是先把未加密表格解析完毕，将加密文件集中归入预览区的 #ui[待解锁文件] 清单，全程在内存中完成解密。

单表解锁只需输入密码点击确认；勾选记住密码后，后续再遇到同密码文件会自动解锁。面对数十份密码各异的台账时，可将全部候选密码（按换行、逗号、分号或空格分隔）一次性粘贴至批量解锁框，软件会自动逐一交叉配对尝试，并仅将验证有效的密码留存至本机密码列表。

// ==============================================================================
// 第三章
// ==============================================================================
#chapter-open(
  "三",
  "千万行大表核查、筛选与 SQL 分析",
  "本章介绍数据表界面的高频交互查疑方式，涵盖按需加载浏览、固定左侧列、列条件筛选、中文拼音排序、单列分布统计以及 SQL 修改前逐行对比。",
)

== 3.1 大表浏览、复制与固定左侧列

数据表视图仅加载当前屏幕可见的行与列，数百万至上千万行、上百列宽表均可顺畅翻阅。拖动表头右缘可自由调宽列宽，双击右缘即刻恢复自适应默认宽度；单击左侧行号高亮整行，单击表头高亮整列，便于横向核对长表不看串行。双击任意单元格可快速复制该格文本；按住 #key[Shift] 单击可选中矩形区域，按 #key[⌘C] / #key[Ctrl+C] 复制后可直接粘贴至 Excel 并保持行列整齐。

查看字段较多的预算明细或综合台账时，可将姓名、单位、证件号等关键列固定于表格左侧，横向滚动其余字段时保持常驻。每张表的固定列设置各自独立记忆，支持同时固定多列：点击表头右侧的 #kw[图钉图标]（或在表头、单元格右键菜单中选择）即可固定或取消固定；存在固定列时，底部状态栏会显示固定列数提示，点击即可一键解除当前表全部固定。

== 3.2 列条件筛选语法

点击表头右侧的 #kw[漏斗图标] 唤起列筛选输入框，键入条件按回车即刻生效；同时对多列设定条件时，自动按“且”关系叠加过滤。日常核查最常用的条件写法汇总见表 3-1。

#booktable(
  "表 3-1  数据表列筛选常用表达式速查表",
  (18%, 29%, 22%, 31%),
  ("筛选意图", "输入示例", "生效语义", "日常核查用途"),
  (
    ("查空值 / 非空", "null、为空 / !null、非空", "按是否为空过滤", "定位缺失身份证号或空摘要记录"),
    ("金额与日期区间", "1万..5万、2025-01-01..2025-12-31", "闭区间范围筛选", "支持中文「万」「亿」，写反自动纠正"),
    ("大小比较", ">=1000、>2.5万、<=500", "按数值或日期比较", "快速定位超标准或大额记录"),
    ("精确等于 / 不等", "=某单位、!=异常", "精确匹配或排除", "!= 自动包含空值行，避免漏查空记录"),
    ("前后缀与排除", "^某县、$有限公司、!测试", "按开头结尾或不含", "按地区、单位性质归类或剔除测试项"),
    ("直接输入值", "金额列输 5000；文本列输 补贴", "数字精确 / 文字包含", "最快捷写法，多列筛选自动叠加"),
  ),
)

#tip(label: "边界说明")[
  单列筛选框目前不支持用英文逗号分隔多个值；若需构造复杂的“或”条件、多值集合匹配或跨表关联查询，请按 #key[⌘E] / #key[Ctrl+E] 打开 SQL 编辑区，或直接在底部问答栏用自然语言描述筛选需求。
]

== 3.3 中文拼音排序、全表搜索与列分布统计

单击表头排序箭头可依次切换升序、降序与取消排序，空值统一排至末尾。针对含汉字的文本列，软件自动启用中文拼音序排列，彻底告别生硬的编码乱序；按住 #key[Shift] 单击其他列的排序箭头可叠加多列排序（例如先按部门拼音升序，再按实发金额降序）。

按 #key[⌘F] / #key[Ctrl+F] 可唤起悬浮搜索框，并在两种模式间切换：#kw[筛选行] 模式用于在后台边扫描边呈现全表命中记录，首行命中即刻显示，过程中可随时点击停止或按 #key[ESC] 保留已查到的数据；#kw[定位列] 模式专为上百列宽表设计，输入列名、拼音首字母或列号（如 #code[18]），点击即可直接跳转至目标列。

#kw[双击任意表头]，右侧会展开该列的分布统计抽屉。顶部展示总行数、非空率与去重数，并支持直接调整该列敏感级别；数值列自动呈现分布直方图及最小值、中位数、均值、最大值、总和五项核心指标，#kw[单击直方图任意柱条即可直接按该区间筛选原表]；日期列支持按年、季、月、周、日实时切换趋势图；分类文本列展示高频类别占比，点击分类同样可一键筛选。

== 3.4 SQL 编辑区与修改前逐行对比

按 #key[⌘E] / #key[Ctrl+E] 或点击顶栏 #ui[SQL] 按钮展开内置 DuckDB SQL 编辑区。编辑器提供表名、列名与常用函数提示、一键排版格式化以及行注释切换（#key[⌘/] / #key[Ctrl+/]）；按 #key[⌘↵] / #key[Ctrl+Enter] 执行全部语句，若鼠标选中了部分文本，则仅执行所选片段。

当对物理表执行单条 #code[UPDATE] 或 #code[DELETE] 修改数据时，为避免条件遗漏误损原表，系统不会直接写入，而是先在临时副本试运行，弹出 #kw[修改前逐行对比视图]，以红绿两色直观展示受影响总行数及变更前后明细。核对无误后可选择 #ui[确认生效]（生效后仍支持会话内撤回）、#ui[另存为新表]（原表分毫无损）或 #ui[取消]。

#tip(label: "大表保护说明")[
  超过 25 万行的物理表执行单表更新或删除时，为防止全表克隆占用过高内存，系统会跳过影子预览直接执行。修改超大表前，建议先用 #code[SELECT] 验证筛选条件或直接另存为新表。
]

// ==============================================================================
// 第四章
// ==============================================================================
#chapter-open(
  "四",
  "防损多格式导出与敏感列打码",
  "本章介绍四种导出格式的防变形机制、单表与批量拆分导出流程，以及对外移交材料时的敏感列一键打码规则。",
)

== 4.1 导出格式与防损保障

所有导出任务均在独立的后台只读通道执行，导出大表期间不影响继续翻看其他数据表，并可在顶栏任务条随时中止。四种导出格式的特性与防损处理见表 4-1。

#booktable(
  "表 4-1  四种导出格式与防变形处理",
  (18%, 28%, 54%),
  ("导出格式", "典型用途", "防变形与兼容保障"),
  (
    ("Excel (.xlsx)", "汇报材料、取证底稿、跨部门移交", "自动加粗表头、冻结首行、开启筛选并适配中文列宽；11 位以上长数字、前导零编号及以 = 开头的文本全部强制按文本写出，杜绝科学计数法失真与公式误触发"),
    ("CSV (.csv)", "跨软件交换或大表快速输出", "默认附带中文兼容编码头，Windows 环境用 Excel 直接双击打开无中文乱码"),
    ("Parquet (.parquet)", "超大明细表长期归档", "压缩比高且完整保留数据类型，适合后续二次高速读取"),
    ("JSON (.json)", "对接其他业务程序与接口", "输出标准结构化数组"),
  ),
  breakable: false,
)

== 4.2 四种导出工作流与作业路径

结合基层审计从批量收表、交互核查到规范取证的完整过程（见图 4-1），软件提供四种导出路径：第一，#kw[当前表快速导出]，点击表顶栏 #ui[导出] 选择格式，若当前表处于筛选状态，菜单顶部可自由切换仅导当前筛选结果还是导出整张原表；第二，#kw[多表批量导出]，点击侧边栏底部 #ui[导出] 进入批量导出区，左侧勾选多张表，右侧实时预览导出内容及脱敏效果，支持合并为单个多工作表 Excel，或按表分文件输出至指定目录，完成后点击返回即可回到原表；第三，#kw[按列值自动拆分导出]，在底部问答栏提出按「预算单位」「区县」等字段拆表，系统自动分组生成多工作表或每组独立文件；第四，#kw[脱敏审计日志导出]，在安全设置页将历史外发与拦截记录连同防篡改核验结论一并导出留档。

#bookfig(fig-workflow(), "图 4-1  基层审计数据分析典型作业流程")

== 4.3 导出敏感列一键打码规则

对外提交核对底稿或汇报附件前，可在单表导出菜单或批量导出区勾选 #ui[涉密列柔化脱敏]。开启后，全表所有标为「涉密」的列在写出文件时均按表 4-2 规则作不可逆打码处理，并在右侧预览区所见即所导。

#booktable(
  "表 4-2  导出敏感列不可逆打码规则",
  (24%, 30%, 46%),
  ("原始值长度", "打码规则", "脱敏示例"),
  (
    ("1 个字符", "替换为圆点 ·", "王 → ·"),
    ("2 至 4 个字符", "保留首字，其余以 · 掩蔽", "王建国 → 王··、李明 → 李·"),
    ("5 个字符及以上", "保留前 4 字符加 ··", "33010619900101341X → 3301··、13812345678 → 1381··"),
  ),
  breakable: false,
)

// ==============================================================================
// 第五章
// ==============================================================================
#chapter-open(
  "五",
  "智能协同、本地脚本与五层安全防护",
  "本章介绍底部问答栏与全屏对话的协作方式、如何将成熟核对逻辑固化为离线常用命令，以及保障敏感数据不出本机的五层本地脱敏机制。",
)

== 5.1 底部问答栏与全屏对话协作

按 #key[⌘K] / #key[Ctrl+K] 可随时聚焦底部问答与命令输入栏。分析人员既可以用自然语言直接提出核查需求，也可以输入 #code[\@] 按拼音快速引用具体表名或列名（按住 #key[Option/Alt] 单击表头亦可直接将 #code[\@列名] 填入输入框）。同时，底部栏内置了不联网、不消耗额度的本地快捷命令，包括 #code[/import]（选择文件）、#code[/paste]（剪贴板建表）、#code[/demo]（载入示例）、#code[/dark] 与 #code[/light]（切换主题）、直接运行标准 SQL 以及输入 #code[/脚本名] 复跑已保存的本地脚本。后台任务运行期间，发送按钮会切换为醒目停止按钮，点击或直接按 #key[ESC] 即可立刻中止当前操作。

需要开展多步深入分析时，按 #key[⌘J] / #key[Ctrl+J] 可进入全屏对话区。顶栏支持创建与切换多条持久化历史会话，切换会话不会中断原会话正在执行的分析；右侧信息面板分为三栏，清晰呈现 #kw[当前上下文]（当前库表与生效业务口径）、#kw[过程与产物]（每步执行的语句、结果表与统计图，支持一键全屏打开核对）以及 #kw[脱敏对照]（公网模式下外发前后的逐条比对）。

== 5.2 人工把关与本地脚本离线复用

为确保辅助分析结果严谨可靠，软件建立了两道人工把关机制：遇到业务口径存在歧义时，主动弹出选项请人工确认；涉及删表、改表结构或批量写入时，必须经人工点击批准方可生效。开启严格审阅策略后，辅助分析产出的新表会先落入隔离的临时结果区，不污染正式表，待审计人员抽检核对无误后再点击转正入库。

针对每月、每季重复开展的同结构台账核对，软件内置零外部依赖的本地脚本环境（运行于隔离内存，无硬盘读写与对外联网权限）。当某套清洗、对账或查疑逻辑在对话中验证准确后，点击结果卡片上的 #ui[存为本地脚本] 并命名为 #code[/命令]（例如 #code[/补贴月报核查]）。后续拿到同结构新台账时，#kw[无需联网、不消耗大模型额度]，输入该命令即可在本机按既定口径确定性复跑并输出疑点表。

== 5.3 五层本地脱敏与网络隔离

软件将网络管控与本地脱敏内建于底层通道，构建五层防护体系（见图 5-1）。在 #ui[设置 → 涉密护栏] 中，用户可按当前办公网络环境在三种网络模式间自由切换（见表 5-1），并在公网脱敏模式下按密级选用「标准脱敏」「严格审计（默认）」或「模拟样表模式」。

#bookfig(fig-security(), "图 5-1  Aurry 五层本地脱敏与数据安全防护机制")

#booktable(
  "表 5-1  三种网络模式与适用环境",
  (22%, 30%, 48%),
  ("网络模式", "适用办公环境", "防护行为说明"),
  (
    ("公网脱敏模式（默认）", "办公网调用公网大模型接口", "全面开启五层本地脱敏：敏感原值发前自动替换为假值，返回后本地自动还原，严禁明文外发"),
    ("内网直连模式", "本机 Ollama 或单位内网私有模型", "仅放行白名单内的内网网段并核验解析地址，防止配置疏漏误连公网"),
    ("完全离线模式", "断网终端或涉密专网", "彻底阻断一切对外网络请求；导入、大表核查、SQL、脱敏导出与离线脚本全部照常使用"),
  ),
  breakable: false,
)

导入新数据后，软件会自动扫描识别身份证号、统一社会信用代码、手机号、银行卡号、邮箱与车牌等常见敏感列；用户可在设置中心的 #ui[敏感列扫描] 页按拼音查找并随时手工调整密级。安全设置页同时提供 #ui[本地脱敏测试]（零联网预览替换与还原效果）与 #ui[外发审计日志]（每笔外发与拦截均附防篡改校验码，支持逐条对比核验并导出合规报告）。公网脱敏使用的临时替换密钥仅驻留当前会话内存，关闭软件即彻底清零，永不写入磁盘。

// ==============================================================================
// 第六章
// ==============================================================================
#chapter-open(
  "六",
  "系统配置、快捷操作与常见问题",
  "本章汇总大模型接口接入、业务口径与界面偏好设置、全工作台快捷键速查表、本地文件存储路径以及日常高频问题排查方法。",
)

== 6.1 模型接口、业务口径与界面偏好

在 #ui[设置（⌘, / Ctrl+,）→ 智能助手] 中，软件内置了 DeepSeek、通义千问、智谱 GLM、Kimi、豆包、本地 Ollama、内网 vLLM、Claude、Gemini、OpenAI 以及自定义接口共 11 项常用预设，并支持添加多个自定义端点。填写地址与密钥后点击 #ui[实测]，系统即按当前网络模式检测连通性与响应速度；模型 API 密钥优先交由操作系统原生密钥管理器安全保管。

对于团队长期遵循的专有统计口径（如“退回状态的记录不计入有效补贴”），可录入 #ui[业务口径记忆]，分析时系统会自动参考，避免重复交代；单位内部项目代号或专有名称可加入 #ui[自定义敏感词]，公网提问时自动以代号替换。在 #ui[通用与视觉] 页面中，可随时切换浅色与深色主题，分别调整界面、对话与 SQL 编辑区字号，并支持开启减弱动态效果。

== 6.2 快捷键速查与 ESC 退出顺序

熟练掌握表 6-1 与表 6-2 所列的常用快捷键与鼠标组合操作，可大幅减少在宽表、SQL 编辑区与对话区之间来回点击的耗时。

#booktable(
  "表 6-1  全局与编辑常用快捷键",
  (30%, 19%, 25%, 26%),
  ("操作功能", "macOS", "Windows / Linux", "适用位置"),
  (
    ("聚焦底部问答与命令栏", "⌘K", "Ctrl+K", "全局"),
    ("进入 / 退出全屏对话", "⌘J", "Ctrl+J", "全局"),
    ("展开 / 收起左侧目录", "⌘\\", "Ctrl+\\", "数据表 / 首页"),
    ("打开 / 关闭设置中心", "⌘,", "Ctrl+,", "全局"),
    ("全表搜行 / 宽表定位列", "⌘F", "Ctrl+F", "数据表"),
    ("展开 / 收起 SQL 编辑区", "⌘E", "Ctrl+E", "数据表"),
    ("执行 SQL（或选中片段）", "⌘↵", "Ctrl+Enter", "SQL 编辑区"),
    ("切换 SQL 行注释", "⌘/", "Ctrl+/", "SQL 编辑区"),
    ("复制选中区域为 TSV", "⌘C", "Ctrl+C", "数据表"),
    ("退出软件（含防丢提示）", "⌘Q", "Ctrl+Q / Alt+F4", "全局"),
  ),
)

#booktable(
  "表 6-2  鼠标组合操作速查表",
  (24%, 31%, 45%),
  ("操作功能", "触发方式", "操作效果"),
  (
    ("多列叠加排序", "Shift + 单击表头排序箭头", "按先后顺序叠加或翻转多列排序"),
    ("框选矩形区域", "Shift + 单击单元格", "选中起止单元格之间的矩形区域"),
    ("快速引用列名", "Option/Alt + 单击表头", "将 @列名 直接插入底部输入框"),
    ("查看列分布统计", "双击表头", "右侧展开分布直方图与统计指标"),
    ("复制单格内容", "双击单元格", "直接复制当前单元格文本"),
    ("恢复默认列宽", "双击表头右缘边线", "重置该列宽为自适应默认值"),
  ),
  breakable: false,
)

#tip(label: "ESC 键分层响应顺序")[
  软件中的 #key[ESC] 键严格遵循“先止任务、再关浮窗、最后退回上级”的优先级：当后台分析、本地脚本或全表检索正在运行时，按 #key[ESC] 优先立即中止任务；无运行任务时，再逐层关闭搜索浮窗、下拉菜单、列统计抽屉、修改前对比页或导入导出等二级页面。
]

== 6.3 本地文件存储路径与常见问题

软件启动时会根据本机物理内存自动限制资源占用比例，确保普通 8 GB 内存办公电脑亦可平稳运行，排序产生的临时缓存写入系统临时目录并在退出时自动清除。各项本地数据的存放位置与日常常见问题排查分别见表 6-3 与表 6-4。

#booktable(
  "表 6-3  本地文件与数据存储路径",
  (19%, 29%, 25%, 27%),
  ("数据类别", "macOS 路径", "Windows 路径", "说明"),
  (
    ("配置与审计库", "~/Library/Application Support/\u{200b}com.aurry.v4/\u{200b}meta.sqlite", "%LOCALAPPDATA%\\\u{200b}com.aurry.v4\\\u{200b}meta.sqlite", "存偏好设置、密级标注、业务口径、离线脚本与脱敏日志"),
    ("模型 API 密钥", "系统钥匙串", "Windows 凭据管理器", "由操作系统原生托管（Linux 回退至本地配置库）"),
    ("本地数据库", "用户指定路径（.duckdb）", "用户指定路径（.duckdb）", "单文件存放，便于拷贝归档"),
    ("临时排序缓存", "系统临时目录", "系统临时目录", "用于大表排序缓冲，退出软件自动清理"),
  ),
  breakable: false,
)

#booktable(
  "表 6-4  日常常见问题与处理方式",
  (23%, 29%, 48%),
  ("常见现象", "原因说明", "处理方式"),
  (
    ("导入 .et 提示不支持", "文件属极早期金山私有旧格式", "在 WPS 表格中打开并「另存为 .xlsx」，再拖入软件即可"),
    ("拖入加密 .zip 未见表", "暂不支持直接解压带密码 ZIP", "先在系统解压该压缩包，再将解压目录拖入（内含加密表格可自动解锁）"),
    ("深层子目录未扫描到", "为防误扫系统目录，默认扫描两层", "将目标子文件夹直接拖入软件窗口即可"),
    ("内网模型提示被拦截", "处于离线模式或网段未入白名单", "在「设置 → 涉密护栏」切至内网直连，添加网段后再点实测"),
    ("公网问答查询被拦截", "严格脱敏拦下可能反推原值的写法", "改用常规分组汇总提问；单位内网自有模型请切至内网直连"),
    ("导出 CSV 在 Excel 乱码", "Excel 未识别无编码头 UTF-8", "保持默认编码头导出，或直接导出为 .xlsx 格式"),
    ("大查询耗时过长想中止", "后台正在扫描或写出超大表", "点击顶栏任务进度条的停止按钮，或按 ESC 立即中止"),
    ("关窗弹出保存确认框", "当前为临时内存库且含未存盘表", "需留存点击「保存为本地库」；确认临时核查可直接退出"),
  ),
)

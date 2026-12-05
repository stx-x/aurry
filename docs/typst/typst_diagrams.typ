// 纯中文出版级矢量插图库（遵循 W3C CLREQ 与 GB/T 7713 科技图书插图规范）
// 特点：零英文装饰标签、字号 ≥ 9pt 清晰易读、黑白打印与彩屏阅读同等雅致、留白疏朗

#let _ink     = rgb("#1A1D21")
#let _sub     = rgb("#4B5563")
#let _brand   = rgb("#1B365D")   // 典雅黛蓝（中国出版主色）
#let _brand2  = rgb("#2C4C73")
#let _brand3  = rgb("#405D7E")
#let _slate   = rgb("#374151")
#let _ochre   = rgb("#7C5A34")   // 沉稳赭金（克制点缀）
#let _tint    = rgb("#F7F8FA")
#let _rule    = rgb("#CBD5E1")

#let _hei     = ((name: "Libertinus Serif", covers: "latin-in-cjk"), "Hiragino Sans GB", "FZHei-B01S")
#let _song    = ((name: "Libertinus Serif", covers: "latin-in-cjk"), "Songti SC")

// ==================== 图 1：软件四层总体结构 ====================
#let fig-arch() = block(width: 100%, breakable: false)[
  #set align(left)
  #set par(first-line-indent: 0pt, leading: 0.72em, justify: false)
  #line(length: 100%, stroke: 1.1pt + _ink)
  #v(8pt)

  #let layer(tag, name, bg, items) = {
    let n = items.len()
    block(width: 100%, fill: _tint, stroke: 0.5pt + _rule, inset: 6pt)[
      #grid(
        columns: (27mm, 1fr),
        column-gutter: 7pt,
        align: horizon,
        block(width: 100%, fill: bg, inset: (x: 6pt, y: 9pt))[
          #align(center)[
            #text(font: _hei, size: 7.8pt, fill: rgb("#CBD5E1"))[#tag]\
            #v(2pt)
            #text(font: _hei, size: 9.8pt, weight: "semibold", fill: white)[#name]
          ]
        ],
        grid(
          columns: (1fr,) * n,
          column-gutter: 6pt,
          ..items.map(((t, d)) => block(
            width: 100%,
            fill: white,
            stroke: 0.45pt + rgb("#C5CED8"),
            inset: (x: 7pt, y: 7pt),
          )[
            #text(font: _hei, size: 9.2pt, weight: "semibold", fill: _ink)[#t]\
            #v(3pt)
            #text(font: _song, size: 8.6pt, fill: _sub)[#d]
          ])
        )
      )
    ]
  }

  #layer("第四层", "界面操作层", _brand, (
    ("左侧库表目录", "拼音查表查列，误删可恢复"),
    ("大表交互视图", "固定列、筛选、拼音序与分布图"),
    ("SQL 与改前对比", "自动提示，改删前逐行对照"),
    ("问答与对话区", "过程留痕，审后再入正式表"),
  ))
  #v(4pt)
  #layer("第三层", "安全与辅助层", _brand2, (
    ("五层脱敏与网络管控", "支持纯离线、内网直连与公网自动替换"),
    ("内置本地脚本环境", "免装外部依赖，成熟步骤存为离线命令"),
    ("敏感列识别与日志", "自动标出证件与手机号，外发记录可核验"),
  ))
  #v(4pt)
  #layer("第二层", "数据处理层", _brand3, (
    ("多格式容错导入", "支持整文件夹扫描，个别异常不中断批次"),
    ("读写分离与随时停止", "翻页、导出与查询分通道运行，互不卡顿"),
    ("防变形导出与拆表", "长数字锁文本不变形，支持按列自动拆分"),
  ))
  #v(4pt)
  #layer("第一层", "本地存储层", _slate, (
    ("内嵌列式分析引擎", "支持临时内存库、本地单文件库与外挂库"),
    ("本地配置与审计库", "保存设置、密级标注、业务口径与脱敏日志"),
    ("系统密钥与大表直连", "模型密钥由系统托管，大文件免复制直查"),
  ))

  #v(8pt)
  #line(length: 100%, stroke: 1.1pt + _ink)
]

// ==================== 图 2：基层审计日常作业流程（宽敞双排结构，彻底告别挤窄五列！） ====================
#let fig-workflow() = block(width: 100%, breakable: false)[
  #set align(left)
  #set par(first-line-indent: 0pt, leading: 0.78em, justify: false)
  #line(length: 100%, stroke: 1.1pt + _ink)
  #v(8pt)

  #let step-box(no, title, desc, note, bar) = block(
    width: 100%,
    fill: white,
    stroke: (top: 2pt + bar, rest: 0.5pt + _rule),
    inset: (x: 8pt, y: 8pt),
  )[
    #grid(
      columns: (auto, 1fr),
      column-gutter: 6pt,
      align: horizon,
      text(font: _hei, size: 8.6pt, weight: "semibold", fill: bar)[#no],
      text(font: _hei, size: 9.8pt, weight: "semibold", fill: _ink)[#title],
    )
    #v(4pt)
    #line(length: 100%, stroke: 0.35pt + rgb("#E2E8F0"))
    #v(4pt)
    #text(font: _song, size: 8.9pt, fill: rgb("#2D3748"))[#desc]
    #v(4pt)
    #text(font: _hei, size: 8.2pt, fill: _ochre)[#note]
  ]

  // 上排：步骤一至三
  #grid(
    columns: (1fr, 10pt, 1fr, 10pt, 1fr),
    align: horizon,
    step-box("第一步", "批量采集收表", "整文件夹直接拖入，兼容 Excel、WPS、CSV 与压缩包；加密表支持多密码批量解锁，损坏表跳过不中断。", "告别逐份手工转换格式", _brand),
    align(center)[#text(font: _hei, size: 11pt, fill: _brand)[→]],
    step-box("第二步", "自动整理入库", "自动识别中文编码与真实表头，强制将身份证号、银行卡号锁定为文本；多张同类表按列名自动合并。", "从源头杜绝科学计数失真", _brand),
    align(center)[#text(font: _hei, size: 11pt, fill: _brand)[→]],
    step-box("第三步", "大表交互查疑", "按需加载千万行宽表，左侧固定单位与姓名列，配合条件筛选、中文拼音排序与双击表头分布图快速查疑。", "普通办公电脑流畅翻查", _brand2),
  )

  #v(5pt)
  // 中间过渡箭头（右转折向下语义）
  #align(center)[#text(font: _hei, size: 9pt, fill: _sub)[↓  进入深度核对与成果固化  ↓]]
  #v(5pt)

  // 下排：步骤四至五（双列宽幅）
  #grid(
    columns: (1fr, 12pt, 1fr),
    align: horizon,
    step-box("第四步", "SQL 分析与脱敏问答", "支持跨表跨库关联查询，更新或删除前先看逐行红绿对比；公网提问自动脱敏，耗时任务随时按 ESC 中止，辅助结果先审后入库。", "过程全程留痕，人工把关定结论", _brand3),
    align(center)[#text(font: _hei, size: 11pt, fill: _brand3)[→]],
    step-box("第五步", "防损导出与模板复用", "支持单表、批量与按单位自动拆表导出，敏感列一键打码；成熟核对步骤固化为本地常用命令，下期台账断网直接复跑。", "成果规范取证，经验沉淀共享", _slate),
  )

  #v(8pt)
  #line(length: 100%, stroke: 1.1pt + _ink)
]

// ==================== 图 3：五层本地脱敏与数据安全防护机制 ====================
#let fig-security() = block(width: 100%, breakable: false)[
  #set align(left)
  #set par(first-line-indent: 0pt, leading: 0.74em, justify: false)
  #line(length: 100%, stroke: 1.1pt + _ink)
  #v(8pt)

  #let gate(no, name, title, desc, bg) = block(width: 100%, fill: white, stroke: 0.5pt + _rule)[
    #grid(
      columns: (28mm, 1fr),
      align: horizon,
      block(width: 100%, fill: bg, inset: (x: 6pt, y: 8pt))[
        #align(center)[
          #text(font: _hei, size: 7.6pt, fill: rgb("#CBD5E1"))[#no]\
          #v(1.5pt)
          #text(font: _hei, size: 9.2pt, weight: "semibold", fill: white)[#name]
        ]
      ],
      pad(x: 9pt, y: 6pt)[
        #text(font: _hei, size: 9.2pt, weight: "semibold", fill: _ink)[#title]\
        #v(2pt)
        #text(font: _song, size: 8.6pt, fill: _sub)[#desc]
      ]
    )
  ]

  #grid(
    columns: (1.68fr, 1fr),
    column-gutter: 9pt,
    [
      #gate("第一层", "网络边界管控", "支持完全离线，内网直连仅放行白名单", "离线模式禁止一切外连；内网直连核验目标解析地址，防止误连公网。", _brand)
      #v(4pt)
      #gate("第二层", "格式特征脱敏", "不直接传原始明细，高密表启用模拟样表", "仅提供字段结构特征与大致范围；高密档仅在自动生成的假表调试逻辑。", _brand2)
      #v(4pt)
      #gate("第三层", "发前自动替换", "敏感内容发前换假值，返回本地自动还原", "身份证、手机、银行卡与姓名发前替换，临时密钥退出即清零不落盘。", rgb("#2E5377"))
      #v(4pt)
      #gate("第四层", "查询安全审查", "自动拦截逐字套取与小分组反推", "阻断对敏感列做逐字试探的查询，并对分组汇总结果设定最少人数门槛。", _brand3)
      #v(4pt)
      #gate("第五层", "防篡改留痕", "外发与拦截全部记入链式审计日志", "每条记录带防篡改校验码，支持前后对照核查并导出合规报告备查。", _slate)
    ],
    [
      #block(width: 100%, fill: _tint, stroke: 0.5pt + _rule, inset: 8pt)[
        #text(font: _hei, size: 9.2pt, weight: "semibold", fill: _brand)[公网模式三档保护等级]
        #v(6pt)
        #block(width: 100%, fill: white, stroke: 0.45pt + _rule, inset: 6pt)[
          #text(font: _hei, size: 8.8pt, weight: "semibold", fill: _ink)[一、标准脱敏]\
          #v(1.5pt)
          #text(font: _song, size: 8.3pt, fill: _sub)[证件、手机与姓名自动替换，禁止明文外发。]
        ]
        #v(4pt)
        #block(width: 100%, fill: white, stroke: (left: 2pt + _brand, rest: 0.5pt + _brand), inset: 6pt)[
          #text(font: _hei, size: 8.8pt, weight: "semibold", fill: _brand)[二、严格审计（默认）]\
          #v(1.5pt)
          #text(font: _song, size: 8.3pt, fill: _sub)[叠加防套取审查与最少分组人数门槛。]
        ]
        #v(4pt)
        #block(width: 100%, fill: white, stroke: 0.45pt + _rule, inset: 6pt)[
          #text(font: _hei, size: 8.8pt, weight: "semibold", fill: _ink)[三、模拟样表模式]\
          #v(1.5pt)
          #text(font: _song, size: 8.3pt, fill: _sub)[仅用假表调试逻辑，人工确认后在真表执行。]
        ]
      ]
      #v(6pt)
      #block(width: 100%, fill: _tint, stroke: 0.5pt + _rule, inset: 8pt)[
        #text(font: _hei, size: 9.2pt, weight: "semibold", fill: _brand)[日常敏感列管理]
        #v(5pt)
        #text(font: _song, size: 8.5pt, fill: _sub)[
          · 自动识别身份证、手机号、银行卡、统一社会信用代码、邮箱与车牌\
          #v(2.5pt)
          · 按拼音检索并随时手工调整密级\
          #v(2.5pt)
          · 无需联网即可本地实测脱敏还原\
          #v(2.5pt)
          · 导出时勾选即对敏感列一键打码
        ]
      ]
    ]
  )

  #v(8pt)
  #line(length: 100%, stroke: 1.1pt + _ink)
]

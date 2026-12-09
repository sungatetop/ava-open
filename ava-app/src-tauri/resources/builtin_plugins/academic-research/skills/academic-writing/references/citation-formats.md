# 引用格式参考手册（Citation Formats Reference）

本文档提供学术论文常用引用格式的规范示例，涵盖 APA 第7版、IEEE 和 GB/T 7714-2015 三种格式。适用于 `academic-writing` 技能调用时的格式参考。

---

## 目录

1. [APA 第7版格式](#apa-第7版格式)
2. [IEEE 格式](#ieee-格式)
3. [GB/T 7714-2015 格式](#gbt-7714-2015-格式)
4. [常见引用错误](#常见引用错误)
5. [DOI 与 URL 格式规则](#doi-与-url-格式规则)

---

## APA 第7版格式

APA (American Psychological Association) 第7版是社会科学、教育学、心理学和部分医学领域最常用的引用格式。采用"作者-年份"(Author-Date) 引用系统。

### 正文引用

| 引用类型 | 格式 | 示例 |
|----------|------|------|
| 单作者（括号引用） | (Author, Year) | (Smith, 2023) |
| 单作者（叙事引用） | Author (Year) | Smith (2023) |
| 双作者 | (Author1 & Author2, Year) | (Smith & Jones, 2023) |
| 三作者及以上 | (Author1 et al., Year) | (Smith et al., 2023) |
| 直接引用 | (Author, Year, p. XX) | (Smith, 2023, p. 45) |
| 多页直接引用 | (Author, Year, pp. XX-XX) | (Smith, 2023, pp. 45-47) |
| 同一作者同年多篇 | (Author, Yeara, Yearb) | (Smith, 2023a, 2023b) |
| 多作品引用 | (Author1, Year; Author2, Year) | (Smith, 2023; Jones, 2022) |

### 参考文献列表

#### 期刊文章

**格式**：
```
Author, A. A., Author, B. B., & Author, C. C. (Year). Title of article. Title of Periodical, volume(issue), page-page. https://doi.org/xxxxx
```

**示例**：
```
Zhang, W., Li, M., & Wang, H. (2023). Artificial intelligence in medical diagnosis: A systematic review. Journal of Medical Informatics, 45(3), 234-251. https://doi.org/10.1016/j.jmi.2023.04.002
```

**要点**：
- 期刊名斜体，首字母大写
- 卷号斜体，期号不斜体（放在括号中）
- 如可用，必须包含 DOI
- 7 位作者以内全部列出；8 位及以上列出前 6 位，省略号，最后一位

#### 图书

**格式**：
```
Author, A. A. (Year). Title of work: Capital letter also for subtitle (Edition). Publisher. https://doi.org/xxxxx
```

**示例**：
```
Creswell, J. W., & Creswell, J. D. (2018). Research design: Qualitative, quantitative, and mixed methods approaches (5th ed.). SAGE Publications.
```

**要点**：
- 书名斜体，仅首词和冒号后首词大写
- 标注版本号（如适用）
- 不再需要标注出版城市
- 电子书需包含 DOI 或 URL

#### 会议论文

**格式**：
```
Author, A. A. (Year, Month Day-Day). Title of contribution. Conference Name, Location. https://doi.org/xxxxx
```

**示例**：
```
Chen, L., & Wang, S. (2023, July 15-18). Deep learning approaches for natural language processing in healthcare. International Conference on Machine Learning (ICML 2023), Honolulu, HI, United States. https://doi.org/10.1145/3580305.3599816
```

**要点**：
- 标注会议具体日期
- 会议名称斜体
- 如有 DOI 则包含

#### 网站/网页

**格式**：
```
Author, A. A. (Year, Month Day). Title of page. Site Name. URL
```

**示例**：
```
World Health Organization. (2023, September 12). Digital health and artificial intelligence. https://www.who.int/health-topics/digital-health
```

**要点**：
- 标注访问日期的情况：内容经常更新时（如 Wiki），加"Retrieved Month Day, Year, from URL"
- 网站名称不需要斜体
- 如作者为组织机构，使用全称

#### 数据集

**格式**：
```
Author, A. A. (Year). Title of dataset (Version) [Data set]. Publisher/Repository. https://doi.org/xxxxx
```

**示例**：
```
National Center for Health Statistics. (2023). National Health Interview Survey, 2022 (Public-use data file) [Data set]. Centers for Disease Control and Prevention. https://doi.org/10.15620/cdc/123456
```

**要点**：
- 使用方括号标注资源类型 `[Data set]`
- 标注版本号
- 数据仓库/发布者作为来源

---

## IEEE 格式

IEEE (Institute of Electrical and Electronics Engineers) 格式是工程、计算机科学和技术领域最常用的引用格式。采用数字编号引用系统。

### 正文引用

| 引用类型 | 格式 | 示例 |
|----------|------|------|
| 单条引用 | [Number] | [1] |
| 多条引用 | [Num1], [Num2] | [1], [3] |
| 连续引用 | [Num1]-[Num2] | [1]-[5] |
| 引用中提及 | 如文献 [1] 所示... | 如文献 [1] 所示... |

**编号规则**：
- 按首次出现顺序编号
- 全文编号唯一且连续
- 引用编号在正文中始终使用方括号

### 参考文献列表

#### 期刊文章

**格式**：
```
[#] A. A. Author, B. B. Author, and C. C. Author, "Title of article," Abbrev. Title of Journal, vol. X, no. X, pp. XXX-XXX, Month Year. doi: xxxxx.
```

**示例**：
```
[1] W. Zhang, M. Li, and H. Wang, "Artificial intelligence in medical diagnosis: A systematic review," J. Med. Inform., vol. 45, no. 3, pp. 234-251, Jul. 2023. doi: 10.1016/j.jmi.2023.04.002.
```

**要点**：
- 作者名缩写在前，姓在后
- 文章标题用引号
- 期刊名使用标准缩写并斜体
- 卷(vol.)、期(no.)、页码(pp.)明确标注

#### 图书

**格式**：
```
[#] A. A. Author, Title of Book, Xth ed. City of Publisher, State/Country: Publisher, Year, pp. XXX-XXX.
```

**示例**：
```
[2] J. W. Creswell and J. D. Creswell, Research Design: Qualitative, Quantitative, and Mixed Methods Approaches, 5th ed. Thousand Oaks, CA: SAGE Publications, 2018, pp. 45-78.
```

**要点**：
- 书名斜体
- 标注出版城市和州/国家
- 如引用特定章节，标注页码

#### 会议论文

**格式**：
```
[#] A. A. Author, "Title of paper," in Abbrev. Name of Conf., City, Country, Year, pp. XXX-XXX. doi: xxxxx.
```

**示例**：
```
[3] L. Chen and S. Wang, "Deep learning approaches for natural language processing in healthcare," in Proc. Int. Conf. Mach. Learn. (ICML), Honolulu, HI, USA, 2023, pp. 1024-1035. doi: 10.1145/3580305.3599816.
```

**要点**：
- 使用"in Proc."标注会议论文集
- 会议名称使用标准缩写
- 标注会议地点和年份

#### 网站/网页

**格式**：
```
[#] A. A. Author. "Title of page." Website Name. URL (accessed Month Day, Year).
```

**示例**：
```
[4] World Health Organization. "Digital health and artificial intelligence." WHO. https://www.who.int/health-topics/digital-health (accessed Oct. 15, 2023).
```

**要点**：
- 必须标注访问日期
- URL 放在最后
- 网页标题用引号

#### 数据集

**格式**：
```
[#] A. A. Author, "Title of dataset," Version X. Repository/Publisher, Year. [Online]. Available: URL. doi: xxxxx.
```

**示例**：
```
[5] National Center for Health Statistics, "National Health Interview Survey, 2022," Public-use data file. Centers for Disease Control and Prevention, 2023. [Online]. Available: https://www.cdc.gov/nchs/nhis/. doi: 10.15620/cdc/123456.
```

**要点**：
- 标注 `[Online]. Available:` 前缀
- 包含 DOI（如可用）

---

## GB/T 7714-2015 格式

GB/T 7714-2015 是中华人民共和国国家标准，规定了参考文献著录规则。适用于中文学术论文、学位论文和学术期刊。本部分采用顺序编码制。

### 正文引用

| 引用类型 | 格式 | 示例 |
|----------|------|------|
| 单条引用 | [Number] | [1] |
| 多条引用 | [Num1-Num2] | [1-3] |
| 不连续引用 | [Num1,Num2] | [1,3,5] |
| 引用中提及 | 文献 [1] 指出... | 文献 [1] 指出... |
| 上标引用 | ...已有研究^[1]^表明 | ...已有研究^[1]^表明 |

### 参考文献列表

#### 文献类型标识

| 文献类型 | 标识 |
|----------|------|
| 普通图书 | M |
| 会议录 | C |
| 汇编 | G |
| 报纸 | N |
| 期刊 | J |
| 学位论文 | D |
| 报告 | R |
| 标准 | S |
| 专利 | P |
| 数据库 | DB |
| 计算机程序 | CP |
| 电子公告 | EB |

#### 期刊文章

**格式**：
```
[序号] 作者. 题名[J]. 刊名, 年, 卷(期): 起止页码.
```

**中文示例**：
```
[1] 张伟, 李明, 王华. 人工智能在医学诊断中的应用：系统综述[J]. 医学信息学杂志, 2023, 45(3): 234-251.
```

**英文示例**（在中文论文中引用英文文献）：
```
[2] ZHANG W, LI M, WANG H. Artificial intelligence in medical diagnosis: a systematic review[J]. Journal of Medical Informatics, 2023, 45(3): 234-251.
```

**要点**：
- 作者姓在前，名在后（中文直接写全名）
- 英文作者：姓全大写，名缩写
- 3 位作者以内全部列出；超过 3 位列前 3 位，后加"等"或"et al."
- 使用文献类型标识 [J]

#### 图书

**格式**：
```
[序号] 作者. 书名[M]. 版次. 出版地: 出版者, 出版年: 引用页码.
```

**中文示例**：
```
[3] 陈向明. 质的研究方法与社会科学研究[M]. 北京: 中国社会科学出版社, 2000: 45-78.
```

**英文示例**：
```
[4] CRESWELL J W, CRESWELL J D. Research design: qualitative, quantitative, and mixed methods approaches[M]. 5th ed. Thousand Oaks: SAGE Publications, 2018: 45-78.
```

**要点**：
- 第1版可不标注版次
- 标注出版城市（非省份/州）
- 引用特定章节时标注页码

#### 会议论文

**格式**：
```
[序号] 作者. 题名[C]//会议录编者. 会议录名称. 出版地: 出版者, 出版年: 起止页码.
```

**中文示例**：
```
[5] 陈龙, 王珊. 深度学习在医疗自然语言处理中的应用[C]//第38届中国计算机学会大会论文集. 北京: 中国计算机学会, 2023: 1024-1035.
```

**英文示例**：
```
[6] CHEN L, WANG S. Deep learning approaches for NLP in healthcare[C]//Proceedings of the 40th International Conference on Machine Learning. New York: ACM, 2023: 1024-1035.
```

#### 网站/网页

**格式**：
```
[序号] 作者. 题名[EB/OL]. (发布日期)[引用日期]. 获取和访问路径.
```

**中文示例**：
```
[7] 世界卫生组织. 数字健康与人工智能[EB/OL]. (2023-09-12)[2023-10-15]. https://www.who.int/health-topics/digital-health.
```

**英文示例**：
```
[8] World Health Organization. Digital health and artificial intelligence[EB/OL]. (2023-09-12)[2023-10-15]. https://www.who.int/health-topics/digital-health.
```

**要点**：
- 使用 [EB/OL] 标识电子在线文献
- 必须标注发布日期和引用日期
- 日期格式：YYYY-MM-DD

#### 数据集

**格式**：
```
[序号] 作者. 数据集名称[DB/OL]. 版本号. 发布机构, 发布年[引用日期]. 获取和访问路径.
```

**中文示例**：
```
[9] 国家卫生健康委员会. 中国卫生健康统计年鉴[DB/OL]. 2023版. 国家卫生健康委员会, 2023[2023-11-20]. http://www.nhc.gov.cn/mohwsbwstjxxgz/tjnj/list.shtml.
```

**英文示例**：
```
[10] National Center for Health Statistics. National Health Interview Survey, 2022[DB/OL]. Public-use data file. Centers for Disease Control and Prevention, 2023[2023-10-15]. https://www.cdc.gov/nchs/nhis/.
```

---

## 常见引用错误

### 格式层面

| 错误类型 | 错误示例 | 正确示例 | 说明 |
|----------|---------|---------|------|
| 作者数量 | 超过3位作者仍全部列出 | 列前3位+等/et al. | GB/T 要求3位以上省略 |
| 年份遗漏 | Smith. Title... 2023 | Smith (2023). Title... | 年份是必须要素 |
| 页码格式 | pp 234-251 | pp. 234-251 | APA/IEEE 需要句点 |
| 期刊名不缩写 | Journal of Medical Informatics | J. Med. Inform. | IEEE 要求标准缩写 |
| 中文作者英文名 | Zhang Wei | ZHANG W 或 Zhang, W. | 姓大写或首字母大写 |
| DOI 格式 | doi.org/10.xxx | https://doi.org/10.xxx | APA 要求完整 URL 格式 |
| 混用格式 | 同一篇论文中使用 APA 和 IEEE | 统一使用一种格式 | 必须全文一致 |

### 内容层面

| 错误类型 | 说明 | 防范措施 |
|----------|------|---------|
| 信息不完整 | 缺少卷号、期号、页码等 | 逐条核对每个字段 |
| 作者名拼写错误 | 从数据库复制时可能出错 | 与原文核对 |
| 年份错误 | 在线优先发表的文章注意区分 | 使用正式出版年份 |
| 二手引用 | 引用了A的文章但实际来源是B | 查找原始文献后引用 |
| 自引过度 | 过多引用自己的作品 | 仅在相关时引用 |
| 引用未读文献 | 引用自己未实际阅读的文献 | 只引用已阅读的文献 |
| 预印本引用 | 将预印本当作同行评审文献引用 | 标注预印本状态 |

---

## DOI 与 URL 格式规则

### DOI (Digital Object Identifier)

**什么是 DOI**：
- DOI 是数字对象的永久标识符
- 与 URL 不同，DOI 即使资源迁移也不会失效
- 大多数学术期刊文章都有 DOI

**DOI 格式规范**：

| 格式标准 | DOI 呈现方式 | 示例 |
|----------|------------|------|
| APA 第7版 | https://doi.org/xxxxx | https://doi.org/10.1016/j.jmi.2023.04.002 |
| IEEE | doi: xxxxx | doi: 10.1016/j.jmi.2023.04.002 |
| GB/T 7714 | DOI:xxxxx 或完整 URL | DOI:10.1016/j.jmi.2023.04.002 |

**DOI 查找方法**：
1. CrossRef (https://www.crossref.org/) - 搜索文章标题
2. DOI.org (https://doi.org/) - 验证 DOI 有效性
3. 出版商网站 - 文章页面通常标注 DOI
4. 学术数据库 - PubMed、Web of Science 等提供 DOI

### URL 格式规则

**何时使用 URL 而非 DOI**：
- 文献没有 DOI（较旧的文献、部分会议论文）
- 引用网页、博客或在线资源
- 引用预印本（arXiv、SSRN 等）

**URL 格式规范**：

1. **完整性**：使用完整 URL，确保可访问
2. **简洁性**：移除不必要的追踪参数（如 `?utm_source=...`）
3. **稳定性**：优先使用永久链接（Permalink）而非临时链接
4. **访问日期**：引用在线资源时标注访问日期

| 格式标准 | URL 呈现方式 |
|----------|------------|
| APA 第7版 | 直接使用 URL（无 DOI 时） |
| IEEE | [Online]. Available: URL |
| GB/T 7714 | [引用日期]. 获取和访问路径 |

### 特殊资源引用

**预印本 (arXiv, bioRxiv, SSRN)**：
```
# APA
Author, A. A. (Year). Title (Preprint). Repository. https://doi.org/xxxxx

# IEEE
A. A. Author, "Title," preprint, arXiv:XXXX.XXXXX, Year.

# GB/T
作者. 题名[EB/OL]. 预印本平台, 年[引用日期]. URL.
```

**社交媒体和博客**：
```
# APA
Author, A. A. (Year, Month Day). Title of post [Platform]. URL

# IEEE
A. A. Author, "Title of post," Platform, Month Day, Year. [Online]. Available: URL.
```

**软件和工具**：
```
# APA
Author/Company. (Year). Title of software (Version X.X) [Computer software]. URL

# IEEE
Company, "Title of software," Version X.X. Year. [Software]. Available: URL.
```

---

## 格式选择指南

| 学科领域 | 推荐格式 | 说明 |
|----------|---------|------|
| 心理学、教育学、社会科学 | APA 第7版 | 学科标准格式 |
| 工程、计算机科学、电子 | IEEE | 学科标准格式 |
| 中国高校学位论文 | GB/T 7714-2015 | 国家标准要求 |
| 中国学术期刊 | GB/T 7714-2015 | 国内期刊标准 |
| 医学（国际） | APA 或 Vancouver | 视期刊要求 |
| 人文学科 | Chicago 或 MLA | 本手册未涵盖 |

**重要提示**：投稿前请务必查阅目标期刊或学位论文的最新格式要求，以其要求为准。

---

*本文档为 `academic-writing` 技能的配套资源文件，由学术研究插件提供。*  
*最后更新：2026-06-13*

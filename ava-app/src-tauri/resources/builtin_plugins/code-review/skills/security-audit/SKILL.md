---
name: security-audit
description: 系统性安全漏洞审计技能，涵盖 OWASP Top 10 检查、注入攻击检测、身份认证审查、密钥泄露扫描、依赖漏洞评估和加密实现审查。
when_to_use: 当用户请求安全审计、安全漏洞扫描、OWASP 检查、注入攻击检测、身份认证安全审查、密钥泄露扫描、依赖安全评估，或需要评估代码安全性时使用。
allowed-tools: ["Read", "Write", "Bash", "Grep", "Glob"]
model: inherit
user-invocable: true
context: inline
version: 0.1.0
---

# 安全漏洞审计技能

当需要对代码库进行系统性安全审计时使用本技能。本技能提供结构化的安全分析框架，涵盖 OWASP Top 10 系统性检查、常见漏洞检测模式、敏感信息泄露扫描和安全加固建议，最终生成带有严重性评分和修复优先级的安全审计报告。

## 触发模式

当用户出现以下请求时激活本技能：
- 请求对代码进行安全审计或安全漏洞扫描
- 需要检查 OWASP Top 10 安全合规性
- 要求检测 SQL 注入、XSS、CSRF、SSRF 等注入漏洞
- 需要审查身份认证和授权机制的安全性
- 要求扫描代码中的硬编码密钥、API Key 或敏感凭证
- 需要评估第三方依赖的安全漏洞
- 要求审查加密实现的正确性
- 上线前安全门禁检查
- 合规审计前的安全自查

## 安全审计框架

### 第一步：OWASP Top 10 系统性检查

针对 OWASP Top 10 (2021) 的每个类别执行系统性检测：

#### A01:2021 - 失效的访问控制（Broken Access Control）

**风险描述**：对经过身份认证用户的权限限制未得到正确执行，攻击者可越权访问未授权的功能或数据。

**检测方法**：
1. **水平越权检查**：用户 A 能否访问用户 B 的数据
   - 检查 API 端点是否验证请求者身份与资源所有者一致
   - 检查 URL 中的资源 ID 是否可被篡改
2. **垂直越权检查**：普通用户能否访问管理员功能
   - 检查管理端点是否验证用户角色/权限
   - 检查是否存在仅通过隐藏 URL 保护的功能
3. **CORS 配置检查**：是否允许未授权的跨域请求
4. **目录遍历检查**：文件访问接口是否限制路径范围
5. **HTTP 方法检查**：是否允许未授权的 PUT/DELETE/PATCH 请求

**检测示例**：
```python
# 漏洞示例：缺少资源所有权验证
@app.route('/api/orders/<order_id>')
@login_required
def get_order(order_id):
    # 未验证当前用户是否为订单所有者
    order = Order.query.get(order_id)
    return jsonify(order.to_dict())

# 安全示例：添加所有权验证
@app.route('/api/orders/<order_id>')
@login_required
def get_order(order_id):
    order = Order.query.get(order_id)
    if order.user_id != current_user.id:
        abort(403)  # Forbidden
    return jsonify(order.to_dict())
```

#### A02:2021 - 加密机制失效（Cryptographic Failures）

**风险描述**：对敏感数据（密码、个人信息、金融数据）的保护不足。

**检测方法**：
1. 传输层是否使用 TLS/HTTPS（检查是否强制 HTTPS）
2. 密码存储是否使用安全的哈希算法（bcrypt、Argon2、scrypt）
3. 是否使用弱加密算法（MD5、SHA1 用于密码哈希，DES、RC4）
4. 加密密钥是否硬编码在源代码中
5. 随机数生成是否使用安全的 CSPRNG
6. 敏感数据是否在日志或错误信息中泄露

**密码存储安全标准**：

| 算法 | 安全性评估 | 建议 |
|-----|-----------|------|
| bcrypt (cost >= 12) | 安全 | 推荐 |
| Argon2id | 安全 | 最推荐 |
| scrypt | 安全 | 推荐 |
| PBKDF2 (SHA-256, >= 600000 iterations) | 可接受 | 可接受，但优先选择 bcrypt |
| MD5 / SHA-1 / SHA-256（直接哈希） | 不安全 | 必须替换 |
| 明文存储 | 危险 | 立即修复 |

#### A03:2021 - 注入攻击（Injection）

**风险描述**：不受信任的数据作为命令或查询的一部分被发送到解释器。

##### SQL 注入检测

**检测模式**：
1. 字符串拼接构造 SQL 语句
2. 用户输入直接嵌入 SQL 查询
3. 动态表名或列名拼接
4. LIKE 子句中的通配符注入

**漏洞示例**：
```java
// 危险：字符串拼接 SQL
String query = "SELECT * FROM users WHERE username = '" + username + "' AND password = '" + password + "'";
// 攻击输入：username = "admin' --"
// 实际执行：SELECT * FROM users WHERE username = 'admin' --' AND password = ''

// 安全：使用参数化查询
PreparedStatement stmt = conn.prepareStatement("SELECT * FROM users WHERE username = ? AND password = ?");
stmt.setString(1, username);
stmt.setString(2, password);
```

##### XSS（跨站脚本）检测

**检测模式**：
1. 用户输入未经转义直接渲染到 HTML
2. `innerHTML`、`dangerouslySetInnerHTML` 等不安全赋值
3. URL 参数直接插入页面
4. 富文本编辑器输出未消毒

**漏洞示例**：
```javascript
// 危险：直接设置 innerHTML
element.innerHTML = userInput; // userInput 可能包含 <script>alert('xss')</script>

// React 危险属性
<div dangerouslySetInnerHTML={{__html: userInput}} />

// 安全：使用 textContent 或框架内置转义
element.textContent = userInput;
// React 默认转义
<div>{userInput}</div>
```

##### CSRF（跨站请求伪造）检测

**检测模式**：
1. 状态修改请求（POST/PUT/DELETE）是否验证 CSRF Token
2. 是否仅依赖 Cookie 进行身份认证而不验证请求来源
3. SameSite Cookie 属性是否正确配置
4. 关键操作（密码修改、转账）是否要求二次验证

##### SSRF（服务端请求伪造）检测

**检测模式**：
1. 服务端是否接受用户提供的 URL 并发起请求
2. 是否对目标 URL 进行白名单验证
3. 是否允许访问内部网络地址（127.0.0.1、10.x.x.x、192.168.x.x）
4. 是否限制请求协议（file://、gopher://、dict://）

```python
# 漏洞示例：用户控制的 URL 无验证
import requests

@app.route('/fetch')
def fetch_url():
    url = request.args.get('url')
    response = requests.get(url)  # 可访问内部服务
    return response.text

# 安全示例：白名单验证 + 内网地址屏蔽
ALLOWED_DOMAINS = ['api.example.com', 'cdn.example.com']

def is_safe_url(url):
    parsed = urlparse(url)
    if parsed.scheme not in ('http', 'https'):
        return False
    if parsed.hostname not in ALLOWED_DOMAINS:
        return False
    return True
```

#### A04:2021 - 不安全的设计（Insecure Design）

**风险描述**：架构和设计层面的安全缺陷，无法通过完美实现来弥补。

**检测方法**：
1. 是否缺少关键的安全控制（速率限制、账户锁定）
2. 业务流程是否存在逻辑漏洞（负数金额、跳过支付步骤）
3. 是否遵循最小权限原则
4. 是否采用纵深防御策略

#### A05:2021 - 安全配置错误（Security Misconfiguration）

**风险描述**：安全设置不完整、默认配置未修改、不必要的功能启用。

**检测方法**：
1. **调试模式**：生产环境是否开启 DEBUG 模式
2. **默认凭证**：是否使用默认用户名/密码
3. **目录列表**：Web 服务器是否启用目录浏览
4. **错误处理**：错误信息是否暴露堆栈跟踪或内部路径
5. **安全响应头**：是否配置以下头部

**安全响应头检查清单**：

| 响应头 | 作用 | 推荐值 |
|-------|------|-------|
| `Strict-Transport-Security` | 强制 HTTPS | `max-age=31536000; includeSubDomains` |
| `Content-Security-Policy` | 防止 XSS | 定义允许的资源来源 |
| `X-Content-Type-Options` | 防止 MIME 嗅探 | `nosniff` |
| `X-Frame-Options` | 防止点击劫持 | `DENY` 或 `SAMEORIGIN` |
| `X-XSS-Protection` | 浏览器 XSS 过滤 | `1; mode=block` |
| `Referrer-Policy` | 控制 Referrer 信息 | `strict-origin-when-cross-origin` |
| `Permissions-Policy` | 控制浏览器功能 | 按需配置 |

#### A06:2021 - 易受攻击和过时的组件（Vulnerable Components）

**风险描述**：使用已知漏洞的第三方库和框架。

**检测方法**：
1. 扫描 `package.json`、`requirements.txt`、`pom.xml`、`go.mod` 等依赖清单
2. 检查框架版本是否为受支持的版本
3. 识别不再维护的依赖包
4. 检查依赖锁定文件（`package-lock.json`、`Pipfile.lock`）是否存在

#### A07:2021 - 身份认证和身份识别失败（Identification and Authentication Failures）

**风险描述**：身份认证机制的缺陷允许攻击者冒充其他用户。

**检测方法**：
1. 密码策略是否充分（最小长度、复杂度要求）
2. 是否实施暴力破解防护（账户锁定、速率限制、CAPTCHA）
3. 会话管理是否安全（Session ID 强度、过期机制、安全标志）
4. JWT Token 是否安全配置（签名算法、过期时间、密钥强度）
5. 多因素认证是否可用
6. 密码重置流程是否安全

#### A08:2021 - 软件和数据完整性故障（Software and Data Integrity Failures）

**风险描述**：未验证软件更新、数据管道或 CI/CD 管道的完整性。

**检测方法**：
1. 依赖安装是否验证签名和校验和
2. CI/CD 管道是否有未保护的访问权限
3. 是否使用未经验证的 Docker 镜像
4. API 响应数据是否验证完整性

#### A09:2021 - 安全日志和监控失败（Security Logging and Monitoring Failures）

**风险描述**：缺少检测、响应和升级安全事件所需的日志和监控能力。

**检测方法**：
1. 登录成功/失败是否有日志记录
2. 关键操作（权限变更、数据删除）是否有审计日志
3. 日志是否包含足够的上下文信息（时间戳、用户 ID、IP 地址）
4. 日志中是否泄露敏感数据（密码、Token、个人信息）
5. 是否有告警机制和事件响应流程

#### A10:2021 - 服务端请求伪造（Server-Side Request Forgery）

（已在 A03 注入攻击部分详述 SSRF 检测方法）

### 第二步：敏感信息与密钥泄露扫描

#### 扫描目标

| 类型 | 检测模式 | 示例 |
|-----|---------|------|
| API Key | 正则匹配常见 API Key 格式 | `sk-`, `ak_`, `AIza` 前缀 |
| 密码 | 硬编码的 password、passwd、pwd | `password = "admin123"` |
| 数据库连接串 | 包含用户名密码的连接 URL | `mysql://root:password@localhost` |
| 云服务凭证 | AWS、Azure、GCP 的 Access Key | `AKIA...`（AWS Access Key） |
| JWT 密钥 | 硬编码的签名密钥 | `jwtSecret = "mysecretkey"` |
| 私钥文件 | PEM 格式私钥内容 | `-----BEGIN RSA PRIVATE KEY-----` |
| OAuth 密钥 | Client Secret、Refresh Token | `client_secret = "..."` |
| 环境变量泄露 | `.env` 文件提交到代码仓库 | `.env` 文件存在于 Git 历史中 |

#### 扫描策略

1. **正则匹配扫描**：使用预定义的正则表达式模式匹配常见密钥格式
2. **熵值分析**：检测高熵字符串（可能是随机生成的密钥）
3. **文件名检查**：识别可能包含凭证的文件（`.env`、`credentials`、`secrets`、`config.local`）
4. **Git 历史扫描**：检查历史提交中是否包含已删除但未清除的敏感信息
5. **注释检查**：检查代码注释中是否包含临时密码或测试凭证

### 第三步：身份认证与授权审查

#### 身份认证安全检查清单

| 检查项 | 标准 | 严重性 |
|-------|------|-------|
| 密码最小长度 | >= 8 字符（推荐 12+） | Warning |
| 密码复杂度 | 包含大小写、数字、特殊字符 | Info |
| 暴力破解防护 | 连续失败 5 次后锁定或延迟 | Critical |
| 密码哈希算法 | bcrypt/Argon2/scrypt | Critical |
| 会话超时 | 空闲 30 分钟自动过期 | Warning |
| Session 安全标志 | HttpOnly、Secure、SameSite | Warning |
| JWT 签名算法 | RS256/ES256（避免 HS256 弱密钥） | Critical |
| JWT 过期时间 | Access Token <= 15 分钟 | Warning |
| 密码重置安全 | Token 一次性使用，有效期 <= 1 小时 | Critical |
| 多因素认证 | 高风险操作支持 MFA | Info |

#### 授权模型审查

1. **RBAC（基于角色的访问控制）**：
   - 角色定义是否清晰（admin、user、viewer）
   - 权限分配是否遵循最小权限原则
   - 是否存在权限提升路径

2. **ABAC（基于属性的访问控制）**：
   - 属性验证逻辑是否完整
   - 策略评估是否有默认拒绝规则

3. **API 级别授权**：
   - 每个端点是否都有授权检查
   - 数据级别权限是否正确实施
   - 批量操作是否有额外权限验证

### 第四步：依赖漏洞评估

#### 评估流程

1. **依赖清单收集**：
   - 前端：`package.json`、`package-lock.json`、`yarn.lock`
   - Python：`requirements.txt`、`Pipfile.lock`、`poetry.lock`
   - Java：`pom.xml`、`build.gradle`
   - Go：`go.mod`、`go.sum`

2. **风险评估维度**：

| 风险维度 | 描述 | 严重性权重 |
|---------|------|-----------|
| 已知 CVE | 存在已披露的 CVE 漏洞 | 高 |
| 维护状态 | 最近 12 个月是否有更新 | 中 |
| 流行度 | 周下载量 / Star 数 | 低 |
| 权限范围 | 依赖包请求的权限范围 | 高 |
| 依赖深度 | 传递性依赖的数量 | 中 |

3. **严重性分类**：

| 等级 | CVSS 评分 | 描述 | 处理要求 |
|-----|----------|------|---------|
| Critical | 9.0-10.0 | 远程代码执行、未认证访问 | 立即修复（24 小时内） |
| High | 7.0-8.9 | 权限提升、数据泄露 | 优先修复（7 天内） |
| Medium | 4.0-6.9 | 信息泄露、拒绝服务 | 计划修复（30 天内） |
| Low | 0.1-3.9 | 低风险、需特殊条件利用 | 评估后决定 |

### 第五步：加密实现审查

#### 加密算法安全检查

| 用途 | 推荐算法 | 不安全算法 |
|-----|---------|-----------|
| 密码哈希 | bcrypt, Argon2id, scrypt | MD5, SHA-1, SHA-256 (直接) |
| 数据加密 | AES-256-GCM, ChaCha20-Poly1305 | DES, 3DES, RC4, AES-ECB |
| 数字签名 | Ed25519, ECDSA (P-256+) | DSA, RSA (< 2048 bit) |
| 密钥交换 | X25519, ECDH | 静态 DH, RSA 密钥传输 |
| 随机数生成 | CSPRNG (crypto.randomBytes) | Math.random, rand() |
| HMAC | HMAC-SHA-256, HMAC-SHA-512 | HMAC-MD5, 自定义 MAC |

#### 常见加密实现缺陷

1. **ECB 模式使用**：相同明文产生相同密文，暴露数据模式
2. **IV 重用**：在 CTR/GCM 模式下重用 IV 导致密钥流重用攻击
3. **弱密钥**：RSA 密钥 < 2048 位，对称密钥 < 128 位
4. **时间侧信道**：使用非恒定时间比较函数验证 MAC
5. **Padding Oracle**：CBC 模式解密时错误信息泄露填充有效性

```python
# 漏洞示例：使用 ECB 模式
from Crypto.Cipher import AES
cipher = AES.new(key, AES.MODE_ECB)  # 不安全

# 漏洞示例：时间侧信道
def verify_mac(received_mac, computed_mac):
    return received_mac == computed_mac  # 非恒定时间比较

# 安全示例：使用 GCM 模式 + 恒定时间比较
import hmac
cipher = AES.new(key, AES.MODE_GCM, nonce=nonce)
def verify_mac(received_mac, computed_mac):
    return hmac.compare_digest(received_mac, computed_mac)
```

### 第六步：日志与错误处理安全审查

#### 日志安全检查清单

| 检查项 | 风险 | 严重性 |
|-------|------|-------|
| 日志中包含明文密码 | 凭证泄露 | Critical |
| 日志中包含完整 Token | 会话劫持 | High |
| 日志中包含个人信息（PII） | 隐私合规违规 | High |
| 日志中包含信用卡号 | PCI-DSS 违规 | Critical |
| 日志中包含内部 IP/路径 | 信息泄露 | Medium |
| 日志未包含审计字段 | 无法追踪安全事件 | Medium |
| 错误堆栈暴露给用户 | 信息泄露 | High |

#### 错误处理安全原则

1. **通用错误信息**：对外暴露通用错误消息，不泄露内部细节
2. **详细内部日志**：内部日志记录完整上下文（但不含敏感数据）
3. **错误分类**：区分客户端错误（4xx）和服务端错误（5xx）
4. **速率限制**：错误响应也应受速率限制保护
5. **堆栈跟踪**：生产环境禁用堆栈跟踪输出

### 第七步：安全严重性评分

采用类 CVSS（Common Vulnerability Scoring System）评分体系：

#### 评分维度

| 维度 | 权重 | 说明 |
|-----|------|------|
| 攻击向量 (AV) | 20% | Network(0.85) / Adjacent(0.62) / Local(0.55) / Physical(0.20) |
| 攻击复杂度 (AC) | 15% | Low(0.77) / High(0.44) |
| 所需权限 (PR) | 15% | None(0.85) / Low(0.62) / High(0.27) |
| 用户交互 (UI) | 10% | None(0.85) / Required(0.62) |
| 机密性影响 (C) | 15% | High(0.56) / Low(0.22) / None(0) |
| 完整性影响 (I) | 15% | High(0.56) / Low(0.22) / None(0) |
| 可用性影响 (A) | 10% | High(0.56) / Low(0.22) / None(0) |

#### 严重性等级映射

| 评分范围 | 等级 | 修复时限 |
|---------|------|---------|
| 9.0 - 10.0 | Critical | 24 小时内 |
| 7.0 - 8.9 | High | 7 天内 |
| 4.0 - 6.9 | Medium | 30 天内 |
| 0.1 - 3.9 | Low | 90 天内或评估后决定 |

### 第八步：修复优先级框架

#### 优先级矩阵

| 优先级 | 条件 | 行动要求 |
|-------|------|---------|
| P0 - 紧急 | Critical 漏洞 + 可被远程利用 + 影响核心数据 | 立即修复，可能需要停机修复 |
| P1 - 高 | High 漏洞 + 可被利用 + 影响用户数据 | 当前 Sprint 内修复 |
| P2 - 中 | Medium 漏洞 + 利用条件较高 + 影响有限 | 下一个 Sprint 修复 |
| P3 - 低 | Low 漏洞 + 理论风险 + 影响极小 | 排入 Backlog |

#### 修复策略选择

| 策略 | 适用场景 | 示例 |
|-----|---------|------|
| 代码修复 | 漏洞在自有代码中 | 参数化查询替代字符串拼接 |
| 依赖升级 | 漏洞在第三方库中 | 升级到修复版本 |
| 配置加固 | 安全配置错误 | 添加安全响应头 |
| 补偿控制 | 无法立即修复时 | 添加 WAF 规则、速率限制 |
| 风险接受 | 风险极低且修复成本极高 | 记录决策并定期重新评估 |

## 输出格式

生成结构化的安全审计报告：

```markdown
# 安全审计报告：[项目/模块名称]

## 审计概览
- **审计范围**：[文件数、代码行数、涉及模块]
- **整体安全评分**：X/100
- **漏洞统计**：Critical: X, High: Y, Medium: Z, Low: W
- **审计标准**：OWASP Top 10 (2021) + CVSS v3.1

## 安全评分卡

| 安全类别 | 评分 (1-10) | 状态 | 主要发现 |
|---------|------------|------|---------|
| 访问控制 | X/10 | Pass/Fail | [概要] |
| 加密保护 | X/10 | Pass/Fail | [概要] |
| 注入防护 | X/10 | Pass/Fail | [概要] |
| 身份认证 | X/10 | Pass/Fail | [概要] |
| 安全配置 | X/10 | Pass/Fail | [概要] |
| 依赖安全 | X/10 | Pass/Fail | [概要] |
| 日志监控 | X/10 | Pass/Fail | [概要] |

## OWASP Top 10 合规检查

| OWASP ID | 类别 | 状态 | 发现数 | 最高严重性 |
|----------|-----|------|-------|-----------|
| A01 | 失效的访问控制 | Pass/Fail | X | Critical/High/Medium/Low |
| A02 | 加密机制失效 | Pass/Fail | X | ... |
| A03 | 注入攻击 | Pass/Fail | X | ... |
| ... | ... | ... | ... | ... |

## 漏洞详情

### [VULN-001] [漏洞标题]
- **OWASP 类别**：A0X - [类别名]
- **严重性**：Critical/High/Medium/Low (CVSS: X.X)
- **位置**：`文件路径:行号`
- **描述**：[漏洞详细描述]
- **攻击向量**：[如何利用此漏洞]
- **影响范围**：[受影响的数据和功能]
- **复现步骤**：
  1. [步骤 1]
  2. [步骤 2]
- **修复建议**：[具体修复方案，含代码示例]
- **修复优先级**：P0/P1/P2/P3

## 敏感信息扫描结果

| 类型 | 数量 | 位置 | 严重性 |
|-----|------|------|-------|
| 硬编码密码 | X | [文件列表] | Critical |
| API Key | X | [文件列表] | High |
| 数据库连接串 | X | [文件列表] | High |
| 私钥文件 | X | [文件列表] | Critical |

## 依赖安全评估

| 依赖包 | 当前版本 | 漏洞数 | 最高严重性 | 建议版本 |
|-------|---------|-------|-----------|---------|
| [包名] | X.X.X | X | Critical/High/Medium | X.X.X |

## 安全加固建议

### 立即行动（P0/P1）
1. [具体修复建议和代码示例]
2. [具体修复建议和代码示例]

### 短期改进（P2）
1. [改进建议]
2. [改进建议]

### 长期规划（P3）
1. [架构层面的安全改进]
2. [安全流程建设建议]

## 总结
1. [最关键的安全风险]
2. [需要立即关注的领域]
3. [推荐的后续安全措施]

## 免责声明
本审计报告基于静态代码分析，不替代专业渗透测试、动态安全测试（DAST）或完整的安全评估。关键安全决策应咨询专业安全工程师。
```

## 最佳实践

1. **纵深防御**：安全不应依赖单一控制层，建议多层防护
2. **最小权限**：每个组件仅授予完成任务所需的最小权限
3. **默认安全**：安全配置应为默认值，不安全选项需要显式开启
4. **安全左移**：在开发早期识别安全问题，修复成本远低于上线后修复
5. **假设被攻破**：设计系统时假设攻击者已突破外围防线
6. **持续监控**：安全是持续过程，不是一次性检查
7. **修复验证**：每次修复后验证漏洞已消除且未引入新问题

## 常见误区

- 避免"安全通过隐蔽"——隐藏 URL 或端点不是安全措施
- 避免信任客户端输入——所有用户输入都应在服务端验证和消毒
- 避免在客户端存储敏感信息——前端存储（localStorage）不安全
- 避免自制加密算法——始终使用经过同行评审的标准算法
- 避免忽略传递性依赖——直接依赖安全不代表传递性依赖安全
- 避免日志中记录敏感数据——日志文件可能被多人访问
- 避免将安全检查仅作为上线前形式——安全应融入开发流程
- 避免过度依赖自动化工具——工具无法发现逻辑层面的安全漏洞

## 免责声明

本技能提供安全审计的分析框架和建议，基于静态代码分析和已知漏洞模式匹配。审计结果不替代专业渗透测试、动态应用安全测试（DAST）或完整的安全评估。安全审计中发现的 Critical 和 High 级别问题应由专业安全工程师确认和修复。所有安全决策应结合威胁建模、风险评估和业务上下文综合判断。

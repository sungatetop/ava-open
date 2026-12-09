---
name: code-quality
description: 全面的代码质量审查技能，涵盖代码异味检测、SOLID 原则检查、复杂度分析、命名规范审查、DRY 违规识别、死代码检测和测试质量评估。
when_to_use: 当用户请求代码审查、代码质量分析、代码异味检测、SOLID 原则检查、复杂度分析、重构建议、测试质量评估，或需要识别反模式和技术债务时使用。
allowed-tools: ["Read", "Write", "Bash", "Grep", "Glob"]
model: inherit
user-invocable: true
context: inline
version: 0.1.0
---

# 代码质量审查技能

当需要对代码库进行全面质量分析时使用本技能。本技能提供结构化的审查框架，涵盖代码异味检测、设计原则评估、复杂度度量、命名规范审计和测试质量分析，最终生成带有严重性分级和重构优先级的结构化报告。

## 触发模式

当用户出现以下请求时激活本技能：
- 请求审查代码质量或分析代码健康度
- 需要检测代码异味（code smells）或反模式（anti-patterns）
- 要求评估 SOLID 原则合规性
- 需要分析代码复杂度（圈复杂度、认知复杂度）
- 要求审查命名规范或代码可读性
- 需要识别重复代码或 DRY 违规
- 要求评估测试覆盖率和测试质量
- 需要制定重构计划或技术债务清理方案
- 在 Pull Request 合并前进行质量预检

## 结构化审查框架

### 第一步：代码异味目录检查

系统性扫描以下常见代码异味类别：

#### 1. God Class（上帝类）

**识别标准**：单个类承担过多职责，方法数和代码行数远超合理范围

**检测方法**：
- 统计类的方法数量：超过 15-20 个公共方法即为警告
- 统计类的代码行数：超过 300-500 行即为警告
- 分析类的职责数量：是否存在多个不相关的功能域

**示例（Java）**:
```java
// 反面示例：God Class
public class UserManager {
    // 用户认证职责
    public boolean authenticate(String username, String password) { ... }
    public void resetPassword(String email) { ... }
    public Token generateToken(User user) { ... }
    
    // 用户数据存储职责
    public void saveToDatabase(User user) { ... }
    public User loadFromDatabase(String id) { ... }
    public void deleteFromDatabase(String id) { ... }
    
    // 邮件发送职责
    public void sendWelcomeEmail(User user) { ... }
    public void sendNotification(String email, String message) { ... }
    
    // 日志记录职责
    public void logAction(String action, String userId) { ... }
    public void generateAuditReport() { ... }
    
    // 还有 20+ 个方法...
}
```

**重构建议**：按职责拆分为 `AuthenticationService`、`UserRepository`、`EmailService`、`AuditLogger`

#### 2. Feature Envy（特性依恋）

**识别标准**：方法对其他类的数据操作比自身类的数据更多

**检测方法**：
- 统计方法中对外部对象 getter 的调用次数
- 如果外部属性访问 > 自身属性访问，则标记为 Feature Envy

**示例（Python）**:
```python
# 反面示例：Feature Envy
class OrderReport:
    def format_address(self, order):
        # 大量访问 order 和 order.customer 的数据
        return f"{order.customer.first_name} {order.customer.last_name}\n" \
               f"{order.shipping_address.street}\n" \
               f"{order.shipping_address.city}, {order.shipping_address.state} " \
               f"{order.shipping_address.zip_code}\n" \
               f"{order.shipping_address.country}"
```

**重构建议**：将 `format_address` 方法移动到 `ShippingAddress` 或 `Customer` 类中

#### 3. Long Method（过长方法）

**识别标准**：方法体超过 25-30 行，或嵌套层级超过 3-4 层

**检测方法**：
- 统计方法有效代码行数（排除空行和注释）
- 统计最大嵌套深度
- 检查方法是否同时执行查询和修改（Command-Query Separation 违规）

**示例（JavaScript）**:
```javascript
// 反面示例：Long Method（50+ 行，嵌套 4 层）
function processOrder(order) {
    if (order.items.length > 0) {
        let total = 0;
        for (let i = 0; i < order.items.length; i++) {
            if (order.items[i].quantity > 0) {
                let price = order.items[i].price;
                if (order.customer.isVip) {
                    price = price * 0.9;
                }
                if (order.items[i].category === 'electronics') {
                    price = price * 1.05; // 税费
                }
                total += price * order.items[i].quantity;
            }
        }
        if (total > 100) {
            order.shipping = 'free';
        } else {
            order.shipping = 'standard';
        }
        // ... 还有 30 行代码
    }
}
```

**重构建议**：提取子方法 `calculateItemPrice()`、`applyDiscount()`、`determineShipping()`

#### 4. Large Class（过大类）

**识别标准**：类文件超过 500 行，或包含超过 10 个实例变量

**检测方法**：
- 文件行数统计
- 实例变量计数
- 公共方法数量统计
- 类的扇入/扇出分析

#### 5. Data Clumps（数据泥团）

**识别标准**：多个方法或类中反复出现相同的 3+ 个参数组合

**检测方法**：
- 扫描方法签名中的参数模式
- 识别在不同方法中重复出现的参数组合

**示例**:
```java
// 反面示例：Data Clumps - start, end, timezone 反复一起出现
public Report generateReport(Date start, Date end, String timezone, String format) { ... }
public void scheduleReport(Date start, Date end, String timezone, String cron) { ... }
public List<Event> getEvents(Date start, Date end, String timezone, String userId) { ... }
```

**重构建议**：提取 `DateRange` 或 `TimeWindow` 值对象封装 `start`、`end`、`timezone`

#### 6. Primitive Obsession（基本类型偏执）

**识别标准**：使用原始类型（String、int、boolean）表示领域概念

**检测方法**：
- 识别使用 String 表示邮箱、电话、地址等结构化数据
- 识别使用 int/long 表示金额、ID 等有业务含义的值
- 识别使用多个 boolean 参数表示状态

**示例**:
```python
# 反面示例：Primitive Obsession
def create_user(name: str, email: str, phone: str, age: int) -> dict:
    # email 没有验证格式
    # phone 没有验证格式
    # age 没有范围校验
    pass

# 正面示例：使用值对象
class Email:
    def __init__(self, value: str):
        if not re.match(r'^[\w.+-]+@[\w-]+\.[\w.]+$', value):
            raise ValueError(f"无效的邮箱地址: {value}")
        self.value = value
```

#### 7. 其他代码异味清单

| 代码异味 | 描述 | 检测指标 |
|---------|------|---------|
| Shotgun Surgery（散弹式修改） | 一个变更需要修改多个类 | 变更影响分析，跨类修改频率 |
| Divergent Change（发散式变化） | 一个类因不同原因被频繁修改 | 类的修改历史和变更原因分类 |
| Lazy Class（懒惰类） | 类的功能太少，不值得存在 | 方法数 <= 2 且无继承需求 |
| Speculative Generality（投机泛化） | 未使用的抽象接口或预留扩展点 | 接口实现数 = 1，未使用的泛型参数 |
| Middle Man（中间人） | 类的大部分方法仅委托给其他类 | 委托方法占比 > 50% |
| Inappropriate Intimacy（不当亲密） | 两个类过度依赖对方内部实现 | 类间双向方法调用频率 |
| Alternative Classes with Different Interfaces | 功能相同但接口不同的类 | 方法签名相似度分析 |
| Incomplete Library Class | 库类无法满足需求，被迫打补丁 | 工具类的使用模式和包装代码 |

### 第二步：SOLID 原则合规检查

#### S - 单一职责原则（Single Responsibility Principle）

**检查标准**：每个类/模块应该只有一个变更的原因

**具体检查项**：
1. 类是否同时包含业务逻辑和数据访问逻辑？
2. 类是否同时处理多个业务领域的关注点？
3. 描述类的功能时是否需要使用"和"字连接？
4. 类的修改原因是否超过一个？

**代码示例**:
```python
# 违反 SRP：同时负责数据持久化和业务逻辑
class UserService:
    def calculate_discount(self, user, order_total):
        """业务逻辑：计算折扣"""
        if user.loyalty_tier == 'gold':
            return order_total * 0.15
        elif user.loyalty_tier == 'silver':
            return order_total * 0.10
        return 0

    def save_user(self, user):
        """数据访问：保存到数据库"""
        cursor = self.db.connection.cursor()
        cursor.execute("INSERT INTO users ...", (user.name, user.email))
        self.db.connection.commit()

# 符合 SRP：分离职责
class DiscountCalculator:
    def calculate_discount(self, user, order_total):
        ...

class UserRepository:
    def save(self, user):
        ...
```

#### O - 开闭原则（Open/Closed Principle）

**检查标准**：软件实体应对扩展开放，对修改关闭

**具体检查项**：
1. 添加新功能时是否需要修改现有代码？
2. 是否存在大量 if-else 或 switch-case 判断类型？
3. 是否使用策略模式或工厂模式替代条件分支？

**代码示例**:
```java
// 违反 OCP：添加新支付方式需要修改现有方法
public class PaymentProcessor {
    public void process(Payment payment) {
        if (payment.type.equals("credit_card")) {
            // 信用卡处理逻辑
        } else if (payment.type.equals("paypal")) {
            // PayPal 处理逻辑
        } else if (payment.type.equals("crypto")) {
            // 需要修改此类添加新分支
        }
    }
}

// 符合 OCP：通过策略接口扩展
public interface PaymentStrategy {
    void process(Payment payment);
}
public class CreditCardStrategy implements PaymentStrategy { ... }
public class PayPalStrategy implements PaymentStrategy { ... }
// 新增加密货币只需添加新策略类，无需修改现有代码
```

#### L - 里氏替换原则（Liskov Substitution Principle）

**检查标准**：子类应能替换父类而不影响程序正确性

**具体检查项**：
1. 子类是否缩窄了父类方法的输入参数类型？
2. 子类是否扩大了父类方法的异常声明？
3. 子类是否改变了父类方法的预期行为（如返回不应该返回的值）？
4. 子类方法是否添加了父类没有的前置条件？

**代码示例**:
```python
# 违反 LSP：Square 继承 Rectangle 但改变了行为
class Rectangle:
    def set_width(self, width): self.width = width
    def set_height(self, height): self.height = height
    def area(self): return self.width * self.height

class Square(Rectangle):
    def set_width(self, width):
        self.width = width
        self.height = width  # 强制 width = height，违反了 Rectangle 的契约
    def set_height(self, height):
        self.width = height
        self.height = height

# 测试会失败：
rect = Square()
rect.set_width(5)
rect.set_height(10)
assert rect.area() == 50  # 实际为 100！
```

#### I - 接口隔离原则（Interface Segregation Principle）

**检查标准**：客户端不应被迫依赖其不使用的接口

**具体检查项**：
1. 接口是否包含超过 5-7 个方法？
2. 实现类是否被迫实现其不需要的方法（抛出 `NotImplementedError`）？
3. 是否存在"胖接口"可以拆分为更小的角色接口？

#### D - 依赖反转原则（Dependency Inversion Principle）

**检查标准**：高层模块不应依赖低层模块，两者都应依赖抽象

**具体检查项**：
1. 高层类是否直接实例化低层类（`new` 关键字）？
2. 是否通过构造函数或方法注入依赖？
3. 是否使用接口或抽象类定义依赖关系？

**代码示例**:
```typescript
// 违反 DIP：高层模块直接依赖低层实现
class OrderService {
    private db = new MySQLDatabase(); // 硬编码依赖
    saveOrder(order: Order) {
        this.db.execute("INSERT INTO orders ...", order);
    }
}

// 符合 DIP：通过抽象接口注入依赖
interface Database {
    execute(query: string, params: any): void;
}
class OrderService {
    constructor(private db: Database) {} // 依赖注入
    saveOrder(order: Order) {
        this.db.execute("INSERT INTO orders ...", order);
    }
}
```

### 第三步：复杂度分析

#### 圈复杂度（Cyclomatic Complexity）

**定义**：衡量代码中独立执行路径的数量

**计算方法**：
- `M = E - N + 2P`（E = 边数, N = 节点数, P = 连通分量数）
- 简化计算：`M = 1 + 决策点数`（if、else if、for、while、case、catch、&&、||）

**评分标准**：

| 圈复杂度 | 风险等级 | 可测试性 | 维护建议 |
|---------|---------|---------|---------|
| 1-5 | 低 | 优秀 | 无需修改 |
| 6-10 | 中 | 良好 | 考虑简化 |
| 11-20 | 高 | 困难 | 建议重构 |
| 21-50 | 极高 | 极难 | 必须重构 |
| >50 | 危险 | 几乎不可测试 | 紧急重构 |

#### 认知复杂度（Cognitive Complexity）

**定义**：衡量代码对人类理解者的认知负担

**与圈复杂度的区别**：
- 圈复杂度不区分嵌套和非嵌套分支
- 认知复杂度对嵌套结构施加递增惩罚

**计分规则**：
- 基本分支（if、else if、else、switch）：+1
- 嵌套每增加一层：额外 +1（嵌套惩罚）
- 布尔运算符序列（&&、||）：+1

**示例**:
```javascript
function analyze(data) {              // 基础复杂度：0
    if (data.isValid) {               // +1（基本分支）
        for (let item of data.list) { // +2（循环 + 1 层嵌套）
            if (item.type === 'A') {  // +3（分支 + 2 层嵌套）
                if (item.active) {    // +4（分支 + 3 层嵌套）
                    process(item);
                }
            }
        }
    }
    return result;
}
// 认知复杂度 = 0 + 1 + 2 + 3 + 4 = 10
```

#### 嵌套深度分析

**阈值标准**：
- 1-2 层嵌套：正常，可读性良好
- 3-4 层嵌套：警告，建议使用 Guard Clause 提前返回
- 5+ 层嵌套：严重，必须重构（提取方法或扁平化逻辑）

**重构技术**：
- Guard Clause（卫语句）：提前返回消除 else 分支
- 提取方法：将嵌套逻辑提取为命名良好的子方法
- 策略模式：用多态替代多层条件判断

### 第四步：命名规范审查

#### 审查维度

| 维度 | 评估标准 | 示例 |
|-----|---------|------|
| 语义清晰度 | 名称是否准确描述用途或含义 | `userData` -> `activeUserList` |
| 长度适当性 | 名称长度是否与作用域匹配 | 局部变量 `i` 可接受，全局变量 `i` 不可接受 |
| 一致性 | 是否遵循项目约定的命名风格 | camelCase、snake_case、PascalCase 统一 |
| 误导性 | 名称是否暗示错误的类型或行为 | `getUserList()` 返回单个 User |
| 缩写使用 | 是否使用不常见的缩写 | `usrCtrl` -> `userController` |
| 布尔命名 | 布尔变量/方法是否使用 is/has/can/should 前缀 | `active` -> `isActive` |

#### 各类命名检查清单

**变量命名**：
- 是否避免单字母变量（循环变量除外）
- 是否避免缩写和首字母缩略词
- 集合变量是否使用复数形式（`users` 而非 `user`）
- 布尔变量是否以 is/has/can/should 开头

**函数命名**：
- 是否以动词开头（get、set、create、delete、validate、calculate）
- 名称是否描述了"做什么"而非"怎么做"
- 查询函数是否避免副作用命名（`getUser` 不应修改数据）
- 函数名长度是否控制在 3-5 个单词

**类命名**：
- 是否使用名词或名词短语
- 是否使用 PascalCase
- 抽象类是否以 Abstract/Base 开头或以 Service/Factory/Handler 结尾
- 是否避免泛化名称（`Manager`、`Handler`、`Processor` 除非确实通用）

### 第五步：DRY 违规检测

#### 重复代码识别方法

1. **精确重复**：完全相同的代码块出现 2+ 次
2. **近似重复**：结构相似但变量名不同的代码块
3. **模式重复**：相同的算法逻辑用不同方式实现
4. **知识重复**：相同的业务规则在不同位置定义

**检测策略**：
- 扫描超过 6 行的相似代码块
- 识别重复的控制流结构
- 检查跨文件的相似函数签名和实现
- 查找重复的配置值和常量

**量化指标**：
- 重复率 = 重复代码行数 / 总代码行数
- 目标：重复率 < 5%
- 警告阈值：重复率 > 10%
- 严重阈值：重复率 > 20%

### 第六步：死代码识别

#### 死代码分类

| 类型 | 描述 | 检测方法 |
|-----|------|---------|
| 未使用的导入 | import/require 但未引用的模块 | 静态引用分析 |
| 未使用的变量 | 声明但从未读取的变量 | 变量引用追踪 |
| 未使用的函数/方法 | 定义但从未被调用的函数 | 调用图分析 |
| 不可达代码 | 控制流永远无法到达的代码块 | 控制流分析 |
| 注释掉的代码 | 被注释而非删除的旧代码 | 注释内容模式匹配 |
| 废弃的配置 | 不再使用的配置项或环境变量 | 配置引用交叉检查 |

### 第七步：测试质量审查

#### 测试覆盖率评估

- **行覆盖率**：被执行到的代码行比例（目标 > 80%）
- **分支覆盖率**：被覆盖到的条件分支比例（目标 > 70%）
- **函数覆盖率**：被调用到的函数比例（目标 > 90%）

#### 测试质量指标

| 指标 | 描述 | 目标值 |
|-----|------|-------|
| 断言密度 | 每个测试方法的平均断言数 | >= 2 |
| 测试命名 | 是否描述被测行为和预期结果 | 遵循 Given-When-Then 或 describe-it 模式 |
| 测试隔离 | 测试之间是否共享状态 | 每个测试独立运行 |
| 边界用例 | 是否覆盖边界值和异常路径 | 覆盖空值、极值、错误输入 |
| 测试速度 | 单元测试执行时间 | 单个测试 < 100ms |
| 脆弱测试 | 是否依赖外部环境或执行顺序 | 无外部依赖 |

#### 测试反模式检测

- **测试无断言**：测试方法执行代码但不验证结果
- **断言过少**：一个测试覆盖过多行为但断言不足
- **过度 Mock**：Mock 了所有依赖导致测试失去意义
- **测试重复**：多个测试验证相同的行为
- **测试耦合**：测试依赖其他测试的执行结果或顺序

### 第八步：重构优先级矩阵

基于**影响度**和**工作量**两个维度，将所有发现的问题分类：

**重构优先级矩阵**：

|  | 低工作量（< 2h） | 中工作量（2-8h） | 高工作量（> 8h） |
|--|-----------------|-----------------|-----------------|
| **高影响** | Quick Win - 立即修复 | Major Project - 优先排期 | Strategic Initiative - 规划资源 |
| **中影响** | Fill-in - 见缝插针 | Consider - 评估后决定 | Defer - 延后处理 |
| **低影响** | Nice-to-have - 有余力时做 | Low Priority - 低优先级 | Ignore - 暂不处理 |

**影响度评估标准**：
- **高影响**：影响核心业务逻辑、频繁修改的模块、高复杂度热点
- **中影响**：影响可维护性但不紧急、中等修改频率的模块
- **低影响**：影响范围小、很少修改的代码、边缘功能

## 输出格式

生成结构化的代码质量审查报告：

```markdown
# 代码质量审查报告：[项目/模块名称]

## 审查概览
- **审查范围**：[文件数、代码行数、涉及模块]
- **整体质量评分**：A/B/C/D/F（基于加权综合评分）
- **关键发现数**：Critical: X, Warning: Y, Info: Z, Suggestion: W

## 严重性定义

| 级别 | 含义 | 处理要求 |
|-----|------|---------|
| Critical | 严重缺陷，可能导致 Bug 或安全风险 | 必须在当前迭代修复 |
| Warning | 明显的质量问题，影响可维护性 | 应在下一个迭代修复 |
| Info | 值得关注的改进点 | 建议在后续迭代中处理 |
| Suggestion | 优化建议，可提升代码质量 | 有余力时处理 |

## 代码异味分析

### 发现摘要
| 代码异味类型 | 数量 | 严重性 | 涉及文件 |
|-------------|------|-------|---------|
| [异味类型] | X | Critical/Warning/Info | [文件列表] |

### 详细发现

#### [CRITICAL-001] [异味类型]：[具体描述]
- **位置**：`文件路径:行号`
- **问题**：[详细描述问题]
- **影响**：[对可维护性/可读性的影响]
- **建议**：[具体重构建议，含代码示例]

## SOLID 原则合规评分

| 原则 | 评分 (1-5) | 主要问题 | 改进建议 |
|-----|-----------|---------|---------|
| SRP（单一职责） | X/5 | [问题描述] | [建议] |
| OCP（开闭原则） | X/5 | [问题描述] | [建议] |
| LSP（里氏替换） | X/5 | [问题描述] | [建议] |
| ISP（接口隔离） | X/5 | [问题描述] | [建议] |
| DIP（依赖反转） | X/5 | [问题描述] | [建议] |

## 复杂度分析

### 复杂度热力图
| 模块/文件 | 圈复杂度 | 认知复杂度 | 最大嵌套 | 风险等级 |
|----------|---------|-----------|---------|---------|
| [文件] | X | X | X | Low/Med/High/Critical |

### 高复杂度方法 Top 5
1. `方法名` - 圈复杂度: X, 认知复杂度: X - [重构建议]

## 命名规范审查

### 统计摘要
- 问题命名数量：X
- 涉及文件：X
- 主要问题类型：[语义不清/缩写/不一致/误导性]

### 典型问题
| 原始命名 | 建议命名 | 原因 |
|---------|---------|------|
| [原名] | [建议] | [原因] |

## DRY 违规分析
- 重复代码率：X%（目标 < 5%）
- 重复代码块数量：X
- 主要重复模式：[描述]

## 死代码统计
| 类型 | 数量 | 涉及文件 |
|-----|------|---------|
| 未使用的导入 | X | [文件列表] |
| 未使用的变量 | X | [文件列表] |
| 未使用的方法 | X | [文件列表] |
| 注释代码块 | X | [文件列表] |

## 测试质量评估
| 指标 | 当前值 | 目标值 | 状态 |
|-----|-------|-------|------|
| 行覆盖率 | X% | > 80% | Pass/Fail |
| 分支覆盖率 | X% | > 70% | Pass/Fail |
| 断言密度 | X.X | >= 2 | Pass/Fail |
| 测试命名质量 | Good/Fair/Poor | Good | Pass/Fail |

## 重构优先级矩阵

### Quick Wins（立即修复）
1. [具体问题] - 预计工时: Xh - 影响: 高

### Major Projects（优先排期）
1. [具体问题] - 预计工时: Xh - 影响: 高

### 低优先级
1. [具体问题] - 预计工时: Xh - 影响: 低

## 总结与建议
1. [最重要的改进建议]
2. [需要关注的架构层面问题]
3. [推荐的后续审查方向]
```

## 最佳实践

1. **聚焦关键问题**：不要试图一次性修复所有问题，优先处理 Critical 和 Warning 级别
2. **提供代码示例**：每个重构建议都应附带"修改前"和"修改后"的代码对比
3. **考虑上下文**：理解代码存在的业务背景，有些"异味"可能是合理的权衡
4. **渐进式重构**：推荐"童子军原则"——每次修改时让代码变好一点点
5. **量化改进**：用指标（复杂度、重复率、覆盖率）衡量审查前后的变化
6. **尊重作者意图**：审查时理解原作者的设计意图，避免强加个人偏好
7. **测试先行**：重构前确保有足够的测试覆盖，重构后验证测试全部通过

## 常见误区

- 避免将所有长方法都标记为问题——如果方法逻辑清晰，30 行也可以接受
- 避免过度追求"完美"设计——设计应服务于当前需求，而非假想未来
- 避免在没有理解业务逻辑的情况下建议大规模重构
- 避免仅凭代码行数判断质量——100 行清晰代码优于 50 行晦涩代码
- 避免忽略测试代码的质量——测试代码同样需要可维护性
- 避免将风格偏好当作质量问题——使用 Linter 处理风格问题
- 避免脱离团队实际水平提建议——建议应在团队能力范围内可执行

## 免责声明

本技能提供代码质量分析的框架和建议，基于静态代码分析和启发式评估。审查结果不替代专业静态分析工具（如 SonarQube、CodeClimate、ESLint）的完整检测能力。所有重构决策应结合项目上下文、团队能力和业务优先级综合判断。

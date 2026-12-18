//! 会话插话与 follow-up 队列（M9c，设计 `docs/ava-server/modules/subagent/ava-m9-subagent-design.md`
//! §4.5，M5 遗留 `SharedSteeringQueue` 收口；D2 条目化改造对齐 dsh durable
//! inbox 的条目身份模型；Inbox 端口桥接对齐 ava-core D-019/D-021/D-022）。
//!
//! - **双分区**（D-021）：steering（next-step：用户插话 + 系统事件通知，内核
//!   每 step 前 [`ava_harness::Inbox::claim`] 整批取走）与 follow-up（next-turn：
//!   排队用户消息，turn 边界 [`ava_harness::Inbox::claim_next_turn`] 每轮取一条，
//!   D-019 一条一轮）——队列唯一事实源在宿主，内核经端口在确定性边界批量
//!   取走，取消/收尾路径不消费（keepInbox）；
//! - **统一条目**：两队列均为 [`QueueEntry`]（id + [`PendingMessage`] +
//!   journaled 标记），id 服务端生成，供撤回/编辑定位与 `InputQueued` →
//!   `InputInjected` 事件同源配对（id 随消息本体经 `UserMessage::queue_id`
//!   走到 sink）；journaled 标记区分「busy 排队/重启重建」（落 queued
//!   journal，消费时回写 injected 配对与注入溯源）与「空闲直投/系统通知」
//!   （无排队溯源，对齐 `RunInput::queue_id` 的 `None` 语义）；
//! - **完整消息入队**（D4）：附件校验在入队前完成（调用方），条目携带完整内容
//!   块（文本 + 附件），注入时以完整消息进上下文，不再纯文本拍平；
//! - **后台完成通知**：后台命令退出（[`SteeringQueue::notify_background_exit`]）与
//!   后台 worker 子代理完成（[`SteeringQueue::notify_worker_completion`]，payload 含
//!   `agent_id` sidechain 反查键）统一转**插话（next-step）**文本（对齐 claude-code
//!   `<task-notification>` attachments 语义，不扩展 `AgentEvent`）——通知属轮内
//!   提醒，在后续 step 边界注入或轮尾 drain 续命消费；通知不入 journal、
//!   重启后不恢复；
//! - **缓存语义**：无活跃 run 时消息留存队列；run 存活期内经 inbox 端口消费
//!   （轮尾 drain 续命保证不跨轮滞留），run 收尾后残留由宿主 pull-up 拉起新
//!   run 消费；条目持久化与重启恢复见 `session_run::queue_journal`。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use ava_harness::message::{AgentMessage, UserMessage};
use ava_harness::Inbox;
use ava_providers::InputContentBlock;
use futures_util::future::BoxFuture;

/// 排队消息（注入时以完整消息进上下文：文本 + 附件块，D4 入队前 admit）。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PendingMessage {
    pub content: Vec<InputContentBlock>,
    /// meta 消息（通知类条目）：以 user_meta_text 落盘，展示侧过滤不渲染为
    /// 用户气泡（对齐 claude-code `<task-notification>` 非用户输入语义）。
    #[serde(default)]
    pub meta: bool,
}

impl PendingMessage {
    /// 纯文本消息（用户输入，前端渲染为用户气泡）。
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![InputContentBlock::Text { text: text.into() }],
            meta: false,
        }
    }

    /// 纯文本 meta 消息（系统通知，前端不渲染为用户气泡）。
    pub fn meta_text(text: impl Into<String>) -> Self {
        Self {
            content: vec![InputContentBlock::Text { text: text.into() }],
            meta: true,
        }
    }

    /// 拼接全部文本块（事件载荷与预览用；附件块不计）。
    pub fn text_of(&self) -> String {
        blocks_text(&self.content)
    }
}

/// 拼接内容块中的全部文本（与 `session_run` 的 `blocks_text` 同口径，此处
/// 独立实现避免模块反向依赖）。
pub fn blocks_text(blocks: &[InputContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            InputContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 队列条目：id 供撤回/编辑定位与 `InputQueued` → `InputInjected` 事件配对。
#[derive(Debug, Clone, PartialEq)]
pub struct QueueEntry {
    pub id: String,
    pub message: PendingMessage,
    /// 条目是否落过 queued journal：busy 排队提交与 journal 重启重建 = `true`
    /// （消费时回写 injected journal 配对与 `RunInput::queue_id` 注入溯源）；
    /// 空闲直投与系统通知 = `false`（无排队溯源）。
    pub journaled: bool,
}

/// 队列条目快照（只读投影，供 `GET /v1/sessions/{id}/queue` 前端水合）：
/// 刷新/切会话后据此重建 QueueDock，避免排队条目在 UI 上「消失」。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct QueueSnapshotEntry {
    pub id: String,
    /// 通道：`steering`（轮内插话）/ `follow_up`（轮后排队）。
    pub channel: &'static str,
    /// 文本预览（附件块不计，与 `InputQueued` 事件载荷同口径）。
    pub text: String,
}

/// 会话级插话/追加队列（每会话一实例，跨 run 存活）。
pub struct SteeringQueue {
    /// 步间插话：下次 poll 注入（H1 step 化统一 inbox 认领）。
    steering: Mutex<VecDeque<QueueEntry>>,
    /// 轮后追加：busy 中用户提交自动路由至此（交互自动路由 G2——运行中消息
    /// 等待下一轮，turn 边界每轮消费一条），run 停止判定处 poll 续跑。
    follow_up: Mutex<VecDeque<QueueEntry>>,
    /// 投递唤醒：push（任一分区）后 `notify_one`，常驻路径空闲挂起
    /// （[`SteeringQueue::wait_delivery`]）据此唤醒回到循环顶拉取输入。
    wake: tokio::sync::Notify,
    /// 投递序号（每次 push 递增）：[`SteeringQueue::wait_new_delivery`] 的代际
    /// 感知依据——`Notify` 的 `notify_one` 在无等待者时会存储一个许可，run
    /// 期间 push 累积的陈旧许可会让后续挂起立即返回；代际比对滤除 run 期间
    /// 累积的陈旧许可，仅真实新投递触发恢复拉起（keepInbox 语义）。
    delivery_seq: AtomicU64,
}

impl Default for SteeringQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl SteeringQueue {
    pub fn new() -> Self {
        Self {
            steering: Mutex::new(VecDeque::new()),
            follow_up: Mutex::new(VecDeque::new()),
            wake: tokio::sync::Notify::new(),
            delivery_seq: AtomicU64::new(0),
        }
    }

    /// 从条目序列构造（journal 重放恢复专用，`queue_journal::rebuild_queue`）。
    pub fn from_entries(steering: Vec<QueueEntry>, follow_up: Vec<QueueEntry>) -> Self {
        Self {
            steering: Mutex::new(steering.into()),
            follow_up: Mutex::new(follow_up.into()),
            wake: tokio::sync::Notify::new(),
            delivery_seq: AtomicU64::new(0),
        }
    }

    /// 入队一条轮内插话（下次 poll 作为 user 消息注入），返回条目 id。steering
    /// 通道默认不落 queued journal（通知类条目与显式 promote 均重启不恢复，
    /// promoted 条目保留原 journaled 标记）。
    pub fn push_steering(&self, message: PendingMessage) -> String {
        self.push_steering_inner(message, false)
    }

    /// 入队一条轮内插话（journal 标记）：条目随重启 queued journal 重建恢复
    /// （方案 §7，worker 结论通知 busy 排队路径专用；对齐
    /// [`Self::push_follow_up_journaled`] 语义）。journal 记录由调用方落盘
    /// （`queue_journal::record_queued` + `QueueChannel::Steering`），本方法
    /// 仅携带 `journaled` 标记（消费时 `UserMessage::queue_id` 配对注入溯源）。
    pub fn push_steering_journaled(&self, message: PendingMessage) -> String {
        self.push_steering_inner(message, true)
    }

    fn push_steering_inner(&self, message: PendingMessage, journaled: bool) -> String {
        let id = ava_harness::transcript::next_uuid();
        self.steering
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back(QueueEntry {
                id: id.clone(),
                message,
                journaled,
            });
        self.delivery_seq.fetch_add(1, Ordering::Release);
        self.wake.notify_one();
        id
    }

    /// 入队一条轮后追加消息（空闲直投通道：常驻 driver `deliver` 投递，条目
    /// 不落 queued journal，消费时不产生注入溯源），返回条目 id。
    pub fn push_follow_up(&self, message: PendingMessage) -> String {
        self.push_follow_up_inner(message, false)
    }

    /// 入队一条轮后追加消息（busy 排队通道：运行中用户提交经 `start_run`
    /// 忙碌裁决自动路由并落 queued journal 供重启恢复；轮边界消费时经
    /// `UserMessage::queue_id` 回写 injected 配对与注入溯源），返回条目 id。
    pub fn push_follow_up_journaled(&self, message: PendingMessage) -> String {
        self.push_follow_up_inner(message, true)
    }

    fn push_follow_up_inner(&self, message: PendingMessage, journaled: bool) -> String {
        let id = ava_harness::transcript::next_uuid();
        self.follow_up
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back(QueueEntry {
                id: id.clone(),
                message,
                journaled,
            });
        self.delivery_seq.fetch_add(1, Ordering::Release);
        self.wake.notify_one();
        id
    }

    /// 撤回尚未注入的条目（`item_id` 定位，双队列查找）。已注入 / 不存在 → `false`。
    pub fn cancel(&self, item_id: &str) -> bool {
        let mut steering = self
            .steering
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(pos) = steering.iter().position(|e| e.id == item_id) {
            steering.remove(pos);
            return true;
        }
        let mut follow_up = self
            .follow_up
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match follow_up.iter().position(|e| e.id == item_id) {
            Some(pos) => {
                follow_up.remove(pos);
                true
            }
            None => false,
        }
    }

    /// 编辑尚未注入的条目内容（`item_id` 定位，保持队列顺序；双队列查找）。
    pub fn edit(&self, item_id: &str, message: PendingMessage) -> bool {
        let mut steering = self
            .steering
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(item) = steering.iter_mut().find(|e| e.id == item_id) {
            item.message = message;
            return true;
        }
        let mut follow_up = self
            .follow_up
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match follow_up.iter_mut().find(|e| e.id == item_id) {
            Some(item) => {
                item.message = message;
                true
            }
            None => false,
        }
    }

    /// 提升排队条目为轮内插话（follow_up → steering，保持 id 与内容；仅运行
    /// 中有意义——空闲时排队条目会在 run 停止判定处自然消费）。
    /// 返回条目内容（事件载荷用）；未命中 → `None`。
    pub fn promote(&self, item_id: &str) -> Option<PendingMessage> {
        let entry = {
            let mut follow_up = self
                .follow_up
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let pos = follow_up.iter().position(|e| e.id == item_id)?;
            follow_up.remove(pos)?
        };
        self.steering
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back(entry.clone());
        Some(entry.message)
    }

    /// 后台命令退出 → 插话通知（对齐 claude-code `<task-notification>`；
    /// `exit_code = None` 表示被终止）。生产接线：`sessions::background_notify`
    /// 统一投递层（双通道：空闲唤醒 / busy 插话）消费 [`background_exit_notice_text`]；
    /// 本方法为无投递层场景的直推降级。通知属轮内提醒：经 steering 通道同 turn
    /// 续步注入，不开启新轮。通知类条目不入 journal（重启后不恢复）。
    pub fn notify_background_exit(&self, task_id: &str, command: &str, exit_code: Option<i32>) {
        // 直推降级无输出环访问，不带尾部预览（生产走 SettledEvent 随带）。
        let text =
            background_exit_notice_text(task_id, command, exit_code, /*output_tail*/ None);
        self.push_steering(PendingMessage::meta_text(text));
    }

    /// 后台 worker 子代理完成 → 插话通知（payload 含 `agent_id` sidechain
    /// 反查键；`status` = completed / failed）。生产接线同上：通知经统一投递层
    /// 消费 [`worker_completion_notice_text`]，本方法为直推降级。通知属轮内
    /// 提醒：经 steering 通道同 turn 续步注入，不开启新轮。通知类条目不入 journal。
    pub fn notify_worker_completion(
        &self,
        task_id: &str,
        agent_id: Option<&str>,
        status: &str,
        output: &str,
    ) {
        let text = worker_completion_notice_text(task_id, agent_id, status, output);
        self.push_steering(PendingMessage::meta_text(text));
    }

    /// 取出全部未注入插话（返回即出队；整批返回，由内核在 step 边界整批
    /// 认领注入）。条目 id 经 `UserMessage::queue_id` 随消息本体走，供 sink 配对。
    pub fn take_steering(&self) -> Vec<AgentMessage> {
        let drained: Vec<QueueEntry> = std::mem::take(
            &mut *self
                .steering
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
        .into();
        drained.into_iter().map(entry_to_agent_message).collect()
    }

    /// 取出全部未注入 follow-up（返回即出队；journal 断言与测试用）。
    pub fn take_follow_up(&self) -> Vec<AgentMessage> {
        let drained: Vec<QueueEntry> = std::mem::take(
            &mut *self
                .follow_up
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
        .into();
        drained.into_iter().map(entry_to_agent_message).collect()
    }

    /// 取出一条 follow-up 条目（run 收尾 pull-up 消费：转新 run 主输入）。
    pub fn pop_follow_up_entry(&self) -> Option<QueueEntry> {
        self.follow_up
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
    }

    /// 预览队首 follow-up 条目（不消费）：turn 边界覆盖槽刷新用——先于内核
    /// `claim_next_turn` 预读条目 id 查投递侧表写 turn 覆盖槽，内核随后消费
    /// 条目本体。只 peek follow-up（与 `claim_next_turn` 的消费面对齐）：
    /// steering 属 step 边界注入 / 轮尾续命，不构成轮输入。
    pub fn peek_follow_up(&self) -> Option<QueueEntry> {
        self.follow_up
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .front()
            .cloned()
    }

    /// 取出全部未注入插话条目（run 收尾 pull-up 消费；保留条目身份与 meta 标志）。
    pub fn take_steering_entries(&self) -> Vec<QueueEntry> {
        std::mem::take(
            &mut *self
                .steering
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
        .into()
    }

    /// 双队列未消费条目快照（只读，不消费）：前端刷新/切会话后重建 QueueDock
    /// （B-3 队列恢复）。meta 通知类条目不返回——它们不是用户可见的排队消息。
    /// 顺序 = 消费顺序（steering 在前，follow_up 在后）。
    pub fn snapshot(&self) -> Vec<QueueSnapshotEntry> {
        let steering = self
            .steering
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let follow_up = self
            .follow_up
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        steering
            .iter()
            .filter(|e| !e.message.meta)
            .map(|e| QueueSnapshotEntry {
                id: e.id.clone(),
                channel: "steering",
                text: e.message.text_of(),
            })
            .chain(
                follow_up
                    .iter()
                    .filter(|e| !e.message.meta)
                    .map(|e| QueueSnapshotEntry {
                        id: e.id.clone(),
                        channel: "follow_up",
                        text: e.message.text_of(),
                    }),
            )
            .collect()
    }

    /// 双队列未消费条目总数（steering + follow_up；butler 进度查询的队列
    /// 深度读点，纯内存计数）。
    pub fn queue_depth(&self) -> usize {
        self.steering
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
            + self
                .follow_up
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len()
    }

    /// 双分区是否仍有待消费条目（run 收尾 pull-up 判定用）。
    pub fn is_empty(&self) -> bool {
        self.steering
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
            && self
                .follow_up
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
    }

    /// 空闲挂起点（常驻路径外层循环）：队列任一分区 push 后唤醒。`notify_one`
    /// 在 push 持锁后调用，与挂起方的锁序无交叉（挂起方仅消费令牌），无丢失
    /// 唤醒窗口——push 先于 wait 的令牌在 wait 首次消费即返回。
    pub async fn wait_delivery(&self) {
        self.wake.notified().await;
    }

    /// 当前投递序号（[`SteeringQueue::wait_new_delivery`] 的 `since` 基线读取点；
    /// 在进入等待前读取，涵盖此前全部 push——含 run 期间累积的陈旧许可对应批次）。
    pub fn delivery_seq(&self) -> u64 {
        self.delivery_seq.load(Ordering::Acquire)
    }

    /// 代际感知挂起点：等待一次**序号大于 `since` 的新投递**（循环吞掉 `Notify`
    /// 陈旧许可对应的即时返回，直到投递序号推进）。cancel 中止（keepInbox）后
    /// driver 恢复拉起仅由此触发——run 期间 push 累积的陈旧许可不触发拉起，
    /// 排队条目留队；中止后真实新投递（序号推进越过 `since`）正常唤醒。
    pub async fn wait_new_delivery(&self, since: u64) {
        loop {
            self.wake.notified().await;
            if self.delivery_seq.load(Ordering::Acquire) > since {
                return;
            }
        }
    }
}

/// harness Inbox 端口实现（D-021 双分区桥接）：steering = next-step（内核每
/// step 前 claim 整批），follow-up = next-turn（turn 边界每轮取一条，D-019）。
/// drain 语义同 claim——只取已排队消息；易失投影（reminder bus / slot 快照）
/// 留在 `prepare_step` 钩子，不经本端口（D-022）。
impl Inbox for SteeringQueue {
    fn claim(&self) -> BoxFuture<'_, Vec<AgentMessage>> {
        Box::pin(async { self.take_steering() })
    }

    fn claim_next_turn(&self) -> BoxFuture<'_, Vec<AgentMessage>> {
        Box::pin(async {
            let entry = self
                .follow_up
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pop_front();
            entry.map(entry_to_agent_message).into_iter().collect()
        })
    }

    fn has_pending(&self) -> bool {
        !self.is_empty()
    }
}

/// 条目 → 注入消息：完整内容块 + 溯源 id（`InputInjected` / journal 配对键）；
/// meta 标志随条目透传（通知类落盘 user_meta_text，前端不渲染）。
pub(crate) fn entry_to_agent_message(entry: QueueEntry) -> AgentMessage {
    AgentMessage::User(UserMessage {
        content: entry.message.content,
        meta: entry.message.meta,
        queue_id: Some(entry.id),
    })
}

/// 完成通知首行防误解 banner（对齐 Trae `[SYSTEM NOTIFICATION - NOT USER
/// INPUT]`）：声明本条为系统通知而非用户输入，防止模型把它当作对任何待答
/// 问题的回应或用户新指令继续执行（真实任务实测曾有模型把失败通知当作
/// 「已完成」答复而触发一整轮探针复验支线）。
const NOTICE_BANNER: &str = "[系统通知：非用户输入，不构成对任何待答问题的回应]";

/// 后台命令退出通知文案（单一来源）：`SteeringQueue::notify_background_exit`
/// 直推降级与 `sessions::background_notify` 双通道投递层共用同一文案。
///
/// - 首行防误解 banner（对齐 Trae），随后 `<task-notification>` 标签包裹；
/// - 状态词与退出结果严格一致：`Some(0)` → 成功完成 / `Some(非 0)` → 失败
///   （退出码 N）/ `None` → 被终止——避免「已完成（退出码 1）」式矛盾措辞；
/// - `output_tail`：settle 输出尾部预览（≤1KB，随 SettledEvent 带出），内嵌
///   于通知；直推降级路径无环访问，传 `None` 仅留完整输出指针。
pub fn background_exit_notice_text(
    task_id: &str,
    command: &str,
    exit_code: Option<i32>,
    output_tail: Option<&str>,
) -> String {
    let status = match exit_code {
        Some(0) => "成功完成".to_owned(),
        Some(code) => format!("失败（退出码 {code}）"),
        None => "被终止".to_owned(),
    };
    let preview = output_tail
        .map(|tail| format!("输出预览（尾部）：\n{tail}\n"))
        .unwrap_or_default();
    format!(
        "{NOTICE_BANNER}\n<task-notification>\n后台任务 #{task_id} {status}。\n命令：{command}\n{preview}\
         如需查看完整输出，调用 BackgroundShell 的 output action（task_id={task_id}）。\n</task-notification>"
    )
}

/// 后台 worker 子代理完成通知文案（单一来源）：`notify_worker_completion`
/// 直推降级与 `sessions::background_notify` 双通道投递层共用同一文案。首行
/// 防误解 banner（对齐 Trae），`status` / 结论 output 由调用方给定原样内嵌。
pub fn worker_completion_notice_text(
    task_id: &str,
    agent_id: Option<&str>,
    status: &str,
    output: &str,
) -> String {
    let agent = agent_id
        .map(|id| format!("\nagent_id：{id}"))
        .unwrap_or_default();
    format!(
        "{NOTICE_BANNER}\n<task-notification>\n后台 worker 任务 #{task_id} {status}。{agent}\n结果：{output}\n</task-notification>"
    )
}

#[cfg(test)]
#[path = "steering_tests.rs"]
mod tests;

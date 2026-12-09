//! `listener` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::sync::{Arc, Mutex};

use ava_providers::ToolCall;

use crate::event::AgentEvent;
use crate::listener::{
    ClaimedInput, Listener, ListenerCtx, PreStepDecision, ToolAdmission,
};
use crate::message::AgentMessage;
use crate::waterfall::{Next, fold};

/// 记录 on_event 观测的纯观测 listener。
struct Recorder {
    events: Arc<Mutex<Vec<String>>>,
}

impl Listener for Recorder {
    fn on_event(&self, _ctx: &ListenerCtx, event: &AgentEvent) {
        let label = match event {
            AgentEvent::TurnStart { .. } => "turn_start".to_string(),
            AgentEvent::StepStart { .. } => "step_start".to_string(),
            _ => "other".to_string(),
        };
        self.events.lock().unwrap().push(label);
    }
}

/// pre_step 透传 listener（记录进入/退出，演示洋葱 LIFO 穿透）。
struct Layer {
    entered: Arc<Mutex<Vec<String>>>,
    tag: &'static str,
}

impl Listener for Layer {
    fn pre_step(
        &self,
        _ctx: ListenerCtx,
        input: ClaimedInput,
        next: Next<ClaimedInput, PreStepDecision>,
    ) -> crate::waterfall::BoxFuture<PreStepDecision> {
        let tag = self.tag;
        let entered = Arc::clone(&self.entered);
        Box::pin(async move {
            entered.lock().unwrap().push(format!("enter:{tag}"));
            let decision = next(input).await;
            entered.lock().unwrap().push(format!("exit:{tag}"));
            decision
        })
    }
}

/// 拦截 listener：不调 next，直接 Reject。
struct Blocker;

impl Listener for Blocker {
    fn pre_step(
        &self,
        _ctx: ListenerCtx,
        _input: ClaimedInput,
        _next: Next<ClaimedInput, PreStepDecision>,
    ) -> crate::waterfall::BoxFuture<PreStepDecision> {
        Box::pin(async { PreStepDecision::Reject { reason: "blocked".to_string() } })
    }
}

fn ctx() -> ListenerCtx {
    ListenerCtx::new("StepPreparing", 1, 1, "test-model")
}

#[test]
fn on_event_fanout_observes_all() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let recorder = Arc::new(Recorder { events: Arc::clone(&events) }) as Arc<dyn Listener>;
    let ctx = ctx();
    crate::listener::fanout_contained(&[Arc::clone(&recorder)], &ctx, &AgentEvent::TurnStart { turn: 1 });
    crate::listener::fanout_contained(&[recorder], &ctx, &AgentEvent::StepStart { turn: 1, step: 1 });
    let got = events.lock().unwrap();
    assert_eq!(*got, vec!["turn_start".to_string(), "step_start".to_string()]);
}

#[tokio::test]
async fn fold_lifo_penetration() {
    let entered = Arc::new(Mutex::new(Vec::new()));
    let outer = Arc::new(Layer { entered: Arc::clone(&entered), tag: "outer" }) as Arc<dyn Listener>;
    let inner = Arc::new(Layer { entered: Arc::clone(&entered), tag: "inner" }) as Arc<dyn Listener>;

    let input = ClaimedInput {
        turn: 1,
        step: 1,
        next_seq: 0,
        messages: vec![AgentMessage::user_text("hi")],
    };
    let decision = fold(
        &[outer, inner],
        ctx(),
        input,
        |input| Box::pin(async move { PreStepDecision::Enter { messages: input.messages } }),
        |listener, ctx, input, next| listener.pre_step(ctx, input, next),
    )
    .await;

    let order = entered.lock().unwrap();
    assert_eq!(
        *order,
        vec![
            "enter:outer".to_string(),
            "enter:inner".to_string(),
            "exit:inner".to_string(),
            "exit:outer".to_string(),
        ]
    );
    match decision {
        PreStepDecision::Enter { messages } => assert_eq!(messages.len(), 1),
        _ => panic!("expected Enter"),
    }
}

#[tokio::test]
async fn fold_blocker_short_circuits_inner() {
    let entered = Arc::new(Mutex::new(Vec::new()));
    let blocker = Arc::new(Blocker) as Arc<dyn Listener>;
    let inner = Arc::new(Layer { entered: Arc::clone(&entered), tag: "inner" }) as Arc<dyn Listener>;

    let input = ClaimedInput { turn: 1, step: 1, next_seq: 0, messages: vec![] };
    let decision = fold(
        &[blocker, inner],
        ctx(),
        input,
        |input| Box::pin(async move { PreStepDecision::Enter { messages: input.messages } }),
        |listener, ctx, input, next| listener.pre_step(ctx, input, next),
    )
    .await;

    // blocker 短路：内层 enter 从未发生。
    assert!(entered.lock().unwrap().is_empty());
    match decision {
        PreStepDecision::Reject { reason } => assert_eq!(reason, "blocked"),
        _ => panic!("expected Reject"),
    }
}

#[tokio::test]
async fn default_waterfall_passthrough() {
    // 纯透传 listener（不覆写任何瀑布方法）：tool 默认 next(call) 放行。
    struct Passthrough;
    impl Listener for Passthrough {}

    let call = ToolCall {
        id: "t1".to_string(),
        name: "echo".to_string(),
        arguments: serde_json::json!({}),
    };
    let admission = crate::waterfall::fold(
        &[Arc::new(Passthrough) as Arc<dyn Listener>],
        ctx(),
        call.clone(),
        |call| {
            Box::pin(async move { ToolAdmission::Allow { call } })
        },
        |listener, ctx, call, next| listener.tool(ctx, call, next),
    )
    .await;
    match admission {
        ToolAdmission::Allow { call: c } => assert_eq!(c.id, "t1"),
        _ => panic!("expected Allow"),
    }
}

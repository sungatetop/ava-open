//! 平台管理器：适配器注册、生命周期（start/stop）、事件通道与平台查询。
//!
//! 事件流：各适配器经 [`ChannelAdapter::set_event_sender`] 注入本管理器的
//! 全局事件发送端，运行时经 [`ChannelManager::take_event_receiver`] 一次性取出消费。

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;

use serde_json::Value;
use tokio::sync::mpsc::{self, UnboundedReceiver};

use crate::adapter::{ChannelAdapter, ChannelError, ChannelEventRx, ChannelEventTx};
use crate::model::ChannelKind;

/// 平台管理器。
#[derive(Clone)]
pub struct ChannelManager {
    adapters: Arc<StdMutex<HashMap<ChannelKind, Arc<dyn ChannelAdapter>>>>,
    event_tx: ChannelEventTx,
    event_rx: Arc<StdMutex<Option<ChannelEventRx>>>,
}

impl Default for ChannelManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ChannelManager {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            adapters: Arc::new(StdMutex::new(HashMap::new())),
            event_tx: tx,
            event_rx: Arc::new(StdMutex::new(Some(rx))),
        }
    }

    /// 注册适配器并注入事件发送端（重复注册同平台覆盖旧实例）。
    pub fn register(&self, adapter: Arc<dyn ChannelAdapter>) {
        adapter.set_event_sender(self.event_tx.clone());
        let channel = adapter.channel();
        // 锁中毒时忽略注册，避免 unwrap。
        if let Ok(mut guard) = self.adapters.lock() {
            guard.insert(channel, adapter);
        }
    }

    /// 替换同平台适配器：先停止旧实例（若正在运行），再注册新实例。
    ///
    /// 生产关键：`rebuild_adapters` 在配置/密钥变更时重建实例，若旧实例已 `start`
    /// （长轮询 / WS 连接），必须先 stop 其运行时任务，否则会造成同平台双连接冲突。
    pub async fn replace(&self, adapter: Arc<dyn ChannelAdapter>) {
        let channel = adapter.channel();
        if let Some(old) = self.get_adapter(&channel) {
            let _ = old.stop().await;
        }
        self.register(adapter);
    }

    /// 启动指定平台。
    pub async fn start(&self, channel: ChannelKind) -> Result<(), ChannelError> {
        if let Some(adapter) = self.get_adapter(&channel) {
            adapter.start().await
        } else {
            Err(ChannelError::Config(format!("platform {channel} not registered")))
        }
    }

    /// 启动所有已注册且已启用配置的平台。
    pub async fn start_all(&self) -> Vec<(ChannelKind, Result<(), ChannelError>)> {
        let channels: Vec<ChannelKind> = match self.adapters.lock() {
            Ok(guard) => guard.keys().cloned().collect(),
            // 锁中毒视为无已注册平台。
            Err(_) => Vec::new(),
        };
        let mut out = Vec::new();
        for channel in channels {
            out.push((channel.clone(), self.start(channel).await));
        }
        out
    }

    /// 停止指定平台。
    pub async fn stop(&self, channel: ChannelKind) -> Result<(), ChannelError> {
        if let Some(adapter) = self.get_adapter(&channel) {
            adapter.stop().await
        } else {
            Err(ChannelError::Config(format!("platform {channel} not registered")))
        }
    }

    /// 停止所有平台。
    pub async fn stop_all(&self) {
        let channels: Vec<ChannelKind> = match self.adapters.lock() {
            Ok(guard) => guard.keys().cloned().collect(),
            // 锁中毒视为无已注册平台。
            Err(_) => Vec::new(),
        };
        for channel in channels {
            let _ = self.stop(channel).await;
        }
    }

    /// 取平台实例。
    pub fn get_adapter(&self, channel: &ChannelKind) -> Option<Arc<dyn ChannelAdapter>> {
        match self.adapters.lock() {
            Ok(guard) => guard.get(channel).cloned(),
            // 锁中毒视为未注册。
            Err(_) => None,
        }
    }

    /// 已注册平台列表。
    pub fn channels(&self) -> Vec<ChannelKind> {
        match self.adapters.lock() {
            Ok(guard) => guard.keys().cloned().collect(),
            // 锁中毒视为无已注册平台。
            Err(_) => Vec::new(),
        }
    }

    /// 一次性取出全局事件接收端（运行时监听任务唯一持有）。
    pub fn take_event_receiver(&self) -> Option<UnboundedReceiver<(ChannelKind, Value)>> {
        match self.event_rx.lock() {
            Ok(mut guard) => guard.take(),
            // 锁中毒视为无接收端。
            Err(_) => None,
        }
    }
}

#[cfg(test)]
#[path = "manager_tests.rs"]
mod tests;

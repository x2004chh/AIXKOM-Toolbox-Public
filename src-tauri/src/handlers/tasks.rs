use super::{Context, internal, lock_error};
use aixkom_contracts::{
    BridgeErrorCode, BridgeReply, EventCursor, EventSnapshot, EventSource, TaskEvent,
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tauri::{Emitter, WebviewWindow};
use uuid::Uuid;

const EVENT_LIMIT: usize = 512;

#[derive(Default)]
pub struct TaskEvents {
    events: Mutex<VecDeque<TaskEvent>>,
}

impl TaskEvents {
    fn publish(&self, window: Option<&WebviewWindow>, job_id: &str, kind: &str, payload: Value) {
        let Ok(mut events) = self.events.lock() else {
            return;
        };
        let sequence = events.back().map_or(1, |event| event.sequence + 1);
        if sequence > 9_007_199_254_740_991 {
            return;
        }
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
            .unwrap_or_default();
        let event = TaskEvent {
            job_id: job_id.to_owned(),
            sequence,
            kind: kind.to_owned(),
            payload,
            ts,
        };
        if events.len() == EVENT_LIMIT {
            events.pop_front();
        }
        events.push_back(event.clone());
        if let Some(window) = window {
            let _ = window.emit_to("main", "bridge-task", event);
        }
    }
}

impl EventSource for TaskEvents {
    type Error = BridgeReply;

    fn snapshot(&self, cursor: Option<EventCursor>) -> Result<EventSnapshot, Self::Error> {
        let events = self.events.lock().map_err(lock_error)?;
        let cursor = cursor.unwrap_or_default();
        let oldest = events.front().map_or(0, |event| event.sequence - 1);
        let newest = events.back().map_or(0, |event| event.sequence);
        if !(oldest..=newest).contains(&cursor) {
            return Err(super::invalid("任务事件游标超出当前范围。"));
        }
        Ok(EventSnapshot {
            cursor: newest,
            events: events
                .iter()
                .filter(|event| event.sequence > cursor)
                .cloned()
                .collect(),
        })
    }
}

pub struct Task<'a> {
    context: &'a Context<'a>,
    id: String,
    operation: &'static str,
    stop: Arc<AtomicBool>,
    outcome: &'static str,
}

impl<'a> Task<'a> {
    pub fn begin(context: &'a Context<'a>, operation: &'static str) -> Result<Self, BridgeReply> {
        let id = Uuid::new_v4().to_string();
        let stop = context
            .state
            .shutdown
            .lock()
            .map_err(lock_error)?
            .register(id.clone())
            .ok_or_else(|| {
                BridgeReply::failure(
                    BridgeErrorCode::Busy,
                    "应用正在退出，暂时无法开始任务。",
                    None,
                )
            })?;
        context
            .state
            .events
            .publish(context.window, &id, "started", json!({"method": operation}));
        Ok(Self {
            context,
            id,
            operation,
            stop,
            outcome: "failed",
        })
    }

    pub fn cancelled(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    pub fn check(&self) -> Result<(), BridgeReply> {
        if self.cancelled() {
            return Err(BridgeReply::failure(
                BridgeErrorCode::Cancelled,
                "已取消素材操作。",
                None,
            ));
        }
        Ok(())
    }

    pub fn finish<T>(mut self, result: Result<T, BridgeReply>) -> Result<T, BridgeReply> {
        self.outcome = if result.is_ok() {
            "completed"
        } else if self.cancelled() {
            "cancelled"
        } else {
            "failed"
        };
        result
    }
}

impl Drop for Task<'_> {
    fn drop(&mut self) {
        let state = self.context.state;
        state.events.publish(
            self.context.window,
            &self.id,
            self.outcome,
            json!({"method": self.operation}),
        );
        if let Ok(mut shutdown) = state.shutdown.lock() {
            shutdown.finish(&self.id);
        }
    }
}

pub async fn blocking<F>(operation: F) -> BridgeReply
where
    F: FnOnce() -> BridgeReply + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(operation)
        .await
        .unwrap_or_else(|_| internal("本机操作未能完成。"))
}

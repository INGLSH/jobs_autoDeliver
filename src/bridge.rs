//! bridge.rs —— Rust 与 Chrome/Edge 扩展之间的 WebSocket 双向通信桥接层
//!
//! 工作机制与 Python 版 BrowserBridge 一致：
//! - 每次调用 call() 分配一个递增的 req_id，并在 pending 表里注册一个 tokio::sync::oneshot 通道；
//! - 扩展处理完毕后回传带有相同 id 的 JSON，接收循环按 id 唤醒对应的 oneshot，将结果返回给调用方。

use axum::extract::ws::{Message, WebSocket};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::{Mutex, mpsc, oneshot};

pub struct BrowserBridge {
    /// 向当前已连接扩展发送文本消息的异步队列（None 表示当前无扩展在线）
    outbound: Mutex<Option<mpsc::UnboundedSender<String>>>,
    /// 请求等待表：{ req_id -> 一次性回传通道 }
    pending: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    /// 递增请求编号
    next_id: AtomicU64,
    /// 当前是否有扩展在线
    connected: AtomicBool,
}

impl BrowserBridge {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            outbound: Mutex::new(None),
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            connected: AtomicBool::new(false),
        })
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    /// 接管一个新的 Chrome/Edge 扩展 WebSocket 连接，拆分为读写两个并发任务
    pub async fn handle_socket(
        self: Arc<Self>,
        mut socket: WebSocket,
        on_event: impl Fn(String) + Send + Sync + 'static,
    ) {
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        {
            let mut guard = self.outbound.lock().await;
            *guard = Some(tx);
        }
        self.connected.store(true, Ordering::SeqCst);
        on_event("Chrome/Edge 扩展已连接到本地服务 (ws://127.0.0.1:8765)".to_string());

        loop {
            tokio::select! {
                // 分支 1：有待发往扩展的指令，写入 WebSocket
                Some(text) = rx.recv() => {
                    if socket.send(Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                // 分支 2：收到扩展发回的消息（ping / hello / 指令执行结果）
                incoming = socket.recv() => {
                    match incoming {
                        Some(Ok(Message::Text(raw))) => {
                            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                                if matches!(val.get("type").and_then(|v| v.as_str()), Some("ping" | "hello")) {
                                    continue;
                                }
                                if let Some(req_id) = val.get("id").and_then(|v| v.as_u64()) {
                                    let mut map = self.pending.lock().await;
                                    if let Some(sender) = map.remove(&req_id) {
                                        let _ = sender.send(val);
                                    }
                                }
                            }
                        }
                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                            break;
                        }
                        _ => {}
                    }
                }
            }
        }

        // 连接关闭时清理状态并唤醒所有残留等待者，防止调用方无限等待
        self.connected.store(false, Ordering::SeqCst);
        {
            let mut guard = self.outbound.lock().await;
            *guard = None;
        }
        {
            let mut map = self.pending.lock().await;
            for (_, sender) in map.drain() {
                let _ = sender.send(json!({ "ok": false, "error": "浏览器扩展连接已断开" }));
            }
        }
        on_event("Chrome/Edge 扩展连接已断开（若刷新扩展，2 秒内会自动重连）".to_string());
    }

    /// 向浏览器扩展发送指令并等待回包
    pub async fn call(&self, cmd: &str, mut params: Value, timeout_secs: u64) -> Value {
        let sender = {
            let guard = self.outbound.lock().await;
            match guard.as_ref() {
                Some(tx) => tx.clone(),
                None => {
                    return json!({
                        "ok": false,
                        "error": "Chrome/Edge 扩展尚未连接！请先在上方点击启动浏览器或手动加载扩展。"
                    });
                }
            }
        };

        let req_id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel::<Value>();
        {
            let mut map = self.pending.lock().await;
            map.insert(req_id, tx);
        }

        if let Some(obj) = params.as_object_mut() {
            obj.insert("id".to_string(), json!(req_id));
            obj.insert("cmd".to_string(), json!(cmd));
        } else {
            params = json!({ "id": req_id, "cmd": cmd });
        }

        if sender.send(params.to_string()).is_err() {
            let mut map = self.pending.lock().await;
            map.remove(&req_id);
            return json!({ "ok": false, "error": "发送指令到扩展失败，连接已关闭" });
        }

        match tokio::time::timeout(Duration::from_secs(timeout_secs), rx).await {
            Ok(Ok(val)) => val,
            Ok(Err(_)) => json!({ "ok": false, "error": "扩展回传通道异常关闭" }),
            Err(_) => {
                let mut map = self.pending.lock().await;
                map.remove(&req_id);
                json!({ "ok": false, "error": format!("指令 {} 等待超过 {} 秒无响应", cmd, timeout_secs) })
            }
        }
    }
}

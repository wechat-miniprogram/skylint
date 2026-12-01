//! 开发者工具自动化协议的极薄客户端：JSON-RPC over WebSocket。
//!
//! 只做传输，不认识任何 method：调用方把 method 名字符串传进来，拿回 `result`。
//! 这样协议方法改名时改动面只有 [`crate::computed_style::devtools`] 的常量表。
//!
//! 端点由调用方提供（用户自己起工具，或由 CI / 设备农场提供），这里不启动任何进程：
//! 采集与比较解耦，skylint 不需要知道工具的路径、端口分配、登录态。

use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use tungstenite::{Message, WebSocket};

pub struct Client {
    socket: WebSocket<TcpStream>,
    next_id: u64,
    timeout: Duration,
}

impl Client {
    /// 连上去并完成 WebSocket 握手。只支持 `ws://`（本机回环，不需要 TLS）。
    pub fn connect(url: &str, timeout: Duration) -> Result<Self> {
        let (host, port) = split(url)?;
        let addr = (host.as_str(), port)
            .to_socket_addrs()
            .with_context(|| format!("解析不了端点地址 {host}:{port}"))?
            .next()
            .ok_or_else(|| anyhow!("端点地址 {host}:{port} 没有可用的 socket 地址"))?;
        let stream = TcpStream::connect_timeout(&addr, timeout).with_context(|| {
            format!("连不上 {url}，确认工具已经用 `cli auto --auto-port {port}` 起来")
        })?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        let (socket, _) = tungstenite::client(url, stream)
            .with_context(|| format!("和 {url} 的 WebSocket 握手失败"))?;
        Ok(Self {
            socket,
            next_id: 0,
            timeout,
        })
    }

    /// 发一个请求，等同一个 id 的响应。事件（没有 id）直接跳过。
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id.to_string();
        let payload = json!({ "id": id, "method": method, "params": params });
        self.socket
            .send(Message::text(payload.to_string()))
            .with_context(|| format!("发不出 {method}"))?;

        loop {
            let message = match self.socket.read() {
                Ok(message) => message,
                Err(tungstenite::Error::Io(err))
                    if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    bail!(
                        "等 {method} 的响应超时（{} ms）。工具可能卡住，或该方法的回调永远不触发",
                        self.timeout.as_millis()
                    )
                }
                Err(err) => return Err(anyhow!("{method} 读取响应失败：{err}")),
            };

            let text = match message {
                Message::Text(text) => text.as_str().to_owned(),
                Message::Close(_) => bail!("{method} 还没回包，连接就被关闭了"),
                _ => continue,
            };
            let Ok(envelope) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            // 事件没有 id，与本次请求无关。
            if envelope.get("id").and_then(Value::as_str) != Some(id.as_str()) {
                continue;
            }
            if let Some(error) = envelope.get("error") {
                bail!("{method} 报错：{}", error_message(error));
            }
            return Ok(envelope.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    pub fn close(mut self) {
        let _ = self.socket.close(None);
    }
}

/// 协议的错误体有两种形状：`{"message": "..."}` 和裸字符串。
pub fn error_message(error: &Value) -> String {
    error
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| error.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| error.to_string())
}

fn split(url: &str) -> Result<(String, u16)> {
    let rest = url
        .strip_prefix("ws://")
        .ok_or_else(|| anyhow!("端点要写成 ws://host:port，收到的是 {url}"))?;
    // 端点可以带路径（minidev 的 sim serve 挂在 /automator）；路径交给 WebSocket 握手。
    let authority = rest.split('/').next().unwrap_or(rest);
    let (host, port) = authority
        .rsplit_once(':')
        .ok_or_else(|| anyhow!("端点缺少端口：{url}"))?;
    let port: u16 = port
        .parse()
        .with_context(|| format!("端点端口不是数字：{url}"))?;
    if host.is_empty() {
        bail!("端点缺少主机名：{url}");
    }
    Ok((host.to_owned(), port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_ws_url() {
        assert_eq!(
            split("ws://127.0.0.1:9520").unwrap(),
            ("127.0.0.1".to_owned(), 9520)
        );
        assert_eq!(
            split("ws://127.0.0.1:9520/").unwrap(),
            ("127.0.0.1".to_owned(), 9520)
        );
    }

    #[test]
    fn accepts_path_suffix() {
        assert_eq!(
            split("ws://127.0.0.1:9481/automator").unwrap(),
            ("127.0.0.1".to_owned(), 9481)
        );
    }

    #[test]
    fn rejects_non_ws_and_missing_port() {
        assert!(split("http://127.0.0.1:9520").is_err());
        assert!(split("ws://127.0.0.1").is_err());
    }

    #[test]
    fn reads_both_error_shapes() {
        assert_eq!(error_message(&json!({"message": "boom"})), "boom");
        assert_eq!(error_message(&json!("boom")), "boom");
    }
}

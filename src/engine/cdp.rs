//! Cliente mínimo do protocolo DevTools (CDP) do Chrome: JSON sobre WebSocket.
//!
//! Só implementa o necessário para abrir uma página e imprimi-la em PDF:
//! enviar comandos, esperar a resposta e esperar eventos.

use std::io::ErrorKind;
use std::net::TcpStream;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

use crate::error::{Error, Result};

fn err(msg: impl Into<String>) -> Error {
    Error::Engine(msg.into())
}

pub struct Cdp {
    ws: WebSocket<MaybeTlsStream<TcpStream>>,
    next_id: u64,
    /// Eventos recebidos e ainda não consumidos: (sessão, nome).
    events: Vec<(Option<String>, String)>,
}

impl Cdp {
    pub fn connect(url: &str) -> Result<Self> {
        let (ws, _) = tungstenite::connect(url)
            .map_err(|e| err(format!("não foi possível conectar ao navegador ({url}): {e}")))?;
        Ok(Cdp { ws, next_id: 0, events: Vec::new() })
    }

    /// Envia um comando e espera a resposta correspondente.
    pub fn call(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            message["sessionId"] = json!(s);
        }
        self.ws
            .send(Message::text(message.to_string()))
            .map_err(|e| err(format!("falha ao enviar «{method}» ao navegador: {e}")))?;

        let deadline = Instant::now() + timeout;
        loop {
            let value = self.read_json(deadline)?;
            if value.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(e) = value.get("error") {
                    let text = e.get("message").and_then(Value::as_str).unwrap_or("erro desconhecido");
                    return Err(err(format!("o navegador recusou «{method}»: {text}")));
                }
                return Ok(value.get("result").cloned().unwrap_or(Value::Null));
            }
            self.record_event(&value);
        }
    }

    /// Espera um evento (ex.: `Page.loadEventFired`) de uma sessão.
    pub fn wait_event(&mut self, session: &str, method: &str, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(pos) =
                self.events.iter().position(|(s, m)| m == method && s.as_deref() == Some(session))
            {
                self.events.remove(pos);
                return Ok(());
            }
            let value = self.read_json(deadline)?;
            self.record_event(&value);
        }
    }

    fn record_event(&mut self, value: &Value) {
        if let Some(method) = value.get("method").and_then(Value::as_str) {
            let session = value.get("sessionId").and_then(Value::as_str).map(str::to_owned);
            self.events.push((session, method.to_owned()));
        }
    }

    fn read_json(&mut self, deadline: Instant) -> Result<Value> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(err("tempo esgotado esperando o navegador"));
            }
            // Lê em fatias de até 5 s para poder reavaliar o prazo total.
            #[allow(irrefutable_let_patterns)]
            if let MaybeTlsStream::Plain(stream) = self.ws.get_mut() {
                let _ = stream.set_read_timeout(Some(left.min(Duration::from_secs(5))));
            }
            match self.ws.read() {
                Ok(Message::Text(text)) => {
                    return serde_json::from_str(text.as_str())
                        .map_err(|e| err(format!("resposta inválida do navegador: {e}")));
                }
                Ok(Message::Close(_)) => return Err(err("o navegador encerrou a conexão")),
                Ok(_) => {}
                Err(tungstenite::Error::Io(e))
                    if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(e) => return Err(err(format!("erro de comunicação com o navegador: {e}"))),
            }
        }
    }
}

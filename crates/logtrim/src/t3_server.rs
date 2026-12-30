//! T3 has no program that deletes a thread. It takes commands over a WebSocket.

use crate::delete::Program;
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::Path,
    time::{Duration, Instant},
};

const PATIENCE: Duration = Duration::from_secs(30);
const LARGEST: u64 = 16 << 20;

type Server = BufReader<TcpStream>;

pub fn delete_thread(home: &Path, t3: &Program, thread: &str) -> Result<()> {
    let address = address(home)?;
    let server = TcpStream::connect(&address).context("T3 Code is not running")?;
    server.set_read_timeout(Some(PATIENCE))?;
    server.set_write_timeout(Some(PATIENCE))?;
    let mut server = BufReader::new(server);

    let scope = "orchestration:operate";
    let issue = ["auth", "session", "issue", "--scope", scope];
    let token = t3.ask(
        &[&issue[..], &["--ttl", "5m", "--token-only"]].concat(),
        home,
    )?;
    open(&mut server, &address, token.trim())?;

    let command = fs::read_to_string("/proc/sys/kernel/random/uuid")?;
    let request = json!({
        // Without `headers` T3 answers "Invalid request headers".
        "_tag": "Request", "id": "1", "tag": "orchestration.dispatchCommand", "headers": [],
        "payload": { "type": "thread.delete", "commandId": command.trim(), "threadId": thread },
    });
    send(&mut server, &request.to_string())?;
    let sent = Instant::now();
    while sent.elapsed() < PATIENCE {
        let message = receive(&mut server).context("T3 Code didn't answer")?;
        if let Some(answer) = answer(&message)? {
            return answer.map_err(|why| anyhow::anyhow!("T3 Code refused: {why}"));
        }
    }
    bail!("T3 Code didn't answer")
}

fn address(home: &Path) -> Result<String> {
    let path = home.join(".t3/userdata/server-runtime.json");
    let text = match fs::read(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => bail!("T3 Code is not running"),
        text => text?,
    };
    let about: Value =
        serde_json::from_slice(&text).with_context(|| format!("cannot read {}", path.display()))?;
    let origin = about["origin"].as_str().unwrap_or_default();
    let address = origin
        .strip_prefix("http://")
        .map(|a| a.trim_end_matches('/'));
    let address = address.with_context(|| format!("{} has no http address", path.display()))?;
    Ok(address.into())
}

fn open(server: &mut Server, address: &str, token: &str) -> Result<()> {
    ensure!(
        !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic()),
        "t3 didn't give out a token"
    );
    const ANY_16_BYTES: &str = "bG9ndHJpbS1sb2d0cmltIQ==";
    let request = format!(
        "GET /ws?orchestrationProtocol=2 HTTP/1.1\r\nHost: {address}\r\n\
         Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: {ANY_16_BYTES}\r\nAuthorization: Bearer {token}\r\n\r\n"
    );
    server.get_mut().write_all(request.as_bytes())?;
    let mut line = || -> Result<String> {
        let mut line = String::new();
        let read = server.by_ref().take(1 << 16).read_line(&mut line);
        ensure!(
            read.context("T3 Code didn't answer")? > 0,
            "T3 Code hung up"
        );
        Ok(line.trim_end().into())
    };
    let status = line()?;
    ensure!(
        status.split(' ').nth(1) == Some("101"),
        "T3 Code refused the connection: {status}"
    );
    while !line()?.is_empty() {}
    Ok(())
}

fn send(server: &mut Server, text: &str) -> Result<()> {
    let mut frame = vec![0x81];
    match text.len() {
        n @ 0..=125 => frame.push(0x80 | n as u8),
        n => {
            frame.push(0x80 | 126);
            frame.extend(u16::try_from(n).context("too long")?.to_be_bytes());
        }
    }
    const MASK_THAT_CHANGES_NOTHING: [u8; 4] = [0; 4];
    frame.extend(MASK_THAT_CHANGES_NOTHING);
    frame.extend(text.as_bytes());
    Ok(server.get_mut().write_all(&frame)?)
}

const CLOSE: u8 = 8;

fn receive(server: &mut Server) -> Result<String> {
    let mut message = vec![];
    loop {
        let mut head = [0; 2];
        server.read_exact(&mut head)?;
        let length = match head[1] & 0x7f {
            126 => {
                let mut length = [0; 2];
                server.read_exact(&mut length)?;
                u16::from_be_bytes(length).into()
            }
            127 => {
                let mut length = [0; 8];
                server.read_exact(&mut length)?;
                u64::from_be_bytes(length)
            }
            length => length.into(),
        };
        ensure!(
            length <= LARGEST && message.len() as u64 <= LARGEST,
            "a message that is far too long"
        );
        let mut content = vec![0; length as usize];
        server.read_exact(&mut content)?;
        match head[0] & 0x0f {
            0..=2 => {
                message.extend(content);
                if head[0] & 0x80 != 0 {
                    return Ok(String::from_utf8(message)?);
                }
            }
            CLOSE => bail!(
                "it closed the connection: {}",
                String::from_utf8_lossy(content.get(2..).unwrap_or_default())
            ),
            _ => {}
        }
    }
}

fn answer(message: &str) -> Result<Option<Result<(), String>>> {
    let message: Value = serde_json::from_str(message).context("T3 Code's answer can't be read")?;
    let parts = match &message {
        Value::Array(parts) => &parts[..],
        one => std::slice::from_ref(one),
    };
    let is_ours = |part: &&Value| {
        let id = part.get("requestId").or(part.get("id"));
        // When T3 can't even read a request, it answers without a number.
        id.is_some_and(|id| id == 1 || id == "1") || part["_tag"] == "Defect"
    };
    Ok(parts.iter().find(is_ours).map(|part| {
        let failed = part["_tag"] == "Defect" || part["exit"]["_tag"] == "Failure";
        if !failed && find(part, "sequence").is_some_and(Value::is_number) {
            return Ok(());
        }
        let why = find(part, "message").and_then(Value::as_str);
        let why = why.map_or_else(|| part.to_string(), str::to_owned);
        Err(why.chars().take(300).collect())
    }))
}

fn find<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    match value {
        Value::Object(fields) => fields
            .get(name)
            .or_else(|| fields.values().find_map(|v| find(v, name))),
        Value::Array(all) => all.iter().find_map(|v| find(v, name)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_found_in_every_form_it_may_have() {
        let says = |message: &str| answer(message).unwrap();
        for done in [
            r#"{"_tag":"Exit","requestId":"1","exit":{"_tag":"Success","value":{"sequence":7}}}"#,
            r#"[{"_tag":"Pong"},{"id":1,"payload":{"sequence":7}}]"#,
        ] {
            assert_eq!(says(done), Some(Ok(())), "{done}");
        }
        for other in [r#"{"_tag":"Pong"}"#, r#"{"requestId":"2","sequence":7}"#] {
            assert_eq!(says(other), None, "{other}");
        }
        for (refused, why) in [
            (
                r#"{"requestId":"1","exit":{"_tag":"Failure","cause":[{"error":{"sequence":7,"message":"No"}}]}}"#,
                "No",
            ),
            (r#"{"_tag":"Defect","defect":{"message":"What?"}}"#, "What?"),
            (r#"{"id":1}"#, r#"{"id":1}"#),
        ] {
            assert_eq!(says(refused), Some(Err(why.into())));
        }
        assert!(answer("<html>").is_err());
    }
}

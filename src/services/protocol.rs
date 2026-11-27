use anyhow::{Context, Result, anyhow, ensure};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{ChildStdin, Stdio},
};

const MAX_MESSAGE: usize = 32 * 1024 * 1024;

pub fn read_message(reader: &mut impl BufRead) -> Result<Option<Value>> {
    let mut length = None;
    let mut bytes = 0;
    loop {
        let mut header = String::new();
        let read = reader.read_line(&mut header)?;
        if read == 0 {
            ensure!(bytes == 0, "Unexpected EOF in protocol headers");
            return Ok(None);
        }
        bytes += read;
        ensure!(bytes <= 8192, "Oversized protocol headers");
        if header == "\r\n" || header == "\n" {
            break;
        }
        if let Some((key, value)) = header.trim_end().split_once(':')
            && key.eq_ignore_ascii_case("content-length")
        {
            ensure!(length.is_none(), "Duplicate Content-Length");
            length = Some(value.trim().parse::<usize>()?);
        }
    }
    let length = length.ok_or_else(|| anyhow!("Missing Content-Length"))?;
    ensure!(length <= MAX_MESSAGE, "Oversized protocol message");
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok(Some(serde_json::from_slice(&body)?))
}

pub fn write_message(mut writer: impl Write, value: &Value) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() <= MAX_MESSAGE, "Oversized protocol message");
    write!(writer, "Content-Length: {}\r\n\r\n", bytes.len())?;
    writer.write_all(&bytes)?;
    writer.flush()?;
    Ok(())
}

#[derive(Debug)]
pub enum Event {
    Message(Value),
    End(Option<String>),
}

pub struct Client {
    child: Option<std::process::Child>,
    send: async_channel::Sender<Value>,
    sequence: u64,
}

impl Client {
    pub fn start(
        argv: &[String],
        cwd: Option<&Path>,
        events: async_channel::Sender<Event>,
    ) -> Result<Self> {
        let (program, args) = argv
            .split_first()
            .ok_or_else(|| anyhow!("Missing server program"))?;
        let mut command = super::background_command(program);
        command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        let mut child = command
            .spawn()
            .with_context(|| format!("Start {program}"))?;
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (send, queue) = async_channel::bounded(64);
        std::thread::spawn(move || write_loop(stdin, queue));
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let end = loop {
                match read_message(&mut reader) {
                    Ok(Some(value)) => {
                        if events.send_blocking(Event::Message(value)).is_err() {
                            return;
                        }
                    }
                    Ok(None) => break None,
                    Err(error) => break Some(error.to_string()),
                }
            };
            let _ = events.send_blocking(Event::End(end));
        });
        Ok(Self {
            child: Some(child),
            send,
            sequence: 0,
        })
    }

    pub fn transmit(&self, value: Value) -> Result<()> {
        self.send
            .try_send(value)
            .map_err(|error| anyhow!(error.to_string()))
    }

    fn sequence(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }

    pub fn lsp_request(&mut self, method: &str, params: Value) -> Result<u64> {
        let id = self.sequence();
        self.transmit(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        Ok(id)
    }

    pub fn lsp_notify(&self, method: &str, params: Value) -> Result<()> {
        self.transmit(json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    pub fn dap_request(&mut self, command: &str, arguments: Value) -> Result<u64> {
        let seq = self.sequence();
        self.transmit(
            json!({"seq": seq, "type": "request", "command": command, "arguments": arguments}),
        )?;
        Ok(seq)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.send.close();
        if let Some(mut child) = self.child.take() {
            std::thread::spawn(move || {
                let _ = child.kill();
                let _ = child.wait();
            });
        }
    }
}

fn write_loop(stdin: ChildStdin, queue: async_channel::Receiver<Value>) {
    let mut writer = std::io::BufWriter::new(stdin);
    while let Ok(message) = queue.recv_blocking() {
        if write_message(&mut writer, &message).is_err() {
            break;
        }
    }
}

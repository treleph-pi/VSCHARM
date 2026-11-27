use anyhow::Result;
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::{
    io::{Read, Write},
    path::Path,
};

pub enum TerminalEvent {
    Output(Vec<u8>),
    Exit,
}

pub struct Terminal {
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn portable_pty::ChildKiller + Send + Sync>,
    input: async_channel::Sender<Vec<u8>>,
}

impl Terminal {
    pub fn start(
        folder: Option<&Path>,
        events: async_channel::Sender<TerminalEvent>,
    ) -> Result<Self> {
        let pair = native_pty_system().openpty(PtySize {
            rows: 10,
            cols: 100,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        let mut command = if cfg!(windows) {
            CommandBuilder::new(std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into()))
        } else {
            CommandBuilder::new(std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into()))
        };
        if let Some(folder) = folder {
            command.cwd(folder);
        }
        command.env("TERM", "xterm-256color");
        let mut child = pair.slave.spawn_command(command)?;
        let killer = child.clone_killer();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader()?;
        let mut writer = pair.master.take_writer()?;
        let (input, input_queue) = async_channel::bounded::<Vec<u8>>(128);
        std::thread::spawn(move || {
            let mut buffer = [0_u8; 8192];
            while let Ok(n) = reader.read(&mut buffer) {
                if n == 0
                    || events
                        .send_blocking(TerminalEvent::Output(buffer[..n].to_vec()))
                        .is_err()
                {
                    break;
                }
            }
            let _ = child.wait();
            let _ = events.send_blocking(TerminalEvent::Exit);
        });
        std::thread::spawn(move || {
            while let Ok(bytes) = input_queue.recv_blocking() {
                if writer
                    .write_all(&bytes)
                    .and_then(|_| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
        });
        Ok(Self {
            master: pair.master,
            killer,
            input,
        })
    }

    pub fn input(&self, bytes: Vec<u8>) {
        let _ = self.input.try_send(bytes);
    }

    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.input.close();
        let _ = self.killer.kill();
    }
}

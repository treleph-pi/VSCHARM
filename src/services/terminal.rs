use anyhow::Result;
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::{
    io::{Read, Write},
    path::Path,
    sync::{Arc, Mutex, mpsc},
};

pub enum TerminalEvent {
    Output(Vec<u8>),
    Exit(Option<u32>),
}

pub struct Terminal {
    master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
    killer: Box<dyn portable_pty::ChildKiller + Send + Sync>,
    input: async_channel::Sender<Vec<u8>>,
}

impl Terminal {
    pub fn start(
        mut command: CommandBuilder,
        rows: u16,
        cols: u16,
        events: async_channel::Sender<TerminalEvent>,
    ) -> Result<Self> {
        let pair = native_pty_system().openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        command.env("TERM", "xterm-256color");
        let mut reader = pair.master.try_clone_reader()?;
        let mut writer = pair.master.take_writer()?;
        let mut child = pair.slave.spawn_command(command)?;
        let killer = child.clone_killer();
        drop(pair.slave);
        let (input, input_queue) = async_channel::bounded::<Vec<u8>>(128);
        let master = Arc::new(Mutex::new(Some(pair.master)));
        let reaper_master = Arc::clone(&master);
        let (exit, status) = mpsc::sync_channel(1);
        let reaper_input = input.clone();
        std::thread::spawn(move || {
            let code = child.wait().ok().map(|status| status.exit_code());
            // ConPTY keeps its output pipe open until the master is closed.
            let master = reaper_master.lock().unwrap().take();
            reaper_input.close();
            let _ = exit.send(code);
            drop(master);
        });
        std::thread::spawn(move || {
            let mut buffer = [0_u8; 8192];
            while let Ok(n) = reader.read(&mut buffer) {
                if n == 0 {
                    break;
                }
                let _ = events.send_blocking(TerminalEvent::Output(buffer[..n].to_vec()));
            }
            let _ = events.send_blocking(TerminalEvent::Exit(status.recv().ok().flatten()));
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
            master,
            killer,
            input,
        })
    }

    pub fn input(&self, bytes: Vec<u8>) {
        let _ = self.input.try_send(bytes);
    }

    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        if let Some(master) = self.master.lock().unwrap().as_ref() {
            master.resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })?;
        }
        Ok(())
    }

    pub fn terminate(&mut self) {
        if self.master.lock().unwrap().is_some() {
            let _ = self.killer.kill();
        }
    }
}

pub fn shell(folder: Option<&Path>) -> CommandBuilder {
    let mut command = if cfg!(windows) {
        CommandBuilder::new(std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into()))
    } else {
        CommandBuilder::new(std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into()))
    };
    if let Some(folder) = folder {
        command.cwd(folder);
        let bin = super::run::python_bin(folder);
        let path = std::env::var_os("PATH").unwrap_or_default();
        if let Ok(path) =
            std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path)))
        {
            command.env("PATH", path);
        }
    }
    command
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.input.close();
        self.terminate();
    }
}

use super::{Panel, Workbench};
use gpui::{Context, Window};
use std::path::PathBuf;
use vela_editor::services::{
    run::Run,
    terminal::{Terminal, TerminalEvent, shell},
};

pub(super) struct Session {
    pub(super) process: Option<Terminal>,
    pub(super) screen: vt100::Parser,
    pub(super) busy: bool,
    generation: u64,
    folder: Option<PathBuf>,
}

impl Session {
    pub(super) fn new() -> Self {
        Self {
            process: None,
            screen: vt100::Parser::new(10, 100, 2000),
            busy: false,
            generation: 0,
            folder: None,
        }
    }

    pub(super) fn reset(&mut self) {
        self.generation += 1;
        self.process = None;
        self.busy = false;
        self.folder = None;
        self.screen = vt100::Parser::new(10, 100, 2000);
    }

    pub(super) fn has_output(&self) -> bool {
        self.generation != 0 && !self.screen.screen().contents().is_empty()
    }

    fn line(&mut self, text: &str) {
        let text: String = text
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        self.screen.process(text.as_bytes());
        self.screen.process(b"\r\n");
    }
}

impl Workbench {
    pub(super) fn terminal_panel(&self) -> bool {
        matches!(self.panel, Some(Panel::Terminal | Panel::Run))
    }

    pub(super) fn visible_terminal(&self) -> &Session {
        if matches!(self.panel, Some(Panel::Run)) {
            &self.run
        } else {
            &self.terminal
        }
    }

    pub(super) fn visible_terminal_mut(&mut self) -> &mut Session {
        if matches!(self.panel, Some(Panel::Run)) {
            &mut self.run
        } else {
            &mut self.terminal
        }
    }

    pub(super) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.panel, Some(Panel::Terminal)) {
            self.panel = None;
            self.focus(window, cx);
            cx.notify();
        } else {
            self.show_terminal(window, cx);
        }
    }

    pub(super) fn show_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let run_folder = matches!(self.panel, Some(Panel::Run))
            .then(|| self.run.folder.clone())
            .flatten();
        let switch_folder = run_folder.is_some() && run_folder != self.terminal.folder;
        self.panel = Some(Panel::Terminal);
        self.terminal_focus.focus(window);
        if !self.terminal.busy || switch_folder {
            let folder = run_folder.or_else(|| self.folder.clone()).or_else(|| {
                self.active_tab()?
                    .document
                    .path
                    .as_deref()?
                    .parent()
                    .map(PathBuf::from)
            });
            self.terminal.reset();
            self.terminal.folder = folder;
            self.start_terminal(None, window, cx);
        }
        cx.notify();
    }

    pub(super) fn run_or_continue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.debugger.is_some() {
            self.debug_action("continue", window, cx);
        } else {
            self.run_active_file(window, cx);
        }
    }

    pub(super) fn run_active_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            self.status = "Open a file to run it".to_owned();
            cx.notify();
            return;
        };
        if let Some(path) = tab
            .document
            .path
            .clone()
            .filter(|_| !tab.document.dirty() && !tab.saving)
        {
            self.launch_file(path, window, cx);
        } else {
            self.save_then(None, true, window, cx);
        }
    }

    pub(super) fn launch_file(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.panel = Some(Panel::Run);
        self.terminal_focus.focus(window);
        if self.run.busy {
            self.status =
                "A program is already running. Stop it before starting another.".to_owned();
            cx.notify();
            return;
        }
        let run = Run::new(path.clone(), self.folder.as_deref(), &self.config);
        self.run.reset();
        match run {
            Ok(run) => {
                self.run.folder = Some(run.folder().to_owned());
                self.run.line(&format!(
                    "Run {}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                ));
                self.start_terminal(Some(run), window, cx);
            }
            Err(error) => self.run.line(&format!("{error:#}")),
        }
        cx.notify();
    }

    pub(super) fn stop_or_disconnect(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.debugger.is_some() {
            self.debug_action("disconnect", window, cx);
        } else {
            self.stop_run(cx);
        }
    }

    pub(super) fn stop_run(&mut self, cx: &mut Context<Self>) {
        if let Some(process) = &mut self.run.process {
            process.terminate();
        } else if self.run.busy {
            self.run.generation += 1;
            self.run.busy = false;
            self.run.line("Run cancelled.");
            cx.notify();
        }
    }

    fn start_terminal(&mut self, mut run: Option<Run>, window: &Window, cx: &mut Context<Self>) {
        let is_run = run.is_some();
        let session = if is_run {
            &mut self.run
        } else {
            &mut self.terminal
        };
        let folder = session.folder.clone();
        session.busy = true;
        let generation = session.generation;
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |entity, cx| {
            let update = |f: &mut dyn FnMut(&mut Session), cx: &mut gpui::AsyncWindowContext| {
                entity
                    .update_in(cx, |this, _, cx| {
                        let session = if is_run {
                            &mut this.run
                        } else {
                            &mut this.terminal
                        };
                        if session.generation != generation {
                            return false;
                        }
                        f(session);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false)
            };
            let phases = if is_run { 2 } else { 1 };
            for phase in 0..phases {
                let folder = folder.clone();
                let (returned_run, result) = executor
                    .spawn(async move {
                        let result = match run.as_mut() {
                            Some(run) if phase == 0 => run.prepare(),
                            Some(run) => run.commands(),
                            None => Ok(vec![shell(folder.as_deref())]),
                        };
                        (run, result)
                    })
                    .await;
                run = returned_run;
                let commands = match result {
                    Ok(commands) => commands,
                    Err(error) => {
                        update(
                            &mut |session| {
                                session.busy = false;
                                session.line(&format!("{error:#}"));
                            },
                            cx,
                        );
                        return;
                    }
                };
                if !update(
                    &mut |session| {
                        if is_run && phase == 0 && !commands.is_empty() {
                            session.line("Setting up the language environment…");
                        }
                    },
                    cx,
                ) {
                    return;
                }
                let count = commands.len();
                for (index, command) in commands.into_iter().enumerate() {
                    let (events, inbox) = async_channel::bounded(128);
                    let mut size = (10, 100);
                    if !update(&mut |session| size = session.screen.screen().size(), cx) {
                        return;
                    }
                    let mut result = Some(
                        executor
                            .spawn(async move { Terminal::start(command, size.0, size.1, events) })
                            .await,
                    );
                    let mut started = false;
                    if !update(
                        &mut |session| match result.take().unwrap() {
                            Ok(terminal) => {
                                let (rows, cols) = session.screen.screen().size();
                                let _ = terminal.resize(rows, cols);
                                session.process = Some(terminal);
                                started = true;
                            }
                            Err(error) => {
                                session.busy = false;
                                session.line(&format!("Terminal: {error:#}"));
                            }
                        },
                        cx,
                    ) || !started
                    {
                        return;
                    }
                    let mut status = None;
                    while let Ok(event) = inbox.recv().await {
                        match event {
                            TerminalEvent::Output(bytes) => {
                                if !update(&mut |session| session.screen.process(&bytes), cx) {
                                    return;
                                }
                            }
                            TerminalEvent::Exit(code) => {
                                status = code;
                                break;
                            }
                        }
                    }
                    let success = status == Some(0);
                    let last = phase + 1 == phases && index + 1 == count;
                    if !update(
                        &mut |session| {
                            session.process = None;
                            session.busy = !last && success;
                            if is_run && (last || !success) {
                                session.screen.process(b"\r\n");
                                if let Some(code) = status {
                                    session.line(&format!("Process exited with code {code}."));
                                } else {
                                    session.line("Could not read the process exit status.");
                                }
                            } else if !is_run {
                                session.line("Shell exited. Reopen Terminal to start a new shell.");
                            }
                        },
                        cx,
                    ) || !success
                    {
                        return;
                    }
                }
            }
        })
        .detach();
    }
}

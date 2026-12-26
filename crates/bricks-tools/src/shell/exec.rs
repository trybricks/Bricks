//! Ordinary commands: one isolated shell process (`bash` or `pwsh`/`powershell`)
//! per call, supervised as a task.
//!
//! Each command starts from the caller's directory and a fresh copy of the
//! starting environment (see [`super::env`]). It runs in its own session and
//! process group (on Unix) or process group without a console window (on
//! Windows), with its own pipes. Nothing is serialised: commands run side by
//! side, and nothing persists from one call to the next.
//!
//! The timeout is a deadline from the start, enforced by the command's
//! watcher.

use super::background::{Ordinary, ShellProgram, Task, TaskSpec, TaskState};
use super::capture::Captured;
use super::{ShellConfig, ShellSessions, env, procs};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How an ordinary command ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunStatus {
    /// The command completed; `code` is its exit status.
    Exited { code: i32 },
    /// The timeout expired and the command was terminated.
    TimedOut,
    /// Stopped without a timeout (the call gave up, or the task was stopped).
    Cancelled,
    /// Killed by a signal Bricks did not send for a timeout or a cancel.
    Killed { signal: Option<i32> },
}

/// Everything known about an ordinary command that ended.
#[derive(Debug, Clone)]
pub struct RunOutcome {
    pub status: RunStatus,
    pub stdout: Captured,
    pub stderr: Captured,
    /// Monotonic duration of the command.
    pub duration: std::time::Duration,
    /// Facts the caller should show: leftover processes stopped, pipeline exit
    /// codes when an earlier stage failed and the last exited 0.
    pub notes: Vec<String>,
    /// Processes terminated because of a timeout or a stop.
    pub terminated: procs::Termination,
}

/// One ordinary command, from its start to its end.
pub struct Run {
    task: Arc<Task>,
    timed_out: AtomicBool,
    stop_report: parking_lot::Mutex<procs::Termination>,
    launch_notes: Vec<String>,
    /// Set once the watcher has recorded the end (stop report).
    watched: tokio::sync::watch::Receiver<bool>,
}

impl Run {
    /// The task behind the command: its id, its pid, its output.
    pub fn task(&self) -> &Arc<Task> {
        &self.task
    }

    /// The outcome, once the task ended.
    fn outcome(&self) -> RunOutcome {
        let status = if self.timed_out.load(Ordering::SeqCst) {
            RunStatus::TimedOut
        } else {
            match self.task.state() {
                TaskState::Completed { code } => RunStatus::Exited { code },
                TaskState::Failed {
                    code: Some(code),
                    signal: None,
                } => RunStatus::Exited { code },
                TaskState::Failed { signal, .. } => RunStatus::Killed { signal },
                TaskState::Stopped | TaskState::Starting | TaskState::Running => {
                    RunStatus::Cancelled
                }
            }
        };
        let [stdout, mut stderr] = self
            .task
            .output()
            .unwrap_or_else(|| [Captured::default(), Captured::default()]);
        stderr.text = self.task.mask_script_path(&stderr.text);
        let mut notes = self.launch_notes.clone();
        if let Some(note) = self.task.pipeline_note() {
            notes.push(note);
        }
        if let Some(t) = self.task.leftovers()
            && !t.targeted.is_empty()
        {
            notes.push(format!(
                "{} process(es) left running by the command were stopped ({}); use \
                 `background: true` for long-running processes",
                t.targeted.len(),
                t.targeted
                    .iter()
                    .map(|p| p.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        RunOutcome {
            status,
            stdout,
            stderr,
            duration: self.task.elapsed(),
            notes,
            terminated: self.stop_report.lock().clone(),
        }
    }
}

/// The caller's handle on an ordinary command. Dropped before its end (the
/// call was cancelled), the command is killed: its group, at once.
pub struct Command {
    run: Option<Arc<Run>>,
}

impl Command {
    /// The task behind the command.
    pub fn task(&self) -> &Arc<Task> {
        &self.run.as_ref().expect("command already finished").task
    }

    /// Waits for the command's end and returns its outcome.
    pub async fn finish(&mut self) -> RunOutcome {
        let run = Arc::clone(self.run.as_ref().expect("command already finished"));
        let mut watched = run.watched.clone();
        let _ = watched.wait_for(|done| *done).await;
        let outcome = run.outcome();
        self.run = None;
        outcome
    }
}

impl Drop for Command {
    fn drop(&mut self) {
        if let Some(run) = self.run.take() {
            run.task.kill_now();
        }
    }
}

impl ShellSessions {
    /// Starts an isolated ordinary command in `cwd`. `timeout` is a deadline
    /// from now: at its end the command's processes are stopped.
    #[allow(clippy::too_many_arguments)]
    pub async fn spawn_command(
        &self,
        program: ShellProgram,
        tool_name: &'static str,
        command: &str,
        stdin: Option<&str>,
        cwd: &Path,
        config: &ShellConfig,
        timeout: Duration,
    ) -> std::io::Result<Command> {
        let n = self.next_task.fetch_add(1, Ordering::SeqCst);
        let dir = self.dir.join(format!("task-{n}"));
        let launch_env = env::build_env(&config.prepend_path, &config.extra_path);
        let pipeline_capture = matches!(program, ShellProgram::Bash(_));
        let ordinary = Ordinary {
            capture: config.capture.clone(),
            spill: [
                self.dir.join(format!("raw-{n}.stdout")),
                self.dir.join(format!("raw-{n}.stderr")),
            ],
            grace: config.term_grace,
        };
        let task = match Task::start(TaskSpec {
            id: format!("bg-{n}"),
            command,
            description: None,
            cwd,
            notes: &[],
            env: &launch_env,
            stdin,
            ready_pattern: None,
            dir: dir.clone(),
            program,
            tool_name,
            limits: config.tasks.clone(),
            pipeline_capture,
            ordinary: Some(ordinary),
        })
        .await
        {
            Ok(t) => t,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        let (watched_tx, _) = tokio::sync::watch::channel(false);
        let watched_rx = watched_tx.subscribe();
        let run = Arc::new(Run {
            task,
            timed_out: AtomicBool::new(false),
            stop_report: parking_lot::Mutex::new(procs::Termination::default()),
            launch_notes: Vec::new(),
            watched: watched_rx,
        });
        self.track(Arc::clone(&run));
        let watch = Arc::clone(&run);
        let grace = config.term_grace;
        tokio::spawn(async move {
            tokio::select! {
                _ = watch.task.wait_end() => {}
                _ = tokio::time::sleep(timeout) => {
                    if !watch.task.state().is_finished() {
                        watch.timed_out.store(true, Ordering::SeqCst);
                        let (_, report) = watch.task.stop_report(grace).await;
                        *watch.stop_report.lock() = report;
                    }
                }
            }
            watch.task.wait_end().await;
            let _ = watched_tx.send(true);
        });
        Ok(Command { run: Some(run) })
    }

    /// Keeps a command's run among the session's, until it ends.
    fn track(&self, run: Arc<Run>) {
        let mut commands = self.commands.lock();
        commands.retain(|r| !r.task().state().is_finished());
        commands.push(run);
    }
}

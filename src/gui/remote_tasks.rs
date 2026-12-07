//! The running tasks of a PAIRED crab (#3323).
//!
//! The strip above a composer, the card it opens into, the detail modal and
//! the rail all read the detached commands this machine's background manager
//! holds. While a paired crab holds the window those surfaces were empty: the
//! commands run on the HOST, its manager is not reachable from here, and the
//! window asked this machine's manager a question about another machine.
//!
//! The answer is one roster over the wire (`tasks/running`) and one tail per
//! open detail (`tasks/output`), both read on the side that owns the files.
//! The window keeps the roster in a cache and every surface reads the cache,
//! so no frame waits on a socket: a fetch that lands repaints, and a fetch
//! that fails leaves the last answer standing instead of emptying the card.
//!
//! The output path travels so a reader can find the file on the HOST. The
//! window never opens it: a path from another machine is a name here, and the
//! tail is read where the file lives.

use super::*;
use opencrabs::ui_core::crab_source::CrabSource;

/// How often the roster is re-read while a paired crab holds the window.
///
/// The same beat as the local strip's elapsed time (one second), because a
/// roster that ages while the strip counts would print a task as older than
/// it is. One small JSON call per second per window, and none at all while
/// this machine's own crab is on screen.
pub(crate) const ROSTER_TICK: std::time::Duration = std::time::Duration::from_secs(1);

impl Dashboard {
    /// Replace the cached roster with what the crab answered (#3323).
    ///
    /// `at` is when the answer was read, and it is what lets the strip count
    /// on: the host measured the elapsed seconds at ITS moment, so the window
    /// adds the age of the answer to them rather than pretending the two
    /// clocks agree.
    ///
    /// A task that left the roster takes its cached tail with it, so a detail
    /// reopened later cannot paint the output of a command that has since
    /// ended under a row that now names something else.
    pub(crate) fn absorb_remote_roster(
        &mut self,
        rows: Vec<opencrabs::remote::instance_client::RemoteBackgroundTask>,
        at: std::time::Instant,
    ) {
        let running: std::collections::HashSet<Uuid> = rows
            .iter()
            .filter_map(|row| Uuid::parse_str(&row.id).ok())
            .collect();
        self.remote_task_tails.retain(|id, _| running.contains(id));
        self.remote_tasks = rows;
        self.remote_tasks_at = Some(at);
        self.remote_tasks_error = None;
    }

    /// Ask the paired crab what it is running, at most once a [`ROSTER_TICK`]
    /// (#3323). Called once per poll tick, and only while a remote holds the
    /// window: this machine's own manager is read directly, with no cache and
    /// no socket in the way.
    ///
    /// The call goes out on its own thread through [`CrabSource::run`], so a
    /// crab that answers slowly never holds a frame, and the answer is dropped
    /// when the epoch moved: a roster read from the crab that just left must not
    /// paint under the name of the one that arrived.
    pub(crate) fn poll_remote_tasks(&mut self, cx: &mut Context<Self>) {
        let Some(remote) = self.crab.as_remote().cloned() else {
            return;
        };
        if self
            .remote_tasks_at
            .is_some_and(|at| at.elapsed() < ROSTER_TICK)
        {
            return;
        }
        // Stamped before the call goes out: a slow crab must not let the next
        // fifty-millisecond tick queue a second read of the same roster.
        self.remote_tasks_at = Some(std::time::Instant::now());
        let epoch = self.crab_epoch;
        let crab = CrabSource::Remote(remote);
        cx.spawn(async move |this, cx| {
            let answer = crab
                .run("task-roster", move |crab| async move {
                    crab.background_tasks(None).await
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.crab_epoch != epoch {
                    return;
                }
                match answer {
                    Ok(rows) => {
                        this.absorb_remote_roster(rows, std::time::Instant::now());
                        cx.notify();
                    }
                    // A crab that stopped answering keeps the last roster: the
                    // strip goes on naming work that may well still be running
                    // rather than blinking empty on one failed call. The reason
                    // is kept so the card can say why it stopped moving.
                    Err(e) => {
                        let line = format!("{e:#}");
                        if this.remote_tasks_error.as_deref() != Some(line.as_str()) {
                            logging::warn(&format!("remote task roster: {line}"));
                        }
                        this.remote_tasks_error = Some(line);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Whether the host still lists `task` as running (#3323). A task that left
    /// the roster has ended, and the detail's clock stops with it even though
    /// the build's own log lived on the other machine.
    pub(crate) fn remote_task_running(&self, task: Uuid) -> bool {
        self.remote_tasks
            .iter()
            .any(|row| Uuid::parse_str(&row.id).ok() == Some(task))
    }

    /// The cached roster of one conversation, oldest first, with the seconds
    /// carried forward to now.
    ///
    /// This machine's own crab is not answered from here: its manager is on
    /// this side of the wire and reading it through a cache would only add a
    /// frame of lag to a number that is already exact.
    pub(crate) fn remote_task_rows(&self, session: Uuid) -> Option<Vec<task_list::TaskRow>> {
        self.crab.as_remote()?;
        let age = self
            .remote_tasks_at
            .map(|at| at.elapsed().as_secs())
            .unwrap_or(0);
        Some(
            self.remote_tasks
                .iter()
                .filter(|row| Uuid::parse_str(&row.session).ok() == Some(session))
                .filter_map(|row| {
                    Some(task_list::TaskRow {
                        id: Uuid::parse_str(&row.id).ok()?,
                        label: row.label.clone(),
                        command: row.command.clone(),
                        tag: remote_tag(&row.tag),
                        secs: row.elapsed_secs.saturating_add(age),
                        // A command running on the HOST is not this
                        // process's to stop, and the wire carries no cancel
                        // for it: the row says so instead of offering a door
                        // that would do nothing (#3323).
                        ours: false,
                    })
                })
                .collect(),
        )
    }

    /// Every session's roster as one map, for the rail (#3323).
    pub(crate) fn remote_rail_running(&self) -> HashMap<Uuid, SharedString> {
        let age = self
            .remote_tasks_at
            .map(|at| at.elapsed().as_secs())
            .unwrap_or(0);
        let mut by_session: HashMap<Uuid, Vec<(String, u64)>> = HashMap::new();
        for row in &self.remote_tasks {
            let Ok(session) = Uuid::parse_str(&row.session) else {
                continue;
            };
            by_session
                .entry(session)
                .or_default()
                .push((row.label.clone(), row.elapsed_secs.saturating_add(age)));
        }
        let mut map = HashMap::new();
        for (session, tasks) in by_session {
            if let Some(line) = opencrabs::tui::render::format_background_tasks(
                &tasks,
                opencrabs::tui::render::LABEL_CHARS,
            ) {
                map.insert(session, SharedString::from(format!("\u{23f3} {line}")));
            }
        }
        map
    }

    /// The output of one remote task, as last read, asking the host for a
    /// fresh copy when the cached one is older than a tick (#3323).
    ///
    /// The read goes out on its own thread through [`CrabSource::run`], never
    /// on the frame: a detail modal repaints every 300 ms and a socket that
    /// answered slowly would freeze the window while it waited.
    pub(crate) fn remote_task_tail(
        &mut self,
        session: Uuid,
        task: Uuid,
        cx: &mut Context<Self>,
    ) -> Option<SharedString> {
        let remote = self.crab.as_remote().cloned()?;
        let fresh = self
            .remote_task_tails
            .get(&task)
            .is_some_and(|tail| tail.read_at.elapsed() < task_list::TAIL_TICK);
        if !fresh {
            // The stamp is set before the call goes out, so a modal that
            // repaints while the answer is in flight does not queue a second
            // read of the same file.
            self.remote_task_tails
                .entry(task)
                .or_insert_with(|| task_strip::RemoteTaskTail {
                    read_at: std::time::Instant::now(),
                    path: None,
                    text: None,
                })
                .read_at = std::time::Instant::now();
            let epoch = self.crab_epoch;
            let crab = CrabSource::Remote(remote);
            cx.spawn(async move |this, cx| {
                let answer = crab
                    .run("task-output", move |crab| async move {
                        crab.task_output(session, task).await
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    // Read for a crab the window has since left: dropped,
                    // like every other remote answer.
                    if this.crab_epoch != epoch {
                        return;
                    }
                    match answer {
                        Ok(output) => {
                            let tail = this.remote_task_tails.entry(task).or_insert_with(|| {
                                task_strip::RemoteTaskTail {
                                    read_at: std::time::Instant::now(),
                                    path: None,
                                    text: None,
                                }
                            });
                            tail.path = Some(output.path);
                            tail.text = Some(SharedString::from(output.text));
                            cx.notify();
                        }
                        Err(e) => {
                            // The host went quiet: the last read stands, and
                            // the strip keeps naming the task.
                            logging::error(&format!("remote task output: {e}"));
                        }
                    }
                });
            })
            .detach();
        }
        self.remote_task_tails
            .get(&task)
            .and_then(|tail| tail.text.clone())
    }

    /// The HOST's path for one remote task, for the detail's subtitle.
    pub(crate) fn remote_task_path(&self, task: Uuid) -> Option<String> {
        self.remote_task_tails
            .get(&task)
            .and_then(|tail| tail.path.clone())
    }
}

/// The tag a remote row paints with.
///
/// `TaskRow::tag` is a `&'static str`, and the four words are the ones the
/// host's own card prints, so the two surfaces name a task the same way. An
/// unknown word (a newer host with a source this build does not know) paints
/// as `detached` rather than as nothing: an empty tag reads as a bug.
fn remote_tag(tag: &str) -> &'static str {
    match tag {
        "claude" => "claude",
        "task" => "task",
        "survivor" => "survivor",
        _ => "detached",
    }
}

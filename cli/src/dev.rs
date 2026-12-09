//! The `skyzen dev` supervisor.
//!
//! One loop serves both providers. Native dev restarts the child on every debounced change;
//! Cloudflare dev leaves `wrangler dev` running and re-runs the wasm build instead, because
//! wrangler reloads the regenerated bundle on its own and restarting it would drop local state
//! and rebind the port.

use crate::{
    environment,
    error::{Result, ResultExt as _},
    output,
    providers::{self, CommandPlan, RunMode, Task},
};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use notify_debouncer_full::{
    new_debouncer,
    notify::{
        event::{AccessKind, AccessMode},
        EventKind, RecursiveMode,
    },
    DebounceEventResult, DebouncedEvent,
};
use std::{
    path::{Path, PathBuf},
    process::Child,
    sync::mpsc::{self, RecvTimeoutError},
    time::Duration,
};

/// How long to coalesce filesystem events before acting on them.
const DEBOUNCE: Duration = Duration::from_millis(300);

/// How often the loop wakes to notice the child exited on its own.
const POLL: Duration = Duration::from_millis(250);

/// How long a child gets to exit after `SIGINT` before it is killed.
#[cfg(unix)]
const GRACE: Duration = Duration::from_secs(2);

enum Signal {
    FileEvents(DebounceEventResult),
    Shutdown,
}

/// Everything the supervisor needs.
#[derive(Debug)]
pub struct Supervision<'a> {
    /// The process to run.
    pub command: &'a CommandPlan,
    /// The build to re-run under [`RunMode::Rebuild`].
    pub build: Option<&'a dyn Task>,
    /// Whether a change restarts the child or re-runs the build.
    pub mode: RunMode,
    /// Environment for the child, from the project's `.env` files.
    pub child_env: &'a [(String, String)],
    /// The directory to watch.
    pub watch_root: &'a Path,
}

/// A supervised child that is reclaimed on every exit path.
///
/// The loop used to terminate the child only on the shutdown branch, so a watcher error or a
/// disconnected channel returned with the server still holding its listening socket — and the next
/// `skyzen dev` failed to bind. A `Drop` guard covers `?`, `break` and panics alike.
struct SupervisedChild {
    child: Option<Child>,
}

impl SupervisedChild {
    fn spawn(command: &CommandPlan, child_env: &[(String, String)]) -> Result<Self> {
        output::step(command.display());
        let child = providers::spawn_command(command, child_env)?;
        Ok(Self { child: Some(child) })
    }

    /// Whether the child has exited on its own, reporting its status once.
    fn report_if_exited(&mut self) -> Result<()> {
        let Some(child) = self.child.as_mut() else {
            return Ok(());
        };
        if let Some(status) = child.try_wait()? {
            output::step(format!(
                "process exited with status {status}, waiting for changes"
            ));
            self.child = None;
        }
        Ok(())
    }

    fn terminate(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        terminate(&mut child);
    }
}

impl Drop for SupervisedChild {
    fn drop(&mut self) {
        self.terminate();
    }
}

/// Run the supervision loop.
///
/// # Errors
///
/// Fails when the watcher cannot be installed or the child cannot be launched. A watcher *event*
/// error is reported and the loop continues: losing one filesystem event is not a reason to tear
/// down a working dev session.
pub fn supervise(supervision: &Supervision<'_>) -> Result<()> {
    let ignore = build_ignore_matcher(supervision.watch_root)?;
    let (signal_tx, signal_rx) = mpsc::channel();
    let fs_tx = signal_tx.clone();
    ctrlc::set_handler(move || {
        let _ = signal_tx.send(Signal::Shutdown);
    })
    .context("failed to install Ctrl+C handler")?;

    let mut debouncer = new_debouncer(DEBOUNCE, None, move |result| {
        let _ = fs_tx.send(Signal::FileEvents(result));
    })
    .context("failed to initialize file watcher")?;

    for watch_path in watch_paths(supervision.watch_root) {
        let mode = if watch_path.is_dir() {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        debouncer
            .watch(&watch_path, mode)
            .with_context(|| format!("failed to watch {}", watch_path.display()))?;
    }

    let mut child = SupervisedChild::spawn(supervision.command, supervision.child_env)?;
    loop {
        match signal_rx.recv_timeout(POLL) {
            Ok(Signal::FileEvents(result)) => {
                if !has_relevant_change(result, &ignore) {
                    continue;
                }
                on_change(supervision, &mut child)?;
            }
            Err(RecvTimeoutError::Timeout) => child.report_if_exited()?,
            // Ctrl+C, or the watcher thread going away. Either way the guard reclaims the child.
            Ok(Signal::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    Ok(())
}

fn on_change(supervision: &Supervision<'_>, child: &mut SupervisedChild) -> Result<()> {
    match supervision.mode {
        RunMode::Restart | RunMode::Once => {
            output::step("change detected, restarting");
            child.terminate();
            *child = SupervisedChild::spawn(supervision.command, supervision.child_env)?;
        }
        RunMode::Rebuild => {
            let Some(plan) = supervision.build else {
                output::warn("change detected, but this run has no build step to repeat");
                return Ok(());
            };
            output::step("change detected, rebuilding worker artifacts");
            // A rebuild failure is a compile error the user is about to fix, not a reason to stop
            // supervising: wrangler keeps serving the previous bundle until the next success.
            if let Err(error) = plan.run() {
                output::warn(format!("rebuild failed: {}", error.chain()));
            }
        }
    }
    Ok(())
}

fn terminate(child: &mut Child) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }

    #[cfg(unix)]
    {
        use nix::{
            sys::signal::{kill, Signal},
            unistd::Pid,
        };
        use std::{thread, time::Instant};

        if let Ok(raw) = i32::try_from(child.id()) {
            let _ = kill(Pid::from_raw(raw), Signal::SIGINT);
            let deadline = Instant::now() + GRACE;
            while Instant::now() < deadline {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    }

    let _ = child.kill();
    let _ = child.wait();
}

fn watch_paths(root: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![
        root.join("src"),
        root.join("examples"),
        root.join("tests"),
        root.join("Skyzen.toml"),
        root.join("Cargo.toml"),
    ];
    // An edited `.env` changes what the child sees, so it belongs in the watch set too.
    candidates.extend(environment::Environment::paths(root));

    candidates.retain(|path| path.exists());
    candidates.sort();
    candidates.dedup();
    candidates
}

fn build_ignore_matcher(root: &Path) -> Result<Gitignore> {
    let mut builder = GitignoreBuilder::new(root);
    let gitignore_path = root.join(".gitignore");
    if gitignore_path.exists() {
        if let Some(error) = builder.add(&gitignore_path) {
            return Err(error)
                .with_context(|| format!("failed to load {}", gitignore_path.display()));
        }
    }

    for pattern in ["target", ".git", ".skyzen", "node_modules", "dist"] {
        builder.add_line(None, pattern)?;
    }
    builder.build().context("failed to build ignore matcher")
}

/// Whether a batch of filesystem events contains anything worth acting on.
///
/// A watcher error is reported and treated as "nothing changed" rather than propagated: the
/// previous code returned from the supervisor here, abandoning the running child.
fn has_relevant_change(result: DebounceEventResult, ignore: &Gitignore) -> bool {
    let events = match result {
        Ok(events) => events,
        Err(errors) => {
            for error in errors {
                output::warn(format!("file watch error: {error}"));
            }
            return false;
        }
    };

    events
        .iter()
        .filter(|event| !is_read(event))
        .flat_map(|event| &event.paths)
        .any(|path| {
            !ignore
                .matched_path_or_any_parents(path, path.is_dir())
                .is_ignore()
        })
}

/// Whether an event reports a read rather than a change.
///
/// Linux inotify reports every `open()` of a watched file or directory (`IN_OPEN`, surfaced as
/// `EventKind::Access`), including the rebuild's own reads of `Cargo.toml` and `src/`, so acting
/// on those events would re-trigger the build forever. `FSEvents` and `ReadDirectoryChangesW`
/// never report reads, which is why the loop only shows on Linux. Closing a file that was open
/// for writing (`IN_CLOSE_WRITE`) is the one access that is a change: a `MAP_SHARED` write
/// produces no `IN_MODIFY`, so it is the only event such a write leaves behind.
fn is_read(event: &DebouncedEvent) -> bool {
    matches!(
        event.kind,
        EventKind::Access(kind) if kind != AccessKind::Close(AccessMode::Write)
    )
}

#[cfg(test)]
mod tests {
    use super::{build_ignore_matcher, has_relevant_change, watch_paths};
    use notify_debouncer_full::{
        notify::{
            event::{AccessKind, AccessMode, ModifyKind},
            Event, EventKind,
        },
        DebouncedEvent,
    };
    use std::time::Instant;

    #[test]
    fn reads_of_watched_files_are_not_changes() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        let ignore = build_ignore_matcher(root).expect("ignore matcher");
        let source = root.join("src/main.rs");

        let open = Event::new(EventKind::Access(AccessKind::Open(AccessMode::Any)))
            .add_path(source.clone());
        let opened_dir = Event::new(EventKind::Access(AccessKind::Open(AccessMode::Any)))
            .add_path(root.join("src"));
        assert!(!has_relevant_change(
            Ok(vec![
                DebouncedEvent::new(open, Instant::now()),
                DebouncedEvent::new(opened_dir, Instant::now()),
            ]),
            &ignore
        ));

        let modify = Event::new(EventKind::Modify(ModifyKind::Any)).add_path(source.clone());
        assert!(has_relevant_change(
            Ok(vec![DebouncedEvent::new(modify, Instant::now())]),
            &ignore
        ));

        // The only trace a shared-mapping write leaves is the close of a writable descriptor.
        let close_write =
            Event::new(EventKind::Access(AccessKind::Close(AccessMode::Write))).add_path(source);
        assert!(has_relevant_change(
            Ok(vec![DebouncedEvent::new(close_write, Instant::now())]),
            &ignore
        ));
    }

    #[test]
    fn generated_and_vendored_directories_are_ignored() {
        let dir = tempfile::tempdir().expect("temp dir");
        let ignore = build_ignore_matcher(dir.path()).expect("ignore matcher");
        for ignored in [
            "target/foo.rs",
            ".skyzen/gen/wrangler.toml",
            "dist/worker.js",
        ] {
            assert!(
                ignore
                    .matched_path_or_any_parents(dir.path().join(ignored), false)
                    .is_ignore(),
                "{ignored} should be ignored"
            );
        }
        assert!(!ignore
            .matched_path_or_any_parents(dir.path().join("src/main.rs"), false)
            .is_ignore());
    }

    #[test]
    fn a_valid_gitignore_is_loaded_and_honored() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join(".gitignore"), "generated/\n*.tmp\n")
            .expect("write .gitignore");
        let ignore = build_ignore_matcher(dir.path()).expect("valid .gitignore loads");
        assert!(ignore
            .matched_path_or_any_parents(dir.path().join("generated/out.rs"), false)
            .is_ignore());
        assert!(ignore
            .matched_path_or_any_parents(dir.path().join("scratch.tmp"), false)
            .is_ignore());
        assert!(!ignore
            .matched_path_or_any_parents(dir.path().join("src/main.rs"), false)
            .is_ignore());
    }

    #[test]
    fn the_watch_set_covers_sources_the_manifest_and_the_env_files() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        std::fs::create_dir_all(root.join("src")).expect("create src");
        std::fs::write(root.join("Cargo.toml"), "").expect("write Cargo.toml");
        std::fs::write(root.join("Skyzen.toml"), "").expect("write Skyzen.toml");
        std::fs::write(root.join(".env"), "").expect("write .env");

        let watched = watch_paths(root);
        assert!(watched.contains(&root.join("src")));
        assert!(watched.contains(&root.join("Cargo.toml")));
        assert!(watched.contains(&root.join("Skyzen.toml")));
        assert!(watched.contains(&root.join(".env")));
        // Nothing that does not exist is registered, or the watcher fails to install.
        assert!(!watched.contains(&root.join("tests")));
    }
}

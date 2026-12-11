//! The `Sink` seam (docs/architecture.md §3.3): delivers new `notify` proposals outward. v1 has
//! one sink, [`NotifyCommand`] (spec §6.7).

use std::fmt;
use std::io::{Read, Seek};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

/// A new `notify` proposal, with the placeholders of `notify_command`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Subject title.
    pub title: String,
    /// `owner/name`.
    pub repo: String,
    /// The thread's link (spec §6.6).
    pub url: String,
    /// Name of the rule that proposed it.
    pub rule: String,
    /// The forge's reason for the notification.
    pub reason: String,
}

/// A notifier ran past its deadline. The caller stops notifying for the rest of the run.
#[derive(Debug)]
pub struct TimedOut(pub String);

impl fmt::Display for TimedOut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TimedOut {}

/// Delivers a notice. The caller logs a failure; it never fails a sync.
pub trait Sink {
    /// Deliver one notice.
    fn notify(&self, notice: &Notice) -> Result<()>;
}

/// `notify_command`: an argv template run without a shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyCommand {
    argv: Vec<String>,
    /// A notifier still running after this is killed: it would hold `sync.lock` otherwise.
    timeout: Duration,
}

impl NotifyCommand {
    /// The sink for `argv`; `None` when it is empty, which disables notifications.
    pub fn new(argv: Vec<String>) -> Option<Self> {
        (!argv.is_empty()).then_some(Self {
            argv,
            timeout: Duration::from_secs(10),
        })
    }

    /// The argv with placeholders filled in. `{title}` goes last: only the title, which other
    /// people write, may itself contain a placeholder, and it must reach the command verbatim.
    fn args(&self, n: &Notice) -> Vec<String> {
        self.argv
            .iter()
            .map(|a| {
                a.replace("{repo}", &n.repo)
                    .replace("{url}", &n.url)
                    .replace("{rule}", &n.rule)
                    .replace("{reason}", &n.reason)
                    .replace("{title}", &n.title)
            })
            .collect()
    }
}

impl Sink for NotifyCommand {
    fn notify(&self, notice: &Notice) -> Result<()> {
        let args = self.args(notice);
        let (program, rest) = args.split_first().expect("argv is non-empty");
        // No pipes: stdout is pult's sync log, and a pipe held open by a backgrounded grandchild
        // would block the wait. Stderr goes to an anonymous file for the same reason.
        let mut stderr = tempfile::tempfile().context("creating notifier stderr file")?;
        let mut child = Command::new(program)
            .args(rest)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr.try_clone()?))
            .spawn()
            .with_context(|| format!("running notify_command {program}"))?;
        let deadline = Instant::now() + self.timeout;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(TimedOut(format!(
                    "notify_command {program} timed out after {}s",
                    self.timeout.as_secs_f32()
                ))
                .into());
            }
            thread::sleep(Duration::from_millis(20));
        };
        if !status.success() {
            // Capped, and read lossily: the notifier controls it.
            let mut tail = Vec::new();
            stderr.rewind()?;
            stderr.take(2048).read_to_end(&mut tail)?;
            let tail = String::from_utf8_lossy(&tail);
            let tail = tail.trim();
            if tail.is_empty() {
                bail!("notify_command {program} failed ({status})");
            }
            bail!("notify_command {program} failed ({status}): {tail}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(title: &str) -> Notice {
        Notice {
            title: title.into(),
            repo: "example/repo".into(),
            url: "https://github.com/example/repo/pull/1".into(),
            rule: "mention".into(),
            reason: "mention".into(),
        }
    }

    #[test]
    fn fills_placeholders_title_last() {
        let cmd = NotifyCommand::new(
            [
                "n",
                "-t",
                "{repo}: {rule}",
                "-m",
                "{title}",
                "-o",
                "{url}",
                "{reason}",
            ]
            .map(String::from)
            .to_vec(),
        )
        .unwrap();
        assert_eq!(
            cmd.args(&notice("Fix {repo} {url}")),
            [
                "n",
                "-t",
                "example/repo: mention",
                "-m",
                "Fix {repo} {url}",
                "-o",
                "https://github.com/example/repo/pull/1",
                "mention"
            ]
        );
        assert!(NotifyCommand::new(Vec::new()).is_none());
    }

    #[test]
    fn reports_a_missing_program() {
        let cmd = NotifyCommand::new(vec!["/nonexistent/notifier".into()]).unwrap();
        let e = cmd.notify(&notice("x")).unwrap_err();
        assert!(format!("{e:#}").contains("/nonexistent/notifier"), "{e:#}");
    }

    #[test]
    fn kills_a_notifier_that_hangs_and_reports_failures() {
        let sh = |script: &str| ["/bin/sh", "-c", script].map(String::from).to_vec();
        let mut hang = NotifyCommand::new(sh("while :; do :; done")).unwrap();
        hang.timeout = Duration::from_millis(200);
        let started = Instant::now();
        let e = hang.notify(&notice("x")).unwrap_err();
        assert!(e.to_string().contains("timed out"), "{e:#}");
        assert!(e.downcast_ref::<TimedOut>().is_some());
        assert!(started.elapsed() < Duration::from_secs(5));

        let fail = NotifyCommand::new(sh("exit 3")).unwrap();
        let e = fail.notify(&notice("x")).unwrap_err();
        assert!(e.to_string().contains("failed"), "{e:#}");

        let noisy = NotifyCommand::new(sh("echo boom >&2; exit 1")).unwrap();
        let e = noisy.notify(&notice("x")).unwrap_err();
        assert!(e.to_string().ends_with(": boom"), "{e:#}");
        assert!(
            NotifyCommand::new(sh("exit 0"))
                .unwrap()
                .notify(&notice("x"))
                .is_ok()
        );
    }
}

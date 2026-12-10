//! The `Sink` seam (docs/architecture.md §3.3): delivers new `notify` proposals outward. v1 has
//! one sink, [`NotifyCommand`] (spec §6.7).

use std::process::{Command, Stdio};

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

/// Delivers a notice. The caller logs a failure; it never fails a sync.
pub trait Sink {
    /// Deliver one notice.
    fn notify(&self, notice: &Notice) -> Result<()>;
}

/// `notify_command`: an argv template run without a shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyCommand {
    argv: Vec<String>,
}

impl NotifyCommand {
    /// The sink for `argv`; `None` when it is empty, which disables notifications.
    pub fn new(argv: Vec<String>) -> Option<Self> {
        (!argv.is_empty()).then_some(Self { argv })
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
    // shortcut: no timeout, since notifiers return at once; add one if a slow notifier shows up.
    fn notify(&self, notice: &Notice) -> Result<()> {
        let args = self.args(notice);
        let (program, rest) = args.split_first().expect("argv is non-empty");
        // stdout stays out of pult's own stdout, which is the sync log.
        let out = Command::new(program)
            .args(rest)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .with_context(|| format!("running notify_command {program}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let first = stderr.lines().next().unwrap_or("").trim();
            bail!("notify_command {program} failed ({}): {first}", out.status);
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
}

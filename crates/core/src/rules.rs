//! Triage rules: `triage.toml` (docs/spec.md §2.4), CEL compile and classify (§4.1, §4.3), the
//! rule variables (§4.2) and the rules fingerprint (§4.6).

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use cel::{Context, Env, Program, Value};
use serde::Deserialize;

use crate::domain::{Action, PullFacts, Thread, Tier};
use crate::owners;

/// `triage.toml` as written: gh-tamis's `config.toml` keys plus per-rule `action` and `auto`
/// (ADR 0010).
#[derive(Debug, Deserialize)]
struct File {
    #[serde(default = "default_bot_suffixes")]
    bot_suffixes: Vec<String>,
    #[serde(default)]
    owned: Vec<String>,
    #[serde(default)]
    not_owned: Vec<String>,
    #[serde(default)]
    notify_command: Vec<String>,
    rule: Vec<RuleSpec>,
}

#[derive(Debug, Deserialize)]
struct RuleSpec {
    name: String,
    when: String,
    tier: Tier,
    action: Option<Action>,
    #[serde(default)]
    auto: bool,
}

const KEYS: [&str; 5] = [
    "bot_suffixes",
    "owned",
    "not_owned",
    "notify_command",
    "rule",
];
const RULE_KEYS: [&str; 5] = ["name", "when", "tier", "action", "auto"];

fn default_bot_suffixes() -> Vec<String> {
    vec!["[bot]".into()]
}

/// The loaded and validated `triage.toml`, with its rules compiled.
pub struct Triage {
    /// Author login suffixes that mark a bot, on top of the forge's own bot flag.
    pub bot_suffixes: Vec<String>,
    /// Repositories always owned (`owner/repo` or `owner/*`), checked after `not_owned` (§7.1).
    pub owned: Vec<String>,
    /// Repositories never owned.
    pub not_owned: Vec<String>,
    /// Argv template for new `notify` proposals (§6.7); empty disables it.
    pub notify_command: Vec<String>,
    /// Rules in file order; the first match decides.
    pub rules: Vec<Rule>,
    /// Unknown keys and malformed patterns: loaded anyway, as gh-tamis does (§2.4).
    pub warnings: Vec<String>,
    env: Arc<Env>,
}

/// One compiled rule (§4.1).
pub struct Rule {
    /// Unique, non-empty name.
    pub name: String,
    /// The CEL source of the condition.
    pub when: String,
    /// The verdict's tier.
    pub tier: Tier,
    /// The rule's `action`, else the tier's default (§4.4).
    pub action: Action,
    /// Proposals are applied without review (§4.5).
    pub auto: bool,
    program: Program,
}

impl Triage {
    /// Reads and validates `triage.toml` at `path`, printing its warnings to stderr.
    pub fn load(path: &Path) -> Result<Self> {
        let src =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        let triage = Self::parse(&src).with_context(|| format!("load {}", path.display()))?;
        for w in &triage.warnings {
            eprintln!("warning: {}: {w}", path.display());
        }
        Ok(triage)
    }

    /// Parses and validates `triage.toml` content (§2.4). Errors: no rules, an empty or
    /// repeated name, a condition that does not compile, an unknown tier or action. Unknown keys
    /// and patterns other than `owner/repo` or `owner/*` only add to `warnings`.
    pub fn parse(src: &str) -> Result<Self> {
        let table: toml::Table = toml::from_str(src)?;
        let mut warnings = unknown_keys(&table, &KEYS, "");
        if let Some(toml::Value::Array(rules)) = table.get("rule") {
            for (i, rule) in rules.iter().enumerate() {
                if let toml::Value::Table(rule) = rule {
                    warnings.extend(unknown_keys(rule, &RULE_KEYS, &format!("rule[{i}].")));
                }
            }
        }
        let file = File::deserialize(table)?;
        ensure!(!file.rule.is_empty(), "no rules configured");
        for (key, patterns) in [("owned", &file.owned), ("not_owned", &file.not_owned)] {
            for p in patterns.iter().filter(|p| !owners::valid_pattern(p)) {
                warnings.push(format!(
                    "{key}: pattern {p:?} is not owner/repo or owner/*; it may match no \
                     repository"
                ));
            }
        }
        let env = Arc::new(Env::stdlib());
        let mut names = HashSet::new();
        let rules = file
            .rule
            .into_iter()
            .map(|s| {
                ensure!(!s.name.is_empty(), "rule with an empty name");
                ensure!(
                    names.insert(s.name.clone()),
                    "rule {:?} defined twice",
                    s.name
                );
                let program = env
                    .compile(&s.when)
                    .map_err(|e| anyhow!("rule {:?}: {e}", s.name))?;
                // cel is built without chrono (ADR 0006): these compile but fail every run.
                for f in ["timestamp", "duration"] {
                    ensure!(
                        !program.references().has_function(f),
                        "rule {:?}: {f}() is not available",
                        s.name
                    );
                }
                Ok(Rule {
                    action: s.action.unwrap_or(s.tier.default_action()),
                    name: s.name,
                    when: s.when,
                    tier: s.tier,
                    auto: s.auto,
                    program,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            bot_suffixes: file.bot_suffixes,
            owned: file.owned,
            not_owned: file.not_owned,
            notify_command: file.notify_command,
            rules,
            warnings,
            env,
        })
    }

    /// The first rule whose condition is true, or `None` when no rule matches. An evaluation
    /// error or a non-bool result is an error naming the rule; the caller adds the thread.
    pub fn classify(&self, vars: &Vars) -> Result<Option<&Rule>> {
        let mut ctx = Context::with_env(Arc::clone(&self.env));
        let strings = [
            ("reason", &vars.reason),
            ("kind", &vars.kind),
            ("repo", &vars.repo),
            ("owner", &vars.owner),
            ("title", &vars.title),
            ("author", &vars.author),
            ("state", &vars.state),
        ];
        for (name, value) in strings {
            ctx.add_variable_from_value(name, value.as_str());
        }
        let bools = [
            ("unread", vars.unread),
            ("bot", vars.bot),
            ("draft", vars.draft),
            ("direct", vars.direct),
            ("owned", vars.owned),
        ];
        for (name, value) in bools {
            ctx.add_variable_from_value(name, value);
        }
        ctx.add_variable_from_value("requested_teams", vars.requested_teams.clone());
        for rule in &self.rules {
            match rule
                .program
                .execute(&ctx)
                .with_context(|| format!("rule {:?}", rule.name))?
            {
                Value::Bool(true) => return Ok(Some(rule)),
                Value::Bool(false) => {}
                other => bail!("rule {:?} returned {other:?}, not a bool", rule.name),
            }
        }
        Ok(None)
    }

    /// Hash over the ordered rules (name, `when`, tier, action), `bot_suffixes`, `owned` and
    /// `not_owned` (§4.6), as 16 hex digits. Stable across builds and platforms, since proposals
    /// store it.
    pub fn fingerprint(&self) -> String {
        let mut h = Fnv::default();
        for rule in &self.rules {
            for field in [
                rule.name.as_str(),
                &rule.when,
                rule.tier.as_str(),
                rule.action.as_str(),
            ] {
                h.field(field);
            }
        }
        // Section names separate the lists, so moving a string from one to another is a change.
        for (section, values) in [
            ("bot_suffixes", &self.bot_suffixes),
            ("owned", &self.owned),
            ("not_owned", &self.not_owned),
        ] {
            h.field(section);
            for v in values {
                h.field(v);
            }
        }
        format!("{:016x}", h.0)
    }
}

fn unknown_keys(table: &toml::Table, known: &[&str], prefix: &str) -> Vec<String> {
    table
        .keys()
        .filter(|k| !known.contains(&k.as_str()))
        .map(|k| format!("unknown key {prefix}{k}"))
        .collect()
}

/// FNV-1a, 64 bit: std's hashers are not stable across Rust releases.
pub(crate) struct Fnv(pub(crate) u64);

impl Default for Fnv {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    /// Length-prefixed, so field boundaries are part of the hash.
    pub(crate) fn field(&mut self, s: &str) {
        for b in (s.len() as u64).to_le_bytes().iter().chain(s.as_bytes()) {
            self.0 = (self.0 ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
}

/// What a rule sees about one thread (§4.2). Field names are the CEL variable names; every
/// variable is always defined.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Vars {
    pub reason: String,
    pub kind: String,
    pub repo: String,
    pub owner: String,
    pub title: String,
    pub unread: bool,
    pub author: String,
    pub bot: bool,
    pub state: String,
    pub draft: bool,
    pub direct: bool,
    pub owned: bool,
    pub requested_teams: Vec<String>,
}

impl Vars {
    /// The variables of `thread`, as gh-tamis builds them: PR fields come from `pull` when
    /// given, `me` is the current user's login, `owned` the resolved ownership (§7.1).
    pub fn new(
        thread: &Thread,
        pull: Option<&PullFacts>,
        me: &str,
        owned: bool,
        bot_suffixes: &[String],
    ) -> Self {
        let mut v = Self {
            reason: thread.reason.clone(),
            kind: thread.kind.as_str().to_owned(),
            repo: thread.repo.0.clone(),
            owner: thread.repo.owner().to_owned(),
            title: thread.title.clone(),
            unread: thread.unread,
            owned,
            ..Self::default()
        };
        if let Some(p) = pull {
            v.author = p.author.login.clone();
            v.bot = p.author.bot || bot_suffixes.iter().any(|s| p.author.login.ends_with(s));
            v.state = p.state.as_str().to_owned();
            v.draft = p.draft;
            v.direct = p
                .requested_reviewers
                .iter()
                .any(|u| u.eq_ignore_ascii_case(me));
            v.requested_teams = p.requested_teams.clone();
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Actor, PullState, RepoName, SubjectKind, ThreadId};

    const RULES: &str = r#"
        bot_suffixes = ["[bot]", "-bot"]
        [[rule]]
        name = "mention"
        when = 'reason == "mention"'
        tier = "notify"
        [[rule]]
        name = "bot"
        when = 'bot'
        tier = "on-demand"
        action = "read"
        auto = true
        [[rule]]
        name = "rest"
        when = 'true'
        tier = "list"
    "#;

    fn err(src: &str) -> String {
        format!("{:#}", Triage::parse(src).err().unwrap())
    }

    #[test]
    fn parses_defaults_action_and_auto() {
        let t = Triage::parse(RULES).unwrap();
        assert_eq!(t.bot_suffixes, ["[bot]", "-bot"]);
        let r = &t.rules;
        assert_eq!((r[0].action, r[0].auto), (Action::Keep, false));
        assert_eq!((r[1].action, r[1].auto), (Action::Read, true));
        assert_eq!(r[2].action, Action::Read);

        let t = Triage::parse("[[rule]]\nname = \"x\"\nwhen = 'true'\ntier = \"clear\"").unwrap();
        assert_eq!(t.bot_suffixes, ["[bot]"]);
        assert!(t.owned.is_empty() && t.not_owned.is_empty() && t.notify_command.is_empty());
        assert_eq!(t.rules[0].action, Action::Done);
    }

    #[test]
    fn rejects_invalid_config() {
        let rule = |name: &str, when: &str| {
            format!("[[rule]]\nname = {name:?}\nwhen = {when:?}\ntier = \"list\"\n")
        };
        assert!(err("rule = []").contains("no rules"));
        assert!(err("owned = []").contains("rule"));
        assert!(err(&rule("", "true")).contains("empty name"));
        let twice = format!("{}{}", rule("a", "true"), rule("a", "false"));
        assert!(err(&twice).contains("\"a\" defined twice"));
        assert!(err(&rule("broken", "reason ==")).contains("rule \"broken\""));
        let time = rule(
            "old",
            "timestamp(\"2026-01-01T00:00:00Z\") < timestamp(\"2027-01-01T00:00:00Z\")",
        );
        assert!(err(&time).contains("rule \"old\": timestamp() is not available"));
        let span = rule(
            "slow",
            "title == \"x\" || duration(\"1h\") > duration(\"1m\")",
        );
        assert!(err(&span).contains("rule \"slow\": duration() is not available"));
        assert!(err("[[rule]]\nname = \"a\"\nwhen = 'true'\ntier = \"urgent\"").contains("urgent"));
        let action = "[[rule]]\nname = \"a\"\nwhen = 'true'\ntier = \"list\"\naction = \"drop\"";
        assert!(err(action).contains("drop"));
    }

    #[test]
    fn unknown_keys_and_bad_patterns_warn() {
        let src = r#"
            colour = 1
            not_owned = ["octo-org", "octo-org/*"]
            [[rule]]
            name = "a"
            when = 'true'
            tier = "list"
            [[rule]]
            name = "b"
            when = 'true'
            tier = "list"
            prio = 2
        "#;
        let t = Triage::parse(src).unwrap();
        assert_eq!(t.warnings.len(), 3, "{:?}", t.warnings);
        assert!(t.warnings[0].contains("unknown key colour"));
        assert!(t.warnings[1].contains("unknown key rule[1].prio"));
        assert!(t.warnings[2].contains("not_owned: pattern \"octo-org\""));
        assert_eq!(t.not_owned, ["octo-org", "octo-org/*"]);
        assert!(Triage::parse(RULES).unwrap().warnings.is_empty());
    }

    #[test]
    fn load_names_the_file() {
        let e = Triage::load(Path::new("/nonexistent/triage.toml"))
            .err()
            .unwrap();
        assert!(format!("{e:#}").contains("/nonexistent/triage.toml"));
    }

    #[test]
    fn first_match_wins() {
        let t = Triage::parse(RULES).unwrap();
        let mut v = Vars {
            reason: "mention".into(),
            bot: true,
            ..Vars::default()
        };
        assert_eq!(t.classify(&v).unwrap().unwrap().name, "mention");
        v.reason = "subscribed".into();
        assert_eq!(t.classify(&v).unwrap().unwrap().name, "bot");
        v.bot = false;
        assert_eq!(t.classify(&v).unwrap().unwrap().name, "rest");
    }

    #[test]
    fn no_match_and_runtime_errors() {
        let t = Triage::parse("[[rule]]\nname = \"x\"\nwhen = 'draft'\ntier = \"list\"").unwrap();
        assert!(t.classify(&Vars::default()).unwrap().is_none());

        let t = Triage::parse("[[rule]]\nname = \"x\"\nwhen = 'title'\ntier = \"list\"").unwrap();
        let e = t.classify(&Vars::default()).err().unwrap();
        assert!(format!("{e:#}").contains("rule \"x\" returned"));

        let t = Triage::parse("[[rule]]\nname = \"y\"\nwhen = 'nope'\ntier = \"list\"").unwrap();
        let e = t.classify(&Vars::default()).err().unwrap();
        assert!(format!("{e:#}").contains("rule \"y\""));
    }

    #[test]
    fn every_variable_is_visible() {
        let when = r#"reason == "r" && kind == "k" && repo == "o/n" && owner == "o" && title == "t"
            && unread && author == "a" && bot && state == "open" && draft && direct && owned
            && "core" in requested_teams"#;
        let src = format!("[[rule]]\nname = \"all\"\nwhen = '''{when}'''\ntier = \"list\"");
        let t = Triage::parse(&src).unwrap();
        let v = Vars {
            reason: "r".into(),
            kind: "k".into(),
            repo: "o/n".into(),
            owner: "o".into(),
            title: "t".into(),
            unread: true,
            author: "a".into(),
            bot: true,
            state: "open".into(),
            draft: true,
            direct: true,
            owned: true,
            requested_teams: vec!["core".into()],
        };
        assert!(t.classify(&v).unwrap().is_some());
    }

    #[test]
    fn regex_matches_is_available() {
        let src = r#"[[rule]]
            name = "release"
            when = 'title.matches("^chore(\\(.+\\))?: release ")'
            tier = "digest""#;
        let t = Triage::parse(src).unwrap();
        let v = |title: &str| Vars {
            title: title.into(),
            ..Vars::default()
        };
        assert!(
            t.classify(&v("chore(main): release 1.0"))
                .unwrap()
                .is_some()
        );
        assert!(t.classify(&v("chore: release 1.0")).unwrap().is_some());
        assert!(t.classify(&v("feat: release notes")).unwrap().is_none());
    }

    #[test]
    fn fingerprint_tracks_what_changes_proposals() {
        let base = Triage::parse(RULES).unwrap().fingerprint();
        assert_eq!(base.len(), 16);
        assert_eq!(base, Triage::parse(RULES).unwrap().fingerprint());
        // auto and notify_command do not change proposals.
        let same = RULES.replace("auto = true", "auto = false");
        let same = format!("notify_command = [\"x\"]\n{same}");
        assert_eq!(base, Triage::parse(&same).unwrap().fingerprint());
        // An explicit action equal to the tier default is the same rule.
        let same = RULES.replace("tier = \"list\"", "tier = \"list\"\naction = \"read\"");
        assert_eq!(base, Triage::parse(&same).unwrap().fingerprint());
        let changed = [
            RULES.replace("\"mention\"\n", "\"mentioned\"\n"),
            RULES.replace("'bot'", "'bot && true'"),
            RULES.replace("tier = \"notify\"", "tier = \"digest\""),
            RULES.replace("action = \"read\"", "action = \"done\""),
            RULES.replace("\"-bot\"", "\"-robot\""),
            format!("owned = [\"a/*\"]\n{RULES}"),
            format!("not_owned = [\"a/*\"]\n{RULES}"),
        ];
        let mut seen = HashSet::from([base]);
        for src in &changed {
            let fp = Triage::parse(src).unwrap().fingerprint();
            assert!(seen.insert(fp), "{src}");
        }
    }

    fn thread(kind: SubjectKind) -> Thread {
        Thread {
            id: ThreadId("1".into()),
            repo: RepoName("octo-org/api".into()),
            kind,
            title: "Fix it".into(),
            number: Some(7),
            reason: "review_requested".into(),
            unread: true,
            updated_at: "2026-12-10T09:00:00Z".parse().unwrap(),
            web_url: "https://example.com".into(),
        }
    }

    fn pull(login: &str, bot: bool, state: PullState) -> PullFacts {
        PullFacts {
            number: 7,
            author: Actor {
                login: login.into(),
                bot,
            },
            state,
            draft: true,
            requested_reviewers: vec!["Alice".into()],
            requested_teams: vec!["platform".into()],
            web_url: "https://example.com/pull/7".into(),
        }
    }

    #[test]
    fn vars_from_thread_without_pull() {
        let v = Vars::new(&thread(SubjectKind::CheckSuite), None, "alice", true, &[]);
        assert_eq!(
            v,
            Vars {
                reason: "review_requested".into(),
                kind: "CheckSuite".into(),
                repo: "octo-org/api".into(),
                owner: "octo-org".into(),
                title: "Fix it".into(),
                unread: true,
                owned: true,
                ..Vars::default()
            }
        );
    }

    #[test]
    fn vars_from_pull() {
        let suffixes = ["[bot]".to_owned(), "-bot".to_owned()];
        let t = thread(SubjectKind::PullRequest);
        let p = pull("bob", false, PullState::Merged);
        let v = Vars::new(&t, Some(&p), "alice", false, &suffixes);
        assert_eq!(v.kind, "PullRequest");
        assert_eq!((v.author.as_str(), v.state.as_str()), ("bob", "merged"));
        assert!(v.draft && !v.bot && !v.owned);
        assert!(v.direct, "login compared case-insensitively");
        assert_eq!(v.requested_teams, ["platform"]);
        assert!(!Vars::new(&t, Some(&p), "carol", false, &suffixes).direct);

        let bot = |login: &str, forge_bot: bool| {
            let p = pull(login, forge_bot, PullState::Open);
            Vars::new(&t, Some(&p), "alice", false, &suffixes).bot
        };
        assert!(bot("renovate[bot]", false));
        assert!(bot("release-bot", false));
        assert!(bot("ci", true));
        assert!(!bot("robot-fan", false));
        assert_eq!(
            Vars::new(
                &t,
                Some(&pull("x", false, PullState::Closed)),
                "",
                false,
                &[]
            )
            .state,
            "closed"
        );
    }
}

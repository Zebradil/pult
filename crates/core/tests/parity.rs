//! gh-tamis parity (docs/architecture.md §7): pult picks the rule and tier gh-tamis picks.
//!
//! `fixtures/parity/config.toml` is gh-tamis's `config.example.toml` (7488207) verbatim. The
//! `rule` and `tier` of each case in `fixtures/parity/cases.toml` were produced by running
//! gh-tamis's own `Rules::classify` over the case's variables, not derived by hand.

use pult_core::domain::Tier;
use pult_core::rules::{Triage, Vars};
use serde::Deserialize;

#[derive(Deserialize)]
struct Cases {
    case: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    rule: String,
    tier: Tier,
    vars: CaseVars,
}

/// `Vars` as written in the fixture: omitted variables take their default.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct CaseVars {
    reason: String,
    kind: String,
    repo: String,
    owner: String,
    title: String,
    unread: bool,
    author: String,
    bot: bool,
    state: String,
    draft: bool,
    direct: bool,
    owned: bool,
    requested_teams: Vec<String>,
}

impl From<CaseVars> for Vars {
    fn from(v: CaseVars) -> Self {
        Self {
            reason: v.reason,
            kind: v.kind,
            repo: v.repo,
            owner: v.owner,
            title: v.title,
            unread: v.unread,
            author: v.author,
            bot: v.bot,
            state: v.state,
            draft: v.draft,
            direct: v.direct,
            owned: v.owned,
            requested_teams: v.requested_teams,
        }
    }
}

#[test]
fn example_config_matches_gh_tamis() {
    let triage = Triage::parse(include_str!("fixtures/parity/config.toml")).unwrap();
    assert!(triage.warnings.is_empty(), "{:?}", triage.warnings);
    let cases: Cases = toml::from_str(include_str!("fixtures/parity/cases.toml")).unwrap();

    let mut covered: Vec<&str> = Vec::new();
    for case in cases.case {
        let rule = triage
            .classify(&case.vars.into())
            .unwrap()
            .unwrap_or_else(|| panic!("{}: no rule matched", case.name));
        assert_eq!(
            (rule.name.as_str(), rule.tier),
            (case.rule.as_str(), case.tier),
            "{}",
            case.name
        );
        covered.push(&rule.name);
    }
    for rule in &triage.rules {
        assert!(
            covered.contains(&rule.name.as_str()),
            "no case for {}",
            rule.name
        );
    }
}

/// gh-tamis's `first_match_wins_and_sees_all_facts`.
#[test]
fn gh_tamis_first_match_wins_and_sees_all_facts() {
    let triage = Triage::parse(
        r#"
        [[rule]]
        name = "mention"
        when = 'reason == "mention"'
        tier = "notify"
        [[rule]]
        name = "bot-foreign"
        when = 'bot && !owned && "backup" in requested_teams'
        tier = "on-demand"
        [[rule]]
        name = "rest"
        when = 'true'
        tier = "digest"
        "#,
    )
    .unwrap();
    let mut v = Vars {
        reason: "review_requested".into(),
        bot: true,
        requested_teams: vec!["backup".into()],
        ..Vars::default()
    };
    assert_eq!(triage.classify(&v).unwrap().unwrap().name, "bot-foreign");
    v.reason = "mention".into();
    assert_eq!(triage.classify(&v).unwrap().unwrap().tier, Tier::Notify);
    v = Vars::default();
    assert_eq!(triage.classify(&v).unwrap().unwrap().name, "rest");
}

/// gh-tamis's `non_bool_rule_is_an_error`.
#[test]
fn gh_tamis_non_bool_rule_is_an_error() {
    let triage =
        Triage::parse("[[rule]]\nname = \"x\"\nwhen = 'title'\ntier = \"list\"\n").unwrap();
    assert!(triage.classify(&Vars::default()).is_err());
}

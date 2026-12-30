//! Tokens: read again, switched, added; a tab reopened with another.
use crate::app::accounts::{SwitchJob, Then};
use crate::app::act::Act;
use crate::app::act_tests::{T, t};
use crate::app::outside::SwitchBy;
use crate::app::tab::State;
use crate::tokens::{self, Account};

impl T {
    /// A saved token's file, as claude-switch writes it; the tokens read again.
    fn token(&mut self, name: &str, value: &str) {
        let dir = self.app.m.out.tokens_dir.clone();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{name}.json")), format!("{{\"env\":{{\"CLAUDE_CODE_OAUTH_TOKEN\":\"{value}\"}}}}")).unwrap();
        self.app.m.reload_tokens(true);
    }

    /// settings.json as claude-switch leaves it: the machine on `value` (None: the login account).
    fn machine(&mut self, value: Option<&str>) {
        let file = self.app.m.out.settings_file.clone();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let env = value.map(|v| format!("{{\"CLAUDE_CODE_OAUTH_TOKEN\":\"{v}\"}}")).unwrap_or_else(|| "{}".into());
        std::fs::write(file, format!("{{\"env\":{env}}}")).unwrap();
        self.app.m.reload_tokens(true);
    }

    fn token_arg(&self, name: &str) -> String {
        format!("--settings '{}/{name}.json'", self.app.m.out.tokens_dir.display())
    }
}

const LOGIN_ARG: &str = "--settings '{\"env\":{\"CLAUDE_CODE_OAUTH_TOKEN\":\"\"}}'";

#[test]
fn act_tokens_refresh() {
    let mut t = t("tokens-refresh");
    assert_eq!(t.app.m.tokens.label(), "login");
    let dir = t.app.m.out.tokens_dir.clone();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("b.json"), "{\"env\":{\"CLAUDE_CODE_OAUTH_TOKEN\":\"fake-oat-bbbbbb123456\"}}").unwrap();
    std::fs::create_dir_all(t.app.m.out.settings_file.parent().unwrap()).unwrap();
    std::fs::write(&t.app.m.out.settings_file, "{\"env\":{\"CLAUDE_CODE_OAUTH_TOKEN\":\"fake-oat-bbbbbb123456\"}}").unwrap();
    t.apply(vec![Act::TokensRefresh]);
    assert_eq!(t.app.m.tokens.label(), "b");
    assert_eq!(t.app.m.tokens.get("b").unwrap().last6, "123456");
    // what the model keeps is a name, six characters and a path: never the value
    assert!(!format!("{:?}", t.app.m.tokens.list).contains("bbbbbb12"));
    // a name for the /login account (written by claude-switch, read from next to the tokens folder) reaches the menus
    std::fs::write(dir.with_file_name("login-name"), "datnt\n").unwrap();
    t.apply(vec![Act::TokensRefresh]);
    assert_eq!(t.app.m.tokens.login_entry(), "datnt (login)");
    assert_eq!(t.app.m.tokens.label(), "b", "the machine is on a token: its name stays");
    // the old claude-switch's one token (token.env) is moved into the folder, as the script does
    std::fs::write(dir.with_file_name("token.env"), "CLAUDE_CODE_OAUTH_TOKEN=sk-ant-oat01-old111\n").unwrap();
    t.apply(vec![Act::TokensRefresh]);
    assert_eq!(t.app.m.tokens.get("main").map(|k| k.last6.as_str()), Some("old111"));
    assert!(t.toast().contains("saved as “main”"), "{}", t.toast());
}

#[test]
fn act_reopen() {
    let mut t = t("reopen");
    t.token("b", "fake-oat-bbbbbb123456");
    let (a, b) = (t.tab(Some("s-alpha")), t.tab(Some("s-beta")));
    t.apply(vec![Act::Select(a)]);
    let old = t.app.m.tabs[a].id;
    t.apply(vec![Act::Reopen(a, Account::Token("b".into()))]);
    t.tick();
    assert_eq!(t.started().last().unwrap(), &format!("tab: claude --resume s-alpha {}", t.token_arg("b")));
    let tab = &t.app.m.tabs[a];
    assert_eq!((tab.account.clone(), tab.started_with.as_deref(), tab.session.as_deref()), (Account::Token("b".into()), Some("b"), Some("s-alpha")));
    assert_ne!(tab.id, old, "a new tab id: the old claude's hooks aren't the new one's");
    assert_eq!((t.app.m.tabs.len(), t.app.v.sel, t.app.m.tabs[b].session.as_deref()), (2, Some(a), Some("s-beta")), "same place, selection kept");
    t.apply(vec![Act::Reopen(a, Account::Login)]);
    t.tick();
    assert_eq!(t.started().last().unwrap(), &format!("tab: claude --resume s-alpha {LOGIN_ARG}"));
    assert_eq!(t.app.m.tabs[a].started_with.as_deref(), Some("login"));
    t.apply(vec![Act::Reopen(a, Account::Machine)]);
    t.tick();
    assert_eq!(t.started().last().unwrap(), "tab: claude --resume s-alpha");
    // a token whose file is gone: the machine's, and said so
    t.apply(vec![Act::Reopen(a, Account::Token("gone".into()))]);
    t.tick();
    assert_eq!(t.started().last().unwrap(), "tab: claude --resume s-alpha");
    assert_eq!(t.app.m.tabs[a].account, Account::Machine);
    assert!(t.toast().contains("“gone” is gone"), "{}", t.toast());
    // a name that isn't one never reaches a path
    t.apply(vec![Act::Reopen(a, Account::Token("../x".into()))]);
    t.tick();
    assert_eq!(t.app.m.tabs[a].account, Account::Machine);
    // Claude working in it: asked first, nothing started
    let n = t.started().len();
    t.app.m.tabs[a].state = State::Running;
    t.apply(vec![Act::Reopen(a, Account::Login)]);
    assert_eq!((t.started().len(), t.app.v.reopen_ask.clone().map(|(_, a)| a)), (n, Some(Account::Login)));
    // no session yet: nothing to resume
    let new = t.tab(None);
    t.apply(vec![Act::Reopen(new, Account::Login)]);
    assert_eq!(t.started().len(), n + 1, "only the new tab started");
    assert!(t.toast().contains("no session yet"), "{}", t.toast());
}

#[test]
fn act_reopen_now() {
    let mut t = t("reopen-now");
    t.token("b", "fake-oat-bbbbbb123456");
    let a = t.tab(Some("s-alpha"));
    t.app.m.tabs[a].state = State::Running;
    let id = t.app.m.tabs[a].id;
    t.apply(vec![Act::ReopenNow(id, Account::Token("b".into()))]);
    t.tick();
    assert_eq!(t.started().last().unwrap(), &format!("tab: claude --resume s-alpha {}", t.token_arg("b")));
    assert!(t.app.m.tabs[a].state == State::Idle && t.app.m.tabs[a].account == Account::Token("b".into()));
    assert_eq!(t.toast(), "Reopened on b");
    let n = t.started().len();
    t.apply(vec![Act::ReopenNow(id, Account::Login)]);
    assert_eq!(t.started().len(), n, "the tab is gone under that id");
}

#[test]
fn act_switch_machine() {
    let mut t = t("switch");
    t.token("b", "sk-ant-oat01-bbbbbb123456");
    let settings = t.app.m.out.settings_file.clone();
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&settings, "{\"model\": \"opus\"}").unwrap();
    t.apply(vec![Act::SwitchMachine(Some("b".into()))]);
    assert_eq!(t.started(), ["claude -p (token …123456)"], "tried first, never the token whole");
    assert_eq!(t.app.m.switching.as_deref(), Some("b"));
    assert_eq!(t.app.m.tokens.label(), "login", "nothing written before the token is tried");
    // one at a time
    t.apply(vec![Act::SwitchMachine(None)]);
    assert_eq!(t.started().len(), 1);
    assert!(t.toast().contains("still being tried"), "{}", t.toast());
    // it works: settings.json written (its other settings kept), read again, said
    t.tick();
    assert_eq!(t.app.m.switching, None);
    assert_eq!(t.toast(), "Whole machine now on b");
    assert_eq!(tokens::machine_value(&settings).as_deref(), Some("sk-ant-oat01-bbbbbb123456"));
    assert!(std::fs::read_to_string(&settings).unwrap().contains("\"model\": \"opus\""));
    // back to /login: at once, nothing to try
    t.apply(vec![Act::SwitchMachine(None)]);
    assert_eq!(t.started().len(), 1);
    assert_eq!(t.toast(), "Whole machine now on login");
    assert_eq!(t.app.m.tokens.machine, tokens::Machine::Login);
    assert!(std::fs::read_to_string(&settings).unwrap().contains("\"model\": \"opus\""));
    // from a token no saved one has: it is kept as manual-<last 6>
    t.machine(Some("sk-ant-oat01-mmmmmm777777"));
    t.apply(vec![Act::SwitchMachine(None)]);
    assert_eq!(t.toast(), "Whole machine now on login · the token it was on is saved as “manual-777777”");
    assert!(t.app.m.tokens.get("manual-777777").is_some());
    // onto a saved token from one set by hand: that one is kept too (12-19: it was lost)
    t.machine(Some("sk-ant-oat01-hhhhhh555555"));
    t.apply(vec![Act::SwitchMachine(Some("b".into()))]);
    t.tick();
    assert_eq!(t.toast(), "Whole machine now on b · the token it was on is saved as “manual-555555”");
    assert_eq!(tokens::value_named(&t.app.m.out.tokens_dir, "manual-555555").as_deref(), Some("sk-ant-oat01-hhhhhh555555"));
    // a name that isn't one, a token that isn't saved, a file that isn't a setup-token token: nothing tried
    let n = t.started().len();
    t.token("odd", "fake-oat-x");
    t.apply(vec![Act::SwitchMachine(Some("--x".into())), Act::SwitchMachine(Some("gone".into()))]);
    assert_eq!(t.toast(), "No saved token “gone”");
    t.apply(vec![Act::SwitchMachine(Some("odd".into()))]);
    assert!(t.toast().contains("isn't a token"), "{}", t.toast());
    assert_eq!(t.started().len(), n);
}

#[test]
fn a_failed_switch_says_why_and_the_demo_never_runs_it() {
    let mut t = t("switch-fail");
    t.token("b", "sk-ant-oat01-bbbbbb123456");
    t.machine(Some("sk-ant-oat01-mmmmmm777777"));
    let settings = std::fs::read_to_string(&t.app.m.out.settings_file).unwrap();
    t.app.m.out.switch = SwitchBy::Never;
    t.apply(vec![Act::SwitchMachine(Some("b".into()))]);
    t.tick();
    assert!(t.toast().starts_with("Couldn't switch: demo"), "{}", t.toast());
    t.apply(vec![Act::SwitchMachine(None)]);
    assert!(t.toast().starts_with("Couldn't switch: demo"), "{}", t.toast());
    t.apply(vec![Act::AddToken("c".into(), "sk-ant-oat01-cccccc".into())]);
    t.tick();
    assert!(t.toast().starts_with("Couldn't add “c”: demo"), "{}", t.toast());
    assert!(t.started().is_empty(), "{:?}", t.started());
    assert_eq!(std::fs::read_to_string(&t.app.m.out.settings_file).unwrap(), settings, "the machine untouched");
    assert!(t.app.m.tokens.get("c").is_none() && t.app.m.tokens.get("manual-777777").is_none(), "no token saved");
}

#[test]
fn act_reopen_stale() {
    let mut t = t("stale");
    t.token("b", "fake-oat-bbbbbb123456");
    let (a, b, c) = (t.tab(Some("s-alpha")), t.tab(Some("s-beta")), t.tab(None));
    let _ = c;
    t.app.m.tabs[b].state = State::Running;
    assert!(t.app.m.stale_tabs().is_empty());
    // the machine moves to b: the tabs started on login are stale (the new one has no session)
    t.machine(Some("fake-oat-bbbbbb123456"));
    assert_eq!(t.app.m.stale_tabs(), vec![0, 1], "the tab with no session can't be reopened: not counted");
    t.app.m.tabs[a].account = Account::Login;
    assert_eq!(t.app.m.stale_tabs(), vec![1], "a tab on its own account is never stale");
    t.app.m.tabs[a].account = Account::Machine;
    let n = t.started().len();
    t.apply(vec![Act::ReopenStale]);
    let toast = t.toast();
    t.tick();
    assert_eq!(t.started().len(), n + 1, "only the idle one");
    assert_eq!(t.started().last().unwrap(), "tab: claude --resume s-alpha");
    assert_eq!(t.app.m.tabs[a].started_with.as_deref(), Some("b"));
    assert!(toast.starts_with("Reopened 1 tab ·") && toast.contains("“beta” (Claude is working)"), "{toast}");
    assert_eq!(t.app.m.stale_tabs(), vec![1]);
}

#[test]
fn a_reopening_tab_waits_for_its_claude_to_end() {
    let mut t = t("reopen-wait");
    let (a, b) = (t.tab(Some("s-alpha")), t.tab(Some("s-beta")));
    t.apply(vec![Act::Select(a)]);
    let (old, n) = (t.app.m.tabs[a].id, t.started().len());
    t.apply(vec![Act::Reopen(a, Account::Login)]);
    // its claude hasn't ended: nothing resumed, and the tab isn't swept away
    t.app.m.tabs[a].term.exited = false;
    t.tick();
    assert_eq!((t.started().len(), t.app.m.tabs.len(), t.app.m.tabs[a].id), (n, 2, old));
    assert!(t.app.m.tabs[a].reopening.is_some());
    // still not ended after 10 s: said once, still waiting
    t.app.m.tabs[a].reopening.as_mut().unwrap().since -= 11.0;
    t.tick();
    assert!(t.toast().contains("hasn't ended yet"), "{}", t.toast());
    assert_eq!((t.started().len(), t.app.m.tabs.len()), (n, 2));
    // ended: resumed in the same place, selection kept
    t.app.m.tabs[a].term.exited = true;
    t.tick();
    assert_eq!(t.started().last().unwrap(), &format!("tab: claude --resume s-alpha {LOGIN_ARG}"));
    assert_eq!((t.app.m.tabs.len(), t.app.v.sel, t.app.m.tabs[b].session.as_deref()), (2, Some(a), Some("s-beta")));
    assert!(t.app.m.tabs[a].reopening.is_none() && t.app.m.tabs[a].id != old);
}

#[test]
fn a_reopen_that_cannot_start_closes_the_tab_and_says_so() {
    let mut t = t("reopen-fail");
    let a = t.tab(Some("s-alpha"));
    t.apply(vec![Act::Reopen(a, Account::Login)]);
    t.app.m.out.broken_shell = true;
    t.tick();
    assert!(t.app.m.tabs.is_empty(), "the tab stays dead otherwise");
    assert_eq!(t.toast(), "couldn't reopen alpha; it's in Recent");
}

#[test]
fn a_failed_reopen_before_another_tab_does_not_panic() {
    let mut t = t("reopen-fail-two");
    let a = t.tab(Some("s-alpha"));
    t.tab(Some("s-beta"));
    t.apply(vec![Act::Reopen(a, Account::Login)]);
    t.app.m.out.broken_shell = true;
    t.tick(); // closing tab 0 shifts tab 1 down: indexing past the end panicked
    assert_eq!(t.app.m.tabs.len(), 1);
    assert_eq!(t.app.m.tabs[0].session.as_deref(), Some("s-beta"));
}

#[test]
fn a_tab_is_old_when_the_token_changed_not_when_it_was_renamed() {
    let mut t = t("stale-key");
    t.token("b", "fake-oat-bbbbbb123456");
    t.machine(Some("fake-oat-bbbbbb123456"));
    let a = t.tab(Some("s-alpha"));
    assert_eq!(t.app.m.tabs[a].started_key.as_deref(), Some("123456"));
    // the file renamed, then the token saved under no name at all: the same token
    std::fs::rename(t.app.m.out.token_file("b"), t.app.m.out.token_file("renamed")).unwrap();
    t.app.m.reload_tokens(true);
    assert!(t.app.m.stale_tabs().is_empty(), "renamed, not changed");
    std::fs::remove_file(t.app.m.out.token_file("renamed")).unwrap();
    t.app.m.reload_tokens(true);
    assert!(t.app.m.stale_tabs().is_empty(), "no name now, same token");
    // a tab from before keys: unknown, not old
    t.app.m.tabs[a].started_key = None;
    t.machine(Some("fake-oat-cccccc999999"));
    assert!(t.app.m.stale_tabs().is_empty());
    t.app.m.tabs[a].started_key = Some("123456".into());
    assert_eq!(t.app.m.stale_tabs(), vec![a], "another token");
    // a token called login isn't the /login account
    t.token("login", "fake-oat-llllll000000");
    t.machine(Some("fake-oat-llllll000000"));
    t.app.m.tabs[a].started_key = Some("login".into());
    assert_eq!(t.app.m.stale_tabs(), vec![a]);
}

#[test]
fn a_switch_still_running_is_waited_for() {
    let mut t = t("switch-later");
    let (tx, rx) = std::sync::mpsc::channel();
    *t.app.m.switch_job.get() = Some(SwitchJob { rx, then: Then::Add { name: "b".into(), value: "sk-ant-oat01-bbbbbb".into() } });
    t.app.m.switching = Some("trying b".into());
    // ticks before the check answers keep the job and its label
    t.tick();
    t.tick();
    assert_eq!(t.app.m.switching.as_deref(), Some("trying b"));
    assert!(t.app.m.switch_job.get().is_some());
    assert!(tx.send(Err("bad token".into())).is_ok(), "the reply has someone to go to");
    t.tick();
    assert_eq!(t.app.m.switching, None);
    assert_eq!(t.toast(), "Couldn't add “b”: bad token");
    assert!(t.app.m.tokens.get("b").is_none(), "a token that failed isn't saved");
}

#[test]
fn act_add_token() {
    let mut t = t("add");
    t.apply(vec![Act::AddToken("b".into(), "export CLAUDE_CODE_OAUTH_TOKEN='sk-ant-oat01-SECRETSECRET'\n".into())]);
    assert_eq!(t.started(), ["claude -p (token …SECRET)"], "tried first, as pasted but cleaned");
    assert!(!t.started().iter().any(|l| l.contains("SECRETSECRET")), "never the token whole");
    assert!(t.app.m.tokens.get("b").is_none(), "saved once it works");
    t.tick();
    assert_eq!(t.toast(), "Saved token “b”");
    assert_eq!(t.app.m.tokens.get("b").unwrap().last6, "SECRET");
    assert_eq!(tokens::value_named(&t.app.m.out.tokens_dir, "b").as_deref(), Some("sk-ant-oat01-SECRETSECRET"));
    // replaced while the whole machine is on it: the machine moves to the new one
    t.machine(Some("sk-ant-oat01-SECRETSECRET"));
    t.apply(vec![Act::AddToken("b".into(), "sk-ant-oat01-NEWNEW654321".into())]);
    t.tick();
    assert_eq!(t.toast(), "Replaced token “b” · the whole machine was on it: now on the new one");
    assert_eq!(tokens::machine_value(&t.app.m.out.settings_file).as_deref(), Some("sk-ant-oat01-NEWNEW654321"));
    assert_eq!(t.app.m.tokens.label(), "b");
    assert_eq!(t.app.m.tokens.get("manual-SECRET"), None, "replaced on purpose: no copy of the old one");
    // a store that fails: the machine stays on the token it was on
    t.machine(Some("sk-ant-oat01-NEWNEW654321"));
    std::fs::create_dir(t.app.m.out.tokens_dir.join(format!(".b.json.{}.tmp", std::process::id()))).unwrap();
    t.apply(vec![Act::AddToken("b".into(), "sk-ant-oat01-THIRDTHIRD99".into())]);
    t.tick();
    assert!(t.toast().starts_with("Couldn't add “b”: can't save token b"), "{}", t.toast());
    assert_eq!(tokens::machine_value(&t.app.m.out.settings_file).as_deref(), Some("sk-ant-oat01-NEWNEW654321"), "settings.json not moved to a token kept nowhere");
    assert_eq!(tokens::value_named(&t.app.m.out.tokens_dir, "b").as_deref(), Some("sk-ant-oat01-NEWNEW654321"));
    // not a name, no token, not a setup-token token, the /login account's name: nothing tried
    std::fs::write(t.app.m.out.tokens_dir.with_file_name("login-name"), "me\n").unwrap();
    t.app.m.reload_tokens(true);
    let n = t.started().len();
    t.apply(vec![Act::AddToken("a b".into(), "sk-ant-oat01-x".into()), Act::AddToken("c".into(), "  ".into())]);
    assert_eq!(t.toast(), "Needs a name (letters, digits, . _ -) and a token");
    t.apply(vec![Act::AddToken("c".into(), "sk-ant-api03-x".into())]);
    assert!(t.toast().starts_with("Not a token from"), "{}", t.toast());
    t.apply(vec![Act::AddToken("me".into(), "sk-ant-oat01-x".into())]);
    assert!(t.toast().contains("/login account's name"), "{}", t.toast());
    assert_eq!(t.started().len(), n);
}

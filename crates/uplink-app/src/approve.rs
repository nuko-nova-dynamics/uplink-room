//! Agent approvals, answered wherever they show: the run panel, the Inbox and the conversation
//! the run reports to. Each place builds from a run view (`runs.get` and `inbox.get` give the
//! same one), and an answer on its way is known everywhere, so no place offers a second one.

use rune::{El, Span, col, el, icon, rich, row, text};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::icons;
use crate::inbox::button;
use crate::look::{BODY, HOVER, LINE, MUTED, RAISED, SMALL, TEXT, WAIT, color};
use crate::runs::{FAILED, primary};
use crate::shell::Shell;

/// `.decide .lbl`: 12 px at 600.
const NEEDS_YOU: rune::TextStyle = rune::TextStyle { weight: 600.0, ..SMALL };

/// Answers on their way to the room, and the last one it refused.
#[derive(Default)]
pub struct Approvals {
    /// `run:prompt` for each answer on its way.
    answering: Vec<String>,
    /// The approval the room refused an answer to, and why.
    problem: Option<(String, String)>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Prompt {
    pub kind: Option<String>,
    pub text: String,
    pub action: Option<String>,
    pub prompt_id: Option<String>,
}

/// How the answer to an approval is getting to T3 Code, for the approval now showing.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attempt {
    prompt_id: String,
    status: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastAnswer {
    answer: String,
    by: By,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct By {
    member_id: String,
    name: String,
}

/// One run's approval, as its run view tells it.
pub struct Ask<'a> {
    pub run_id: &'a str,
    pub prompt: &'a Prompt,
    pub attempt: Option<&'a Attempt>,
    pub last: Option<&'a LastAnswer>,
    pub machine: Option<&'a str>,
    pub offline: bool,
}

impl Ask<'_> {
    pub fn is_approval(&self) -> bool {
        self.prompt.kind.as_deref() == Some("approval")
    }

    fn prompt_id(&self) -> &str {
        self.prompt.prompt_id.as_deref().unwrap_or("")
    }

    /// Names this approval, so an answer can't land on a newer one nobody has seen.
    fn id(&self) -> String {
        format!("{}:{}", self.run_id, self.prompt_id())
    }

    /// The delivery of an answer to this approval, not an earlier one (lib/work.ts,
    /// `confirmedAnswerState`).
    fn delivery(&self) -> Option<&str> {
        self.attempt.filter(|attempt| attempt.prompt_id == self.prompt_id()).map(|attempt| attempt.status.as_str())
    }

    fn machine(&self) -> &str {
        self.machine.unwrap_or("Its machine")
    }
}

impl Approvals {
    fn answering(&self, ask: &Ask) -> bool {
        self.answering.contains(&ask.id())
    }
}

/// Allows or denies an approval (`inbox.answer`). The room refuses an answer to any other
/// approval than the one named, so a newer one waits for its own.
fn answer(s: &mut Shell, run_id: &str, prompt_id: &str, allow: bool) {
    let id = format!("{run_id}:{prompt_id}");
    let approvals = &mut s.approvals;
    if approvals.answering.contains(&id) {
        return;
    }
    if approvals.problem.as_ref().is_some_and(|(problem, _)| *problem == id) {
        approvals.problem = None;
    }
    let (Some(room), Some(team)) = (&s.room, s.teams.get(s.team)) else { return };
    let mut args = Map::new();
    args.insert("teamId".into(), Value::from(team.id.as_str()));
    args.insert("runId".into(), Value::from(run_id));
    args.insert("answer".into(), Value::from(if allow { "allow" } else { "deny" }));
    args.insert("promptId".into(), Value::from(prompt_id));
    s.approvals.answering.push(id.clone());
    room.call("inbox.answer", args, move |s, _, answer| {
        s.approvals.answering.retain(|answering| *answering != id);
        if let Err(problem) = answer {
            s.approvals.problem = Some((id, problem));
        }
    });
}

/// `.decide`: what the run waits on and, for whoever may answer, Deny and Allow once or how the
/// answer is getting there.
pub fn card(approvals: &Approvals, key: &str, ask: &Ask, may_answer: bool, me: Option<&str>) -> El {
    let answerable = may_answer && ask.is_approval();
    let mut card = col()
        .key(key.to_owned())
        .w_full()
        .px(16.0)
        .py(14.0)
        .radius(14.0)
        .fill(color(RAISED))
        .border(1.0, color(LINE));
    if answerable && !ask.offline {
        card = card.child(
            row()
                .mb(8.0)
                .gap(6.0)
                .center_y()
                .child(icon(&icons::HAND, 14.0).color(color(WAIT)))
                .child(text("Needs you").font(NEEDS_YOU).color(color(WAIT))),
        );
    }
    card = card.child(
        row()
            .w_full()
            .gap(12.0)
            .center_y()
            .child(
                el().size(32.0, 32.0)
                    .center()
                    .radius(8.0)
                    .fill(color(HOVER))
                    .child(icon(&icons::TERMINAL, 18.0).color(color(TEXT))),
            )
            .child(question(ask.prompt).key(format!("{key}/question")).font(BODY).color(color(TEXT)).wrap().grow(1.0).min_w(0.0)),
    );
    if !answerable {
        return card;
    }
    let hint = |said: String, tint: u32| text(said).key(format!("{key}/hint")).font(SMALL).color(color(tint)).wrap().mt(10.0).ml(44.0);
    let delivery = ask.delivery();
    if let Some(locked) = delivery.and_then(locked_detail) {
        return card.child(hint(locked.into(), MUTED));
    }
    if ask.offline {
        return card.child(hint(format!("{} is offline, so an answer can't reach it.", ask.machine()), MUTED));
    }
    if let (true, Some(last)) = (delivery == Some("pending") || approvals.answering(ask), ask.last) {
        let who = if Some(last.by.member_id.as_str()) == me { "You" } else { last.by.name.as_str() };
        let verb = if last.answer == "allow" { "allowed" } else { "denied" };
        return card.child(hint(format!("{who} {verb} it. Waiting on {}.", ask.machine()), MUTED));
    }
    let refused = approvals.problem.as_ref().filter(|(id, _)| *id == ask.id()).map(|(_, problem)| problem.as_str());
    if let Some(failed) = refused.or(delivery.and_then(failed_detail)) {
        card = card.child(hint(failed.into(), FAILED));
    }
    card.child(buttons(approvals, key, ask).key(format!("{key}/buttons")).w_full().mt(12.0).justify_end())
}

/// Deny and Allow once on their own, for a row with no room for the card: none while an answer
/// can't be taken, which the row's state already says.
pub fn row_buttons(approvals: &Approvals, key: &str, ask: &Ask) -> Option<El> {
    let locked = ask.delivery().is_some_and(|status| locked_detail(status).is_some() || status == "pending");
    (ask.is_approval() && !locked && !ask.offline).then(|| buttons(approvals, key, ask))
}

/// `.decide .btns`: they wait while an answer is on its way.
fn buttons(approvals: &Approvals, key: &str, ask: &Ask) -> El {
    let mut deny = button(format!("{key}/deny"), "Deny");
    let mut allow = primary(&format!("{key}/allow"), "Allow once");
    if approvals.answering(ask) {
        deny = deny.disabled(true);
        allow = allow.disabled(true);
    } else {
        let (run, prompt) = (ask.run_id.to_owned(), ask.prompt_id().to_owned());
        let (run_, prompt_) = (run.clone(), prompt.clone());
        deny = deny.on_press(move |s: &mut Shell| answer(s, &run, &prompt, false));
        allow = allow.on_press(move |s: &mut Shell| answer(s, &run_, &prompt_, true));
    }
    row().gap(8.0).center_y().child(deny).child(allow)
}

/// "Wants to run `deploy website --prod`", with the command in mono.
fn question(prompt: &Prompt) -> El {
    let Some(action) = prompt.action.as_deref().filter(|a| !a.is_empty()) else {
        return text(prompt.text.as_str());
    };
    let rest = prompt.text.replace(action, "");
    let rest = match rest.trim() {
        "" => "Wants to run",
        rest => rest,
    };
    let said = format!("{rest} {action}");
    let code = Span { color: Some(color(TEXT)), ..Span::new(rest.len() + 1, said.len()) }.mono().bold();
    rich(said, vec![code])
}

/// An answer that's on its way or settled elsewhere: no second answer can go (lib/work.ts,
/// `answerDetail` and `answerLocked`).
fn locked_detail(status: &str) -> Option<&'static str> {
    match status {
        "delivered" => Some("T3 Code accepted the answer. Room hasn't verified that the coding agent received it."),
        "unknown" => Some("Couldn't confirm delivery. Check it in T3 Code. Room can't take a second answer for this prompt."),
        "obsolete" => Some("This approval changed in T3 Code. Check the current prompt there."),
        _ => None,
    }
}

/// An answer that didn't arrive, which can be tried again.
fn failed_detail(status: &str) -> Option<&'static str> {
    match status {
        "refused" => Some("T3 Code refused the answer."),
        "unavailable" => Some("Couldn't reach T3 Code with your answer."),
        _ => None,
    }
}

/// The Inbox's sample, with Julio's Allow on its way to the deploy's machine, for headless renders.
pub fn show_sample_answered(s: &mut Shell) {
    crate::inbox::show_sample(s);
    let mut data = crate::sample::inbox(crate::inbox::wall_ms());
    let run = &mut data["needsYou"][0]["runs"][0];
    run["approvalAttempt"] = serde_json::json!({ "promptId": "p-1", "answer": "allow", "status": "pending" });
    run["lastAnswer"] = serde_json::json!({ "answer": "allow", "by": crate::sample::person(crate::sample::JULIO, "Julio") });
    s.inbox.apply(Ok(data));
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use crate::shell::{Shell, view};
    use crate::{chat, inbox, sample};

    fn shell(scene: impl FnOnce(&mut Shell)) -> Runtime<Shell> {
        let mut state = Shell::default();
        state.teams = sample::teams(&["Nuko Nova"]);
        scene(&mut state);
        let mut rt = Runtime::new(state, view, (1920.0, 1080.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    fn settle(rt: &mut Runtime<Shell>) {
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn shown(rt: &Runtime<Shell>, key: &str) -> bool {
        rt.presented(key).is_some()
    }

    fn top(rt: &Runtime<Shell>, key: &str) -> f32 {
        rt.presented(key).unwrap_or_else(|| panic!("{key} is not shown")).0[1]
    }

    fn text(rt: &Runtime<Shell>, key: &str) -> String {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.text.or(e.label))
            .unwrap_or_else(|| panic!("{key} shows nothing"))
    }

    fn focusable(rt: &Runtime<Shell>, key: &str) -> bool {
        rt.elements().into_iter().any(|e| e.key.as_deref() == Some(key) && e.focusable)
    }

    /// The Inbox, and Reef Runner, where Codex's deploy reports, each with the same Inbox data.
    fn both(scene: fn(&mut Shell)) -> [Runtime<Shell>; 2] {
        let in_channel = shell(move |s| {
            chat::show_sample(s, "ch-reef");
            scene(s);
        });
        [shell(scene), in_channel]
    }

    const PLACES: [&str; 2] = ["inbox/needs-you/t-deploy", "chat/approval/r-deploy"];

    #[test]
    fn an_approval_in_your_inbox_is_answered_on_its_row() {
        let rt = shell(inbox::show_sample);
        assert!(focusable(&rt, "inbox/needs-you/t-deploy/allow"));
        assert!(focusable(&rt, "inbox/needs-you/t-deploy/deny"));
        assert_eq!(text(&rt, "inbox/needs-you/t-deploy/allow"), "Allow once");
        // A question isn't answered with Allow or Deny.
        assert!(shown(&rt, "inbox/needs-you/t-release"));
        assert!(!shown(&rt, "inbox/needs-you/t-release/allow"));
    }

    #[test]
    fn the_conversation_a_run_reports_to_has_its_approval_under_the_agents_latest_message() {
        let [_, rt] = both(inbox::show_sample);
        assert!(top(&rt, "chat/message/msg-run") < top(&rt, "chat/message/msg-codex"));
        assert!(top(&rt, "chat/message/msg-codex") < top(&rt, "chat/approval/r-deploy"));
        assert_eq!(text(&rt, "chat/approval/r-deploy/question"), "Codex wants to run deploy website --prod");
        assert!(focusable(&rt, "chat/approval/r-deploy/allow"));
        assert!(focusable(&rt, "chat/approval/r-deploy/deny"));
    }

    #[test]
    fn an_approval_that_isnt_yours_to_answer_has_no_buttons_anywhere() {
        let [in_inbox, in_channel] = both(|s| {
            inbox::show_sample(s);
            let mut data = sample::inbox(inbox::wall_ms());
            data["needsYou"][0]["owner"] = sample::person("mmaria0001", "Maria");
            s.inbox.apply(Ok(data));
        });
        assert!(shown(&in_inbox, "inbox/needs-you/t-deploy"));
        assert!(!shown(&in_inbox, "inbox/needs-you/t-deploy/allow"));
        assert!(shown(&in_channel, "chat/message/msg-codex"));
        assert!(!shown(&in_channel, "chat/approval/r-deploy"));
    }

    #[test]
    fn an_answer_on_its_way_holds_every_place_that_shows_the_approval() {
        for (mut rt, key) in both(inbox::show_sample).into_iter().zip(PLACES) {
            assert!(focusable(&rt, &format!("{key}/allow")), "{key}");
            rt.update(|s, _| s.approvals.answering.push("r-deploy:p-1".into()));
            settle(&mut rt);
            assert!(shown(&rt, &format!("{key}/allow")), "{key}");
            assert!(!focusable(&rt, &format!("{key}/allow")), "{key}");
            assert!(!focusable(&rt, &format!("{key}/deny")), "{key}");
        }
    }

    #[test]
    fn once_the_room_has_your_answer_it_says_so_where_the_buttons_were() {
        let [in_inbox, in_channel] = both(super::show_sample_answered);
        assert_eq!(text(&in_channel, "chat/approval/r-deploy/hint"), "You allowed it. Waiting on build-linux.");
        assert!(!shown(&in_channel, "chat/approval/r-deploy/allow"));
        assert!(shown(&in_inbox, "inbox/needs-you/t-deploy"));
        assert!(!shown(&in_inbox, "inbox/needs-you/t-deploy/allow"));
    }

    #[test]
    fn an_answer_t3_code_refused_can_be_tried_again() {
        let [in_inbox, in_channel] = both(|s| {
            inbox::show_sample(s);
            let mut data = sample::inbox(inbox::wall_ms());
            data["needsYou"][0]["runs"][0]["approvalAttempt"] =
                serde_json::json!({ "promptId": "p-1", "answer": "allow", "status": "refused" });
            s.inbox.apply(Ok(data));
        });
        assert_eq!(text(&in_channel, "chat/approval/r-deploy/hint"), "T3 Code refused the answer.");
        assert!(focusable(&in_channel, "chat/approval/r-deploy/allow"));
        assert!(focusable(&in_inbox, "inbox/needs-you/t-deploy/allow"));
    }
}

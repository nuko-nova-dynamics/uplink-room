//! Agent approvals, answered wherever they show: the run panel, the Inbox and the conversation
//! the run reports to. Each place builds from a run view (`runs.get` and `inbox.get` give the
//! same one), and an answer on its way is known everywhere, so no place offers a second one.

use rune::{El, Span, col, el, icon, rich, row, text};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::icons;
use crate::inbox::button_with;
use crate::look::{BODY, HOVER, LINE, MUTED, ON_PRIMARY, RAISED, SMALL, SPEAK, STRONG, TEXT, WAIT, color, motion, spinning};
use crate::runs::{FAILED, primary_with};
use crate::shell::Shell;

/// `.decide .lbl`: 12 px at 600.
const NEEDS_YOU: rune::TextStyle = rune::TextStyle { weight: 600.0, ..SMALL };

/// Answers on their way to the room, the ones it took, and the last one it refused.
#[derive(Default)]
pub struct Approvals {
    /// `run:prompt` for each answer on its way, and whether it allows.
    answering: Vec<(String, bool)>,
    /// Answers the room took, until the run view says how they're getting there: the room
    /// answers the call before its watch tells of the answer, and in between the buttons would
    /// come back for a moment.
    given: Vec<(String, bool)>,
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
    /// The answer on its way to this approval: whether it allows.
    fn answering(&self, ask: &Ask) -> Option<bool> {
        let id = ask.id();
        self.answering.iter().find(|(answering, _)| *answering == id).map(|(_, allow)| *allow)
    }

    /// The answer the room took for this approval, while the run view doesn't yet say how it's
    /// getting there: whether it allows.
    fn given(&self, ask: &Ask) -> Option<bool> {
        let id = ask.id();
        let given = self.given.iter().find(|(given, _)| *given == id).map(|(_, allow)| *allow);
        given.filter(|_| ask.delivery().is_none())
    }
}

/// How many answers the room took are remembered; each one only bridges a moment.
const GIVEN_KEPT: usize = 16;

/// Allows or denies an approval (`inbox.answer`). The room refuses an answer to any other
/// approval than the one named, so a newer one waits for its own.
fn answer(s: &mut Shell, run_id: &str, prompt_id: &str, allow: bool) {
    let id = format!("{run_id}:{prompt_id}");
    let approvals = &mut s.approvals;
    if approvals.answering.iter().any(|(answering, _)| *answering == id) {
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
    s.approvals.answering.push((id.clone(), allow));
    room.call("inbox.answer", args, move |s, tx, answer| {
        // The answer came from your press, so what it changes moves rather than cuts.
        tx.animated();
        let approvals = &mut s.approvals;
        approvals.answering.retain(|(answering, _)| *answering != id);
        approvals.given.retain(|(given, _)| *given != id);
        match answer {
            Ok(_) => {
                approvals.given.push((id, allow));
                if approvals.given.len() > GIVEN_KEPT {
                    approvals.given.remove(0);
                }
            }
            Err(problem) => approvals.problem = Some((id, problem)),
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
    // Yours, once the room has it, before the run view says so: what you chose, in your words.
    let delivery = ask.delivery();
    let yours = approvals.given(ask).map(|allow| ("You", allow));
    let theirs = ask.last.filter(|_| delivery == Some("pending")).map(|last| {
        let who = if Some(last.by.member_id.as_str()) == me { "You" } else { last.by.name.as_str() };
        (who, last.answer == "allow")
    });
    // Answered, it waits on the machine, not on you: the header's words cross over in place, so
    // nothing under it moves.
    if answerable && !ask.offline {
        // An answer T3 Code took (or one it can't take again) is answered too.
        let answered = yours.or(theirs).is_some() || delivery.and_then(locked_detail).is_some();
        let (said, tint) = if answered { ("Answered", MUTED) } else { ("Needs you", WAIT) };
        card = card.child(
            row()
                .mb(8.0)
                .gap(6.0)
                .center_y()
                .motion_intent(rune::MotionIntent::COMPOSITE)
                .child(icon(&icons::HAND, 14.0).color(color(tint)))
                .child(
                    text(said)
                        .key(format!("{key}/needs/{said}"))
                        .font(NEEDS_YOU)
                        .color(color(tint))
                        .transition(rune::Transition::opacity())
                        .transition_motion(motion::SWAP, motion::SWAP),
                ),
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
    // A line that comes or goes under the question grows the card open rather than pushing what
    // follows down in one frame.
    let hint = |said: String, tint: u32| {
        text(said)
            .key(format!("{key}/hint"))
            .font(SMALL)
            .color(color(tint))
            .wrap()
            .mt(10.0)
            .ml(44.0)
            .transition(motion::reveal())
            .transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT)
    };
    if let Some(locked) = delivery.and_then(locked_detail) {
        return card.child(hint(locked.into(), MUTED));
    }
    if ask.offline {
        return card.child(hint(format!("{} is offline, so an answer can't reach it.", ask.machine()), MUTED));
    }
    if let Some((who, allowed)) = yours.or(theirs) {
        let verb = if allowed { "allowed" } else { "denied" };
        let said = format!("{who} {verb} it. Waiting on {}.", ask.machine());
        return card.child(answered(key, said));
    }
    let refused = approvals.problem.as_ref().filter(|(id, _)| *id == ask.id()).map(|(_, problem)| problem.as_str());
    if let Some(failed) = refused.or(delivery.and_then(failed_detail)) {
        card = card.child(hint(failed.into(), FAILED));
    }
    card.child(buttons(approvals, key, ask).key(format!("{key}/buttons")).w_full().mt(12.0).justify_end())
}

/// Where the buttons were once an answer is in: a check, and who answered and what it waits
/// on. It fades in where they leave, so the answer reads as taken.
fn answered(key: &str, said: String) -> El {
    row()
        .key(format!("{key}/answered"))
        .w_full()
        .mt(10.0)
        .ml(44.0)
        .gap(6.0)
        .center_y()
        .transition(motion::reveal())
        .transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT)
        .child(icon(&icons::CHECK, 14.0).color(color(SPEAK)))
        .child(text(said).key(format!("{key}/hint")).font(SMALL).color(color(MUTED)).wrap().grow(1.0).min_w(0.0))
}

/// Deny and Allow once on their own, for a row with no room for the card: none while an answer
/// can't be taken, which the row's state already says.
pub fn row_buttons(approvals: &Approvals, key: &str, ask: &Ask) -> Option<El> {
    let locked = ask.delivery().is_some_and(|status| locked_detail(status).is_some() || status == "pending");
    let given = approvals.given(ask).is_some();
    (ask.is_approval() && !locked && !given && !ask.offline).then(|| buttons(approvals, key, ask))
}

/// `.decide .btns`: they wait while an answer is on its way, the one you pressed turning over
/// in place of its words (which keep its width) and the other stepping back.
fn buttons(approvals: &Approvals, key: &str, ask: &Ask) -> El {
    let on_its_way = approvals.answering(ask);
    let face = |label: &str, ink: u32, busy: bool| {
        let spinner = el()
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .center()
            .child(spinning(icon(&icons::LOADING, 14.0).color(color(ink))));
        let face = el().child(text(label).font(STRONG).color(color(ink)).opacity(if busy { 0.0 } else { 1.0 }));
        if busy { face.child(spinner) } else { face }
    };
    let mut deny = button_with(format!("{key}/deny"), "Deny", face("Deny", TEXT, on_its_way == Some(false)));
    let mut allow = primary_with(&format!("{key}/allow"), "Allow once", face("Allow once", ON_PRIMARY, on_its_way == Some(true)));
    if let Some(allowing) = on_its_way {
        deny = deny.disabled(true);
        allow = allow.disabled(true);
        // The one not pressed steps back.
        if allowing {
            deny = deny.opacity(0.4);
        } else {
            allow = allow.opacity(0.4);
        }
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
            rt.update(|s, _| s.approvals.answering.push(("r-deploy:p-1".into(), true)));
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

    #[test]
    fn your_answer_shows_where_the_buttons_were_as_soon_as_the_room_takes_it() {
        let mut rt = shell(|s| chat::show_sample(s, "ch-reef"));
        rt.update(|s, _| inbox::show_sample(s));
        settle(&mut rt);
        let key = "chat/approval/r-deploy";
        rt.update(|s, _| s.approvals.answering.push(("r-deploy:p-1".into(), true)));
        settle(&mut rt);
        assert!(shown(&rt, &format!("{key}/allow")), "the buttons wait while it's on its way");
        rt.update(|s, _| {
            s.approvals.answering.clear();
            s.approvals.given.push(("r-deploy:p-1".into(), true));
        });
        settle(&mut rt);
        assert_eq!(text(&rt, &format!("{key}/hint")), "You allowed it. Waiting on build-linux.");
        assert!(!shown(&rt, &format!("{key}/allow")), "no gap before the run view says so");
    }

    #[test]
    fn motion_gate() {
        use rune::motion_gate::{self, AllowRow, Job, Recording, Run};
        const ALLOW: &[AllowRow] = &[];

        /// Allow once in the conversation: the button turns over while the answer is on its
        /// way, then the room takes it and the answer shows where the buttons were.
        fn allow() -> Recording {
            let mut state = Shell::default();
            state.teams = sample::teams(&["Nuko Nova"]);
            chat::show_sample(&mut state, "ch-reef");
            inbox::show_sample(&mut state);
            let mut r = Run::new(Runtime::new(state, view, (1320.0, 840.0), Env::new(true, 1.0)), 120.0);
            r.idle(1.0);
            r.step();
            // No room here: the press marks the answer on its way as `answer` would.
            r.act("allow", |rt| {
                Run::tap(rt, "chat/approval/r-deploy/allow");
                rt.update(|s, _| s.approvals.answering.push(("r-deploy:p-1".into(), true)));
            });
            r.play(0.5);
            r.rt.update(|s, tx| {
                tx.animated();
                s.approvals.answering.clear();
                s.approvals.given.push(("r-deploy:p-1".into(), true));
            });
            r.play(1.5);
            r.rec
        }

        motion_gate::gate_rows(vec![("approve/allow".into(), Box::new(allow) as Job)], ALLOW);
    }
}

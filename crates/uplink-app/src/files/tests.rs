use rune::{Env, Runtime, TextEdit};
use serde_json::json;

use super::canvas::{self, ShapeKind};
use super::sample::{self, CANVAS, DOC, GUIDE, PAGE, PAGE_HTML, PDF};
use super::{NewKind, Pin, full_name, show_sample};
use crate::sample::teams;
use crate::shell::{Place, Shell, view};

fn showing(file_id: &str) -> Runtime<Shell> {
    let mut state = Shell::default();
    state.teams = teams(&["Nuko Nova"]);
    show_sample(&mut state, file_id);
    let mut rt = Runtime::new(state, view, (1920.0, 1080.0), Env::new(true, 1.0));
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<Shell>) {
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
}

fn press(rt: &mut Runtime<Shell>, key: &str) {
    assert!(shown(rt, key), "{key} is not shown");
    rt.click(key);
    settle(rt);
}

fn shown(rt: &Runtime<Shell>, key: &str) -> bool {
    rt.presented(key).is_some()
}

fn top(rt: &Runtime<Shell>, key: &str) -> f32 {
    rt.presented(key).unwrap_or_else(|| panic!("{key} is not shown")).0[1]
}

/// Every text drawn inside the element keyed `key`, itself included, in order.
fn texts_in(rt: &Runtime<Shell>, key: &str) -> Vec<String> {
    let elements = rt.elements();
    let path = elements
        .iter()
        .find(|e| e.key.as_deref() == Some(key))
        .map(|e| e.path.clone())
        .unwrap_or_else(|| panic!("{key} is not shown"));
    elements
        .into_iter()
        .filter(|e| e.path == path || e.path.starts_with(&format!("{path}/")))
        .filter_map(|e| e.text)
        .collect()
}

fn says(rt: &Runtime<Shell>, key: &str, said: &str) -> bool {
    texts_in(rt, key).iter().any(|text| text == said)
}

fn now_ms() -> f64 {
    jiff::Timestamp::now().as_millisecond() as f64
}

#[test]
fn a_projects_files_list_by_name_with_their_open_comments_and_keep_their_place_beside_the_board() {
    let mut rt = showing(DOC);
    assert!(rt.state.place == Place::Files);
    assert!(top(&rt, &format!("files/row/{PDF}")) < top(&rt, &format!("files/row/{DOC}")));
    assert!(top(&rt, &format!("files/row/{DOC}")) < top(&rt, &format!("files/row/{CANVAS}")));
    assert!(says(&rt, &format!("files/row/{DOC}/comments"), "2"));
    assert!(!shown(&rt, &format!("files/row/{PDF}/comments")));
    // A doc reads rendered, and shows its Markdown on Source.
    assert!(says(&rt, "doc/rendered", "Launch plan"));
    assert!(says(&rt, "doc/rendered", "Tiles render at 60 fps"));
    assert!(!shown(&rt, "doc/text"));
    press(&mut rt, "file/view/source");
    assert!(says(&rt, "doc/text", "# Launch plan\n\nShip the reef tiles on Friday.\n\n- Tiles render at 60 fps\n- Boss fight playtested (draft 4)\n"));
    assert!(!shown(&rt, "doc/rendered"));

    // Tasks and back: the same file is still open.
    press(&mut rt, "project/tab/tasks");
    assert!(rt.state.place == Place::Board);
    press(&mut rt, "project/tab/files");
    assert!(rt.state.place == Place::Files);
    assert!(shown(&rt, "doc/text"));
    press(&mut rt, "file/view/rendered");
    assert!(shown(&rt, "doc/rendered"));
}

#[test]
fn a_pdf_downloads_or_opens_elsewhere_and_says_its_size() {
    let mut rt = showing(DOC);
    press(&mut rt, &format!("files/row/{PDF}"));
    assert!(shown(&rt, "file/loading"));
    let maria = json!({ "memberId": "m", "name": "Maria" });
    rt.update(move |s, _| s.files.apply_file(PDF, Ok(sample::file(PDF, 1, maria, now_ms()))));
    settle(&mut rt);
    assert!(says(&rt, "file/size", "1.5 MB"));
    assert!(shown(&rt, "file/download") && shown(&rt, "file/open"));
    assert!(!shown(&rt, "file/edit"));
}

#[test]
fn a_doc_saved_by_someone_else_while_you_edit_offers_their_version_and_keeps_yours_until_then() {
    let mut rt = showing(DOC);
    press(&mut rt, "file/edit");
    assert!(shown(&rt, "doc/editor"));
    let agent = json!({ "memberId": "mreefbot01", "name": "Reef bot", "kind": "agent" });
    let editing = |rt: &Runtime<Shell>| rt.state.files.open.as_ref().unwrap().doc.as_ref().unwrap().edit.text.clone();

    // Untouched edits follow the newer version without a word.
    let by = agent.clone();
    rt.update(move |s, _| s.files.apply_file(DOC, Ok(sample::file(DOC, 5, by, now_ms()))));
    settle(&mut rt);
    assert!(!shown(&rt, "doc/conflict"));
    assert!(editing(&rt).contains("draft 5"));

    // Written edits stay, and the newer version is offered.
    rt.update(move |s, _| {
        s.files.open.as_mut().unwrap().doc.as_mut().unwrap().edit = TextEdit::new("# Launch plan\n\nMine.\n");
        s.files.apply_file(DOC, Ok(sample::file(DOC, 6, agent, now_ms())));
    });
    settle(&mut rt);
    assert!(says(&rt, "doc/conflict", "Reef bot saved a newer version while you were editing. Your edits aren't saved."));
    assert_eq!(editing(&rt), "# Launch plan\n\nMine.\n");

    press(&mut rt, "doc/load-theirs");
    assert!(!shown(&rt, "doc/conflict"));
    assert!(editing(&rt).contains("draft 6"));
}

#[test]
fn words_written_while_a_doc_saves_stay_for_the_next_save() {
    let mut rt = showing(DOC);
    press(&mut rt, "file/edit");
    let sent = "# Launch plan\n\nShip on Friday.\n";
    rt.update(move |s, _| {
        let doc = s.files.open.as_mut().unwrap().doc.as_mut().unwrap();
        doc.edit = TextEdit::new(sent);
        doc.saving = true;
        // More words go in before the room answers.
        doc.edit = TextEdit::new("# Launch plan\n\nShip on Friday. Tell the team.\n");
        s.files.saved_doc(DOC, sent, 5);
    });
    settle(&mut rt);
    let doc = rt.state.files.open.as_ref().unwrap().doc.as_ref().unwrap();
    assert_eq!(doc.edit.text, "# Launch plan\n\nShip on Friday. Tell the team.\n");
    assert_eq!((doc.base, doc.saving, doc.original.as_str()), (5, false, sent));

    // The room's own copy of that save is no conflict, nor is an older one the watch was late
    // with.
    let me = json!({ "memberId": "m", "name": "Julio" });
    let late = me.clone();
    rt.update(move |s, _| {
        s.files.apply_file(DOC, Ok(sample::file(DOC, 4, late, now_ms())));
        s.files.apply_file(DOC, Ok(sample::file(DOC, 5, me, now_ms())));
    });
    settle(&mut rt);
    assert!(!shown(&rt, "doc/conflict"));

    // Someone saved after that save, and their version came before its answer: the words
    // written meanwhile stay, and their version is offered.
    let maria = json!({ "memberId": "m2", "name": "Maria" });
    rt.update(move |s, _| {
        let open = s.files.open.as_mut().unwrap();
        open.doc.as_mut().unwrap().saving = true;
        s.files.apply_file(DOC, Ok(sample::file(DOC, 7, maria, now_ms())));
        let sent = "# Launch plan\n\nShip on Friday. Tell the team.\n";
        s.files.open.as_mut().unwrap().doc.as_mut().unwrap().edit = TextEdit::new("# Launch plan\n\nShip on Friday. Tell the team. Today.\n");
        s.files.saved_doc(DOC, sent, 6);
    });
    settle(&mut rt);
    assert!(says(&rt, "doc/conflict", "Maria saved a newer version while you were editing. Your edits aren't saved."));
    press(&mut rt, "doc/load-theirs");
    assert!(!shown(&rt, "doc/conflict"));

    // A save with nothing written meanwhile closes the editor.
    let text = rt.state.files.open.as_ref().unwrap().doc.as_ref().unwrap().edit.text.clone();
    rt.update(move |s, _| s.files.saved_doc(DOC, &text, 6));
    settle(&mut rt);
    assert!(rt.state.files.open.as_ref().unwrap().doc.is_none());
}

#[test]
fn a_canvas_draws_its_live_shapes_and_a_picked_shape_takes_a_comment_at_its_middle() {
    let mut rt = showing(CANVAS);
    assert!(shown(&rt, "canvas/shape/s-reef") && shown(&rt, "canvas/shape/s-boss"));
    assert!(!shown(&rt, "canvas/shape/s-gone"));
    assert!(says(&rt, "canvas/text/s-reef-label", "Reef"));
    // The existing comment is numbered on the canvas where it points.
    assert!(shown(&rt, "canvas/pin/1"));
    assert!(!shown(&rt, "comments/on-shape"));

    press(&mut rt, "canvas/shape/s-boss");
    press(&mut rt, "comments/on-shape");
    assert!(says(&rt, "comments/draft/pin", "On the canvas"));
    let draft = rt.state.files.open.as_ref().unwrap().draft.as_ref().unwrap();
    assert_eq!(draft.pin, Pin::Point { x: 400.0, y: 50.0, element_id: Some("s-boss".into()) });
}

#[test]
fn a_picked_comment_can_be_resolved_and_deleted_only_if_you_or_your_agent_wrote_it() {
    let mut rt = showing(DOC);
    assert!(says(&rt, "comment/c-date/pin", "On the file"));
    assert!(says(&rt, "comment/c-fps/pin", "\u{201c}Tiles render at 60 fps\u{201d}"));
    assert!(says(&rt, "comment/c-date/reply/c-date-1", "Yes, the fight ships behind a flag."));
    assert!(!shown(&rt, "comment/c-date/resolve"));

    press(&mut rt, "comment/c-date");
    assert!(shown(&rt, "comment/c-date/resolve"));
    assert!(!shown(&rt, "comment/c-date/delete"));

    press(&mut rt, "comment/c-fps");
    assert!(shown(&rt, "comment/c-fps/delete"));
    assert!(!shown(&rt, "comment/c-date/resolve"));
}

#[test]
fn deleting_a_shape_deletes_its_label_too_at_a_newer_version() {
    let elements = canvas::elements(&sample::scene()["elements"]).unwrap();
    let saved = canvas::deleted(&elements, "s-reef");
    let ids: Vec<&str> = saved.iter().map(|e| e["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["s-reef", "s-reef-label"]);
    assert_eq!(saved[0]["version"], 4);
    assert_eq!(saved[1]["version"], 2);
    assert!(saved.iter().all(|e| e["isDeleted"] == true));
}

#[test]
fn a_new_shape_goes_right_of_the_live_shapes_and_text_needs_words() {
    let elements = canvas::elements(&sample::scene()["elements"]).unwrap();
    let shape = canvas::new_shape(ShapeKind::Rectangle, "Exit", &elements).unwrap();
    assert_eq!(shape["type"], "rectangle");
    assert_eq!(shape["x"].as_f64(), Some(520.0));
    assert_eq!(shape["y"].as_f64(), Some(0.0));
    assert_eq!(shape["label"], "Exit");
    assert!(canvas::new_shape(ShapeKind::Text, "", &elements).is_none());
}

#[test]
fn a_new_files_name_ends_in_its_kinds_extension_once() {
    assert_eq!(full_name("Plan.md", NewKind::Doc).as_deref(), Some("Plan.md"));
    assert_eq!(full_name("sketch.MD", NewKind::Canvas).as_deref(), Some("sketch.excalidraw"));
    assert_eq!(full_name(" notes ", NewKind::Html).as_deref(), Some("notes.html"));
    assert_eq!(full_name(".md", NewKind::Doc), None);
}

#[test]
fn a_doc_reads_rendered_with_its_links_code_and_table() {
    let rt = showing(GUIDE);
    let drawn = texts_in(&rt, "doc/rendered");
    for said in ["Level guide", "Tiles", "Making a level", "Who reviews what", "Reviewer"] {
        assert!(drawn.iter().any(|t| t == said), "{said:?} not in {drawn:?}");
    }
    assert!(!drawn.iter().any(|t| t.starts_with("# ") || t.starts_with("## ") || t.contains("```") || t.contains("**")), "{drawn:?}");
    assert!(shown(&rt, "doc/rendered/code/0/copy"));
}

#[test]
fn an_html_page_reads_as_text_and_nothing_in_it_runs() {
    let mut rt = showing(PAGE);
    let drawn = texts_in(&rt, "doc/rendered");
    assert!(drawn.iter().any(|t| t == "Reef Runner press kit"), "{drawn:?}");
    assert!(drawn.iter().any(|t| t == "The diver over the reef at dusk"), "the image shows its alt text: {drawn:?}");
    for gone in ["stolen", "alert", "hotpink", "<"] {
        assert!(!drawn.iter().any(|t| t.contains(gone)), "{gone:?} in {drawn:?}");
    }
    assert!(shown(&rt, "doc/note"));
    press(&mut rt, "file/view/source");
    assert!(says(&rt, "doc/text", PAGE_HTML));
    assert!(!shown(&rt, "doc/note"));
}

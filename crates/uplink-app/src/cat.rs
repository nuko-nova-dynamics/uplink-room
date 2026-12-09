//! Agents' faces: the mockup's cat bots (design/rune-mockup/index.html, `cat` and `eyes`). One
//! construction, a body, two ears, a visor and two eye marks, varied by shape and color; the eyes
//! say what the agent is doing.

use rune::{El, Icon, el, icon};

/// Which of the mockup's four cats an agent is.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Cat {
    Codex,
    Claude,
    Hermes,
    Note,
}

/// What the eyes show.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Eyes {
    Idle,
    Working,
    Waiting,
}

impl Cat {
    /// The cat an agent gets: the mockup's own for the agents it draws, found by name as the
    /// Electron app found a harness's character (components/Faces.tsx, `HARNESS_CHARACTERS`),
    /// and otherwise one picked by member id, so an agent keeps its cat.
    pub fn of(member_id: &str, name: &str) -> Cat {
        let name = name.to_lowercase();
        if name.contains("codex") {
            Cat::Codex
        } else if name.contains("claude") {
            Cat::Claude
        } else if name.contains("hermes") {
            Cat::Hermes
        } else if name.contains("note") {
            Cat::Note
        } else {
            [Cat::Codex, Cat::Claude, Cat::Hermes, Cat::Note][member_id.bytes().map(usize::from).sum::<usize>() % 4]
        }
    }

    fn body(self) -> &'static Icon {
        match self {
            Cat::Codex => &CODEX,
            Cat::Claude => &CLAUDE,
            Cat::Hermes => &HERMES,
            Cat::Note => &NOTE,
        }
    }
}

impl Eyes {
    fn icon(self) -> &'static Icon {
        match self {
            Eyes::Idle => &IDLE,
            Eyes::Working => &WORKING,
            Eyes::Waiting => &WAITING,
        }
    }
}

/// A cat `size` points square, its eyes drawn over its body.
pub fn face(cat: Cat, eyes: Eyes, size: f32) -> El {
    el().size(size, size)
        .child(icon(cat.body(), size))
        .child(el().absolute(0.0, 0.0).child(icon(eyes.icon(), size)))
        .a11y_hidden()
}

const fn cat(name: &'static str, body: &'static str) -> Icon {
    Icon { name, view: 32.0, body }
}

// `--codex`, `--claude`, `--hermes` and `--note`, each with the ears and the `--visor` every cat has.
static CODEX: Icon = cat(
    "cat-codex",
    r##"<path d="M7.5 11 9 3.8 13.6 8.4Z M24.5 11 23 3.8 18.4 8.4Z" fill="#8c6cf2" stroke="#8c6cf2" stroke-width="1.6" stroke-linejoin="round"/><rect x="4.5" y="7" width="23" height="21" rx="6.5" fill="#8c6cf2"/><rect x="8.6" y="12.6" width="14.8" height="10" rx="4.4" fill="#17151f"/>"##,
);

static CLAUDE: Icon = cat(
    "cat-claude",
    r##"<path d="M7.5 11 9 3.8 13.6 8.4Z M24.5 11 23 3.8 18.4 8.4Z" fill="#f08a3c" stroke="#f08a3c" stroke-width="1.6" stroke-linejoin="round"/><path d="M16 6.5c7.4 0 11.8 9.6 11.6 16.6-.1 2.8-1.8 4.6-4.6 4.6H9c-2.8 0-4.5-1.8-4.6-4.6C4.2 16.1 8.6 6.5 16 6.5Z" fill="#f08a3c"/><rect x="8.6" y="12.6" width="14.8" height="10" rx="4.4" fill="#17151f"/>"##,
);

static HERMES: Icon = cat(
    "cat-hermes",
    r##"<path d="M7.5 11 9 3.8 13.6 8.4Z M24.5 11 23 3.8 18.4 8.4Z" fill="#4f86f7" stroke="#4f86f7" stroke-width="1.6" stroke-linejoin="round"/><circle cx="16" cy="18" r="11" fill="#4f86f7"/><path d="M5.4 16.5 1.2 13.6l1.4 5.4 3 1.2Z M26.6 16.5l4.2-2.9-1.4 5.4-3 1.2Z" fill="#a9c4ff"/><rect x="8.6" y="12.6" width="14.8" height="10" rx="4.4" fill="#17151f"/>"##,
);

static NOTE: Icon = cat(
    "cat-note",
    r##"<path d="M7.5 11 9 3.8 13.6 8.4Z M24.5 11 23 3.8 18.4 8.4Z" fill="#59b87b" stroke="#59b87b" stroke-width="1.6" stroke-linejoin="round"/><path d="M16 6.8c5.6 0 11 5.6 11 11.6 0 5.6-4.6 9.6-11 9.6S5 24 5 18.4C5 12.4 10.4 6.8 16 6.8Z" fill="#59b87b"/><path d="M5.6 17.5a10.4 10.4 0 0 1 20.8 0" stroke="#24342a" stroke-width="2.2" fill="none"/><rect x="3" y="15.6" width="4.4" height="7" rx="2" fill="#24342a"/><rect x="24.6" y="15.6" width="4.4" height="7" rx="2" fill="#24342a"/><rect x="8.6" y="12.6" width="14.8" height="10" rx="4.4" fill="#17151f"/>"##,
);

static IDLE: Icon = cat(
    "cat-eyes-idle",
    r##"<path d="M11.8 18.4l2.2-2.4M18 18.4l2.2-2.4" stroke="#ffffff" stroke-width="1.9" stroke-linecap="round" fill="none"/>"##,
);

static WORKING: Icon = cat(
    "cat-eyes-working",
    r##"<rect x="12" y="15" width="2.4" height="5" rx="1.2" fill="#ffffff"/><rect x="17.6" y="15" width="2.4" height="5" rx="1.2" fill="#ffffff"/>"##,
);

static WAITING: Icon = cat(
    "cat-eyes-waiting",
    r##"<rect x="10.8" y="16.8" width="4.2" height="1.8" rx=".9" fill="#ffffff"/><rect x="17" y="16.8" width="4.2" height="1.8" rx=".9" fill="#ffffff"/>"##,
);

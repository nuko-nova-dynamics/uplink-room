//! The command tree, its help text, and reading a command line against it.
//!
//! Help keeps the layout agents already know from the TypeScript tool (Usage, Arguments,
//! Options, Commands, wrapped at 80 columns), without trying to match it byte for byte.

use std::collections::BTreeMap;
use std::pin::Pin;

use super::Failure;
use super::catalog::RoomFunction;
use super::messaging::Messaging;

const WIDTH: usize = 80;
const HELP_FLAG: (&str, &str) = ("-h, --help", "display help for command");

pub struct Arg {
    pub name: &'static str,
    pub required: bool,
    pub variadic: bool,
    pub help: &'static str,
}

impl Arg {
    fn term(&self) -> String {
        let dots = if self.variadic { "..." } else { "" };
        if self.required {
            format!("<{}{dots}>", self.name)
        } else {
            format!("[{}{dots}]", self.name)
        }
    }
}

pub struct Opt {
    pub long: String,
    /// The value's name, for an option that takes one.
    pub value: Option<&'static str>,
    /// Whether the value may be left out (`--resume [pairId]`).
    pub optional: bool,
    pub help: String,
}

impl Opt {
    fn flags(&self) -> String {
        match self.value {
            Some(value) if self.optional => format!("--{} [{value}]", self.long),
            Some(value) => format!("--{} <{value}>", self.long),
            None => format!("--{}", self.long),
        }
    }
}

/// A built-in command's body: it reads what was parsed and does the work.
pub type Native =
    for<'p> fn(&'p Parsed<'p>) -> Pin<Box<dyn Future<Output = Result<(), Failure>> + 'p>>;

/// What running a command does. A group with no action prints its help.
pub enum Action {
    Group,
    Guide,
    Login,
    Logout,
    Whoami,
    Functions,
    Call,
    Function(Box<RoomFunction>),
    Messaging(Messaging),
    Native(Native),
    /// A Claude Code hook, which answers with an exit code of its own.
    Hook,
}

pub struct Command {
    pub name: String,
    /// How it reads in its parent's list, when not its name and arguments.
    pub term: Option<String>,
    /// Its line in its parent's list, when shorter than the description.
    pub summary: Option<String>,
    pub description: String,
    pub args: Vec<Arg>,
    pub options: Vec<Opt>,
    pub commands: Vec<Command>,
    pub after: Option<String>,
    /// Options it doesn't know are words of its arguments (`run-in-terminal ID ls -la`).
    pub pass_unknown: bool,
    /// Left out of its parent's help: commands other programs run, not people.
    pub hidden: bool,
    pub action: Action,
}

impl Command {
    pub fn new(name: impl Into<String>, description: impl Into<String>, action: Action) -> Self {
        Self {
            name: name.into(),
            term: None,
            summary: None,
            description: description.into(),
            args: Vec::new(),
            options: Vec::new(),
            commands: Vec::new(),
            after: None,
            pass_unknown: false,
            hidden: false,
            action,
        }
    }

    pub fn arg(
        mut self,
        name: &'static str,
        required: bool,
        variadic: bool,
        help: &'static str,
    ) -> Self {
        self.args.push(Arg {
            name,
            required,
            variadic,
            help,
        });
        self
    }

    pub fn opt(mut self, long: &str, value: Option<&'static str>, help: impl Into<String>) -> Self {
        self.options.push(Opt {
            long: long.into(),
            value,
            optional: false,
            help: help.into(),
        });
        self
    }

    /// An option whose value may be left out: given alone it is a flag.
    pub fn opt_optional(mut self, long: &str, value: &'static str, help: &str) -> Self {
        self.options.push(Opt {
            long: long.into(),
            value: Some(value),
            optional: true,
            help: help.into(),
        });
        self
    }

    pub fn pass_unknown(mut self) -> Self {
        self.pass_unknown = true;
        self
    }

    pub fn subcommand(&mut self, name: &str) -> Option<&mut Command> {
        self.commands.iter_mut().find(|c| c.name == name)
    }

    fn find(&self, name: &str) -> Option<&Command> {
        self.commands.iter().find(|c| c.name == name)
    }

    fn term_in_list(&self) -> String {
        if let Some(term) = &self.term {
            return term.clone();
        }
        let mut term = self.name.clone();
        if !self.options.is_empty() {
            term.push_str(" [options]");
        }
        for arg in &self.args {
            term.push(' ');
            term.push_str(&arg.term());
        }
        term
    }

    fn usage(&self) -> String {
        let mut parts = vec!["[options]".to_owned()];
        if !self.commands.is_empty() {
            parts.push("[command]".into());
        }
        parts.extend(self.args.iter().map(Arg::term));
        parts.join(" ")
    }

    /// The help text for this command, reached by the words in `path` (`uplink tasks create`).
    pub fn help(&self, path: &str) -> String {
        let mut sections: Vec<(&str, Vec<(String, String)>)> = Vec::new();
        if self.args.iter().any(|a| !a.help.is_empty()) {
            let items = self
                .args
                .iter()
                .map(|a| (a.name.to_owned(), a.help.to_owned()));
            sections.push(("Arguments:", items.collect()));
        }
        let mut options: Vec<_> = self
            .options
            .iter()
            .map(|o| (o.flags(), o.help.clone()))
            .collect();
        options.push((HELP_FLAG.0.into(), HELP_FLAG.1.into()));
        sections.push(("Options:", options));
        if !self.commands.is_empty() {
            let mut items: Vec<_> = self
                .commands
                .iter()
                .filter(|c| !c.hidden)
                .map(|c| {
                    (
                        c.term_in_list(),
                        c.summary.clone().unwrap_or_else(|| c.description.clone()),
                    )
                })
                .collect();
            items.push(("help [command]".into(), "display help for command".into()));
            sections.push(("Commands:", items));
        }
        // Every section's descriptions start in the same column.
        let width = sections
            .iter()
            .flat_map(|(_, items)| items.iter().map(|(term, _)| term.chars().count()))
            .max()
            .unwrap_or(0);
        let mut out = format!("Usage: {path} {}\n", self.usage());
        if !self.description.is_empty() {
            out.push('\n');
            out.push_str(&wrap(&self.description, 0));
            out.push('\n');
        }
        for (title, items) in &sections {
            section(&mut out, title, items, width);
        }
        if let Some(after) = &self.after {
            out.push('\n');
            out.push_str(after);
            out.push('\n');
        }
        out
    }
}

fn section(out: &mut String, title: &str, items: &[(String, String)], width: usize) {
    out.push('\n');
    out.push_str(title);
    out.push('\n');
    for (term, text) in items {
        let pad = width - term.chars().count();
        let indent = 2 + width + 2;
        out.push_str("  ");
        out.push_str(term);
        if text.is_empty() {
            out.push('\n');
            continue;
        }
        out.push_str(&" ".repeat(pad + 2));
        out.push_str(&wrap(text, indent));
        out.push('\n');
    }
}

/// Wraps `text` to the help width, continuing each line under the first at `indent`.
fn wrap(text: &str, indent: usize) -> String {
    let room = WIDTH.saturating_sub(indent);
    if room < 40 {
        return text.replace('\n', &format!("\n{}", " ".repeat(indent)));
    }
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > room {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        lines.push(line);
    }
    lines.join(&format!("\n{}", " ".repeat(indent)))
}

/// What a command line asked for.
pub struct Parsed<'a> {
    /// The commands it named, from the program down.
    pub chain: Vec<&'a Command>,
    pub positionals: Vec<String>,
    /// Options by long name: `Some(value)` for one that takes a value, `None` for a flag. An
    /// option given twice keeps its last value here, and every value in `repeated`.
    pub options: BTreeMap<String, Option<String>>,
    /// Every value each option was given, in order, for one that may be repeated.
    pub lists: BTreeMap<String, Vec<String>>,
    pub json: bool,
    pub help: bool,
}

impl Parsed<'_> {
    pub fn command(&self) -> &Command {
        self.chain.last().expect("the chain starts at the program")
    }

    pub fn path(&self) -> String {
        self.chain
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn value(&self, long: &str) -> Option<&str> {
        self.options.get(long).and_then(Option::as_deref)
    }

    pub fn flag(&self, long: &str) -> bool {
        self.options.contains_key(long)
    }

    pub fn values(&self, long: &str) -> &[String] {
        self.lists.get(long).map_or(&[], Vec::as_slice)
    }
}

/// A command line that doesn't fit the command it names: the message, and that command's help.
pub struct ParseError {
    pub message: String,
    pub help: String,
}

/// Whether `--json` appears before any `--`, so even a failed parse can answer in JSON.
pub fn wants_json(args: &[String]) -> bool {
    args.iter()
        .take_while(|a| *a != "--")
        .any(|a| a == "--json")
}

pub fn parse<'a>(program: &'a Command, args: &[String]) -> Result<Parsed<'a>, ParseError> {
    let mut parsed = Parsed {
        chain: vec![program],
        positionals: Vec::new(),
        options: BTreeMap::new(),
        lists: BTreeMap::new(),
        json: false,
        help: false,
    };
    let fail = |parsed: &Parsed, message: String| ParseError {
        message,
        help: parsed.command().help(&parsed.path()),
    };
    // `uplink help tasks create` is `uplink tasks create --help`.
    let mut help_words = false;
    let mut ended = false;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        i += 1;
        if !ended && arg == "--" {
            ended = true;
            continue;
        }
        if !ended && arg.starts_with('-') && arg.len() > 1 {
            if arg == "-h" || arg == "--help" {
                parsed.help = true;
                continue;
            }
            if arg == "--json" {
                parsed.json = true;
                continue;
            }
            let (name, inline) = match arg.strip_prefix("--").and_then(|a| a.split_once('=')) {
                Some((name, value)) => (format!("--{name}"), Some(value.to_owned())),
                None => (arg.clone(), None),
            };
            let current: &'a Command = parsed.chain[parsed.chain.len() - 1];
            let Some(opt) = name
                .strip_prefix("--")
                .and_then(|long| current.options.iter().find(|o| o.long == long))
            else {
                if current.pass_unknown {
                    parsed.positionals.push(arg.clone());
                    continue;
                }
                let known = current.options.iter().map(|o| format!("--{}", o.long));
                let known: Vec<_> = known.chain(["--json".into(), "--help".into()]).collect();
                let hint = suggest(
                    name.trim_start_matches('-'),
                    known.iter().map(|k| k.trim_start_matches('-')),
                    "--",
                );
                return Err(fail(
                    &parsed,
                    format!("error: unknown option '{name}'{hint}"),
                ));
            };
            let value = match (opt.value, inline) {
                (Some(_), Some(value)) => Some(value),
                (Some(_), None) if opt.optional => {
                    let next = args.get(i).filter(|a| !a.starts_with('-'));
                    i += usize::from(next.is_some());
                    next.cloned()
                }
                (Some(_), None) if i < args.len() => {
                    i += 1;
                    Some(args[i - 1].clone())
                }
                (Some(_), None) => {
                    return Err(fail(
                        &parsed,
                        format!("error: option '{}' argument missing", opt.flags()),
                    ));
                }
                (None, Some(_)) => {
                    return Err(fail(
                        &parsed,
                        format!("error: option '{}' doesn't take a value", opt.flags()),
                    ));
                }
                (None, None) => None,
            };
            let list = parsed.lists.entry(opt.long.clone()).or_default();
            list.extend(value.clone());
            // A variadic option (`--run-id <runId...>`) takes the words after it, up to an option.
            if opt.value.is_some_and(|v| v.ends_with("...")) {
                while i < args.len() && !args[i].starts_with('-') {
                    list.push(args[i].clone());
                    i += 1;
                }
            }
            parsed.options.insert(opt.long.clone(), value);
            continue;
        }
        let current: &'a Command = parsed.chain[parsed.chain.len() - 1];
        if parsed.positionals.is_empty() && !current.commands.is_empty() {
            if let Some(next) = current.find(arg) {
                parsed.chain.push(next);
                continue;
            }
            if !help_words && arg == "help" {
                help_words = true;
                parsed.help = true;
                continue;
            }
            if current.args.is_empty() || help_words {
                let hint = suggest(arg, current.commands.iter().map(|c| c.name.as_str()), "");
                return Err(fail(
                    &parsed,
                    format!("error: unknown command '{arg}'{hint}"),
                ));
            }
        }
        if help_words {
            continue;
        }
        parsed.positionals.push(arg.clone());
    }
    if parsed.help {
        return Ok(parsed);
    }
    let command = parsed.command();
    if let Some(missing) = command
        .args
        .iter()
        .filter(|a| a.required)
        .nth(parsed.positionals.len())
    {
        return Err(fail(
            &parsed,
            format!("error: missing required argument '{}'", missing.name),
        ));
    }
    let variadic = command.args.iter().any(|a| a.variadic);
    if !variadic && parsed.positionals.len() > command.args.len() {
        let expected = command.args.len();
        let got = parsed.positionals.len();
        return Err(fail(
            &parsed,
            format!(
                "error: too many arguments for '{}'. Expected {expected} argument{} but got {got}: {}.",
                command.name,
                if expected == 1 { "" } else { "s" },
                parsed.positionals.join(", ")
            ),
        ));
    }
    Ok(parsed)
}

/// "\n(Did you mean X?)" for the candidates closest to `word`, or nothing.
pub fn suggest<'a>(word: &str, candidates: impl Iterator<Item = &'a str>, prefix: &str) -> String {
    let mut best: Vec<&str> = Vec::new();
    let mut best_distance = 3;
    for candidate in candidates {
        if candidate.chars().count() <= 1 {
            continue;
        }
        let distance = edit_distance(word, candidate);
        let longest = word.chars().count().max(candidate.chars().count());
        #[allow(clippy::cast_precision_loss)]
        let similarity = (longest - distance) as f64 / longest as f64;
        if similarity <= 0.4 || distance > best_distance {
            continue;
        }
        if distance < best_distance {
            best_distance = distance;
            best.clear();
        }
        best.push(candidate);
    }
    best.sort_unstable();
    best.dedup();
    let names: Vec<_> = best.iter().map(|c| format!("{prefix}{c}")).collect();
    match names.as_slice() {
        [] => String::new(),
        [one] => format!("\n(Did you mean {one}?)"),
        many => format!("\n(Did you mean one of {}?)", many.join(", ")),
    }
}

/// Damerau-Levenshtein distance (optimal string alignment).
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> Command {
        let mut program =
            Command::new("uplink", "Test program.", Action::Group).opt("verbose", None, "say more");
        program.commands.push(
            Command::new("call", "Call a function.", Action::Call)
                .arg("fn", true, false, "")
                .arg("pairs", false, true, "")
                .opt("args", Some("json"), "arguments as JSON"),
        );
        program
            .commands
            .push(Command::new("whoami", "Who you are.", Action::Whoami));
        let mut tasks = Command::new("tasks", "Room API: create", Action::Group);
        tasks.commands.push(
            Command::new("create", "Make a task.", Action::Call).arg("pairs", false, true, "pairs"),
        );
        program.commands.push(tasks);
        program
    }

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn reads_commands_options_and_positionals() {
        let program = tree();
        let p = parse(
            &program,
            &args("call tasks.create --json title=x --args={\"a\":1}"),
        )
        .ok()
        .unwrap();
        assert_eq!(p.path(), "uplink call");
        assert!(p.json);
        assert_eq!(p.positionals, ["tasks.create", "title=x"]);
        assert_eq!(p.value("args"), Some("{\"a\":1}"));

        let p = parse(&program, &args("tasks create -- --not-a-flag"))
            .ok()
            .unwrap();
        assert_eq!(p.path(), "uplink tasks create");
        assert_eq!(p.positionals, ["--not-a-flag"]);

        let p = parse(&program, &args("help tasks create")).ok().unwrap();
        assert!(p.help);
        assert_eq!(p.path(), "uplink tasks create");
    }

    #[test]
    fn explains_mistakes() {
        let program = tree();
        let e = parse(&program, &args("whoamii")).err().unwrap();
        assert_eq!(
            e.message,
            "error: unknown command 'whoamii'\n(Did you mean whoami?)"
        );
        let e = parse(&program, &args("call x --argz 1")).err().unwrap();
        assert_eq!(
            e.message,
            "error: unknown option '--argz'\n(Did you mean --args?)"
        );
        assert!(
            e.help
                .starts_with("Usage: uplink call [options] <fn> [pairs...]")
        );
        let e = parse(&program, &args("call")).err().unwrap();
        assert_eq!(e.message, "error: missing required argument 'fn'");
        let e = parse(&program, &args("call x --args")).err().unwrap();
        assert_eq!(e.message, "error: option '--args <json>' argument missing");
        let e = parse(&program, &args("whoami me")).err().unwrap();
        assert_eq!(
            e.message,
            "error: too many arguments for 'whoami'. Expected 0 arguments but got 1: me."
        );
    }

    #[test]
    fn help_lists_commands_and_wraps() {
        let program = tree();
        let help = program.help("uplink");
        assert!(help.starts_with("Usage: uplink [options] [command]\n\nTest program.\n"));
        assert!(help.contains("\nCommands:\n  call [options] <fn> [pairs...]  Call a function.\n"));
        assert!(help.contains("  help [command]                  display help for command\n"));
        let long = "word ".repeat(30);
        let wrapped = wrap(long.trim(), 20);
        assert!(wrapped.lines().all(|l| l.chars().count() <= WIDTH));
        assert!(
            wrapped
                .lines()
                .skip(1)
                .all(|l| l.starts_with(&" ".repeat(20)))
        );
    }
}

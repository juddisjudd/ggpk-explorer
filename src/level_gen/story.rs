//! What a placed object shows as it is created, for the quest flags held, as its `.ot` files declare it.

use crate::parsers::object_dsl::{Component, ObjectFile};

/// Whether an object is drawn at a point in the story, and how.
#[derive(Debug, Clone, PartialEq)]
pub enum Shown {
    Yes(Seen),
    No,
    /// Its look rests on a script this view cannot follow.
    Unsure(String),
}

/// What an object's creation scripts change about how it is drawn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Seen {
    /// Its lights are turned off.
    pub dark: bool,
    /// The state of its `Lights` its scripts set (`SetLightState`), where they set one.
    pub light_state: Option<String>,
    /// The `.epk` files it plays besides its own, and those of its own it stops.
    pub add: Vec<String>,
    pub remove: Vec<String>,
    /// The calls that add what this view does not draw, such as objects hung on its bones.
    pub not_drawn: Vec<String>,
    /// The clip its scripts leave it playing, where they play one.
    pub pose: Option<Pose>,
    /// Its scripts play clips in an order the files do not settle, so it keeps its resting clip.
    pub unposed: bool,
}

/// A clip of the object's skeleton, by name or by its place in the `.ast`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Clip {
    Named(String),
    Numbered(usize),
}

/// The clip an object stands in: `None` for its resting clip, and whether it is held at its end (`GoToAnimationEnd`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Pose {
    pub clip: Option<Clip>,
    pub at_end: bool,
}

/// An animation call of a script, in the order it runs.
#[derive(Debug, Clone, PartialEq)]
enum Step {
    Play(Clip),
    Queue(Clip),
    CancelQueue,
    ToEnd,
}

/// The clip the steps leave the object in: the last clip queued, which follows the one played, else the one played; none when they change nothing.
fn settle(steps: &[Step]) -> Option<Pose> {
    let (mut current, mut queued, mut at_end) = (None, Vec::new(), false);
    for step in steps {
        match step {
            Step::Play(clip) => {
                current = Some(clip.clone());
                queued.clear();
                at_end = false;
            }
            Step::Queue(clip) => queued.push(clip.clone()),
            Step::CancelQueue => queued.clear(),
            Step::ToEnd => at_end = true,
        }
    }
    let pose = match queued.pop() {
        Some(last) => Pose { clip: Some(last), at_end: false },
        None => Pose { clip: current, at_end },
    };
    (pose.clip.is_some() || pose.at_end).then_some(pose)
}

/// The keys that declare states and the values they start at.
const DECLARES: &[&str] = &["define_state", "define_shared_state", "define_checkpoint_state", "define_shared_checkpoint_state"];

/// An object's states, the quest flags that set them, and the scripts it runs as it is created.
#[derive(Debug, Clone, Default)]
pub struct Rules {
    /// Each state with the value it starts at.
    states: Vec<(String, i64)>,
    /// `per_player_quest_flag_state_<state>_<value> = "<flag>"`: the state takes the value while the player holds the flag.
    flagged: Vec<(String, i64, String)>,
    /// Whether it has a `Transitionable` component, and the flag that transitions it when one is named.
    transitionable: bool,
    transition: Option<String>,
    /// `create_state_*` and `on_or_create_state_*` scripts, by state and value.
    created: Vec<(String, i64, Vec<Stmt>)>,
    transitioned: Vec<Stmt>,
    untransitioned: Vec<Stmt>,
    /// The names other objects' scripts reach it by (`globals.<name> = this`).
    pub names: Vec<String>,
}

impl Rules {
    /// The rules of an object type from its file and its ancestors, ancestors first; a later file's line replaces an earlier one's.
    pub fn of(chain: &[(String, ObjectFile)]) -> Rules {
        let mut lines: Vec<(&'static str, &str, &str)> = Vec::new();
        let mut transitionable = false;
        for (_, doc) in chain {
            for component in &doc.components {
                let (side, parts): (&'static str, Vec<&Component>) = if component.name == "client" { ("client", component.children.iter().collect()) } else { ("server", vec![component]) };
                for part in parts {
                    transitionable |= part.name == "Transitionable";
                    if part.name != "StateMachine" && part.name != "Transitionable" {
                        continue;
                    }
                    for prop in &part.props {
                        let repeats = DECLARES.contains(&prop.key.as_str());
                        match lines.iter_mut().find(|(s, k, _)| !repeats && *s == side && *k == prop.key) {
                            Some(line) => line.2 = &prop.value,
                            None => lines.push((side, &prop.key, &prop.value)),
                        }
                    }
                }
            }
        }
        let mut rules = Rules { transitionable, ..Rules::default() };
        for (_, key, value) in lines {
            if DECLARES.contains(&key) {
                for entry in value.split(';').map(str::trim).filter(|e| !e.is_empty()) {
                    let (name, start) = entry.split_once('=').map_or((entry, 0), |(n, v)| (n.trim(), v.trim().parse().unwrap_or(0)));
                    match rules.states.iter_mut().find(|(n, _)| n == name) {
                        Some(state) => state.1 = start,
                        None => rules.states.push((name.to_string(), start)),
                    }
                }
            } else if let Some((state, to)) = key.strip_prefix("per_player_quest_flag_state_").and_then(state_and_value) {
                rules.flagged.push((state, to, value.to_string()));
            } else if key == "per_player_quest_state_flag" {
                rules.transition = Some(value.to_string());
            } else if let Some((state, at)) = key.strip_prefix("on_or_create_state_").or_else(|| key.strip_prefix("create_state_")).and_then(state_and_value) {
                rules.created.push((state, at, parse_script(value)));
            } else if key == "create_transitioned" {
                rules.transitioned = parse_script(value);
            } else if key == "create_untransitioned" {
                rules.untransitioned = parse_script(value);
            }
            if value.contains("globals.") {
                collect_names(value, &mut rules.names);
            }
        }
        rules
    }

    /// The quest flags its rules read.
    pub fn flags(&self) -> impl Iterator<Item = &str> {
        self.flagged.iter().map(|(_, _, f)| f.as_str()).chain(self.transition.as_deref())
    }

    /// Whether it is drawn for a player who holds the flags `held` says they hold.
    pub fn shown(&self, held: &dyn Fn(&str) -> bool) -> Shown {
        self.created(held).0
    }

    /// Whether it is drawn as it is created for the flags held, with the names of the other objects its creation scripts reach (`globals.<name>.…`). A state no held flag sets is at the value it is declared to start at, and a transition no flag decides has not happened: what the server would set later is not guessed.
    pub fn created(&self, held: &dyn Fn(&str) -> bool) -> (Shown, Vec<String>) {
        let mut values: Vec<(&str, Option<i64>)> = Vec::new();
        for (name, start) in &self.states {
            let set: Vec<i64> = self.flagged.iter().filter(|(s, _, f)| s == name && held(f)).map(|(_, v, _)| *v).collect();
            let value = match set.as_slice() {
                [] => Some(*start),
                [first, rest @ ..] if rest.iter().all(|v| v == first) => Some(*first),
                _ => None,
            };
            values.push((name, value));
        }
        for (state, _, _) in &self.created {
            if !values.iter().any(|(n, _)| *n == state) {
                values.push((state, None));
            }
        }
        let run = Run { values: &values };
        let mut outcomes: Vec<Result<Effect, String>> = Vec::new();
        if self.transitionable {
            let transitioned = self.transition.as_deref().map(held);
            outcomes.push(if transitioned == Some(true) { run.block(&self.transitioned) } else { run.block(&self.untransitioned) });
        }
        for (state, _) in &values {
            let handlers: Vec<&(String, i64, Vec<Stmt>)> = self.created.iter().filter(|(s, _, _)| s == state).collect();
            match run.value(state) {
                Some(value) => outcomes.extend(handlers.iter().filter(|(_, v, _)| *v == value).map(|(_, _, body)| run.block(body))),
                None => {
                    let effects: Vec<Result<Effect, String>> = handlers.iter().map(|(_, _, body)| run.block(body)).collect();
                    if let Some(Err(why)) = effects.iter().find(|e| e.is_err()) {
                        outcomes.push(Err(why.clone()));
                    } else if effects.iter().any(|e| *e != Ok(Effect::default())) {
                        outcomes.push(Err(format!("its state {state}")));
                    }
                }
            }
        }
        let mut settled = Effect::default();
        let mut reaches = Vec::new();
        let mut unsure = None;
        let mut poses: Vec<Option<Pose>> = Vec::new();
        for outcome in outcomes {
            let effect = match outcome {
                Err(why) => {
                    unsure.get_or_insert(why);
                    continue;
                }
                Ok(effect) => effect,
            };
            let clash = |a: Option<bool>, b: Option<bool>| a.zip(b).is_some_and(|(a, b)| a != b);
            if clash(settled.drawn, effect.drawn) || clash(settled.lit, effect.lit) {
                unsure.get_or_insert("the order its scripts run in".to_string());
            }
            if !effect.steps.is_empty() {
                poses.push(settle(&effect.steps));
            }
            reaches.extend(effect.reaches.iter().cloned());
            settled.join(effect);
        }
        poses.dedup();
        if poses.len() > 1 {
            settled.steps.clear();
            settled.unposed = true;
        }
        reaches.sort();
        reaches.dedup();
        let shown = match (unsure, settled.drawn) {
            (Some(why), _) => Shown::Unsure(why),
            (None, Some(false)) => Shown::No,
            (None, _) => Shown::Yes(settled.seen()),
        };
        (shown, reaches)
    }
}

/// `<state>_<value>`, split at the last underscore, as state names hold underscores of their own.
fn state_and_value(rest: &str) -> Option<(String, i64)> {
    let (state, value) = rest.rsplit_once('_')?;
    Some((state.to_string(), value.parse().ok()?))
}

/// The names a script gives its object (`globals.<name> = this`, `+= this`).
fn collect_names(script: &str, names: &mut Vec<String>) {
    for (at, _) in script.match_indices("globals.") {
        let rest = &script[at + "globals.".len()..];
        let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        let after = rest[name.len()..].trim_start();
        let gives = (after.starts_with('=') && !after.starts_with("==")) || after.starts_with("+=");
        if gives && !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
}

/// A statement of the client's object scripts.
#[derive(Debug, Clone, PartialEq)]
enum Stmt {
    Call(String, Vec<Arg>),
    If(Option<(String, i64)>, Vec<Stmt>, Vec<Stmt>),
    Assign,
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Arg {
    Word(String),
    Block(Vec<Stmt>),
}

/// Calls that change neither whether the object is drawn nor what is drawn with it.
const QUIET: &[&str] = &[
    "PlayAnimationAttached", "PauseAnimation", "UnpauseAnimation",
    "HideMinimapIcon", "ShowMinimapIcon", "SetMinimapIcon", "RevealMinimapInRadius", "DisableTargetable", "EnableTargetable", "DisableHighlighting", "EnableHighlighting", "SetDisplayText", "HideNPCMarker", "ShowNPCMarker", "StopNPCInterlude",
    "RemoveCollidability", "MakeCollidable", "OverrideBaseHullType", "DisableCritterAI", "SetMovementFaceMode", "SetUsesDirectionalRunAnimations",
    "PlayTextAudio", "SetGlobalAudioParam", "PauseAnimationTree", "UnpauseAnimationTree", "FaceObject", "MatchOrientation", "PathTo", "MoveToObject", "UpdateStashDoodadAnimation",
];

/// Calls that hang something more on the object, which this view does not draw.
const HANGS: &[&str] = &["AddAttached", "AddAttachedOffset", "AddAttachedObjectToBones", "AddEffectPackAttached"];

/// What a script leaves the object's drawing and lights at, each `Some` where it turns them on or off last, the effect packs it adds and stops in turn, and the other objects it reaches.
#[derive(Debug, Clone, Default, PartialEq)]
struct Effect {
    drawn: Option<bool>,
    lit: Option<bool>,
    light_state: Option<String>,
    packs: Vec<(bool, String)>,
    not_drawn: Vec<String>,
    reaches: Vec<String>,
    steps: Vec<Step>,
    unposed: bool,
}

impl Effect {
    fn join(&mut self, later: Effect) {
        self.drawn = later.drawn.or(self.drawn);
        self.lit = later.lit.or(self.lit);
        self.light_state = later.light_state.or(self.light_state.take());
        self.packs.extend(later.packs);
        self.not_drawn.extend(later.not_drawn);
        self.reaches.extend(later.reaches);
        self.steps.extend(later.steps);
        self.unposed |= later.unposed;
    }

    /// The one outcome of scripts the files do not say which of runs: theirs when they agree, theirs at the resting clip when they differ only in the clips they play, else none.
    fn agreed(outcomes: &[Effect]) -> Option<Effect> {
        let first = outcomes.first()?;
        if outcomes.iter().all(|o| o == first) {
            return Some(first.clone());
        }
        let still = |e: &Effect| Effect { steps: Vec::new(), unposed: false, ..e.clone() };
        let base = still(first);
        outcomes.iter().all(|o| still(o) == base).then_some(Effect { unposed: true, ..base })
    }

    fn seen(self) -> Seen {
        let mut seen = Seen { dark: self.lit == Some(false), light_state: self.light_state, ..Seen::default() };
        for (adds, path) in self.packs {
            if adds {
                seen.remove.retain(|p| *p != path);
                if !seen.add.contains(&path) {
                    seen.add.push(path);
                }
            } else if seen.add.contains(&path) {
                seen.add.retain(|p| *p != path);
            } else if !seen.remove.contains(&path) {
                seen.remove.push(path);
            }
        }
        seen.not_drawn = self.not_drawn;
        seen.not_drawn.sort();
        seen.not_drawn.dedup();
        seen.unposed = self.unposed;
        seen.pose = if self.unposed { None } else { settle(&self.steps) };
        seen
    }
}

struct Run<'a> {
    values: &'a [(&'a str, Option<i64>)],
}

impl Run<'_> {
    fn value(&self, state: &str) -> Option<i64> {
        self.values.iter().find(|(n, _)| *n == state).and_then(|(_, v)| *v)
    }

    /// What a script changes about the object; an error when it does what this view cannot follow.
    fn block(&self, body: &[Stmt]) -> Result<Effect, String> {
        let mut effect = Effect::default();
        for stmt in body {
            let word = |i: usize| match stmt {
                Stmt::Call(_, args) => match args.get(i) {
                    Some(Arg::Word(w)) => Some(w.as_str()),
                    _ => None,
                },
                _ => None,
            };
            let pack = word(0).filter(|w| w.to_ascii_lowercase().ends_with(".epk")).map(crate::ui::links::normalize);
            let set = match stmt {
                Stmt::Assign => Effect::default(),
                Stmt::Unknown(text) => return Err(format!("a script line this view cannot read ({text})")),
                Stmt::If(test, then, otherwise) => match test.as_ref().map(|(s, v)| (s, *v, self.value(s))) {
                    Some((_, v, Some(value))) => self.block(if value == v { then } else { otherwise })?,
                    Some((state, _, None)) => self.either(then, otherwise, &format!("its state {state}"))?,
                    None => self.either(then, otherwise, "a test this view cannot read")?,
                },
                Stmt::Call(name, args) => match name.as_str() {
                    "DisableRendering" => Effect { drawn: Some(false), ..Effect::default() },
                    "EnableRendering" => Effect { drawn: Some(true), ..Effect::default() },
                    "DisableLights" | "DisableLight" | "FadeOutLight" => Effect { lit: Some(false), ..Effect::default() },
                    "EnableLights" | "EnableLight" | "FadeInLight" => Effect { lit: Some(true), ..Effect::default() },
                    "PlayAnimation" | "PlayAnimationByName" | "PlayAnimationRandom" | "QueueAnimation" | "PlayAnimationByIndex" | "QueueAnimationByIndex" => {
                        let clip = match (name.ends_with("ByIndex"), word(0)) {
                            (true, Some(n)) => n.parse().ok().map(Clip::Numbered),
                            (false, Some(n)) if n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => Some(Clip::Named(n.to_string())),
                            _ => None,
                        };
                        match clip {
                            Some(clip) => Effect { steps: vec![if name.starts_with("Queue") { Step::Queue(clip) } else { Step::Play(clip) }], ..Effect::default() },
                            None => Effect { unposed: true, ..Effect::default() },
                        }
                    }
                    "CancelQueuedAnimation" => Effect { steps: vec![Step::CancelQueue], ..Effect::default() },
                    "PlayAnimationTreeByName" => Effect { unposed: true, ..Effect::default() },
                    "GoToAnimationEnd" => Effect { steps: vec![Step::ToEnd], ..Effect::default() },
                    "SetLightState" => match word(0) {
                        Some(state) => Effect { light_state: Some(state.to_string()), ..Effect::default() },
                        None => return Err("a SetLightState this view cannot read".to_string()),
                    },
                    "AddEffectPack" => match pack {
                        Some(path) => Effect { packs: vec![(true, path)], ..Effect::default() },
                        None => Effect { not_drawn: vec![format!("AddEffectPack({})", word(0).unwrap_or_default())], ..Effect::default() },
                    },
                    "RemoveEffectPack" => match pack {
                        Some(path) => Effect { packs: vec![(false, path)], ..Effect::default() },
                        None => return Err(format!("RemoveEffectPack({}), which names a pack this view cannot find", word(0).unwrap_or_default())),
                    },
                    _ if HANGS.contains(&name.as_str()) => Effect { not_drawn: vec![name.clone()], ..Effect::default() },
                    "IfState" => {
                        let block = |i: usize| match args.get(i) {
                            Some(Arg::Block(b)) => b.as_slice(),
                            _ => &[],
                        };
                        let (Some(state), Some(Ok(v))) = (word(0), word(1).map(str::parse::<i64>)) else { return Err("an IfState this view cannot read".to_string()) };
                        match self.value(state) {
                            Some(value) => self.block(if value == v { block(2) } else { block(3) })?,
                            None => self.either(block(2), block(3), &format!("its state {state}"))?,
                        }
                    }
                    "Delay" => match args.get(1) {
                        Some(Arg::Block(b)) => self.block(b)?,
                        _ => Effect::default(),
                    },
                    // A test this view cannot read matters only where its branches differ, an absent branch doing nothing.
                    _ if name.starts_with("If") => {
                        let mut branches: Vec<&[Stmt]> = args.iter().filter_map(|a| if let Arg::Block(b) = a { Some(b.as_slice()) } else { None }).collect();
                        if branches.len() < 2 {
                            branches.push(&[]);
                        }
                        let outcomes: Result<Vec<Effect>, String> = branches.iter().map(|b| self.block(b)).collect();
                        match Effect::agreed(&outcomes?) {
                            Some(effect) => effect,
                            None => return Err(format!("{name}, whose test this view cannot read")),
                        }
                    }
                    _ if name.starts_with("globals.") => Effect { reaches: name["globals.".len()..].split('.').next().map(str::to_string).into_iter().collect(), ..Effect::default() },
                    _ if name.starts_with("this.") => Effect::default(),
                    _ if QUIET.contains(&name.as_str()) => Effect::default(),
                    _ => return Err(format!("{name}, which this view does not follow")),
                },
            };
            effect.join(set);
        }
        Ok(effect)
    }

    /// Either script, when the files do not say which runs: the same outcome both ways, or an error naming what is unknown.
    fn either(&self, a: &[Stmt], b: &[Stmt], unknown: &str) -> Result<Effect, String> {
        let both = [self.block(a)?, self.block(b)?];
        Effect::agreed(&both).ok_or_else(|| unknown.to_string())
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(String),
    Text(String),
    Punct(char),
}

fn tokens(script: &str) -> Vec<Tok> {
    let chars: Vec<char> = script.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 2;
        } else if c == '\'' || c == '"' {
            let start = i + 1;
            i = start;
            while i < chars.len() && chars[i] != c {
                i += 1;
            }
            out.push(Tok::Text(chars[start..i.min(chars.len())].iter().collect()));
            i += 1;
        } else if c.is_alphanumeric() || matches!(c, '_' | '.' | '-' | '<' | '>') {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || matches!(chars[i], '_' | '.' | '-' | '<' | '>')) {
                i += 1;
            }
            out.push(Tok::Word(chars[start..i].iter().collect()));
        } else {
            out.push(Tok::Punct(c));
            i += 1;
        }
    }
    out
}

/// The statements of a `{ … }` script.
fn parse_script(script: &str) -> Vec<Stmt> {
    let toks = tokens(script);
    let mut at = 0;
    if toks.first() == Some(&Tok::Punct('{')) {
        at = 1;
    }
    statements(&toks, &mut at)
}

fn statements(toks: &[Tok], at: &mut usize) -> Vec<Stmt> {
    let mut out = Vec::new();
    while let Some(tok) = toks.get(*at) {
        match tok {
            Tok::Punct('}') => {
                *at += 1;
                break;
            }
            Tok::Punct(';') => *at += 1,
            _ => out.push(statement(toks, at)),
        }
    }
    out
}

fn statement(toks: &[Tok], at: &mut usize) -> Stmt {
    let start = *at;
    if let Some(Tok::Word(word)) = toks.get(*at) {
        if word == "if" && toks.get(*at + 1) == Some(&Tok::Punct('(')) {
            *at += 2;
            let test = condition(toks, at);
            let then = block(toks, at);
            let otherwise = if toks.get(*at) == Some(&Tok::Word("else".to_string())) {
                *at += 1;
                block(toks, at)
            } else {
                Vec::new()
            };
            return Stmt::If(test, then, otherwise);
        }
        match toks.get(*at + 1) {
            Some(Tok::Punct('(')) => {
                let name = word.clone();
                *at += 2;
                let args = arguments(toks, at);
                return Stmt::Call(name, args);
            }
            Some(Tok::Punct('=')) if toks.get(*at + 2) != Some(&Tok::Punct('=')) => {
                skip_to_end(toks, at);
                return Stmt::Assign;
            }
            Some(Tok::Punct('+' | '-')) if toks.get(*at + 2) == Some(&Tok::Punct('=')) => {
                skip_to_end(toks, at);
                return Stmt::Assign;
            }
            _ => {}
        }
    }
    skip_to_end(toks, at);
    Stmt::Unknown(text_of(&toks[start..*at]))
}

/// `GetState( <state> ) == <value> )`, the one test the scripts are read for.
fn condition(toks: &[Tok], at: &mut usize) -> Option<(String, i64)> {
    let test = match &toks[*at..] {
        [Tok::Word(get), Tok::Punct('('), Tok::Word(state), Tok::Punct(')'), Tok::Punct('='), Tok::Punct('='), Tok::Word(value), Tok::Punct(')'), ..] if get == "GetState" => value.parse().ok().map(|v| (state.clone(), v)),
        _ => None,
    };
    let mut depth = 1;
    while let Some(tok) = toks.get(*at) {
        *at += 1;
        match tok {
            Tok::Punct('(') => depth += 1,
            Tok::Punct(')') => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
    }
    test
}

fn block(toks: &[Tok], at: &mut usize) -> Vec<Stmt> {
    if toks.get(*at) == Some(&Tok::Punct('{')) {
        *at += 1;
        statements(toks, at)
    } else {
        vec![statement(toks, at)]
    }
}

/// The arguments of a call up to its closing parenthesis: blocks (`{ … }` or `(){ … }`) and words.
fn arguments(toks: &[Tok], at: &mut usize) -> Vec<Arg> {
    let mut args = Vec::new();
    let mut words = Vec::new();
    while let Some(tok) = toks.get(*at) {
        match tok {
            Tok::Punct(')') => {
                *at += 1;
                break;
            }
            Tok::Punct(',') => {
                *at += 1;
                if !words.is_empty() {
                    args.push(Arg::Word(std::mem::take(&mut words).join(" ")));
                }
            }
            Tok::Punct('(') if toks.get(*at + 1) == Some(&Tok::Punct(')')) && toks.get(*at + 2) == Some(&Tok::Punct('{')) => {
                *at += 3;
                args.push(Arg::Block(statements(toks, at)));
            }
            Tok::Punct('{') => {
                *at += 1;
                args.push(Arg::Block(statements(toks, at)));
            }
            Tok::Punct('(') => {
                *at += 1;
                let inner = arguments(toks, at);
                words.push(format!("({})", inner.len()));
            }
            Tok::Word(w) | Tok::Text(w) => {
                words.push(w.clone());
                *at += 1;
            }
            Tok::Punct(p) => {
                words.push(p.to_string());
                *at += 1;
            }
        }
    }
    if !words.is_empty() {
        args.push(Arg::Word(words.join(" ")));
    }
    args
}

fn skip_to_end(toks: &[Tok], at: &mut usize) {
    let mut depth = 0i32;
    while let Some(tok) = toks.get(*at) {
        match tok {
            Tok::Punct('{') | Tok::Punct('(') => depth += 1,
            Tok::Punct('}') | Tok::Punct(')') if depth == 0 => return,
            Tok::Punct('}') | Tok::Punct(')') => depth -= 1,
            Tok::Punct(';') if depth == 0 => {
                *at += 1;
                return;
            }
            _ => {}
        }
        *at += 1;
    }
}

fn text_of(toks: &[Tok]) -> String {
    let text: Vec<String> = toks
        .iter()
        .map(|t| match t {
            Tok::Word(w) => w.clone(),
            Tok::Text(t) => format!("'{t}'"),
            Tok::Punct(p) => p.to_string(),
        })
        .collect();
    text.join(" ").chars().take(60).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(text: &str) -> Rules {
        Rules::of(&[("Metadata/X.ot".to_string(), crate::parsers::object_dsl::parse(text))])
    }

    const UNA_AFTER_IRON_COUNT: &str = "version 3\nextends \"Metadata/NPC/NPC\"\n\nTransitionable {}\n\nStateMachine\n{\n\tdefine_shared_state =\n\t\"\n\t\tvisible;\n\t\thide;\n\t\"\n\n\tper_player_quest_flag_state_visible_1 = \"IronCountKilled\"\n\tper_player_quest_flag_state_hide_1 = \"Visited-G2_1\"\n}\n\nclient\n{\n\tTransitionable\n\t{\n\t\tcreate_transitioned = { PlayAnimation( idle_relaxed_01 ); }\n\t}\n\tStateMachine\n\t{\n\t\ton_or_create_state_visible_0 =\n\t\t{\n\t\t\tDisableRendering();\n\t\t\tDisableTargetable();\n\t\t\tHideMinimapIcon();\n\t\t}\n\t\ton_or_create_state_visible_1 =\n\t\t{\n\t\t\tIfState( hide, 1, ()\n\t\t\t{\n\t\t\t\tDisableRendering();\n\t\t\t\tHideMinimapIcon();\n\t\t\t},\n\t\t\t()\n\t\t\t{\n\t\t\t\tEnableRendering();\n\t\t\t} );\n\t\t}\n\t}\n}\n";

    #[test]
    fn una_after_the_count_shows_from_his_death_until_act_two() {
        let una = rules(UNA_AFTER_IRON_COUNT);
        let holding = |flags: &'static [&'static str]| move |f: &str| flags.contains(&f);
        assert_eq!(una.shown(&holding(&[])), Shown::No);
        assert_eq!(una.shown(&holding(&["IronCountKilled"])), Shown::Yes(Seen::default()));
        assert_eq!(una.shown(&holding(&["IronCountKilled", "Visited-G2_1"])), Shown::No);
        assert_eq!(una.flags().collect::<Vec<_>>(), vec!["IronCountKilled", "Visited-G2_1"]);
    }

    #[test]
    fn lights_turned_off_with_the_drawing_follow_it() {
        let mentor = rules("StateMachine\n{\n\tdefine_shared_state = \"visible; hide;\"\n\tper_player_quest_flag_state_visible_1 = \"UnaFindTheSeedSeen\"\n}\nclient\n{\n\tStateMachine\n\t{\n\t\ton_or_create_state_visible_0 = { DisableRendering(); DisableLights(); }\n\t\ton_or_create_state_visible_1 = { EnableRendering(); EnableLights(); }\n\t}\n}\n");
        assert_eq!(mentor.shown(&|_| false), Shown::No);
        assert_eq!(mentor.shown(&|f| f == "UnaFindTheSeedSeen"), Shown::Yes(Seen::default()));
        let dimmed = rules("client\n{\n\tTransitionable\n\t{\n\t\tper_player_quest_state_flag = \"IronCountKilled\"\n\t\tcreate_transitioned = { DisableLights(); }\n\t\tcreate_untransitioned = { PlayAnimationRandom(idle); globals.civilians += this; }\n\t}\n}\n");
        assert_eq!(dimmed.shown(&|_| false), Shown::Yes(Seen { pose: Some(Pose { clip: Some(Clip::Named("idle".to_string())), at_end: false }), ..Seen::default() }));
        assert_eq!(dimmed.shown(&|f| f == "IronCountKilled"), Shown::Yes(Seen { dark: true, ..Seen::default() }));
        assert_eq!(dimmed.names, vec!["civilians"]);
    }

    #[test]
    fn a_transition_no_flag_decides_has_not_happened() {
        let renly = rules("Transitionable\n{\n}\nStateMachine\n{\n\tdefine_shared_state = \"visible = 1;\"\n\tper_player_quest_flag_state_visible_0 = \"IronCountKilled\"\n}\nclient\n{\n\tTransitionable\n\t{\n\t\tcreate_transitioned = { globals.renly_intro.SetStateTo( hide, 1 ); }\n\t\tcreate_untransitioned =\n\t\t{\n\t\t\tDisableRendering();\n\t\t\tglobals.renly = this;\n\t\t}\n\t}\n}\n");
        assert_eq!(renly.created(&|_| false), (Shown::No, Vec::new()));
        assert_eq!(renly.names, vec!["renly"]);
        let bull = rules("Transitionable\n{\n}\nclient\n{\n\tTransitionable\n\t{\n\t\tper_player_quest_state_flag = \"IronCountKilled\"\n\t\ton_transition =  { DisableRendering(); }\n\t\tcreate_transitioned = { DisableRendering(); }\n\t}\n}\n");
        assert_eq!(bull.shown(&|_| false), Shown::Yes(Seen::default()));
        assert_eq!(bull.shown(&|f| f == "IronCountKilled"), Shown::No);
        let herald = rules("Transitionable\n{\n}\nclient\n{\n\tTransitionable\n\t{\n\t\tcreate_untransitioned = { globals.renly_intro.SetStateTo( hide, 1 ); }\n\t}\n}\n");
        assert_eq!(herald.created(&|_| false), (Shown::Yes(Seen::default()), vec!["renly_intro".to_string()]));
    }

    #[test]
    fn an_object_stands_in_the_clip_its_creation_scripts_leave_it_in() {
        let named = |n: &str| Some(Clip::Named(n.to_string()));
        let pose = |text: &str| match rules(text).shown(&|_| false) {
            Shown::Yes(seen) => (seen.pose, seen.unposed),
            other => panic!("{other:?}"),
        };
        let machine = |handlers: &str| format!("client\n{{\n\tStateMachine\n\t{{\n\t\tdefine_state = \"open = 1\"\n{handlers}\t}}\n}}\n");
        let door = machine("\t\tcreate_state_open_1 = { PlayAnimation( open_01 ); GoToAnimationEnd(); }\n");
        assert_eq!(pose(&door), (Some(Pose { clip: named("open_01"), at_end: true }), false));
        let chest = machine("\t\ton_or_create_state_open_1 = { PlayAnimation( activate_01 ); QueueAnimation( activated_idle_01 ); }\n");
        assert_eq!(pose(&chest), (Some(Pose { clip: named("activated_idle_01"), at_end: false }), false), "a queued clip follows the one played");
        let portal = machine("\t\ton_or_create_state_open_1 = { PlayAnimationByIndex( 0 ); QueueAnimationByIndex( 1 ); CancelQueuedAnimation(); }\n");
        assert_eq!(pose(&portal), (Some(Pose { clip: Some(Clip::Numbered(0)), at_end: false }), false));
        let unsettled = machine("\t\tcreate_state_open_1 = { PlayAnimation( a ); }\n\t\ton_or_create_state_open_1 = { PlayAnimation( b ); }\n");
        assert_eq!(pose(&unsettled), (None, true), "two scripts whose order the files do not give leave the resting clip");
        let either = machine("\t\tcreate_state_open_1 = { IfExists( owner, { PlayAnimation( a ); }, { PlayAnimation( b ); } ); }\n");
        assert_eq!(pose(&either), (None, true));
    }

    #[test]
    fn a_state_no_flag_sets_is_at_its_declared_start() {
        let torch = rules("StateMachine\n{\n\tdefine_shared_state = \"completed\"\n}\nclient\n{\n\tStateMachine\n\t{\n\t\tcreate_state_completed_1 = { DetachAllOfType( 'Metadata/Effects/fire.ao' ); SetLightState(off); }\n\t}\n}\n");
        assert_eq!(torch.shown(&|_| false), Shown::Yes(Seen::default()));
        let lit = rules("StateMachine\n{\n\tdefine_shared_state = \"light = 1;\"\n}\nclient\n{\n\tStateMachine\n\t{\n\t\ton_or_create_state_light_0 = { DisableLight(); RemoveEffectPack( 'Metadata/Effects/fire.epk' ); }\n\t\ton_or_create_state_light_1 = { AddEffectPack( 'Metadata/Effects/flame.epk' ); AddAttached( 'Metadata/Effects/glow.ao', jnt ); }\n\t}\n}\n");
        assert_eq!(lit.shown(&|_| false), Shown::Yes(Seen { add: vec!["Metadata/Effects/flame.epk".to_string()], not_drawn: vec!["AddAttached".to_string()], ..Seen::default() }));
        let stash = rules("client\n{\n\tStateMachine\n\t{\n\t\tdefine_state = \"open\"\n\t}\n\tStateMachine\n\t{\n\t\ton_or_create_state_open_0 = { UpdateStashDoodadAnimation(); }\n\t\ton_or_create_state_open_1 = { UpdateStashDoodadAnimation(); }\n\t}\n}\n");
        assert_eq!(stash.shown(&|_| false), Shown::Yes(Seen::default()));
        let checkpoint = rules("StateMachine\n{\n\tdefine_shared_checkpoint_state = \"checkpoint_state = 0\"\n}\nclient\n{\n\tStateMachine\n\t{\n\t\tcreate_state_checkpoint_state_1 = { DisableRendering(); }\n\t}\n}\n");
        assert_eq!(checkpoint.shown(&|_| false), Shown::Yes(Seen::default()));
        let node = rules("Transitionable\n{\n}\nclient\n{\n\tTransitionable\n\t{\n\t\tcreate_untransitioned = { SetLightState( off, 1.0 ); }\n\t}\n}\n");
        assert_eq!(node.shown(&|_| false), Shown::Yes(Seen { light_state: Some("off".to_string()), ..Seen::default() }));
        let chair = rules("client\n{\n\tStateMachine\n\t{\n\t\tdefine_state = \"seated\"\n\t\ton_or_create_state_seated_0 = { If( VariableExists( this.offset ), (){}, { this.offset = 0.0; } ); }\n\t\ton_or_create_state_seated_1 = { IfExists( owner, { DisableRendering(); } ); }\n\t}\n}\n");
        assert_eq!(chair.shown(&|_| false), Shown::Yes(Seen::default()), "a test whose branches agree does not matter");
        let seated = rules("client\n{\n\tStateMachine\n\t{\n\t\tdefine_state = \"seated = 1\"\n\t\ton_or_create_state_seated_1 = { IfExists( owner, { DisableRendering(); } ); }\n\t}\n}\n");
        assert!(matches!(seated.shown(&|_| false), Shown::Unsure(_)));
    }
}

#[cfg(test)]
mod real_data {
    use super::*;

    /// `cargo test --release story_rules_real_data -- --ignored --nocapture`: every object type's rules read and judged for a player with no flags, with what leaves the rest unsure.
    #[test]
    #[ignore]
    fn story_rules_real_data() {
        let (reader, index) = crate::parsers::real_source();
        let bundles = crate::bundles::extract::FileByFile::new(&index, Some(&reader), None);
        let mut paths: Vec<String> = index.files.values().map(|f| f.path.clone()).filter(|p| p.to_ascii_lowercase().ends_with(".ot")).collect();
        paths.sort();
        let mut tally: std::collections::BTreeMap<String, usize> = Default::default();
        let (mut ruled, mut yes, mut no, mut posed, mut resting) = (0, 0, 0, 0, 0);
        for path in &paths {
            let mut loader = |p: &str| bundles.read(p);
            let chain = crate::ui::animated_object_viewer::chain(path, &mut loader);
            let rules = Rules::of(&chain);
            if rules.flags().next().is_none() && rules.created.is_empty() && !rules.transitionable {
                continue;
            }
            ruled += 1;
            match rules.shown(&|_| false) {
                Shown::Yes(seen) => {
                    yes += 1;
                    posed += usize::from(seen.pose.is_some());
                    resting += usize::from(seen.unposed);
                }
                Shown::No => no += 1,
                Shown::Unsure(why) => *tally.entry(why.split(" (").next().unwrap_or(&why).to_string()).or_default() += 1,
            }
        }
        let mut tally: Vec<_> = tally.into_iter().collect();
        tally.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        println!("{} object types, {ruled} with rules: {yes} drawn ({posed} in a clip their scripts play, {resting} left in their resting clip), {no} hidden, {} unsure", paths.len(), ruled - yes - no);
        for (why, n) in tally.iter().take(60) {
            println!("{n:6} {why}");
        }
    }

    /// `LEVEL_GEN_LAYOUT=<layout.json> cargo test --release story_of_a_layout_real_data -- --ignored --nocapture`: each object type a laid-out area places, judged with no flags and then with each of its flags added in turn.
    #[test]
    #[ignore]
    fn story_of_a_layout_real_data() {
        let layout: crate::level_gen::client::Layout = serde_json::from_slice(&std::fs::read(std::env::var("LEVEL_GEN_LAYOUT").expect("LEVEL_GEN_LAYOUT names a layout")).unwrap()).unwrap();
        let (reader, index) = crate::parsers::real_source();
        let bundles = crate::bundles::extract::FileByFile::new(&index, Some(&reader), None);
        let mut kinds: Vec<&str> = layout.objects.iter().map(|o| o.kind.as_str()).collect();
        kinds.sort();
        kinds.dedup();
        let rules: Vec<(&str, Rules)> = kinds
            .iter()
            .map(|k| {
                let mut loader = |p: &str| bundles.read(p);
                (*k, Rules::of(&crate::ui::animated_object_viewer::chain(&format!("{k}.ot"), &mut loader)))
            })
            .collect();
        let mut flags: Vec<String> = Vec::new();
        for (_, r) in &rules {
            for f in r.flags() {
                if !flags.iter().any(|g| g == f) {
                    flags.push(f.to_string());
                }
            }
        }
        let schema: crate::dat::schema::Schema = serde_json::from_str(&std::fs::read_to_string(crate::settings::AppSettings::get_app_data_dir().join("schema.min.json")).expect("a cached schema")).unwrap();
        let one = |p: &str| bundles.read(p);
        let order = crate::ui::levels_page::quest_order(&one, &schema, true);
        flags.sort_by_key(|f| order.iter().position(|o| o == f).unwrap_or(usize::MAX));
        println!("flags in turn: {}", flags.join(", "));
        for (kind, r) in &rules {
            let marks: String = (0..=flags.len())
                .map(|n| match r.shown(&|f| flags[..n].iter().any(|g| g == f)) {
                    Shown::Yes(_) => 'o',
                    Shown::No => '.',
                    Shown::Unsure(_) => '?',
                })
                .collect();
            let why = match r.shown(&|_| false) {
                Shown::Unsure(why) => why,
                Shown::Yes(Seen { pose: Some(pose), .. }) => format!("stands in {pose:?}"),
                Shown::Yes(Seen { unposed: true, .. }) => "left in its resting clip".to_string(),
                _ => String::new(),
            };
            if marks.chars().any(|c| c != 'o') || !why.is_empty() {
                println!("{marks}  {}  {why}", kind.rsplit('/').next().unwrap_or(kind));
            }
        }
    }
}

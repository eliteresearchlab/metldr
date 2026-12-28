//! A demonstration is data for a local run the reader started or scheduled. It grants no other authority.
use serde::{Deserialize, Serialize};

pub const KEY: &str = "metldr.tasks";
pub const MAX_TASKS: usize = 100;
pub const MAX_STEPS: usize = 200;
// A leading '=' matches one word. Other entries also match within a compact field name.
pub const PRIVATE_FIELDS: &str = include_str!("private-fields.txt");

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Control {
    pub role: String,
    pub label: String,
    pub hint: String,
    pub private: bool,
    pub submit: bool,
    pub get: bool,
    pub control: String,
    pub destination: String,
    #[serde(default, deserialize_with = "fingerprint", skip_serializing_if = "String::is_empty")]
    pub fingerprint: String,
    pub navigates: bool,
    pub english: bool,
    #[serde(skip_serializing)]
    pub repeat: bool,
    #[serde(default, deserialize_with = "option_action")]
    pub option: String,
}

// The recorder and scanner send the same tuple synchronously, even as a click navigates.
// Only its digest survives in a task, a correction or a schedule.
fn fingerprint<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    use sha2::{Digest, Sha256};
    let value = String::deserialize(d)?;
    if value.starts_with('[') {
        Ok(format!("{:x}", Sha256::digest(value.as_bytes())))
    } else if value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(value)
    } else {
        Ok(String::new())
    }
}

fn consequence(name: &str) -> Option<&'static str> {
    const WORDS: &str = "send buy purchase delete remove post publish submit pay order checkout confirm
        transfer subscribe unsubscribe donate book bid accept cancel deactivate reply share withdraw
        merge approve erase sign enviar senden löschen trash archive logout block";
    let lower = name.to_lowercase();
    ["check out", "log out"]
        .into_iter()
        .find(|phrase| lower.contains(phrase))
        .or_else(|| {
            lower
                .split(|c: char| !c.is_alphabetic())
                .find_map(|word| WORDS.split_ascii_whitespace().find(|&w| w == word))
        })
}

// An option can have an opaque internal value. Keep only a recognised action word from it.
fn option_action<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(consequence(&String::deserialize(d)?).unwrap_or_default().into())
}

impl Control {
    fn sensitive(&self) -> bool {
        if self.private || matches!(self.role.as_str(), "password" | "file" | "hidden") {
            return true;
        }
        if matches!(self.role.as_str(), "button" | "link" | "a" | "submit") {
            return false;
        }
        [&self.hint, &self.label].into_iter().any(|name| {
            let name = name.to_ascii_lowercase();
            let compact: String = name.chars().filter(char::is_ascii_alphanumeric).collect();
            PRIVATE_FIELDS
                .split_ascii_whitespace()
                .any(|part| match part.strip_prefix('=') {
                    Some(word) => name.split(|c: char| !c.is_ascii_alphanumeric()).any(|s| s == word),
                    None => compact.contains(part),
                })
        })
    }

    fn link(&self) -> bool {
        matches!(self.role.as_str(), "a" | "link") && self.navigates && self.english && !self.destination.is_empty()
    }

    fn consequential(&self) -> bool {
        !self.option.is_empty() || consequence(&self.label).is_some() || consequence(&self.control).is_some()
    }

    fn search(&self) -> bool {
        self.get
            && self.submit
            && !self.consequential()
            && matches!(self.control.to_ascii_lowercase().as_str(), "search" | "find")
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Action {
    Click,
    Type,
    Choose,
    Tick,
    Enter,
    Manual,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Step {
    pub origin: String,
    pub action: Action,
    pub target: Control,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub ask: bool,
    #[serde(default)]
    pub skip: bool,
}

impl Step {
    pub fn manual(&self) -> bool {
        self.target.sensitive() || self.action == Action::Manual
    }

    /// Before a run, the recorded control answers. During replay, check the live control too.
    pub fn asks(&self, control: &Control) -> bool {
        self.ask_for(control, self.skip)
    }

    /// A schedule always needs its own permission, even for steps skipped in a watched run.
    pub fn needs_consent(&self, control: &Control) -> bool {
        self.ask_for(control, false)
    }

    fn ask_for(&self, control: &Control, skip: bool) -> bool {
        if control.repeat || self.action == Action::Choose && consequence(&self.value).is_some() {
            return true;
        }
        let recorded = &self.target;
        let effect = (self.action == Action::Click && (!control.link() || !recorded.link()))
            || (self.action == Action::Choose && (!control.english || !recorded.english))
            || self.action == Action::Enter
            || [control, recorded].into_iter().any(|c| c.submit || c.consequential());
        effect && !(skip && self.can_skip(recorded) && self.can_skip(control))
    }

    pub fn clean(&mut self) {
        if self.manual() {
            self.action = Action::Manual;
            self.ask = false;
        }
        if self.ask || !matches!(self.action, Action::Type | Action::Choose | Action::Tick) {
            self.value.clear();
        }
        self.skip &= self.can_skip(&self.target);
    }

    pub fn can_skip(&self, control: &Control) -> bool {
        if control.submit {
            return self.search() && control.search() && control.destination == self.origin;
        }
        if self.action == Action::Choose {
            return !self.target.english && !control.consequential() && consequence(&self.value).is_none();
        }
        self.action == Action::Click && !self.target.submit && !control.link() && !control.consequential()
    }

    pub fn search(&self) -> bool {
        matches!(self.action, Action::Click | Action::Enter) && self.target.search()
    }

    /// What the reader is asked to allow when this step asks.
    pub fn effect(&self, control: &Control) -> String {
        match self.action {
            Action::Choose if !control.option.is_empty() => format!("{} ({})", self.words(), control.option),
            Action::Choose => self.words(),
            _ if control.control.is_empty() => control.label.clone(),
            _ => control.control.clone(),
        }
    }

    pub fn words(&self) -> String {
        let label = &self.target.label;
        match self.action {
            Action::Click => format!("Click {label}"),
            Action::Type if self.ask => format!("Type your answer in {label}"),
            Action::Type => format!("Type '{}' in {label}", self.value),
            Action::Choose => format!("Choose {} in {label}", self.value),
            Action::Tick if self.value == "false" => format!("Untick {label}"),
            Action::Tick => format!("Tick {label}"),
            Action::Enter => format!("Press Enter in {label}"),
            Action::Manual => format!("You fill in {label}"),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Task {
    pub name: String,
    pub version: u32,
    pub url: String,
    /// Earlier recordings did not say whether the query or fragment was removed.
    #[serde(default = "unknown_address")]
    pub shortened: bool,
    pub sites: Vec<String>,
    pub steps: Vec<Step>,
}

fn unknown_address() -> bool {
    true
}

impl Task {
    pub fn record(&mut self, mut step: Step) -> Result<(), &'static str> {
        step.clean();
        if let Some(last) = self.steps.last_mut()
            && matches!(step.action, Action::Type | Action::Manual)
            && last.action == step.action
            && last.origin == step.origin
            && last.target == step.target
        {
            *last = step;
        } else if self.steps.len() + 1 >= MAX_STEPS {
            return Err("Recording stopped at 200 steps.");
        } else {
            self.steps.push(step);
        }
        Ok(())
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub struct Saved {
    pub current: Task,
    pub last_run: Option<u32>,
}

impl Saved {
    pub fn save(&mut self, mut edit: Task) {
        for step in &mut edit.steps {
            step.clean();
        }
        edit.version = self.current.version + 1;
        self.current = edit;
    }
}

/// A field saved by an earlier version may now be recognised as private.
pub fn recheck(tasks: &mut [Saved]) {
    tasks.iter_mut().flat_map(|s| &mut s.current.steps).for_each(Step::clean);
}

#[derive(Debug, PartialEq)]
pub enum Decision {
    Perform(usize),
    Ask(Control),
    Manual,
    Correct(&'static str),
    Stop(&'static str),
    Done,
}

#[derive(Default)]
pub struct Run {
    pub task: Task,
    pub done: usize,
    pub corrected: bool,
}

impl Run {
    // The opening address is the first step. A correction is demonstrated on the page,
    // so advancing past it must never repeat the reader's action.
    pub fn next(&self) -> Option<&Step> {
        self.task.steps.get(self.done.checked_sub(1)?)
    }

    pub fn look(&self) -> Option<serde_json::Value> {
        let step = self.next()?;
        let mut scan = serde_json::json!({"action":step.action,"label":step.target.label,"role":step.target.role});
        if step.action == Action::Choose {
            scan["choice"] = step.value.clone().into();
        }
        Some(scan)
    }

    pub fn decide(&self, site: &str, candidates: &[Control], approved: Option<&Control>) -> Decision {
        use Decision::*;
        if !self.task.sites.iter().any(|s| s == site) {
            return Stop("The tab left the recorded sites.");
        }
        let Some(step) = self.next() else { return Done };
        if step.origin != site {
            return Stop("This step belongs to another site.");
        }
        let mut best = None;
        let mut tied = false;
        for (i, c) in candidates.iter().enumerate() {
            if c.role != step.target.role || c.label != step.target.label || c.label.is_empty() {
                continue;
            }
            let exact = !c.hint.is_empty() && c.hint == step.target.hint;
            if !exact && !c.hint.is_empty() && !step.target.hint.is_empty() {
                continue;
            }
            match best {
                Some((_, true)) if !exact => continue,
                Some((_, previous)) if previous == exact => tied = true,
                _ => {
                    best = Some((i, exact));
                    tied = false;
                }
            }
        }
        let Some((index, _)) = best else {
            return Correct("No matching control.");
        };
        if tied {
            return Correct("More than one control matches.");
        }
        let c = &candidates[index];
        if step.manual() || c.sensitive() {
            return Manual;
        }
        if !c.destination.is_empty() && !self.task.sites.contains(&c.destination) {
            return Stop("This control leads outside the recorded sites.");
        }
        if step.asks(c) && approved != Some(c) {
            return Ask(c.clone());
        }
        Perform(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run() -> Run {
        let origin = "https://shop.test".to_owned();
        let target = Control {
            label: "Send order".into(),
            role: "button".into(),
            ..Control::default()
        };
        let step = Step {
            origin: origin.clone(),
            target,
            action: Action::Click,
            value: String::new(),
            ask: false,
            skip: false,
        };
        Run {
            task: Task {
                steps: vec![step],
                sites: vec![origin],
                ..Task::default()
            },
            done: 1,
            corrected: false,
        }
    }

    #[test]
    fn edits_drop_old_values_and_keep_only_the_version_number() {
        let mut task = run().task;
        let mut saved = Saved::default();
        let step = &mut task.steps[0];
        step.action = Action::Type;
        step.target.role = "text".into();
        step.value = "old answer".into();
        saved.save(task.clone());
        task.steps[0].ask = true;
        saved.save(task.clone());
        assert_eq!(saved.current.version, 2);
        assert!(!serde_json::to_string(&saved).unwrap().contains("old answer"));
        let step = &mut task.steps[0];
        step.ask = false;
        for label in [
            "Passwort",
            "Kennwort",
            "Mot de passe",
            "Kartennummer",
            "IBAN",
            "SSN",
            "API key",
            "Authentication code",
            "otc",
            "Digit 2",
            "expiry",
            "number",
        ] {
            step.target.label = label.into();
            assert!(step.target.sensitive(), "{label}");
        }
        saved.save(task);
        assert_eq!(saved.current.steps[0].action, Action::Manual);
        assert!(saved.current.steps[0].value.is_empty());
    }

    #[test]
    fn ordinary_clicks_need_consent_and_a_different_hint_never_matches() {
        let mut r = run();
        let site = "https://shop.test";
        let mut c = r.next().unwrap().target.clone();
        c.label = "Next".into();
        c.hint = "next".into();
        r.task.steps[0].target = c.clone();
        let one = std::slice::from_ref(&c);
        assert_eq!(r.decide(site, one, None), Decision::Ask(c.clone()));
        r.task.steps[0].skip = true;
        assert_eq!(r.decide(site, one, None), Decision::Perform(0));
        r.task.steps[0].target.hint = "other".into();
        assert!(matches!(r.decide(site, one, None), Decision::Correct(_)));
        c.role = "a".into();
        c.destination = site.into();
        c.navigates = true;
        c.english = true;
        r.task.steps[0].target = c.clone();
        r.task.steps[0].skip = false;
        assert_eq!(r.decide(site, std::slice::from_ref(&c), None), Decision::Perform(0));
        for label in [
            "Unsubscribe",
            "Donate",
            "Book now",
            "Check out",
            "Enviar",
            "Konto löschen",
            "Trash",
            "Log out",
        ] {
            c.label = label.into();
            r.task.steps[0].target = c.clone();
            assert!(matches!(
                r.decide(site, std::slice::from_ref(&c), None),
                Decision::Ask(_)
            ));
            let button = Control {
                role: "button".into(),
                ..c.clone()
            };
            assert!(!r.task.steps[0].can_skip(&button));
        }
    }

    #[test]
    fn repeated_clicks_script_links_and_action_choices_need_approval() {
        let mut step = run().task.steps.remove(0);
        let mut c = Control {
            role: "a".into(),
            label: "Next".into(),
            destination: step.origin.clone(),
            english: true,
            ..Default::default()
        };
        step.target = c.clone();
        assert!(step.asks(&c));
        c.navigates = true;
        c.english = false;
        step.target = c.clone();
        assert!(step.asks(&c));
        step.skip = true;
        assert!(!step.asks(&c));
        c.repeat = true;
        assert!(step.asks(&c));
        step.action = Action::Choose;
        step.skip = false;
        step.target = serde_json::from_str(r#"{"option":"delete_12345"}"#).unwrap();
        step.target.english = true;
        assert_eq!(step.target.option, "delete");
        assert!(step.asks(&step.target));
        step.target.option.clear();
        assert!(!step.asks(&step.target));
        step.target.english = false;
        step.value = "Supprimer".into();
        assert!(step.asks(&step.target));
        step.skip = true;
        assert!(!step.asks(&step.target));
        step.value = "Archive".into();
        assert!(step.asks(&step.target));
    }

    #[test]
    fn approvals_never_resolve_ambiguity_or_follow_a_changed_origin() {
        let r = run();
        let c = r.next().unwrap().target.clone();
        let site = &r.task.sites[0];
        let one = std::slice::from_ref(&c);
        assert_eq!(r.decide(site, one, None), Decision::Ask(c.clone()));
        assert_eq!(r.decide(site, one, Some(&c)), Decision::Perform(0));
        assert!(matches!(
            r.decide(site, &[c.clone(), c.clone()], Some(&c)),
            Decision::Correct(_)
        ));
        assert!(matches!(
            r.decide("https://other.test", one, Some(&c)),
            Decision::Stop(_)
        ));
    }
}

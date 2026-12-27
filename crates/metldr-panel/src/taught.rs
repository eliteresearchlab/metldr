//! A demonstration is data for one local, reader-started run. It grants no other authority.
use serde::{Deserialize, Serialize};

pub const MAX_TASKS: usize = 100;
pub const MAX_STEPS: usize = 200;
const MAX_VERSIONS: usize = 5;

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
}

impl Control {
    fn sensitive(&self) -> bool {
        if self.private || matches!(self.role.as_str(), "password" | "file" | "hidden") {
            return true;
        }
        if matches!(self.role.as_str(), "button" | "link" | "a" | "submit") {
            return false;
        }
        let name = format!("{} {}", self.hint, self.label).to_ascii_lowercase();
        [
            "password",
            "passwd",
            "passcode",
            "one-time",
            "one time",
            "otp",
            "verification code",
            "security code",
            "card",
            "cc-",
            "cc_",
            "ccnum",
            "cvv",
            "cvc",
        ]
        .iter()
        .any(|part| name.contains(part))
    }

    fn consequential(&self) -> bool {
        [&self.label, &self.control].into_iter().any(|name| {
            name.split(|c: char| !c.is_alphabetic()).any(|word| {
                matches!(
                    word.to_ascii_lowercase().as_str(),
                    "send"
                        | "buy"
                        | "purchase"
                        | "delete"
                        | "remove"
                        | "post"
                        | "publish"
                        | "submit"
                        | "pay"
                        | "order"
                        | "checkout"
                        | "confirm"
                        | "transfer"
                        | "subscribe"
                )
            })
        })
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
    pub fn clean(&mut self) {
        if self.target.sensitive() || self.action == Action::Manual {
            self.action = Action::Manual;
            self.ask = false;
        }
        if self.ask || !matches!(self.action, Action::Type | Action::Choose | Action::Tick) {
            self.value.clear();
        }
        self.skip &= self.search();
    }

    pub fn search(&self) -> bool {
        matches!(self.action, Action::Click | Action::Enter) && self.target.search()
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

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Task {
    pub name: String,
    pub version: u32,
    pub url: String,
    pub sites: Vec<String>,
    pub steps: Vec<Step>,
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
    pub earlier: Vec<Task>,
    pub last_run: Option<u32>,
}

impl Saved {
    pub fn save(&mut self, mut edit: Task) {
        for step in &mut edit.steps {
            step.clean();
        }
        edit.version = self.current.version + 1;
        let old = std::mem::replace(&mut self.current, edit);
        if old.version != 0 {
            self.earlier.truncate(MAX_VERSIONS - 2);
            self.earlier.insert(0, old);
        }
    }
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
        if step.action == Action::Manual || c.sensitive() {
            return Manual;
        }
        if !c.destination.is_empty() && !self.task.sites.contains(&c.destination) {
            return Stop("This control leads outside the recorded sites.");
        }
        let effect = step.action == Action::Enter
            || c.submit
            || c.consequential()
            || step.target.submit
            || step.target.consequential();
        if effect && !(step.skip && step.search() && c.search() && c.destination == site) && approved != Some(c) {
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
    fn private_fields_and_questions_keep_no_answer_in_any_version() {
        let mut task = run().task;
        let mut saved = Saved::default();
        for n in 1..=6 {
            let step = &mut task.steps[0];
            step.action = Action::Type;
            step.target.private = n % 2 == 0;
            step.ask = !step.target.private;
            step.value = "never save this".into();
            saved.save(task.clone());
        }
        assert_eq!(saved.current.version, 6);
        assert_eq!(saved.earlier.len(), 4);
        assert_eq!(saved.earlier[0].version, 5);
        assert_eq!(saved.current.steps[0].action, Action::Manual);
        assert!(!serde_json::to_string(&saved).unwrap().contains("never save this"));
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

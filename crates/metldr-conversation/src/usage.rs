use serde::{Deserialize, Serialize};

/// Token counts that one model response reported. `input` is the whole prompt with cache reads
/// and writes included, and `output` includes reasoning. A count the provider did not report stays `None`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached: Option<u64>,
    /// Prompt tokens written to the provider cache, billed above the input rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<u64>,
}

impl Usage {
    /// Ignore inconsistent details before combining requests. A large second
    /// prompt could otherwise mask a cache count larger than the first prompt.
    pub fn checked_details(mut self) -> Self {
        if let Some(input) = self.input {
            self.cached = self.cached.filter(|&n| n <= input);
            let remaining = input - self.cached.unwrap_or(0);
            self.written = self.written.filter(|&n| n <= remaining);
        }
        if let Some(output) = self.output {
            self.reasoning = self.reasoning.filter(|&n| n <= output);
        }
        self
    }

    /// A missing input or output count makes that total unknown. Keep reported
    /// details such as cache reads even when another response omits them.
    pub fn add(self, other: Self) -> Self {
        let total = |a: Option<u64>, b: Option<u64>| Some(a?.saturating_add(b?));
        let detail = |a, b| total(a, b).or(a).or(b);
        Self {
            input: total(self.input, other.input),
            cached: detail(self.cached, other.cached),
            written: detail(self.written, other.written),
            output: total(self.output, other.output),
            reasoning: detail(self.reasoning, other.reasoning),
        }
    }
}

/// Steps beyond this bound are folded into the last one, so a saved ledger stays small.
pub const MAX_LEDGER_STEPS: usize = 16;

/// Per-run usage ledger (phase R1): tokens and timings of each model step, saved with the run.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Ledger {
    pub steps: Vec<Step>,
    /// Wall time of the run in milliseconds, model and tools together.
    pub ms: u32,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    #[serde(default)]
    pub usage: Usage,
    /// Time from the request to the first streamed text, when the step streamed text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_ms: Option<u32>,
    /// Time from the request to the completed response.
    pub ms: u32,
    /// Whether the step ended in a tool call.
    pub call: bool,
}

impl Ledger {
    pub fn valid(&self) -> bool {
        !self.steps.is_empty() && self.steps.len() <= MAX_LEDGER_STEPS
    }

    /// Cache reads, writes and reasoning can be reported independently.
    /// A full ledger may have folded later responses into its final step.
    pub fn partial_details(&self) -> [bool; 3] {
        let mut partial = [self.steps.len() >= MAX_LEDGER_STEPS; 3];
        for step in &self.steps {
            let u = step.usage.checked_details();
            partial[0] |= u.cached.is_none();
            partial[1] |= u.written.is_none();
            partial[2] |= u.reasoning.is_none();
        }
        partial
    }

    pub fn total(&self) -> Usage {
        self.steps
            .iter()
            .map(|step| step.usage.checked_details())
            .reduce(Usage::add)
            .unwrap_or_default()
    }
}

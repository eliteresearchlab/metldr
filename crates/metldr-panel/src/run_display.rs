use crate::model::RunRoute;

pub(crate) fn route(route: &RunRoute) -> String {
    match route {
        RunRoute::LegacyUnspecified => "legacy route unspecified".to_string(),
        RunRoute::Fixture => "fixture".to_string(),
        RunRoute::Messages { model } => format!("Owned model fixture, model {model}"),
        RunRoute::HttpsMessages { model, .. } => format!("Configured HTTPS model, model {model}"),
        RunRoute::HttpsChatCompletions { endpoint, model, .. } => format!("Chat Completions, model {model}, HTTPS endpoint {endpoint}"),
        RunRoute::HttpsResponses { endpoint, model, .. } => format!("OpenAI Responses, model {model}, HTTPS endpoint {endpoint}"),
        RunRoute::HttpsGoogleInteractions { endpoint, model, .. } => format!("Google Interactions, model {model}, HTTPS endpoint {endpoint}"),
        RunRoute::Text { protocol, endpoint, model, .. } => format!(
            "{} page questions, model {model}, HTTPS endpoint {endpoint}. Sends the saved page and completed answers from this page and provider selection.",
            protocol.label()
        ),
        RunRoute::Harness { harness, provider, model, .. } if harness == "pi" => match (provider, model) {
            (Some(provider), Some(model)) => format!("Pi configured provider {provider}, model {model}. Pi manages its endpoint, account, tools and permissions."),
            _ => "Pi native session. Pi manages its provider, endpoint, account, tools and permissions.".to_string(),
        },
        RunRoute::Harness { harness, provider, model, .. } if harness == "codex" => match (provider, model) {
            (Some(provider), Some(model)) => format!("Codex configured provider {provider}, model {model}. Codex manages its endpoint, account, tools and permissions."),
            _ => "Codex native session. Codex manages its provider, endpoint, account, tools and permissions.".to_string(),
        },
        RunRoute::Harness { harness, .. } if harness == "claude" => {
            "Claude Code native session. Claude Code manages its model, account, tools and permissions.".to_string()
        }
        RunRoute::Harness { harness, model, mode, .. } if harness == "opencode" => format!(
            "OpenCode native session{}{}.",
            model.as_ref().map(|value| format!(" using model {value}")).unwrap_or_default(),
            mode.as_ref().map(|value| format!(" in {value} mode")).unwrap_or_default(),
        ),
        RunRoute::Harness { .. } => "Native agent session.".to_string(),
        RunRoute::App { label, .. } => format!("{label}, on a tab you lent it. It manages its model, account and history."),
    }
}

/// Compact count: 950, 1.25K, 12.5K, 125K, 1.25M.
pub(crate) fn tokens(value: u64) -> String {
    let scaled = [(1e12, 'T'), (1e9, 'B'), (1e6, 'M'), (1e3, 'K')]
        .into_iter()
        .find(|(unit, _)| value as f64 >= *unit);
    let Some((unit, suffix)) = scaled else {
        return value.to_string();
    };
    let value = value as f64 / unit;
    let digits = if value >= 100.0 {
        0
    } else if value >= 10.0 {
        1
    } else {
        2
    };
    let text = format!("{value:.digits$}");
    let text = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        &text
    };
    format!("{text}{suffix}")
}

/// 850 ms, 4.2 s, 3 min 12 s, 1 h 05 min.
pub(crate) fn duration(ms: u32) -> String {
    let seconds = ms / 1000;
    match ms {
        0..1_000 => format!("{ms} ms"),
        1_000..60_000 => format!("{:.1} s", f64::from(ms) / 1000.0),
        60_000..3_600_000 => format!("{} min {} s", seconds / 60, seconds % 60),
        _ => format!("{} h {:02} min", seconds / 3600, seconds / 60 % 60),
    }
}

/// USD in cents: $0.04, and <$0.01 for a smaller nonzero cost.
pub(crate) fn usd(value: f64) -> String {
    if value > 0.0 && value < 0.005 {
        "<$0.01".into()
    } else {
        format!("${value:.2}")
    }
}

/// Installed agents manage their own billing, even when their model name is familiar.
pub(crate) fn api_remote(route: &RunRoute) -> Option<bool> {
    let endpoint = match route {
        RunRoute::HttpsMessages { endpoint, .. }
        | RunRoute::HttpsChatCompletions { endpoint, .. }
        | RunRoute::HttpsResponses { endpoint, .. }
        | RunRoute::HttpsGoogleInteractions { endpoint, .. }
        | RunRoute::Text { endpoint, .. } => endpoint,
        _ => return None,
    };
    Some(!metldr_core::gateway::loopback_base(endpoint))
}

fn cost(route: &RunRoute, usage: metldr_conversation::Usage) -> Option<String> {
    if !api_remote(route)? {
        return Some("local".into());
    }
    Some(match metldr_conversation::price(route.model()) {
        Some(price) => usd(usage.cost(price)?),
        None => "Unpriced".into(),
    })
}

/// How long a run took and what it cost: what its closed details say.
pub(crate) fn summary(ledger: &metldr_conversation::Ledger, route: &RunRoute) -> String {
    let took = duration(ledger.ms);
    match cost(route, ledger.total()) {
        Some(cost) if cost.starts_with(['$', '<']) => format!("{took} · {cost}"),
        _ => took,
    }
}

/// Tokens, timings and cost of a run, each under its name; unknown counts are left out.
pub(crate) fn ledger(ledger: &metldr_conversation::Ledger, route: &RunRoute) -> Vec<(&'static str, String)> {
    let total = ledger.total();
    let read = total.input.map(|input| match total.cached.filter(|_| input > 0) {
        Some(cached) => {
            let share = cached as f64 * 100.0 / input as f64;
            format!("{} in, {} cached ({share:.1}%)", tokens(input), tokens(cached))
        }
        None => format!("{} in", tokens(input)),
    });
    let wrote = total.output.map(|output| format!("{} out", tokens(output)));
    let used = [read, wrote].into_iter().flatten().collect::<Vec<_>>().join(", ");
    let steps = ledger.steps.len();
    let steps = match ledger.steps.iter().filter(|step| step.call).count() {
        0 => steps.to_string(),
        1 => format!("{steps}, 1 with tools"),
        calls => format!("{steps}, {calls} with tools"),
    };
    let first = ledger.steps.first().and_then(|step| step.first_ms);
    [
        ("Tokens", Some(used).filter(|used| !used.is_empty())),
        ("Requests", Some(steps)),
        ("First word", first.map(duration)),
        ("Time", Some(duration(ledger.ms))),
        ("Cost", cost(route, total)),
    ]
    .into_iter()
    .filter_map(|(name, value)| Some((name, value?)))
    .collect()
}

#[cfg(test)]
mod ledger_checks {
    use metldr_conversation::{Ledger, Step, Usage};

    #[test]
    fn formats_counts_and_ledger() {
        let cases = [
            (950, "950"),
            (1_250, "1.25K"),
            (12_500, "12.5K"),
            (125_000, "125K"),
            (1_000_000, "1M"),
        ];
        for (value, text) in cases {
            assert_eq!(super::tokens(value), text);
        }
        let usage = |input, cached, output| Usage {
            input: Some(input),
            cached: Some(cached),
            written: None,
            output: Some(output),
            reasoning: None,
        };
        let mut ledger = Ledger {
            steps: vec![
                Step {
                    usage: usage(6_000, 0, 200),
                    first_ms: Some(850),
                    ms: 1_900,
                    call: true,
                },
                Step {
                    usage: usage(6_500, 6_000, 1_000),
                    first_ms: Some(400),
                    ms: 2_000,
                    call: false,
                },
            ],
            ms: 4_200,
        };
        let route = |endpoint: &str, model: &str| crate::model::RunRoute::HttpsResponses {
            endpoint: endpoint.into(),
            model: model.into(),
            revision: 1,
            fingerprint: String::new(),
        };
        let facts = |cost: &str| {
            [
                ("Tokens", "12.5K in, 6K cached (48.0%), 1.2K out"),
                ("Requests", "2, 1 with tools"),
                ("First word", "850 ms"),
                ("Time", "4.2 s"),
                ("Cost", cost),
            ]
            .map(|(name, value)| (name, value.to_owned()))
        };
        let gpt = route("https://api.openai.com/v1/responses", "gpt-5");
        assert_eq!(super::ledger(&ledger, &gpt), facts("$0.02"));
        assert_eq!(super::summary(&ledger, &gpt), "4.2 s · $0.02");
        let local = route("http://127.0.0.1:11434/v1/responses", "llama3");
        assert_eq!(super::ledger(&ledger, &local), facts("local"));
        assert_eq!(super::summary(&ledger, &local), "4.2 s");
        let unknown = route("https://example.com/v1/responses", "house-model");
        assert_eq!(super::ledger(&ledger, &unknown), facts("Unpriced"));
        assert_eq!(super::usd(0.004), "<$0.01");
        assert_eq!(super::duration(192_000), "3 min 12 s");
        assert_eq!(super::duration(3_900_000), "1 h 05 min");

        // Each direction needs a count from every response, including explicit zeroes.
        ledger.steps[0].usage.output = None;
        assert_eq!(super::summary(&ledger, &gpt), "4.2 s");
        assert_eq!(ledger.total().input, Some(12_500));
        ledger.steps[1].usage.input = None;
        let details = super::ledger(&ledger, &gpt);
        assert!(!details.iter().any(|(key, _)| matches!(*key, "Tokens" | "Cost")));
    }
}

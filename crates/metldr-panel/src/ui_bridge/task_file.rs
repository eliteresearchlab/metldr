//! One finished task as a Markdown file: the question, the page, the steps and answer in order,
//! then how the run went. It is read from the saved record, so it holds what the chat shows.
use metldr_conversation::EntryRef;

use super::*;
use crate::{
    ag_ui::{run_details::RunDetailsReference, tools},
    display::plain,
    flow::ArtifactContent,
    model::RunView,
    run_display,
};

/// The file's name and text.
pub(super) async fn read(core: &Core, reference: &RunDetailsReference) -> Result<(String, String), FlowError> {
    let run = core.referenced_run(&reference.run_id, &reference.origin).await?;
    let mut shown = Vec::new();
    for entry in run.output.entries() {
        if let EntryRef::Artifact { id, .. } = entry {
            shown.push(core.artifact(&run.id, id).await?);
        }
    }
    let view = core.page.view.borrow();
    let page = view.source.as_ref().filter(|source| source.id == run.source);
    let page = page.map(|source| (source.title.as_str(), source.url.as_str()));
    let name = metldr_conversation::file_name(title(&run), "metldr-task", "md");
    Ok((name, markdown(&run, page, &shown)))
}

fn title(run: &RunView) -> &str {
    let first = run.question.as_deref().and_then(|question| question.trim().lines().next());
    first.filter(|line| !line.is_empty()).unwrap_or("Page summary")
}

fn markdown(run: &RunView, page: Option<(&str, &str)>, shown: &[ArtifactContent]) -> String {
    let title = title(run);
    let mut blocks = vec![format!("# {title}")];
    let question = run.question.as_deref().map(str::trim).filter(|question| *question != title && !question.is_empty());
    blocks.extend(question.map(str::to_owned));
    blocks.extend(page.map(|(title, url)| format!("Page: {title} <{url}>")));
    let mut shown = shown.iter();
    let mut steps = false;
    for entry in run.output.entries() {
        let step = matches!(entry, EntryRef::Tool { .. });
        let block = match entry {
            EntryRef::Message { text, .. } => text.trim().to_owned(),
            EntryRef::Tool { id } => match tools::retained(id, &run.activity) {
                Some(call) => {
                    let state = call.outcome.map_or_else(|| call.phase.to_string(), |outcome| outcome.to_string());
                    let did = call.title.map(|title| format!("{}, ", plain(&title.text).trim())).unwrap_or_default();
                    format!("- {did}{}: {state}", plain(call.name))
                }
                None => "- Step".to_owned(),
            },
            EntryRef::Artifact { .. } => match shown.next() {
                Some(ArtifactContent::Table { table }) => {
                    let rows = table.rows().iter().map(|row| line(row.iter().map(String::as_str)));
                    grid(table.title(), line(table.columns().iter().map(String::as_str)), table.columns().len(), rows)
                }
                Some(ArtifactContent::Chart { chart }) => {
                    let rows = chart.data().iter().map(|point| line([point.label.as_str(), &point.value.to_string()].into_iter()));
                    grid(chart.title(), line(["", "Value"].into_iter()), 2, rows)
                }
                _ => "An interactive answer, saved on its own from the chat.".to_owned(),
            },
        };
        match blocks.last_mut() {
            // Steps that follow each other are one list.
            Some(list) if step && steps => {
                list.push('\n');
                list.push_str(&block);
            }
            _ if block.is_empty() => continue,
            _ => blocks.push(block),
        }
        steps = step;
    }
    blocks.extend(run.error.as_deref().map(|error| format!("Error: {error}")));
    let mut details = vec![format!("- Result: {}", run.status), format!("- Model: {}", run_display::route(&run.route))];
    if let Some(ledger) = &run.ledger {
        details.extend(run_display::ledger(ledger, &run.route).into_iter().map(|(name, value)| format!("- {name}: {value}")));
    }
    blocks.push(format!("## Details\n\n{}", details.join("\n")));
    blocks.join("\n\n") + "\n"
}

fn line<'a>(cells: impl Iterator<Item = &'a str>) -> String {
    let cells = cells.map(|cell| cell.replace('|', "\\|").replace(['\r', '\n'], " "));
    format!("| {} |", cells.collect::<Vec<_>>().join(" | "))
}

fn grid(title: &str, head: String, columns: usize, rows: impl Iterator<Item = String>) -> String {
    let rule = format!("|{}", " --- |".repeat(columns));
    [format!("**{title}**\n"), head, rule].into_iter().chain(rows).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod checks {
    use super::*;

    #[test]
    fn a_task_reads_as_a_page_with_its_steps_in_one_list() {
        let run = crate::ag_ui::tools::checks::run();
        let text = markdown(&run, Some(("North | report", "https://example.test/n")), &[]);
        assert_eq!(
            text,
            "# Read the note\n\nPage: North | report <https://example.test/n>\n\nBefore\n\n\
             - read: succeeded\n- Step\n\nAfter\n\n- Step\n\n## Details\n\n- Result: running\n\
             - Model: OpenCode native session using model test/probe in build mode.\n"
        );
        assert_eq!(line(["a|b", "c\nd"].into_iter()), "| a\\|b | c d |");
    }
}

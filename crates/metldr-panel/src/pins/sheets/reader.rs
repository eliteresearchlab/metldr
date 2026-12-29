//! Decode in a disposable worker. Closing the pin panel releases both the file and its decoder.
use super::{MAX_INPUT, Range, delimited, workbook};
use js_sys::{Array, Function, Promise};
use std::{cell::RefCell, rc::{Rc, Weak}};
use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, Worker, WorkerOptions, WorkerType};

const FAILED: &str = "Could not read this spreadsheet. Check the file and try again.";
const LIMIT: &str = "Choose a file of 64 MiB or less.";

struct Job(Worker, Function);

impl Drop for Job {
    fn drop(&mut self) {
        self.0.terminate();
        let _ = self.1.call0(&JsValue::UNDEFINED);
    }
}

#[derive(Default)]
pub(crate) struct Reader(Rc<RefCell<Option<Job>>>);

#[derive(Clone)]
pub(crate) struct Request(Weak<RefCell<Option<Job>>>);

impl Reader {
    pub(crate) fn request(&self) -> Request {
        Request(Rc::downgrade(&self.0))
    }
}

impl Request {
    pub(crate) async fn run(&self, file: &Blob, format: &str, sheet: &str, range: &str, room: usize) -> Result<String, String> {
        let data = Array::of3(file, &format.into(), &sheet.into());
        data.push(&range.into());
        data.push(&room.into());
        self.dispatch(file, data).await?.as_string().ok_or_else(|| FAILED.into())
    }

    pub(crate) async fn copy(&self, file: &Blob, format: &str, sheet: &str, range: &str, values: &str, formulas: bool) -> Result<Blob, String> {
        let data = Array::of3(file, &format.into(), &sheet.into());
        data.push(&range.into());
        data.push(&0.into());
        data.push(&values.into());
        data.push(&formulas.into());
        self.dispatch(file, data).await?.dyn_into().map_err(|_| FAILED.into())
    }

    async fn dispatch(&self, file: &Blob, data: Array) -> Result<JsValue, String> {
        if file.size() > MAX_INPUT as f64 { return Err(LIMIT.into()); }
        let options = WorkerOptions::new();
        options.set_type(WorkerType::Module);
        let slot = self.0.upgrade().ok_or(FAILED)?;
        let worker = Worker::new_with_options("/inpage/read-sheet.js", &options).map_err(|_| FAILED)?;
        let done = Promise::new(&mut |resolve, reject| {
            worker.set_onmessage(Some(&resolve));
            worker.set_onmessageerror(Some(&reject));
            worker.set_onerror(Some(&reject));
            if let Err(error) = worker.post_message(&data) {
                let _ = reject.call1(&JsValue::UNDEFINED, &error);
            }
            slot.replace(Some(Job(worker.clone(), reject)));
        });
        drop(slot);
        let result = JsFuture::from(done).await;
        if let Some(slot) = self.0.upgrade() { slot.take(); }
        let event = result.map_err(|_| FAILED)?;
        let data = crate::get(&event, "data").map_err(|_| FAILED)?;
        if data.is_string() || data.is_instance_of::<Blob>() { return Ok(data); }
        let error = crate::string_property(&data, "error").unwrap_or_default();
        Err(if error.is_empty() { FAILED.into() } else { error })
    }
}

#[wasm_bindgen]
pub async fn read_sheet(file: Blob, format: String, sheet: String, address: String, room: usize, edits: Option<String>, formulas: Option<bool>) -> Result<JsValue, JsValue> {
    if file.size() > MAX_INPUT as f64 { return Err(LIMIT.into()); }
    let contents = super::super::files::bytes(&file).await?;
    if matches!(format.as_str(), "docx" | "odt") {
        return document(&contents, &format, &sheet, &address, edits);
    }
    let room = room.min(metldr_conversation::MAX_QUESTION_BYTES);
    if address.is_empty() {
        let labels = workbook::sheet_names(&contents, &format).map_err(friendly)?;
        return serde_json::to_string(&labels).map(JsValue::from).map_err(|_| FAILED.into());
    }
    let range = Range::parse(address.trim()).map_err(|_| "Enter a cell or range, such as B2 or B2:D5.")?;
    if matches!(format.as_str(), "xlsx" | "ods") {
        let Some(edits) = edits else {
            return workbook::select(&contents, &sheet, range, room).map(JsValue::from).map_err(friendly);
        };
        let values = replacements(&edits)?;
        let draft = workbook::copy::preview(&contents, &sheet, range, &values)
            .map_err(|_| "This workbook cannot be edited safely. Choose simple text or number cells in a workbook without formulas.")?;
        if draft.format() != format { return Err(friendly("wrong workbook format")); }
        let edited = draft.render_copy(&contents)
            .map_err(|_| "Could not verify the edited workbook. No file was written.")?;
        return blob(&edited);
    }
    let delimiter = match format.as_str() {
        "csv" => b',',
        "tsv" => b'\t',
        _ => return Err(FAILED.into()),
    };
    let text = std::str::from_utf8(&contents).map_err(|_| "Choose a UTF-8 file.")?;
    if let Some(edits) = edits {
        use delimited::edit::{Approval, preview};
        let limit = metldr_conversation::MAX_QUESTION_BYTES;
        let values = replacements(&edits)?;
        let plan = preview(text, delimiter, range, &values).map_err(friendly)?;
        if plan.changes().is_empty() { return Err("No changes to save.".into()); }
        let approval = if formulas == Some(true) { Approval::IncludingFormulaText } else { Approval::PlainOnly };
        let edited = plan.apply(text, approval).map_err(friendly)?;
        let actual = delimited::select(&edited, delimiter, range, limit).map_err(friendly)?;
        if actual != edits { return Err("Could not verify the edited cells.".into()); }
        return blob(edited.as_bytes());
    }
    let label = serde_json::to_string(&sheet).map_err(|_| FAILED)?;
    let prefix = format!("{{\"sheet\":{label},\"range\":[[{},{}],[{},{}]],\"rows\":",
        range.start.row, range.start.col, range.end.row, range.end.col);
    let budget = room.checked_sub(prefix.len() + 1).ok_or_else(|| friendly(super::OVER))?;
    let rows = delimited::select(text, delimiter, range, budget).map_err(friendly)?;
    Ok(format!("{prefix}{rows}}}").into())
}

fn document(bytes: &[u8], format: &str, paragraph: &str, run: &str, edits: Option<String>) -> Result<JsValue, JsValue> {
    use workbook::documents;
    const INVALID: &str = "Could not verify the selected text. Open the document again.";
    let paragraph = paragraph.parse::<usize>().map_err(|_| INVALID)?;
    let run = run.parse::<usize>().map_err(|_| INVALID)?;
    let Some(edits) = edits else {
        let list = if paragraph == 0 && run == 0 {
            documents::list(bytes, format)
        } else {
            documents::list_after(bytes, format, paragraph, run)
        }.map_err(|_| "Could not read this document safely. Try an unprotected file with ordinary text.")?;
        return serde_json::to_string(&list).map(JsValue::from).map_err(|_| INVALID.into());
    };
    let (before, after): (String, String) = serde_json::from_str(&edits).map_err(|_| INVALID)?;
    let selection = documents::read(bytes, format, paragraph, run).map_err(|_| INVALID)?;
    if selection.text() != before || before == after || after.len() > metldr_conversation::MAX_QUESTION_BYTES {
        return Err(INVALID.into());
    }
    let edited = selection.copy(bytes, &after).map_err(|_| "This text could not be replaced safely. Try a shorter line of plain text.")?;
    if edited.len() > MAX_INPUT { return Err(LIMIT.into()); }
    blob(&edited)
}

fn replacements(edits: &str) -> Result<Vec<Vec<String>>, JsValue> {
    if edits.len() > metldr_conversation::MAX_QUESTION_BYTES { return Err(friendly(super::OVER)); }
    serde_json::from_str(edits).map_err(|_| FAILED.into())
}

fn blob(bytes: &[u8]) -> Result<JsValue, JsValue> {
    let bytes = js_sys::Uint8Array::from(bytes);
    Blob::new_with_u8_array_sequence(&Array::of1(&bytes)).map(Into::into)
}

fn friendly(error: &str) -> JsValue {
    match error {
        super::OVER | "cell count exceeds budget" => "Choose a smaller range or make more room in the prompt.",
        "range is outside the file" => "Choose a range inside this file.",
        "uneven record" => "The rows have different numbers of columns.",
        "missing or ambiguous sheet name" => "Each sheet needs a distinct name.",
        "wrong workbook format" => "The workbook format does not match its file extension.",
        "workbook structure exceeds reader limits" => "This workbook is too complex to preview.",
        "workbook exceeds 256 MiB decompressed" => "Choose a workbook smaller than 256 MiB when unpacked.",
        _ => FAILED,
    }.into()
}

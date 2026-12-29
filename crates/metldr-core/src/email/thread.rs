//! Gmail's loaded messages and the page fallback used while InboxSDK starts.
//! Formatting a thread is local. Only a later summary or reply request uses a model.

use super::{Value, Write, json};
use crate::chunking::js_whitespace;

// Gmail's cutoffs count JavaScript string units, including two for supplementary characters.
fn long_enough(text: &str, units: usize) -> bool {
    text.len() >= units && text.encode_utf16().nth(units - 1).is_some()
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str().filter(|s| !s.is_empty())
}

// Keep the first occurrence in thread order, even when one recipient list has only addresses.
fn contacts<'a>(people: impl Iterator<Item = &'a Value>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    people
        .filter_map(|person| {
            let address = person.as_str().or_else(|| field(person, "emailAddress"))?;
            let name = field(person, "name");
            seen.insert((name, address)).then(|| match name {
                Some(name) => format!("{name} <{address}>"),
                None => address.to_owned(),
            })
        })
        .collect()
}

fn finish(content: String, metadata: Value) -> Option<Value> {
    if !long_enough(&content, 50) {
        return None;
    }
    let mut email = json!({});
    email["content"] = content.into();
    email["metadata"] = metadata;
    Some(email)
}

/// Only a URL naming the requested thread can authorize the pre-SDK page fallback.
/// Without a URL id InboxSDK can still identify a thread from its own view.
pub(crate) fn request(id: &str, route: Option<&str>) -> Option<Value> {
    if route.is_some_and(|current| !current.is_empty() && current != id) {
        return None;
    }
    Some(json!({"type": "GET_EMAIL_CONTENT", "emailId": id, "readPage": route == Some(id)}))
}

pub(crate) fn reply(read: &Value, request: &Value) -> Option<Value> {
    if read["thread"] != field(request, "emailId")? {
        None
    } else if read["bodies"].is_array() {
        if request["readPage"] != true { return None; }
        from_page(read)
    } else {
        from_inbox(read)
    }
}

/// Only replies over ten trimmed UTF-16 units reach the card. Keep the original text for insertion.
pub(crate) fn suggestions(mut replies: Vec<Value>) -> Value {
    replies.retain(|reply| field(reply, "body").is_some_and(|body| long_enough(body.trim_matches(js_whitespace), 11)));
    let mut answer = json!({"success": true});
    answer["suggestions"] = Value::Array(replies);
    answer
}

fn from_page(page: &Value) -> Option<Value> {
    let bodies = page["bodies"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .map(|text| text.trim_matches(js_whitespace))
        .filter(|text| long_enough(text, 21));
    let mut content = String::new();
    for (i, text) in bodies.enumerate() {
        if i > 0 {
            content.push_str("\n\n");
        }
        write!(content, "Message {}:\n{text}", i + 1).unwrap();
    }
    let trimmed = |key: &str| field(page, key).unwrap_or_default().trim_matches(js_whitespace);
    let from = field(page, "address").unwrap_or_else(|| trimmed("from"));
    finish(content, json!({"subject": trimmed("subject"), "from": from}))
}

// Remove empty lines without trimming indentation or building a second copy of the thread.
fn append(content: &mut String, text: &str) {
    for line in text.split('\n').filter(|line| !line.trim_matches(js_whitespace).is_empty()) {
        if !content.is_empty() {
            content.push('\n');
        }
        content.push_str(line);
    }
}

pub(crate) fn from_inbox(thread: &Value) -> Option<Value> {
    let id = field(thread, "thread")?;
    let messages = thread["messages"].as_array()?;
    // InboxSDK returns recipients asynchronously. Keep both batches in the same thread
    // order without attaching a second copy of each message's fields to its recipients.
    let recipients = thread["to"].as_array().filter(|lists| lists.len() == messages.len())?;
    let count = thread["count"].as_u64().filter(|&count| count >= messages.len() as u64)?;
    let mut partial = count > messages.len() as u64;
    let mut content = String::new();
    let mut date = None;
    for message in messages {
        let [from, when, body] = message.as_array()?.as_slice() else { return None };
        let when = when.as_str().filter(|s| !s.is_empty());
        date = when.or(date);
        partial |= !body.is_string();
        let Some(body) = body.as_str().filter(|text| long_enough(text, 21)) else { continue };
        let name = field(from, "name").or_else(|| field(from, "emailAddress")).unwrap_or("Unknown");
        let mut header = format!("--- Message from {name}");
        if let Some(when) = when {
            write!(header, " ({when})").unwrap();
        }
        header.push_str(" ---");
        append(&mut content, &header);
        append(&mut content, body);
    }
    // Headers include short and partially drawn messages. The count includes collapsed ones too.
    let senders = messages.iter().map(|row| &row[0]).filter(|from| from.is_object());
    let sender = senders.clone().next().unwrap_or(&Value::Null);
    let recipient_lists = recipients.iter().filter_map(Value::as_array);
    let mut email = finish(
        content,
        json!({
            "subject": thread["subject"].as_str()?, "from": field(sender, "name"), "fromEmail": field(sender, "emailAddress"),
            "to": contacts(recipient_lists.flatten()), "date": date, "participants": contacts(senders), "emailCount": count,
        }),
    )?;
    email["thread"] = id.into();
    // Keep the real header count. Zero disables automatic refresh until the full thread is available.
    email["count"] = if partial { 0 } else { count }.into();
    if partial {
        email["metadata"]["partial"] = true.into();
    }
    Some(email)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_include_partial_and_short_messages_in_thread_order() {
        let sam = json!({"name": "Sam", "emailAddress": "s@test"});
        let thread = json!({"thread": "abc", "subject": "Plans", "count": 5, "messages": [
            [null, null, null],
            [sam, "Mon", "short"],
            [{"emailAddress": "b@test"}, "Tue", "  Please confirm\n \n\u{feff}\nour plans. "],
            [sam, null, "Thanks for confirming."]
        ], "to": [["b@test", sam], [sam], [], []]});
        let read = from_inbox(&thread).unwrap();
        assert_eq!(read["thread"], "abc");
        assert_eq!(read["count"], 0);
        assert_eq!(reply(&thread, &request("abc", None).unwrap()).as_ref(), Some(&read));
        assert!(reply(&thread, &request("other", None).unwrap()).is_none());
        assert_eq!(
            read["content"],
            "--- Message from b@test (Tue) ---\n  Please confirm\nour plans. \n--- Message from Sam ---\nThanks for confirming."
        );
        assert_eq!(
            read["metadata"],
            json!({
                "subject": "Plans", "emailCount": 5, "partial": true, "from": "Sam", "fromEmail": "s@test", "date": "Tue",
                "to": ["b@test", "Sam <s@test>"], "participants": ["Sam <s@test>", "b@test"]
            })
        );
    }

    #[test]
    fn page_fallback_numbers_only_long_bodies_and_counts_utf16() {
        let mut page = json!({"thread": "abc", "subject": " A ", "from": " B ", "bodies": ["😀".repeat(10), "x".repeat(38)]});
        let ask = request("abc", Some("abc")).unwrap();
        assert!(request("abc", Some("other")).is_none());
        assert!(reply(&page, &ask).is_none());
        page["bodies"][1] = json!(format!(" {}x ", "😀".repeat(19)));
        assert!(reply(&page, &request("abc", None).unwrap()).is_none());
        let email = reply(&page, &ask).unwrap();
        assert!(reply(&page, &request("other", Some("other")).unwrap()).is_none());
        assert_eq!(email["content"], format!("Message 1:\n{}x", "😀".repeat(19)));
        assert_eq!(email["metadata"], json!({"subject": "A", "from": "B"}));
    }

    #[test]
    fn replies_keep_cache_hits_and_count_units_for_display() {
        for ten in ["مرحبا".repeat(2), "😀".repeat(5), "a\u{301}".repeat(5)] {
            let short = json!({"body": format!("\u{feff}{ten} ")});
            let long = json!({"body": format!(" {ten}!\n"), "id": "reply_1"});
            assert!(crate::email::cacheable_reply(&short));
            let answer = suggestions(vec![short, long.clone(), json!({"body": null})]);
            assert_eq!(answer, json!({"success": true, "suggestions": [long]}));
        }
    }

    #[test]
    fn incomplete_and_short_jobs_do_not_open_a_summary() {
        let mut job = json!({"thread": "abc", "subject": "", "count": 1, "messages": [[null, null, "😀".repeat(10)]], "to": [[]]});
        assert!(from_inbox(&job).is_none());
        job["messages"][0][2] = "😀".repeat(11).into();
        let full = from_inbox(&job).unwrap();
        assert_eq!(full["count"], 1);
        assert!(full["metadata"].get("partial").is_none());
        job["to"] = json!([]);
        assert!(from_inbox(&job).is_none());
        assert!(from_inbox(&json!({"thread": "", "messages": []})).is_none());
        assert!(reply(&Value::Null, &request("abc", None).unwrap()).is_none());
    }
}

//! A local project stores references. Each chat keeps its own transcript and pictures.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) mod archive;
pub(crate) mod blobs;
mod paths;

const VERSION: u8 = 1;
pub(crate) const MAX_FILE: u32 = 64 << 20;
const MAX_PROJECT: u32 = 256 << 20;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ChatLink {
    Companion { store: String, conversation: String },
    Gateway { key: String },
}

impl ChatLink {
    pub(crate) fn companion(store: &str, conversation: &str) -> Self {
        Self::Companion { store: store.into(), conversation: conversation.into() }
    }

    pub(crate) fn gateway(key: &str) -> Self {
        Self::Gateway { key: key.into() }
    }

    fn valid(&self) -> bool {
        match self {
            Self::Companion { store, conversation } => metldr_history_pages::Scope {
                store: store.clone(),
                conversation: conversation.clone(),
                // Only the stable pair is stored. Navigation supplies the live epoch.
                epoch: metldr_history_pages::Counter(1),
            }.validate().is_ok(),
            Self::Gateway { key } => is_project_key(key),
        }
    }
}

pub(crate) fn is_project_key(key: &str) -> bool {
    let Some(uuid) = key.strip_prefix("project:") else { return false };
    let bytes = uuid.as_bytes();
    bytes.len() == 36 && bytes.iter().enumerate().all(|(i, &b)| match i {
        8 | 13 | 18 | 23 => b == b'-',
        14 => b == b'4',
        19 => matches!(b, b'8' | b'9' | b'a' | b'b'),
        _ => matches!(b, b'0'..=b'9' | b'a'..=b'f'),
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Project {
    pub(crate) name: String,
    pub(crate) brief: String,
    #[serde(default, deserialize_with = "distinct", skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) files: BTreeMap<String, File>,
}

// Recovery sweeps unreferenced attachments. A duplicate project or path would hide a live revision.
fn distinct<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(input: D) -> Result<BTreeMap<String, T>, D::Error> {
    struct Distinct<T>(std::marker::PhantomData<T>);

    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Distinct<T> {
        type Value = BTreeMap<String, T>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an object with unique keys")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut entries = BTreeMap::new();
            while let Some(key) = map.next_key()? {
                let std::collections::btree_map::Entry::Vacant(slot) = entries.entry(key) else {
                    return Err(serde::de::Error::custom("duplicate project or file"));
                };
                slot.insert(map.next_value()?);
            }
            Ok(entries)
        }
    }
    input.deserialize_map(Distinct(std::marker::PhantomData))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct File {
    pub(crate) revision: String,
    pub(crate) size: u32,
    pub(crate) crc: u32,
}

impl Project {
    pub(crate) fn check_file(&self, path: &str, size: u32, replacing: bool) -> Result<(), &'static str> {
        if self.files.contains_key(path) != replacing {
            return Err("Choose a different name or reopen the saved file.");
        }
        if !replacing {
            if self.files.len() >= u16::MAX as usize { return Err("Too many files for a ZIP."); }
            paths::validate_paths(self.files.keys().map(String::as_str).chain([path]))?;
        }
        if size > MAX_FILE { return Err("Each file can be up to 64 MiB."); }
        let mut remaining = MAX_PROJECT - size;
        for (name, file) in &self.files {
            if name != path {
                remaining = remaining.checked_sub(file.size).ok_or("Project files can use up to 256 MiB in total.")?;
            }
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), &'static str> {
        if self.name.trim().is_empty() || self.name.chars().any(char::is_control) {
            return Err("Enter a project name on one line.");
        }
        if self.brief.len() > metldr_conversation::MAX_QUESTION_BYTES {
            return Err("Shorten the brief so it fits in a prompt.");
        }
        if !self.files.is_empty() {
            if self.files.len() > u16::MAX as usize { return Err("Too many files for a ZIP."); }
            paths::validate_paths(self.files.keys())?;
            let mut remaining = MAX_PROJECT;
            for file in self.files.values() {
                if file.size > MAX_FILE || !crate::ag_ui::valid_id(&file.revision) {
                    return Err("Invalid project file.");
                }
                remaining = remaining.checked_sub(file.size).ok_or("Project files exceed 256 MiB.")?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChatEntry {
    pub(crate) link: ChatLink,
    pub(crate) number: u32,
    pub(crate) project: Option<String>,
}

/// The storage lock compares the complete original before committing any change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Catalog {
    version: u8,
    #[serde(deserialize_with = "distinct")]
    pub(crate) projects: BTreeMap<String, Project>,
    pub(crate) chats: Vec<ChatEntry>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self { version: VERSION, projects: BTreeMap::new(), chats: Vec::new() }
    }
}

impl Catalog {
    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        if self.version != VERSION || self.projects.iter().any(|(id, p)| id.is_empty() || p.validate().is_err()) {
            return Err("Invalid project data.");
        }
        let mut previous = None;
        for chat in &self.chats {
            if !chat.link.valid() || chat.number == 0
                || chat.project.as_ref().is_some_and(|id| !self.projects.contains_key(id))
                || previous.is_some_and(|prev| prev >= &chat.link) {
                return Err("Invalid chat reference.");
            }
            previous = Some(&chat.link);
        }
        Ok(())
    }

    fn position(&self, link: &ChatLink) -> Result<usize, usize> {
        self.chats.binary_search_by(|c| c.link.cmp(link))
    }

    pub(crate) fn chat(&self, link: &ChatLink) -> Option<&ChatEntry> {
        // At most sixteen links fit a faster sequential scan.
        if self.chats.len() <= 16 {
            return self.chats.iter().find(|c| &c.link == link);
        }
        self.position(link).ok().map(|i| &self.chats[i])
    }

    pub(crate) fn save(&mut self, id: &str, new: bool, name: &str, brief: &str) -> Result<(), &'static str> {
        if self.projects.contains_key(id) == new { return Err("Reopen Projects and try again."); }
        let mut project = Project { name: name.into(), brief: brief.into(), files: BTreeMap::new() };
        project.validate()?;
        if let Some(old) = self.projects.get_mut(id) {
            project.files = std::mem::take(&mut old.files);
        }
        self.projects.insert(id.into(), project);
        Ok(())
    }

    pub(crate) fn remove_project(&mut self, id: &str) -> Result<(), &'static str> {
        // Chats from two deleted projects share one list. Keep its labels distinct.
        let offset = self.chats.iter().filter(|c| c.project.is_none()).map(|c| c.number).max().unwrap_or(0);
        if self.chats.iter().any(|c| c.project.as_deref() == Some(id) && c.number > u32::MAX - offset) {
            return Err("No more chat numbers.");
        }
        self.projects.remove(id);
        for chat in &mut self.chats {
            if chat.project.as_deref() == Some(id) {
                chat.number += offset;
                chat.project = None;
            }
        }
        Ok(())
    }

    pub(crate) fn assign(&mut self, link: ChatLink, project: &str) -> Result<(), &'static str> {
        if !link.valid() || !self.projects.contains_key(project) { return Err("Invalid chat reference."); }
        let last = self.chats.iter()
            .filter(|c| c.project.as_deref() == Some(project))
            .map(|c| c.number)
            .max().unwrap_or(0);
        let number = last.checked_add(1).ok_or("No more chat numbers.")?;
        let entry = ChatEntry { link, number, project: Some(project.into()) };
        match self.position(&entry.link) {
            Ok(i) => self.chats[i] = entry,
            Err(i) => self.chats.insert(i, entry),
        }
        Ok(())
    }
}

#[cfg(test)]
mod checks {
    use super::*;

    #[test]
    fn recovery_rejects_duplicate_project_ids_and_file_paths() {
        let project = r#"{"name":"One","brief":""}"#;
        let file = r#"{"revision":"original","size":1,"crc":0}"#;
        let projects = format!(r#"{{"version":1,"projects":{{"p":{project},"\u0070":{project}}},"chats":[]}}"#);
        let files = format!(r#"{{"name":"One","brief":"","files":{{"a":{file},"\u0061":{file}}}}}"#);
        assert!(serde_json::from_str::<Catalog>(&projects).is_err());
        assert!(serde_json::from_str::<Project>(&files).is_err());
    }

    #[test]
    fn files_survive_brief_changes_and_only_replacements_reclaim_space() {
        let mut catalog = Catalog::default();
        let mut p: Project = serde_json::from_str(r#"{"name":"One","brief":""}"#).unwrap();
        for i in 0..4 {
            let path = format!("folder/{i}");
            p.check_file(&path, MAX_FILE, false).unwrap();
            p.files.insert(path, File { revision: i.to_string(), size: MAX_FILE, crc: 0 });
        }
        p.validate().unwrap();
        assert!(p.check_file("new", 1, false).is_err());
        assert!(p.check_file("folder/0", MAX_FILE + 1, true).is_err());
        assert!(p.check_file("folder/0", MAX_FILE, true).is_ok());
        assert!(p.check_file("Folder/0", 0, false).is_err());
        catalog.projects.insert("p".into(), p.clone());
        catalog.save("p", false, "Two", "updated").unwrap();
        assert_eq!(catalog.projects["p"].files, p.files);
    }

    #[test]
    fn move_and_delete_keep_chats_separate_after_reload() {
        let mut catalog = Catalog::default();
        catalog.save("p1", true, "One", "brief").unwrap();
        catalog.save("p2", true, "Two", "").unwrap();
        let store = "a".repeat(32);
        let a = ChatLink::companion(&store, &format!("{store}:4"));
        let b = ChatLink::gateway("project:36b8f84d-df4e-4d49-b662-bcde71a8764f");
        catalog.assign(a.clone(), "p1").unwrap();
        catalog.assign(b.clone(), "p2").unwrap();
        catalog.assign(a.clone(), "p2").unwrap();
        assert_eq!(catalog.chat(&a).unwrap().number, 2);
        catalog.remove_project("p2").unwrap();
        let decoded: Catalog = serde_json::from_str(&serde_json::to_string(&catalog).unwrap()).unwrap();
        decoded.validate().unwrap();
        assert_eq!(decoded.chats.len(), 2);
        assert!(decoded.chats.iter().all(|chat| chat.project.is_none()));
        assert_eq!(decoded.projects["p1"].brief, "brief");
        catalog.assign(b.clone(), "p1").unwrap();
        catalog.remove_project("p1").unwrap();
        assert_eq!(catalog.chat(&b).unwrap().number, 3);
    }

    #[test]
    fn an_invalid_chat_or_missing_project_leaves_membership_alone() {
        let mut catalog = Catalog::default();
        catalog.save("p", true, "One", "").unwrap();
        assert!(catalog.assign(ChatLink::gateway("https://example.com"), "p").is_err());
        assert!(catalog.assign(ChatLink::gateway("project:36b8f84d-df4e-4d49-b662-bcde71a8764f"), "gone").is_err());
        assert!(catalog.chats.is_empty());
    }
}

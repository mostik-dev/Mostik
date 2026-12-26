//! Sidebar sections of one's own, as custom sections in Slack: Telemost chat folders that list
//! their chats by hand (the `folders` bucket, per organization), so they are the same on every
//! device. A chat put into a folder leaves its own section; a starred chat stays in "Starred".
//! The section emoji lives in the folder name, as `⚠️|Test`: Telemost folders have none.

use mostik_core::{ChatFolder, ChatId, Section, join_chat_icon, split_chat_icon};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    /// The section id: the Telemost folder id after [`PREFIX`].
    pub id: String,
    pub name: String,
    /// Emoji before the name, as in Slack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
    /// Chats from top to bottom.
    pub chats: Vec<ChatId>,
}

pub type Folders = Vec<Folder>;

/// Where an earlier Mostik kept its sections, before they were Telemost folders.
const LOCAL_KEY: &str = "mostik.folders";
const PREFIX: &str = "folder:";

/// Sections kept by an earlier Mostik in `localStorage`.
pub fn local() -> Folders {
    crate::storage::load(LOCAL_KEY).unwrap_or_default()
}

pub fn clear_local() {
    crate::storage::remove(LOCAL_KEY);
}

pub fn merge_local(list: &mut Folders, local: &Folders, ids: &[u64]) {
    for (f, id) in local.iter().zip(ids) {
        if let Some(x) = list.iter_mut().find(|x| x.name == f.name) {
            for chat in &f.chats {
                if !x.chats.contains(chat) {
                    x.chats.push(chat.clone());
                }
            }
        } else {
            list.push(Folder {
                id: new_id(list, *id),
                ..f.clone()
            });
        }
    }
}

pub fn is_folder(section_id: &str) -> bool {
    section_id.starts_with(PREFIX)
}

/// The Telemost folder of section `id`.
pub fn telemost_id(id: &str) -> &str {
    id.strip_prefix(PREFIX).unwrap_or(id)
}

/// The section of a Telemost folder.
pub fn from_telemost(f: &ChatFolder) -> Folder {
    let (emoji, name) = split_chat_icon(&f.name);
    Folder {
        id: format!("{PREFIX}{}", f.id),
        name: name.to_owned(),
        emoji: emoji.map(str::to_owned),
        chats: f.chats.clone(),
    }
}

/// The Telemost folder of a section in organization `org`.
pub fn to_telemost(f: &Folder, org: &str) -> ChatFolder {
    let name = f.name.trim();
    ChatFolder {
        id: telemost_id(&f.id).to_owned(),
        org: org.to_owned(),
        name: join_chat_icon(f.emoji.as_deref(), name),
        chats: f.chats.clone(),
    }
}

/// A section id no folder has yet, from a random number: Telemost folder ids look like
/// `19c5-b440-c41d-7ef0`.
pub fn new_id(folders: &Folders, random: u64) -> String {
    (0u64..)
        .map(|n| {
            let r = random.wrapping_add(n);
            format!(
                "{PREFIX}{:04x}-{:04x}-{:04x}-{:04x}",
                r >> 48,
                (r >> 32) & 0xffff,
                (r >> 16) & 0xffff,
                r & 0xffff
            )
        })
        .find(|id| !folders.iter().any(|f| &f.id == id))
        .unwrap_or_default()
}

/// The folder the chat is in.
pub fn folder_of<'a>(folders: &'a Folders, chat: &ChatId) -> Option<&'a Folder> {
    folders.iter().find(|f| f.chats.contains(chat))
}

/// The sidebar sections: "Starred", then the folders in their order, then the Telemost sections
/// without the chats taken into folders. Folders show only chats the sections know.
pub fn arrange(sections: &[Section], folders: &Folders) -> Vec<Section> {
    let starred: &[ChatId] = sections
        .iter()
        .find(|s| s.id == "starred")
        .map_or(&[], |s| s.chats.as_slice());
    let known = |id: &ChatId| sections.iter().any(|s| s.id != "starred" && s.chats.contains(id));
    let filed = |id: &ChatId| !starred.contains(id) && folder_of(folders, id).is_some();
    let mut out: Vec<Section> = sections.iter().filter(|s| s.id == "starred").cloned().collect();
    out.extend(folders.iter().map(|f| {
        Section {
            id: f.id.clone(),
            title: f.name.clone(),
            chats: f
                .chats
                .iter()
                .filter(|id| !starred.contains(id) && known(id))
                .cloned()
                .collect(),
        }
    }));
    for s in sections.iter().filter(|s| s.id != "starred") {
        let chats: Vec<ChatId> = s.chats.iter().filter(|id| !filed(id)).cloned().collect();
        out.push(Section { chats, ..s.clone() });
    }
    out
}

/// Takes the chat out of any folder and puts it into folder `to` (nowhere with `None`): next to
/// `anchor` (after it with `true`) or at the end.
pub fn move_chat(folders: &mut Folders, chat: &ChatId, to: Option<&str>, anchor: Option<(&ChatId, bool)>) -> bool {
    if to.is_some_and(|to| !folders.iter().any(|f| f.id == to)) {
        return false;
    }
    for f in folders.iter_mut() {
        f.chats.retain(|id| id != chat);
    }
    let Some(f) = to.and_then(|to| folders.iter_mut().find(|f| f.id == to)) else {
        return true;
    };
    let at = anchor
        .and_then(|(a, after)| f.chats.iter().position(|id| id == a).map(|i| i + usize::from(after)))
        .unwrap_or(f.chats.len());
    f.chats.insert(at, chat.clone());
    true
}

/// Moves folder `id` next to folder `anchor`: right after it with `after`, otherwise right before it.
/// Returns whether both folders are there; moving a folder onto its own place changes nothing.
pub fn move_folder(folders: &mut Folders, id: &str, anchor: &str, after: bool) -> bool {
    if !folders.iter().any(|f| f.id == id) || !folders.iter().any(|f| f.id == anchor) {
        return false;
    }
    if id == anchor {
        return true;
    }
    let Some(at) = folders.iter().position(|f| f.id == id) else {
        return false;
    };
    let folder = folders.remove(at);
    let Some(at) = folders.iter().position(|f| f.id == anchor) else {
        return false;
    };
    folders.insert(at + usize::from(after), folder);
    true
}

/// Puts the folder's chats in the `shown` order; chats it has but does not show stay at the end.
pub fn reorder(folders: &mut Folders, id: &str, shown: &[ChatId]) {
    if let Some(f) = folders.iter_mut().find(|f| f.id == id) {
        let mut order: Vec<_> = shown.iter().filter(|id| f.chats.contains(id)).cloned().collect();
        order.extend(f.chats.iter().filter(|id| !shown.contains(id)).cloned());
        f.chats = order;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mostik_core::{Chat, ChatKind};

    #[test]
    fn section_emoji_lives_in_the_folder_name() {
        let t = ChatFolder {
            id: "19c5".into(),
            org: "42".into(),
            name: "⚠️|Test".into(),
            chats: vec![],
        };
        let f = from_telemost(&t);
        assert_eq!(
            (f.id.as_str(), f.name.as_str(), f.emoji.as_deref()),
            ("folder:19c5", "Test", Some("⚠️"))
        );
        assert_eq!(to_telemost(&f, "42"), t);
        let plain = Folder {
            emoji: None,
            name: " ivan_test ".into(),
            ..f
        };
        assert_eq!(to_telemost(&plain, "42").name, "ivan_test");
    }

    fn ids(list: &[&str]) -> Vec<ChatId> {
        list.iter().map(|s| ChatId((*s).into())).collect()
    }

    fn section(id: &str, chats: &[&str]) -> Section {
        Section {
            id: id.into(),
            title: id.into(),
            chats: ids(chats),
        }
    }

    fn folder(id: &str, chats: &[&str]) -> Folder {
        Folder {
            id: id.into(),
            name: id.to_uppercase(),
            emoji: None,
            chats: ids(chats),
        }
    }

    #[test]
    fn folders_take_chats_out_of_their_sections() {
        let sections = vec![
            section("starred", &["s"]),
            section("channels", &["a", "b", "c"]),
            section("dms", &["d"]),
        ];
        // "s" is starred and stays there; "gone" is unknown and is not shown.
        let folders = vec![folder("folder:1", &["c", "s", "gone", "d"]), folder("folder:2", &[])];
        let out = arrange(&sections, &folders);
        let got: Vec<(&str, Vec<ChatId>)> = out.iter().map(|s| (s.id.as_str(), s.chats.clone())).collect();
        assert_eq!(
            got,
            vec![
                ("starred", ids(&["s"])),
                ("folder:1", ids(&["c", "d"])),
                ("folder:2", vec![]),
                ("channels", ids(&["a", "b"])),
                ("dms", vec![]),
            ]
        );
        assert_eq!(out[1].title, "FOLDER:1");
        assert_eq!(arrange(&sections, &vec![]), sections);
    }

    #[test]
    fn group_calls_are_meeting_chats() {
        let sections = vec![
            section("channels", &["a"]),
            section("meetings", &["0/22/m", "0/58/g1", "0/58/g2"]),
        ];
        // A group call put into a folder stays there.
        let folders = vec![folder("folder:1", &["0/58/g2"])];
        let got: Vec<(String, Vec<ChatId>)> = arrange(&sections, &folders)
            .into_iter()
            .map(|s| (s.id, s.chats))
            .collect();
        assert_eq!(
            got,
            vec![
                ("folder:1".into(), ids(&["0/58/g2"])),
                ("channels".into(), ids(&["a"])),
                ("meetings".into(), ids(&["0/22/m", "0/58/g1"])),
            ]
        );
        let chat = |id: &str| Chat {
            member_count: 3,
            ..Chat::new(ChatId(id.into()), ChatKind::Group { public: false })
        };
        assert_eq!(chat("0/58/g1").home_section(), "meetings");
        assert_eq!(chat("0/0/a").home_section(), "channels");
    }

    #[test]
    fn replaying_migration_keeps_its_ids_and_merges_server_chats() {
        let local = vec![folder("existing", &["mine"]), folder("new", &["new-chat"])];
        let mut current = vec![folder("folder:server", &["theirs"])];
        current[0].name.clone_from(&local[0].name);
        merge_local(&mut current, &local, &[2, 3]);
        let migrated = current.clone();
        assert_eq!(current[0].chats, ids(&["theirs", "mine"]));
        assert_eq!(current[1].id, "folder:0000-0000-0000-0003");
        merge_local(&mut current, &local, &[2, 3]);
        assert_eq!(current, migrated);
    }

    #[test]
    fn replaying_a_move_to_a_removed_folder_keeps_the_chat_where_it_was() {
        let mut folders = vec![folder("folder:1", &["a"])];
        assert!(!move_chat(&mut folders, &ChatId("a".into()), Some("folder:gone"), None));
        assert_eq!(folders[0].chats, ids(&["a"]));
    }

    #[test]
    fn folders_move_up_and_down_among_themselves() {
        let mut folders = vec![
            folder("folder:1", &["a"]),
            folder("folder:2", &["b"]),
            folder("folder:3", &["c"]),
            folder("folder:4", &["d"]),
        ];
        assert!(move_folder(&mut folders, "folder:4", "folder:2", false));
        assert_eq!(
            folders.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(),
            ["folder:1", "folder:4", "folder:2", "folder:3"]
        );
        assert!(move_folder(&mut folders, "folder:1", "folder:3", true));
        assert_eq!(
            folders.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(),
            ["folder:4", "folder:2", "folder:3", "folder:1"]
        );
        assert!(move_folder(&mut folders, "folder:2", "folder:2", true));
        assert!(!move_folder(&mut folders, "folder:gone", "folder:2", true));
        assert!(!move_folder(&mut folders, "folder:2", "folder:gone", true));
        assert_eq!(
            folders.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(),
            ["folder:4", "folder:2", "folder:3", "folder:1"]
        );
    }

    #[test]
    fn chat_moves_between_folders() {
        let mut folders = vec![folder("folder:1", &["a", "b"]), folder("folder:2", &["c"])];
        let a = ChatId("a".into());
        let c = ChatId("c".into());
        move_chat(&mut folders, &a, Some("folder:2"), Some((&c, false)));
        assert_eq!(folders[0].chats, ids(&["b"]));
        assert_eq!(folders[1].chats, ids(&["a", "c"]));
        move_chat(&mut folders, &a, Some("folder:2"), Some((&c, true)));
        assert_eq!(folders[1].chats, ids(&["c", "a"]));
        move_chat(&mut folders, &a, Some("folder:1"), None);
        assert_eq!(folders[0].chats, ids(&["b", "a"]));
        reorder(&mut folders, "folder:1", &ids(&["a"]));
        assert_eq!(folders[0].chats, ids(&["a", "b"]));
        move_chat(&mut folders, &a, None, None);
        assert!(folder_of(&folders, &a).is_none());
        assert_eq!(new_id(&vec![], 0x19c5_b440_c41d_7ef0), "folder:19c5-b440-c41d-7ef0");
        let taken = vec![folder("folder:0000-0000-0000-0001", &[])];
        assert_eq!(new_id(&taken, 1), "folder:0000-0000-0000-0002");
    }
}

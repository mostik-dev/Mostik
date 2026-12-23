//! Dialogs: the people picker, browsing, forwarding, a new message, creating a channel, channel
//! details and adding people, the confirmations, the section name and "About".

use std::collections::HashSet;
use std::time::Duration;

use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::*;

use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::modal::Modal;
use crate::{bridge, folders, ops};

use super::avatar::{Avatar, Mark, chat_face, display_title, kind_icon};
use super::fit_name::FitName;
use super::message::{ForwardedBlock, delete_preview};
use super::org::in_current_org;
use super::scoped_window_listener;
use super::state::{CallInvite, DetailsTab, FolderEdit, NewChannel, Pane, ViewMode, ctx};

/// Clearing the picker (including after a choice) also invalidates a pending search.
#[derive(Clone, Copy, Default)]
struct PickerSearch {
    query: RwSignal<String>,
    results: RwSignal<Vec<UserProfile>>,
    seq: RwSignal<u32>,
}

impl PickerSearch {
    fn change(self, q: String) -> Option<u32> {
        let n = self.seq.get_untracked().wrapping_add(1);
        self.seq.set(n);
        let search = q.trim().chars().count() >= 2;
        self.query.set(q);
        // What another text found is not offered for this one, even while it is being searched.
        self.results.set(vec![]);
        search.then_some(n)
    }
}

/// People search field with drop-down results; `on_pick` is called for the chosen one.
#[component]
fn PeoplePicker(
    #[prop(optional)] chat_id: Option<ChatId>,
    /// Search the directory of the organization chosen in the sidebar, as "Find a conversation".
    #[prop(optional)]
    in_org: bool,
    exclude: Signal<Vec<UserId>>,
    on_pick: Callback<UserProfile>,
) -> impl IntoView {
    let c = ctx();
    let picker = PickerSearch::default();
    let PickerSearch { query, results, seq } = picker;
    // The field gets focus right away, as in Slack dialogs.
    let field = NodeRef::<html::Input>::new();
    Effect::new(move |_| {
        if let Some(el) = field.get() {
            let _ = el.focus();
        }
    });
    let search = move |q: String| {
        let Some(n) = picker.change(q.clone()) else { return };
        if !c.live {
            // In the demo, search among the people of the loaded data.
            let ql = q.trim().to_lowercase();
            let local = c.snap.with_untracked(|s| {
                s.users
                    .iter()
                    .filter(|u| !u.is_robot && u.display_name.to_lowercase().contains(&ql))
                    .map(user_profile)
                    .collect()
            });
            results.set(local);
            return;
        }
        // One request once typing pauses, not one per key; only the latest query answers.
        let chat = chat_id.clone();
        // The dialog may close before the timer fires or the answer comes: its signals are gone then.
        set_timeout(
            move || {
                if seq.try_get_untracked() != Some(n) {
                    return;
                }
                spawn_local(async move {
                    // An organization without its number, as after a `whoami` that did not answer,
                    // has no directory to ask: the contacts of the user then.
                    let org = in_org
                        .then(|| c.org_now.with_untracked(|o| o.as_ref().map(|o| o.id)))
                        .flatten();
                    let found = match org {
                        Some(org) => bridge::search_directory(&q, Some(org)).await.map(|hits| {
                            // The search does not say who is a robot: the people known do.
                            let robot = |u: &User| {
                                u.is_robot || c.snap.with_untracked(|s| s.user(&u.id).is_some_and(|k| k.is_robot))
                            };
                            hits.people.iter().filter(|u| !robot(u)).map(user_profile).collect()
                        }),
                        None => bridge::search_people(&q, chat.as_ref().map(|c| c.0.as_str())).await,
                    };
                    if seq.try_get_untracked() != Some(n) {
                        return;
                    }
                    match found {
                        Ok(list) => {
                            results.try_set(list);
                        }
                        Err(e) => ops::failed(c, tr().err_search, e),
                    }
                });
            },
            Duration::from_millis(250),
        );
    };
    view! {
        <div class="picker-field">
            <input class="text-input" node_ref=field placeholder=tr().search_people_ph prop:value=move || query.get()
                on:input=move |e| search(event_target_value(&e))/>
            {move || {
                let ex = exclude.get();
                let list: Vec<UserProfile> = results.get().into_iter().filter(|p| !ex.contains(&p.id)).collect();
                (!list.is_empty()).then(|| view! {
                    <div class="picker-results">
                        {list.into_iter().map(|p| {
                            let face = profile_face(&p);
                            let picked = p.clone();
                            view! {
                                <button class="picker-row" on:click=move |_| { picker.change(String::new()); on_pick.run(picked.clone()); }>
                                    <Avatar user=face size=28/>
                                    <span class="dm-body">
                                        <span class="dm-name">{p.display_name.clone()}</span>
                                        <span class="dm-preview">{p.position.clone().or(p.email.clone()).unwrap_or_default()}</span>
                                    </span>
                                </button>
                            }
                        }).collect_view()}
                    </div>
                })
            }}
        </div>
    }
}

/// A person the organization's directory found, for the picker.
fn user_profile(u: &User) -> UserProfile {
    UserProfile {
        id: u.id.clone(),
        display_name: u.display_name.clone(),
        email: None,
        position: u.title.clone(),
        department: None,
        organization: None,
        nickname: None,
        avatar: u.avatar.clone(),
    }
}

/// A person from the directory, for an avatar.
pub(super) fn profile_face(p: &UserProfile) -> User {
    User {
        title: p.position.clone(),
        avatar: p.avatar.clone(),
        ..User::named(p.id.clone(), p.display_name.clone())
    }
}

/// "Browse channels", like in Slack: your channels and recommended public groups.
#[component]
pub(super) fn BrowseChannelsDialog() -> impl IntoView {
    let c = ctx();
    let close = move || c.browsing.set(false);
    let query = RwSignal::new(String::new());
    let recommended: RwSignal<Vec<Chat>> = RwSignal::new(vec![]);
    let loading = RwSignal::new(c.live);
    // Kept here, not in the rows: a push builds them anew.
    let joining: RwSignal<HashSet<ChatId>> = RwSignal::new(HashSet::new());
    let field = NodeRef::<html::Input>::new();
    Effect::new(move |_| {
        if let Some(el) = field.get() {
            let _ = el.focus();
        }
    });
    if c.live {
        spawn_local(async move {
            match bridge::recommended_chats().await {
                Ok(list) => {
                    recommended.try_set(list);
                }
                Err(e) => leptos::logging::warn!("recommended chats: {e}"),
            }
            loading.try_set(false);
        });
    }
    let matches = move |name: &str, desc: Option<&str>| {
        let q = query.get().trim().to_lowercase();
        q.is_empty() || name.to_lowercase().contains(&q) || desc.is_some_and(|d| d.to_lowercase().contains(&q))
    };
    let mine = move || {
        c.snap.with(|s| {
            let mut list: Vec<Chat> = s
                .chats
                .iter()
                .filter(|ch| matches!(ch.kind, ChatKind::Group { .. } | ChatKind::Broadcast) && in_current_org(c, ch))
                .filter(|ch| matches(&ch.name, ch.description.as_deref()))
                .cloned()
                .collect();
            list.sort_by_key(|ch| ch.name.to_lowercase());
            list
        })
    };
    let others = move || {
        let known: Vec<ChatId> = c.snap.with(|s| s.chats.iter().map(|ch| ch.id.clone()).collect());
        recommended
            .get()
            .into_iter()
            .filter(|ch| !known.contains(&ch.id) && matches(&ch.name, ch.description.as_deref()))
            .collect::<Vec<_>>()
    };
    let row = move |ch: Chat, joined: bool| {
        let id = ch.id.clone();
        let busy = {
            let id = id.clone();
            move || !joined && joining.with(|j| j.contains(&id))
        };
        let open = move |_| {
            if joined {
                close();
                return ops::open_chat(c, id.clone());
            }
            joining.update(|j| {
                j.insert(id.clone());
            });
            let id = id.clone();
            spawn_local(async move {
                match bridge::join_chat(&id.0).await {
                    Ok(chat) => {
                        let cid = ops::add_joined_channel(c.snap, c.kept, chat);
                        // Only if this dialog is still open, not one opened again after it was closed.
                        if !joining.is_disposed() {
                            close();
                        }
                        ops::open_chat(c, cid);
                    }
                    Err(e) => ops::failed(c, tr().err_join, e),
                }
                joining.try_update(|j| j.remove(&id));
            });
        };
        view! {
            <div class="browse-row">
                <span class="browse-icon">{kind_icon(&Mark::of(&ch), 16)}</span>
                <span class="dm-body">
                    <span class="dm-name">{split_chat_icon(&ch.name).1.to_owned()}</span>
                    <span class="dm-preview">
                        {joined.then(|| view! { <span class="joined">"✓ "{tr().joined}" · "</span> })}
                        {tr().members_count(ch.member_count)}
                        {ch.description.clone().map(|d| format!(" · {d}"))}
                    </span>
                </span>
                <button class=if joined { "btn small" } else { "btn small primary" } disabled=busy on:click=open>
                    {if joined { tr().open_btn } else { tr().join_btn }}
                </button>
            </div>
        }
    };
    view! {
        <Modal class="browse-modal" on_close=Callback::new(move |_| close())>
            <header>
                <h2>{tr().browse_channels}</h2>
                <button class="btn small" on:click=move |_| { close(); c.creating_channel.set(Some(NewChannel::default())); }>{tr().create_channel}</button>
                <button class="icon-btn" title=tr().close on:click=move |_| close()><Icon icon=I::X/></button>
            </header>
            <input class="text-input" node_ref=field placeholder=tr().search_channels_ph prop:value=move || query.get()
                on:input=move |e| query.set(event_target_value(&e))/>
            <div class="browse-list">
                {move || {
                    let rec = others();
                    (!rec.is_empty()).then(|| view! {
                        <div class="sr-title">{tr().recommended}</div>
                        {rec.into_iter().map(|ch| row(ch, false)).collect_view()}
                    })
                }}
                {move || loading.get().then(|| view! { <div class="sr-empty">{tr().searching}</div> })}
                <div class="sr-title">{tr().your_channels}</div>
                {move || {
                    let list = mine();
                    if list.is_empty() {
                        return view! { <div class="sr-empty">{tr().nothing_found}</div> }.into_any();
                    }
                    list.into_iter().map(|ch| row(ch, true)).collect_view().into_any()
                }}
            </div>
        </Modal>
    }
}

/// "Forward message", like Forward in Slack: where to, a comment and a preview.
#[component]
pub(super) fn ForwardDialog(msg: Message) -> impl IntoView {
    let c = ctx();
    let close = move || c.forwarding.set(None);
    let query = RwSignal::new(String::new());
    let target: RwSignal<Option<ChatId>> = RwSignal::new(None);
    let text = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let field = NodeRef::<html::Input>::new();
    let comment = NodeRef::<html::Textarea>::new();
    Effect::new(move |_| {
        if target.with(Option::is_some) {
            if let Some(el) = comment.get() {
                let _ = el.focus();
            }
        } else if let Some(el) = field.get() {
            let _ = el.focus();
        }
    });
    let options = Memo::new(move |_| {
        let q = query.get().trim().to_lowercase();
        c.snap.with(|s| {
            let mut list: Vec<&Chat> = s
                .chats
                .iter()
                .filter(|ch| ch.can(Right::Write))
                .filter(|ch| q.is_empty() || display_title(s, ch).to_lowercase().contains(&q))
                .collect();
            list.sort_by_key(|ch| std::cmp::Reverse(ch.last_ts));
            list.into_iter()
                .take(8)
                .map(|ch| (ch.id.clone(), display_title(s, ch), Mark::of(ch), chat_face(s, ch)))
                .collect::<Vec<_>>()
        })
    });
    let preview = {
        let author_name = c
            .snap
            .with_untracked(|s| s.user(&msg.author).map(|u| u.display_name.clone()))
            .unwrap_or_default();
        // A reply is forwarded as itself, not as the message it answers.
        let own = Forwarded {
            author: msg.author.clone(),
            author_name,
            ts: msg.ts,
            chat_id: Some(msg.chat_id.clone()),
            text: msg.text.clone(),
            attachments: msg.attachments.clone(),
            quote: None,
            media: msg.media.clone(),
            reply: false,
        };
        match msg.forwarded.first() {
            Some(f) if msg.reply_to().is_none() => f.clone(),
            _ => own,
        }
    };
    let send = move || {
        if busy.get_untracked() {
            return;
        }
        let Some(to) = target.get_untracked() else { return };
        busy.set(true);
        let (m, text) = (msg.clone(), text.get_untracked());
        spawn_local(async move {
            match ops::forward(c, m, to, text).await {
                Ok(()) => {
                    c.notice.set(Some(tr().forwarded_notice.into()));
                    // Only if this dialog is still open, not one opened again after it was closed.
                    if !busy.is_disposed() {
                        close();
                    }
                }
                Err(e) => ops::failed(c, tr().err_forward, e),
            }
            busy.try_set(false);
        });
    };
    let send_key = send.clone();
    let on_key = move |e: ev::KeyboardEvent| {
        if c.ring.with_untracked(Option::is_some) || crate::modal::holds_focus() {
            return;
        }
        if crate::keys::command_enter(&e) {
            e.prevent_default();
            e.stop_propagation();
            if !e.repeat() {
                send_key();
            }
        }
    };
    let target_title = move || {
        target
            .get()
            .and_then(|id| c.snap.with(|s| s.chat(&id).map(|ch| display_title(s, ch))))
    };
    view! {
        <Modal class="message-preview-modal forward-modal" focusable=true
            on_close=Callback::new(move |_| close()) on:keydown=on_key>
            <header>
                <h2>{tr().forward_message}</h2>
                <button class="icon-btn" title=tr().close on:click=move |_| close()><Icon icon=I::X/></button>
            </header>
            {move || match target_title() {
                Some(title) => view! {
                    <div class="chips"><span class="chip">{title}
                        <button on:click=move |_| target.set(None)><Icon icon=I::X size=12/></button>
                    </span></div>
                }.into_any(),
                None => view! {
                    <input class="text-input" node_ref=field placeholder=tr().forward_to_ph prop:value=move || query.get()
                        on:input=move |e| query.set(event_target_value(&e))/>
                    <div class="picker-results">
                        {move || options.get().into_iter().map(|(id, title, kind, face)| view! {
                            <button class="picker-row" on:click=move |_| { target.set(Some(id.clone())); query.set(String::new()); }>
                                {match face {
                                    Some(u) => view! { <Avatar user=u size=24/> }.into_any(),
                                    None => view! { <span class="sr-icon">{kind_icon(&kind, 16)}</span> }.into_any(),
                                }}
                                <span class="dm-name">{title}</span>
                            </button>
                        }).collect_view()}
                    </div>
                }.into_any(),
            }}
            <textarea class="text-input area" node_ref=comment placeholder=tr().forward_comment_ph prop:value=move || text.get()
                on:input=move |e| text.set(event_target_value(&e))></textarea>
            <div class="message-preview" tabindex="0"><ForwardedBlock f=preview/></div>
            <div class="modal-actions">
                <button class="btn" on:click=move |_| close()>{tr().cancel}</button>
                <button class="btn primary" disabled=move || target.get().is_none() || busy.get() on:click=move |_| send()>{tr().forward_btn}</button>
            </div>
        </Modal>
    }
}

/// "New message" (the pencil in the sidebar header): pick a person to open or create a direct chat.
#[component]
pub(super) fn NewMessageDialog() -> impl IntoView {
    let c = ctx();
    let close = move || c.new_message.set(false);
    let me = c.snap.with_untracked(|s| s.me.clone());
    let exclude = Signal::derive(move || vec![me.clone()]);
    view! {
        <Modal on_close=Callback::new(move |_| close())>
            <header>
                <h2>{tr().new_message}</h2>
                <button class="icon-btn" title=tr().close on:click=move |_| close()><Icon icon=I::X/></button>
            </header>
            <label class="field-label">{tr().new_message_to}</label>
            <PeoplePicker exclude=exclude on_pick=Callback::new(move |p: UserProfile| {
                close();
                c.view.set(ViewMode::Home);
                c.snap.update(|s| if s.user(&p.id).is_none() { s.users.push(profile_face(&p)); });
                ops::message_user(c, p.id);
            })/>
        </Modal>
    }
}

/// "Create a channel", as in Slack: step 1 is the name and description, step 2 is the people.
#[component]
pub(super) fn CreateChannelDialog(to: NewChannel) -> impl IntoView {
    let c = ctx();
    let step = RwSignal::new(1u8);
    let name = RwSignal::new(String::new());
    let description = RwSignal::new(String::new());
    let public = RwSignal::new(false);
    let people: RwSignal<Vec<UserProfile>> = RwSignal::new(vec![]);
    let busy = RwSignal::new(false);
    // A stored value keeps the closures below `Copy`.
    let folder = StoredValue::new(to.folder);
    let close = move || c.creating_channel.set(None);
    let name_field = NodeRef::<html::Input>::new();
    Effect::new(move |_| {
        if let Some(el) = name_field.get() {
            let _ = el.focus();
        }
    });
    let create = move || {
        if !c.live {
            return c.error.set(Some(tr().in_app_only_groups.into()));
        }
        busy.set(true);
        let (n, d) = (name.get_untracked().trim().to_owned(), description.get_untracked());
        let members: Vec<String> = people.get_untracked().into_iter().map(|p| p.id.0).collect();
        let (public, folder) = (public.get_untracked(), folder.get_value());
        spawn_local(async move {
            match bridge::create_channel(&n, &d, members, public).await {
                Ok(chat) => {
                    let id = chat.id.clone();
                    c.snap.update(|s| ops::add_channel(s, chat));
                    if let Some(folder) = folder {
                        let id = id.clone();
                        ops::change_folders(c, move |f| folders::move_chat(f, &id, Some(&folder), None));
                    }
                    // Only the dialog that asked closes and opens the channel: the user may have
                    // closed it meanwhile and be filling in another one. Its signals are gone
                    // with it.
                    if busy.try_get_untracked().is_some() {
                        close();
                        c.view.set(ViewMode::Home);
                        ops::open_chat(c, id);
                    }
                }
                Err(e) => ops::failed(c, tr().err_create_channel, e),
            }
            busy.try_set(false);
        });
    };
    let exclude = Signal::derive(move || {
        let mut v: Vec<UserId> = people.with(|p| p.iter().map(|x| x.id.clone()).collect());
        v.push(c.snap.with(|s| s.me.clone()));
        v
    });
    let heading = move || {
        if step.get() == 1 {
            tr().create_channel.to_owned()
        } else {
            format!("{} #{}", tr().add_people_to, name.get())
        }
    };
    view! {
        <Modal on_close=Callback::new(move |_| close())>
            <header>
                <h2 class="truncate" title=heading>{heading}</h2>
                <button class="icon-btn" title=tr().close on:click=move |_| close()><Icon icon=I::X/></button>
            </header>
            {move || if step.get() == 1 {
                view! {
                    <label class="field-label">{tr().channel_name}</label>
                    <div class="name-input"><span>"#"</span>
                        <input class="text-input bare" node_ref=name_field placeholder=tr().channel_name_ph maxlength="80" prop:value=move || name.get()
                            on:input=move |e| name.set(event_target_value(&e))/>
                    </div>
                    <label class="field-label">{tr().channel_desc}</label>
                    <textarea class="text-input area" placeholder=tr().channel_desc_ph prop:value=move || description.get()
                        on:input=move |e| description.set(event_target_value(&e))></textarea>
                    // "Visibility", as when creating a channel in Slack.
                    <label class="field-label">{tr().visibility}</label>
                    <label class="pref-radio">
                        <input type="radio" name="visibility" prop:checked=move || !public.get() on:change=move |_| public.set(false)/>
                        <span><b>{tr().vis_private}</b>": "{tr().vis_private_hint}</span>
                    </label>
                    <label class="pref-radio">
                        <input type="radio" name="visibility" prop:checked=move || public.get() on:change=move |_| public.set(true)/>
                        <span><b>{tr().vis_public}</b>": "{tr().vis_public_hint}</span>
                    </label>
                    <div class="modal-actions">
                        <button class="btn primary" disabled=move || name.with(|n| n.trim().is_empty()) on:click=move |_| step.set(2)>{tr().next}</button>
                    </div>
                }.into_any()
            } else {
                view! {
                    <PeoplePicker exclude=exclude on_pick=Callback::new(move |p: UserProfile| people.update(|v| v.push(p)))/>
                    <div class="chips">
                        {move || people.get().into_iter().map(|p| {
                            let id = p.id.clone();
                            view! {
                                <span class="chip"><Avatar user=profile_face(&p) size=20/>{p.display_name.clone()}
                                    <button on:click=move |_| people.update(|v| v.retain(|x| x.id != id))><Icon icon=I::X size=12/></button>
                                </span>
                            }
                        }).collect_view()}
                    </div>
                    <div class="modal-actions">
                        <button class="btn" on:click=move |_| step.set(1)>{tr().back}</button>
                        <button class="btn primary" disabled=move || busy.get() on:click=move |_| create()>
                            {move || if people.with(Vec::is_empty) { tr().skip_for_now } else { tr().create }}
                        </button>
                    </div>
                }.into_any()
            }}
        </Modal>
    }
}

#[derive(Clone, Copy, Default)]
struct DetailsForm {
    name: RwSignal<String>,
    description: RwSignal<String>,
    admin: RwSignal<Option<bool>>,
    error: RwSignal<Option<String>>,
}

impl DetailsForm {
    fn receive(self, snap: RwSignal<Snapshot>, id: &ChatId, result: Result<bridge::ChatDetails, String>) {
        let d = match result {
            Ok(d) => d,
            Err(e) => {
                self.error
                    .set(Some(format!("{}: {}", tr().err_chat_details, ops::in_own_words(&e))));
                return;
            }
        };
        // Refreshing membership must leave unsaved edits on the About tab alone.
        let previous = self.admin.get_untracked();
        if previous.is_none() {
            self.name.set(d.name);
            self.description.set(d.description);
        }
        // The About tab reads this signal. Rebuilding it would lose the caret.
        let admin = d.role == "admin";
        if previous != Some(admin) {
            self.admin.set(Some(admin));
        }
        self.error.set(None);
        // get_chat_members returns at most one page. Only the details give the total.
        let count = u32::try_from(d.member_count).unwrap_or(u32::MAX);
        snap.update(|s| {
            if let Some(ch) = s.chats.iter_mut().find(|ch| &ch.id == id) {
                ch.member_count = count;
            }
        });
    }
}

fn partial_members(total: u32, loaded: Option<usize>) -> bool {
    loaded.is_some_and(|n| n < total as usize)
}

/// Channel details, as in Slack: "About" (name, description, leave) and "Members". The tab is the
/// one of the details pane (see `ops::open_details`), so it comes back with the chat.
#[component]
pub(super) fn ChannelDetailsDialog() -> impl IntoView {
    let c = ctx();
    let initial = c.details.get_untracked().unwrap_or(DetailsTab::About);
    // "Invite" in the call window: the members, with adding people open over them.
    let shown = |tab| {
        if tab == DetailsTab::AddPeople {
            DetailsTab::Members
        } else {
            tab
        }
    };
    let tab = RwSignal::new(shown(initial));
    let adding = RwSignal::new(initial == DetailsTab::AddPeople);
    // Another tab picked, here or by "Invite" in the call window while the details are open.
    Effect::new(move |seen: Option<Option<DetailsTab>>| {
        let now = c.details.get();
        if let (Some(seen), Some(now)) = (seen, now)
            && seen != Some(now)
        {
            tab.set(shown(now));
            if now == DetailsTab::AddPeople {
                adding.set(true);
            }
        }
        now
    });
    let chat_id = c.current.get_untracked();
    let form = DetailsForm::default();
    let DetailsForm {
        name,
        description,
        error,
        ..
    } = form;
    let members: RwSignal<Vec<ChatMember>> = RwSignal::new(vec![]);
    let members_loaded = RwSignal::new(None::<usize>);
    // The members show their presence, as people in the sidebar do: their dots follow the snapshot.
    // Only while their tab is open: reading about the channel asks Telemost about nobody.
    Effect::new(move |_| {
        let shown = matches!(tab.get(), DetailsTab::Members | DetailsTab::AddPeople);
        let people = members.with(|m| m.iter().filter(|_| shown).map(|x| profile_face(&x.profile)).collect());
        ops::show_members(c, people);
    });
    on_cleanup(move || ops::show_members(c, vec![]));
    let confirm_leave = RwSignal::new(false);
    // The member list as it was left in this chat (a profile opened from it, then another chat):
    // its words, and where it was scrolled once the members are in and the details show.
    let kept = ops::members_view(&chat_id);
    let member_query = RwSignal::new(kept.as_ref().map(|(q, _)| q.clone()).unwrap_or_default());
    let scroll_back = StoredValue::new(kept.map(|(_, top)| top).filter(|top| *top > 0));
    let body = NodeRef::<html::Div>::new();
    let of = StoredValue::new(chat_id.clone());
    let keep_members = move || {
        let top = body.get_untracked().map_or(0, |el| el.scroll_top());
        of.with_value(|id| ops::keep_members(id, Some((member_query.get_untracked(), top))));
    };
    Effect::new(move |_| {
        let shown = c.panes.with(|p| matches!(p.last(), Some(Pane::Details(_))));
        if !shown || members.with(Vec::is_empty) {
            return;
        }
        if let Some(top) = scroll_back.get_value() {
            scroll_back.set_value(None);
            request_animation_frame(move || {
                if let Some(el) = body.try_get_untracked().flatten() {
                    el.set_scroll_top(top);
                }
            });
        }
    });
    let kind = c.snap.with_untracked(|s| s.chat(&chat_id).map(|ch| ch.kind.clone()));
    let close = move || ops::close_details(c);
    // Adding people done or given up: back on the members, so that "Invite" opens it again.
    let added = move || {
        adding.set(false);
        if c.details.get_untracked() == Some(DetailsTab::AddPeople) {
            ops::open_details(c, DetailsTab::Members);
        }
    };
    let member_count =
        Memo::new(move |_| of.with_value(|id| c.snap.with(|s| s.chat(id).map_or(0, |ch| ch.member_count))));
    let seq = RwSignal::new(0u32);
    let load = move || {
        if !c.live || seq.is_disposed() {
            return;
        }
        let n = seq.get_untracked().wrapping_add(1);
        seq.set(n);
        error.set(None);
        let id = of.get_value();
        spawn_local(async move {
            let result = bridge::chat_details(&id.0).await;
            // Another membership change may have started a refresh, or the dialog closed.
            if seq.try_get_untracked() != Some(n) {
                return;
            }
            form.receive(c.snap, &id, result);
            let result = bridge::chat_members(&id.0).await;
            if seq.try_get_untracked() != Some(n) {
                return;
            }
            match result {
                Ok(m) => {
                    members_loaded.set(Some(m.len()));
                    members.set(m);
                }
                // Here, with "Try again": the list would look like a chat of nobody.
                Err(e) => error.set(Some(format!("{}: {}", tr().err_load_members, ops::in_own_words(&e)))),
            }
        });
    };
    // Keep the channel title visible while loading or showing a retry.
    c.snap.with_untracked(|s| {
        if let Some(ch) = s.chat(&chat_id) {
            name.set(ch.name.clone());
            description.set(ch.description.clone().unwrap_or_default());
        }
    });
    load();
    let admin = Memo::new(move |_| !c.live || form.admin.get() == Some(true));
    let save = {
        let id = chat_id.clone();
        move || {
            let (id, n, d) = (
                id.clone(),
                name.get_untracked().trim().to_owned(),
                description.get_untracked(),
            );
            if n.is_empty() {
                return;
            }
            spawn_local(async move {
                // Show the name and description as the server saved them.
                let (n, d) = if c.live {
                    match bridge::update_chat(&id.0, &n, &d).await {
                        Ok(saved) => (saved.name, saved.description),
                        Err(e) => return ops::failed(c, tr().err_update_chat, e),
                    }
                } else {
                    (n, d)
                };
                c.snap.update(|s| {
                    if let Some(ch) = s.chats.iter_mut().find(|ch| ch.id == id) {
                        ch.name = n.clone();
                        ch.description = (!d.trim().is_empty()).then(|| d.clone());
                    }
                });
                // Only if this dialog is still open, not one opened again after it was closed.
                if name.try_get_untracked().is_some() {
                    close();
                }
            });
        }
    };
    let leave = {
        let id = chat_id.clone();
        move || {
            close();
            ops::leave_chat(c, id.clone());
        }
    };
    let change = {
        let id = chat_id.clone();
        move |guids: Vec<UserId>, add: bool| {
            if !c.live {
                return c.error.set(Some(tr().in_app_only_groups.into()));
            }
            let id = id.clone();
            spawn_local(async move {
                match bridge::change_members(&id.0, guids.into_iter().map(|g| g.0).collect(), add).await {
                    Ok(()) => load(),
                    Err(e) => ops::failed(c, tr().err_members, e),
                }
            });
        }
    };
    let me = c.snap.with_untracked(|s| s.me.clone());
    let picker_chat = chat_id.clone();
    let exclude = Signal::derive(move || members.with(|m| m.iter().map(|x| x.profile.id.clone()).collect()));
    let title = move || name.with(|n| split_chat_icon(n).1.to_owned());
    let (save2, leave2, change_add, change_rm) = (save.clone(), leave.clone(), change.clone(), change);
    view! {
        <Modal class="details" on_close=Callback::new(move |_| close())>
            <header>
                <h2 class="details-title">
                    {move || kind.clone().map(|kind| {
                        let emoji = name.with(|n| split_chat_icon(n).0.map(str::to_owned));
                        kind_icon(&Mark { kind, emoji }, 20)
                    })}
                    {move || view! { <FitName name=title()/> }}
                </h2>
                <button class="icon-btn" title=tr().close on:click=move |_| close()><Icon icon=I::X/></button>
            </header>
            <nav class="ch-tabs modal-tabs">
                <button class="tab" class:active=move || tab.get() == DetailsTab::About on:click=move |_| ops::open_details(c, DetailsTab::About)>{tr().about_channel}</button>
                <button class="tab" class:active=move || tab.get() == DetailsTab::Members on:click=move |_| ops::open_details(c, DetailsTab::Members)>
                    {move || format!("{} {}", tr().members_tab, member_count.get())}
                </button>
            </nav>
            <div class="details-body" node_ref=body on:scroll=move |_| keep_members()>
                {move || error.get().map(|message| view! {
                    <div class="detail-card">
                        <p class="danger-text">{message}</p>
                        <button class="btn" on:click=move |_| load()>{tr().retry}</button>
                    </div>
                })}
                {move || match tab.get() {
                    DetailsTab::About if c.live && form.admin.get().is_none() => {
                        view! { {move || error.with(Option::is_none).then(|| view! {
                            <p class="audience-note">{tr().loading}</p>
                        })} }.into_any()
                    }
                    DetailsTab::About => {
                        let (save, leave) = (save2.clone(), leave2.clone());
                        view! {
                            <div class="detail-card">
                                <label class="field-label">{tr().channel_name}</label>
                                <input class="text-input" prop:value=move || name.get() disabled=move || !admin.get()
                                    on:input=move |e| name.set(event_target_value(&e))/>
                                <label class="field-label">{tr().channel_description}</label>
                                <textarea class="text-input area" placeholder=tr().no_description prop:value=move || description.get() disabled=move || !admin.get()
                                    on:input=move |e| description.set(event_target_value(&e))></textarea>
                                {move || (!admin.get()).then(|| view! { <p class="pref-hint flush">{tr().only_admins_edit}</p> })}
                                <Show when=move || admin.get()>
                                    <div class="modal-actions"><button class="btn primary" on:click={let save = save.clone(); move |_| save()}>{tr().save}</button></div>
                                </Show>
                            </div>
                            <div class="detail-card">
                                {move || if confirm_leave.get() {
                                    let leave = leave.clone();
                                    view! {
                                        <p>{tr().leave_confirm}</p>
                                        <div class="modal-actions">
                                            <button class="btn" on:click=move |_| confirm_leave.set(false)>{tr().cancel}</button>
                                            <button class="btn danger" on:click=move |_| leave()>{tr().leave_channel}</button>
                                        </div>
                                    }.into_any()
                                } else {
                                    view! { <button class="link danger-text" on:click=move |_| confirm_leave.set(true)>{tr().leave_channel}</button> }.into_any()
                                }}
                            </div>
                        }.into_any()
                    }
                    DetailsTab::Members | DetailsTab::AddPeople => {
                        let (rm, me) = (change_rm.clone(), me.clone());
                        view! {
                            <input class="text-input member-search" placeholder=tr().find_members prop:value=move || member_query.get()
                                on:input=move |e| { member_query.set(event_target_value(&e)); keep_members(); }/>
                            <Show when=move || admin.get()>
                                <button class="member-row add-people-row" on:click=move |_| adding.set(true)>
                                    <span class="pf-icon"><Icon icon=I::Plus size=18/></span>
                                    <span class="dm-name">{tr().add_people}</span>
                                </button>
                            </Show>
                            {move || partial_members(member_count.get(), members_loaded.get())
                                .then(|| view! { <p class="pref-hint">{tr().members_partial}</p> })}
                            <div class="member-list">
                                {move || {
                                    let q = member_query.get().trim().to_lowercase();
                                    members.get().into_iter().filter(move |m| q.is_empty() || m.profile.display_name.to_lowercase().contains(&q)).map(|m| {
                                    let id = m.profile.id.clone();
                                    let removable = admin.get() && id != me;
                                    let (rm, pid, name_id) = (rm.clone(), id.clone(), id.clone());
                                    view! {
                                        <div class="member-row">
                                            // The profile goes over the details, which come back when it closes.
                                            <button class="face-btn" on:click=move |_| ops::open_profile(c, pid.clone())>
                                                <Avatar user=profile_face(&m.profile) size=36 presence=true/>
                                            </button>
                                            <span class="dm-body">
                                                <span class="dm-name">
                                                    <button class="person-link" on:click=move |_| ops::open_profile(c, name_id.clone())>{m.profile.display_name.clone()}</button>
                                                    {(m.role == "admin").then(|| view! { <span class="role-tag">{tr().admin}</span> })}
                                                </span>
                                                <span class="dm-preview">{m.profile.position.clone().unwrap_or_default()}</span>
                                            </span>
                                            {removable.then(|| view! {
                                                <button class="icon-btn" title=tr().remove_from_channel on:click=move |_| rm(vec![id.clone()], false)><Icon icon=I::X size=16/></button>
                                            })}
                                        </div>
                                    }
                                }).collect_view()}}
                            </div>
                        }.into_any()
                    }
                }}
            </div>
        </Modal>
        {move || adding.get().then(|| {
            let add = change_add.clone();
            view! {
                <AddPeopleDialog chat_id=picker_chat.clone() title=Signal::derive(move || name.get()) exclude=exclude
                    on_close=Callback::new(move |_| added())
                    on_add=Callback::new(move |ids: Vec<UserId>| { added(); add(ids, true); })/>
            }
        })}
    }
}

/// "Add people to #channel", as in Slack: a separate dialog on top of the channel details.
#[component]
fn AddPeopleDialog(
    chat_id: ChatId,
    title: Signal<String>,
    exclude: Signal<Vec<UserId>>,
    on_close: Callback<()>,
    on_add: Callback<Vec<UserId>>,
) -> impl IntoView {
    let people: RwSignal<Vec<UserProfile>> = RwSignal::new(vec![]);
    // Esc closes this dialog, not the details under it (the App handler leaves nested dialogs alone).
    scoped_window_listener(ev::keydown, move |e| {
        if e.key() == "Escape" {
            on_close.run(());
        }
    });
    let all_excluded = Signal::derive(move || {
        let mut v = exclude.get();
        v.extend(people.with(|p| p.iter().map(|x| x.id.clone()).collect::<Vec<_>>()));
        v
    });
    let heading = move || format!("{} #{}", tr().add_people_to, title.get());
    view! {
        <Modal nested=true on_close=on_close>
            <header>
                <h2 class="truncate" title=heading>{heading}</h2>
                <button class="icon-btn" title=tr().close on:click=move |_| on_close.run(())><Icon icon=I::X/></button>
            </header>
            <PeoplePicker chat_id=chat_id exclude=all_excluded on_pick=Callback::new(move |p: UserProfile| people.update(|v| v.push(p)))/>
            <div class="chips">
                {move || people.get().into_iter().map(|p| {
                    let id = p.id.clone();
                    view! {
                        <span class="chip"><Avatar user=profile_face(&p) size=20/>{p.display_name.clone()}
                            <button on:click=move |_| people.update(|v| v.retain(|x| x.id != id))><Icon icon=I::X size=12/></button>
                        </span>
                    }
                }).collect_view()}
            </div>
            <div class="modal-actions">
                <button class="btn primary" disabled=move || people.with(Vec::is_empty)
                    on:click=move |_| on_add.run(people.get_untracked().into_iter().map(|p| p.id).collect())>{tr().add_btn}</button>
            </div>
        </Modal>
    }
}

#[component]
pub(super) fn DeleteDialog() -> impl IntoView {
    let c = ctx();
    let close = move || c.confirm_delete.set(None);
    let confirm = move |_| {
        if let Some(m) = c.confirm_delete.get_untracked() {
            ops::delete(c, m);
        }
        close();
    };
    let preview = move || {
        c.confirm_delete
            .get()
            .and_then(|m| c.snap.with(|s| delete_preview(s, &m)))
            .map(|line| view! { <blockquote class="quote message-preview" tabindex="0">{line}</blockquote> })
    };
    view! {
        <Modal class="message-preview-modal" on_close=Callback::new(move |_| close())>
            <header><h2>{tr().delete_message}</h2></header>
            <p>{tr().delete_message_warning}</p>
            {preview}
            <div class="modal-actions">
                <button class="btn" on:click=move |_| close()>{tr().cancel}</button>
                <button class="btn danger" on:click=confirm>{tr().delete}</button>
            </div>
        </Modal>
    }
}

/// "Who read it" for an own group message: the people who reacted, with their reactions, and the
/// people who read it, newest first, as Telemost lists them (`list_reactions`). The demo shows what
/// the message itself knows.
#[component]
pub(super) fn AudienceDialog(msg: Message) -> impl IntoView {
    let c = ctx();
    let close = move || c.audience.set(None);
    let data: RwSignal<Option<Result<bridge::Audience, String>>> = RwSignal::new(None);
    if c.live {
        let m = msg.clone();
        spawn_local(async move {
            let got = bridge::message_audience(&m).await;
            if let Ok(a) = &got {
                // Their photos and names, for the rows and the rest of the window.
                c.snap.update(|s| {
                    for u in a
                        .reads
                        .iter()
                        .map(|r| &r.user)
                        .chain(a.reactions.iter().map(|r| &r.user))
                    {
                        if s.user(&u.id).is_none_or(|known| !known.has_name()) {
                            s.users.retain(|x| x.id != u.id);
                            s.users.push(u.clone());
                        }
                    }
                });
            }
            // The window may be closed by now.
            data.try_set(Some(got));
        });
    } else {
        let a = c.snap.with_untracked(|s| bridge::Audience {
            reads: msg
                .reads
                .iter()
                .flat_map(|r| &r.recent)
                .filter_map(|id| s.user(id).cloned())
                .map(|user| mostik_ipc::Seen { user, ts: msg.ts })
                .collect(),
            reactions: vec![],
        });
        data.set(Some(Ok(a)));
    }
    let chat = msg.chat_id.clone();
    let person = move |user: User, side: AnyView| {
        let (id, name_id) = (user.id.clone(), user.id.clone());
        let name = user.display_name.clone();
        view! {
            <div class="member-row">
                <button class="face-btn" on:click=move |_| { close(); ops::open_profile(c, id.clone()); }>
                    <Avatar user=user size=32/>
                </button>
                <span class="dm-body">
                    <span class="dm-name">
                        <button class="person-link" on:click=move |_| { close(); ops::open_profile(c, name_id.clone()); }>{name}</button>
                    </span>
                </span>
                <span class="audience-side">{side}</span>
            </div>
        }
    };
    view! {
        <Modal on_close=Callback::new(move |_| close())>
            <header><h2>{tr().who_read}</h2></header>
            <div class="audience">
                {move || match data.get() {
                    None => view! { <p class="audience-note">{tr().loading}</p> }.into_any(),
                    Some(Err(e)) => view! { <p class="audience-note">{format!("{}: {}", tr().err_who_read, ops::in_own_words(&e))}</p> }.into_any(),
                    Some(Ok(a)) => {
                        let chat = chat.clone();
                        let reactions = (!a.reactions.is_empty()).then(|| {
                            let rows = a.reactions.clone().into_iter().map(|r| {
                                let glyph = match crate::custom::by_kind(c, &chat, r.kind) {
                                    Some(e) => crate::custom::image(&e, "custom-emoji").into_any(),
                                    None => view! { <span class="emoji">{mostik_core::reactions::emoji(r.kind)}</span> }.into_any(),
                                };
                                person(r.user, glyph)
                            }).collect_view();
                            view! { <div class="sr-title">{tr().reaction_count(a.reactions.len())}</div>{rows} }
                        });
                        let reads = if a.reads.is_empty() {
                            view! { <p class="audience-note">{tr().nobody_read}</p> }.into_any()
                        } else {
                            let rows = a.reads.clone().into_iter().map(|r| {
                                let when = view! { <span class="audience-time" title=crate::time::full(r.ts)>{crate::time::relative(r.ts)}</span> }.into_any();
                                person(r.user, when)
                            }).collect_view();
                            view! { <div class="sr-title">{tr().read_count(a.reads.len())}</div>{rows} }.into_any()
                        };
                        view! { {reactions}{reads} }.into_any()
                    }
                }}
            </div>
            <div class="modal-actions">
                <button class="btn" on:click=move |_| close()>{tr().close}</button>
            </div>
        </Modal>
    }
}

/// Leave-channel confirmation opened from the sidebar menu.
#[component]
pub(super) fn LeaveDialog(id: ChatId) -> impl IntoView {
    let c = ctx();
    let close = move || c.confirm_leave.set(None);
    let title = c
        .snap
        .with_untracked(|s| s.chat(&id).map(|ch| display_title(s, ch)))
        .unwrap_or_default();
    let confirm = move |_| {
        close();
        ops::leave_chat(c, id.clone());
    };
    let heading = tr().leave_title(&title);
    view! {
        <Modal on_close=Callback::new(move |_| close())>
            <header><h2 class="truncate" title=heading>{heading.clone()}</h2></header>
            <p>{tr().leave_confirm}</p>
            <div class="modal-actions">
                <button class="btn" on:click=move |_| close()>{tr().cancel}</button>
                <button class="btn danger" on:click=confirm>{tr().leave_channel}</button>
            </div>
        </Modal>
    }
}

/// The chat of a link the user is not in, as a channel in "Browse channels": its name, members
/// and description, and "Join", which opens it where the link leads. It stays while joining.
#[component]
pub(super) fn JoinLinkDialog(offer: ops::JoinOffer) -> impl IntoView {
    let c = ctx();
    let close = move || {
        if !ops::joining_link() {
            c.join_link.set(None);
        }
    };
    let busy = RwSignal::new(false);
    let ch = offer.linked.chat.clone();
    let name = split_chat_icon(&ch.name).1.to_owned();
    let join = move |_| {
        busy.set(true);
        ops::join_offered(c, offer.clone());
    };
    view! {
        <Modal on_close=Callback::new(move |_| close())>
            <header><h2 class="truncate" title=name.clone()>{name.clone()}</h2></header>
            <div class="browse-row">
                <span class="browse-icon">{kind_icon(&Mark::of(&ch), 16)}</span>
                <span class="dm-body">
                    <span class="dm-preview">
                        {tr().members_count(ch.member_count)}
                        {ch.description.clone().map(|d| format!(" · {d}"))}
                    </span>
                </span>
            </div>
            <p>{tr().link_not_joined}</p>
            <div class="modal-actions">
                <button class="btn" disabled=move || busy.get() on:click=move |_| close()>{tr().cancel}</button>
                <button class="btn primary" disabled=move || busy.get() on:click=join>{tr().join_btn}</button>
            </div>
        </Modal>
    }
}

/// "New section" / "Rename section": the name of an own sidebar section.
#[component]
pub(super) fn FolderDialog(edit: FolderEdit) -> impl IntoView {
    let c = ctx();
    let close = move || c.folder_edit.set(None);
    let renaming = matches!(edit, FolderEdit::Rename(_));
    let initial = match &edit {
        FolderEdit::Rename(id) => c
            .folders
            .with_untracked(|f| f.iter().find(|f| &f.id == id).map(|f| f.name.clone()))
            .unwrap_or_default(),
        FolderEdit::New(_) => String::new(),
    };
    let initial_emoji = match &edit {
        FolderEdit::Rename(id) => c
            .folders
            .with_untracked(|f| f.iter().find(|f| &f.id == id).and_then(|f| f.emoji.clone())),
        FolderEdit::New(_) => None,
    };
    let name = RwSignal::new(initial);
    let emoji = RwSignal::new(initial_emoji);
    let emoji_at: RwSignal<Option<(f64, f64)>> = RwSignal::new(None);
    let field = NodeRef::<html::Input>::new();
    Effect::new(move |_| {
        if let Some(el) = field.get() {
            // Once the value is in: the old name is selected, ready to be typed over.
            set_timeout(
                move || {
                    let _ = el.focus();
                    el.select();
                },
                Duration::ZERO,
            );
        }
    });
    let submit = move || {
        let text = name.get_untracked().trim().to_owned();
        if text.is_empty() {
            return;
        }
        close();
        let emoji = emoji.get_untracked();
        match edit.clone() {
            FolderEdit::Rename(id) => ops::change_folders(c, move |f| {
                if let Some(f) = f.iter_mut().find(|f| f.id == id) {
                    f.name.clone_from(&text);
                    f.emoji.clone_from(&emoji);
                    true
                } else {
                    false
                }
            }),
            FolderEdit::New(chat) => {
                let id = c.folders.with_untracked(|f| folders::new_id(f, ops::random_u64()));
                ops::change_folders(c, move |f| {
                    if !f.iter().any(|folder| folder.id == id) {
                        f.push(folders::Folder {
                            id: id.clone(),
                            name: text.clone(),
                            emoji: emoji.clone(),
                            chats: vec![],
                        });
                    }
                    if let Some(chat) = &chat {
                        folders::move_chat(f, chat, Some(&id), None);
                    }
                    true
                });
            }
        }
    };
    let on_enter = submit.clone();
    view! {
        <Modal on_close=Callback::new(move |_| close())>
            <header><h2>{if renaming { tr().rename_section } else { tr().new_section_title }}</h2></header>
            <label class="field-label">{tr().section_name}</label>
            // The smiley picks the section's emoji, as in Slack.
            <div class="name-input">
                <button class="section-emoji-btn" title=tr().section_emoji
                    on:click=move |e| emoji_at.set(Some(crate::emoji::anchor_of(&e)))>
                    {move || match emoji.get() {
                        Some(e) => view! { <span class="section-emoji">{e}</span> }.into_any(),
                        None => view! { <Icon icon=I::Smile size=18/> }.into_any(),
                    }}
                </button>
                // Telemost refuses a longer name: 400 "invalid bucket_value format".
                <input class="text-input bare" node_ref=field maxlength="18" placeholder=tr().section_name_ph
                    prop:value=move || name.get()
                    on:input=move |e| name.set(event_target_value(&e))
                    on:keydown=move |e: ev::KeyboardEvent| {
                        if e.key() == "Enter" {
                            e.prevent_default();
                            on_enter();
                        }
                    }/>
                {move || emoji.get().is_some().then(|| view! {
                    <button class="icon-btn section-emoji-clear" title=tr().remove_emoji on:click=move |_| emoji.set(None)>
                        <Icon icon=I::X size=14/>
                    </button>
                })}
            </div>
            {move || emoji_at.get().map(|at| view! {
                <crate::emoji::EmojiPicker source=crate::emoji::Source::Text anchor=(at.0 + 324.0, at.1)
                    on_close=Callback::new(move |_| emoji_at.set(None))
                    on_pick=Callback::new(move |glyph: String| {
                        emoji_at.set(None);
                        crate::emoji::remember(crate::emoji::Source::Text, &glyph);
                        emoji.set(Some(glyph));
                    })/>
            })}
            <div class="modal-actions">
                <button class="btn" on:click=move |_| close()>{tr().cancel}</button>
                <button class="btn primary" disabled=move || name.with(|n| n.trim().is_empty()) on:click=move |_| submit()>
                    {if renaming { tr().save } else { tr().create }}
                </button>
            </div>
        </Modal>
    }
}

#[component]
pub(super) fn AboutDialog() -> impl IntoView {
    let c = ctx();
    view! {
        <Modal on_close=Callback::new(move |_| c.about.set(false))>
            <header>
                <h2>{tr().about_title}</h2>
                <button class="icon-btn" title=tr().close on:click=move |_| c.about.set(false)>
                    <Icon icon=I::X/>
                </button>
            </header>
            <p><b>{tr().about_bold}</b></p>
            <p>{tr().about_trademarks}</p>
            <p>{tr().about_protocol}</p>
            <p class="muted">{tr().version(env!("CARGO_PKG_VERSION"))}</p>
        </Modal>
    }
}

/// "Invite" in the call window of a call with no group chat the user adds people to: the people
/// picked each get a direct message with the link of the call, through the queue of their chat,
/// and the dialog closes. "Copy link" is there for inviting some other way: the backend writes the
/// clipboard, and where it cannot, the link is shown selected, to copy by hand (#76).
#[component]
pub(super) fn CallInviteDialog(to: CallInvite) -> impl IntoView {
    let c = ctx();
    let CallInvite {
        url,
        exclude,
        not_admin,
        call,
        era,
    } = to;
    let url = StoredValue::new(url);
    let people: RwSignal<Vec<UserProfile>> = RwSignal::new(vec![]);
    // Whether "Copy link" put the link in the clipboard; `None` before it is pressed.
    let copied = RwSignal::new(None::<bool>);
    let close = move || c.call_invite.set(None);
    let all_excluded = Signal::derive(move || {
        let mut v = exclude.clone();
        v.extend(people.with(|p| p.iter().map(|x| x.id.clone()).collect::<Vec<_>>()));
        v
    });
    let invite = move |_| {
        let picked = people.get_untracked();
        if picked.is_empty() {
            return;
        }
        // Names and photos for the direct chats made on the way, as from "New message".
        c.snap.update(|s| {
            for p in &picked {
                if s.user(&p.id).is_none() {
                    s.users.push(profile_face(p));
                }
            }
        });
        let link = url.get_value();
        close();
        ops::invite_to_call(c, call, era, link, picked);
    };
    // The backend writes the clipboard where the page may not (#76); where it does not (Wayland,
    // macOS), the page does, right in the click, as in "Report a bug". Once the backend has said no,
    // the page goes first: a click later is still the user's. The link of a call that is over (or of
    // another account's) is copied by neither: the dialog goes, as it does when the call ends.
    let copy = move |_| {
        let link = url.get_value();
        let page_write = || {
            let write = window().navigator().clipboard().write_text(&link);
            async move { wasm_bindgen_futures::JsFuture::from(write).await.is_ok() }
        };
        if copied.get_untracked() == Some(false) {
            let write = page_write();
            return spawn_local(async move {
                copied.try_set(Some(write.await));
            });
        }
        let link = link.clone();
        spawn_local(async move {
            let done = match bridge::copy_call_link(&link).await {
                Ok(()) => true,
                Err(e) if e == mostik_ipc::cmd::CALL_NOT_OPEN => {
                    leptos::logging::warn!("copy_call_link: {e}");
                    if c.call_invite
                        .with_untracked(|i| i.as_ref().is_some_and(|i| i.url == link))
                    {
                        c.call_invite.set(None);
                    }
                    return;
                }
                Err(e) => {
                    leptos::logging::warn!("copy_call_link: {e}");
                    let write = window().navigator().clipboard().write_text(&link);
                    wasm_bindgen_futures::JsFuture::from(write).await.is_ok()
                }
            };
            // The dialog may be closed by now.
            copied.try_set(Some(done));
        });
    };
    let field = NodeRef::<html::Input>::new();
    Effect::new(move |_| {
        if let Some(el) = field.get() {
            // Once the value is in: selected, ready for Ctrl+C.
            set_timeout(
                move || {
                    let _ = el.focus();
                    el.select();
                },
                Duration::ZERO,
            );
        }
    });
    view! {
        <Modal class="call-invite" backdrop_class="call-invite-backdrop" on_close=Callback::new(move |_| close())>
            <header>
                <h2>{tr().call_invite_title}</h2>
                <button class="icon-btn" title=tr().close on:click=move |_| close()><Icon icon=I::X/></button>
            </header>
            {not_admin.then(|| view! { <p>{tr().call_invite_not_admin}</p> })}
            <PeoplePicker in_org=true exclude=all_excluded on_pick=Callback::new(move |p: UserProfile| people.update(|v| v.push(p)))/>
            <div class="chips">
                {move || people.get().into_iter().map(|p| {
                    let id = p.id.clone();
                    // Namesakes told apart by their title, as in the search results.
                    view! {
                        <span class="chip" title=p.position.clone().or(p.email.clone())><Avatar user=profile_face(&p) size=20/>{p.display_name.clone()}
                            <button on:click=move |_| people.update(|v| v.retain(|x| x.id != id))><Icon icon=I::X size=12/></button>
                        </span>
                    }
                }).collect_view()}
            </div>
            <p class="muted">{tr().call_invite_hint}</p>
            {move || (copied.get() == Some(false)).then(|| view! {
                <p>{tr().call_link_not_copied}</p>
                <input class="call-link-field" readonly node_ref=field prop:value=url.get_value()
                    on:focus=|e| { event_target::<web_sys::HtmlInputElement>(&e).select(); }/>
            })}
            <div class="modal-actions">
                <button class="link call-invite-copy" on:click=copy>
                    {move || match copied.get() {
                        Some(true) => tr().link_copied,
                        _ => tr().copy_link,
                    }}
                </button>
                <button class="btn primary" disabled=move || people.with(Vec::is_empty) on:click=invite>
                    {tr().call_invite_btn}
                </button>
            </div>
        </Modal>
    }
}

/// "Report a bug": a warning that the report is public before the browser takes the user to
/// GitHub, where the issue opens with the version and system filled in. The window closes once the
/// browser is started; if it cannot be, the link is shown to copy. "Copy link" stays at hand: on
/// Linux a started `xdg-open` counts as success even if no browser comes up after it.
#[component]
pub(super) fn BugReportDialog() -> impl IntoView {
    let c = ctx();
    let url = RwSignal::new(None::<String>);
    // What went wrong, as the dialog says it: no link, or no browser for it.
    let failed = RwSignal::new(None::<&'static str>);
    // The browser is being started.
    let opening = RwSignal::new(false);
    // Whether "Copy link" put the link in the clipboard; `None` before it is pressed.
    let copied = RwSignal::new(None::<bool>);
    let close = move || c.bug_report.set(false);
    spawn_local(async move {
        match bridge::bug_report().await {
            Ok(link) => url.try_set(Some(link)).map(drop),
            Err(e) => {
                leptos::logging::warn!("bug report: {e}");
                failed.try_set(Some(tr().bug_no_link)).map(drop)
            }
        };
    });
    let open = move |_| {
        let Some(link) = url.get_untracked() else { return };
        opening.set(true);
        failed.set(None);
        spawn_local(async move {
            let result = bridge::open_url(&link).await;
            // Closed meanwhile: the dialog open now, if any, is another one.
            if opening.try_set(false).is_some() {
                return;
            }
            match result {
                Ok(()) => close(),
                Err(e) => {
                    leptos::logging::warn!("bug report: {e}");
                    failed.set(Some(tr().bug_no_browser));
                }
            }
        });
    };
    let copy = move |_| {
        let Some(link) = url.get_untracked() else { return };
        let write = window().navigator().clipboard().write_text(&link);
        spawn_local(async move {
            let done = wasm_bindgen_futures::JsFuture::from(write).await.is_ok();
            copied.try_set(Some(done));
        });
    };
    // The browser did not start: the link is for opening by hand.
    let manual = move || failed.get() == Some(tr().bug_no_browser);
    view! {
        <Modal class="bug-report" on_close=Callback::new(move |_| close())>
            <header>
                <h2>{tr().report_bug}</h2>
                <button class="icon-btn" title=tr().close on:click=move |_| close()>
                    <Icon icon=I::X/>
                </button>
            </header>
            <p>{tr().bug_intro}</p>
            <p class="muted">{tr().bug_public}</p>
            {move || failed.get().map(|e| view! { <p class="danger-text">{e}</p> })}
            {move || manual().then(|| view! {
                <input class="bug-link" readonly prop:value=move || url.get().unwrap_or_default()
                    on:focus=|e| { event_target::<web_sys::HtmlInputElement>(&e).select(); }/>
            })}
            <div class="modal-actions">
                <button class="link bug-copy" disabled=move || url.with(Option::is_none) on:click=copy>
                    {move || match copied.get() {
                        None => tr().copy_link,
                        Some(true) => tr().link_copied,
                        Some(false) => tr().copy_failed,
                    }}
                </button>
                <button class="btn primary" disabled=move || url.with(Option::is_none) || opening.get() on:click=open>
                    {tr().bug_open}
                </button>
            </div>
        </Modal>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_or_cleared_queries_invalidate_pending_picker_results() {
        Owner::new().with(|| {
            let picker = PickerSearch::default();
            for q in ["i", "", "  "] {
                let pending = picker.change("iva".into()).unwrap();
                assert_eq!(picker.change(q.into()), None);
                assert_ne!(picker.seq.try_get_untracked(), Some(pending));
                assert!(picker.results.get().is_empty());
            }
        });
    }

    #[test]
    fn only_a_loaded_page_shorter_than_the_server_total_is_partial() {
        assert!(!partial_members(500, None));
        assert!(partial_members(500, Some(200)));
        assert!(!partial_members(200, Some(200)));
        assert!(!partial_members(0, Some(0)));
    }

    #[test]
    fn details_retry_fills_fields_once_and_membership_refresh_keeps_the_server_total() {
        Owner::new().with(|| {
            let snap = RwSignal::new(mostik_core::mock::demo(0));
            let id = snap.with(|s| s.chats[0].id.clone());
            let form = DetailsForm::default();
            let details = |member_count| {
                Ok(bridge::ChatDetails {
                    name: "Team".into(),
                    description: "About".into(),
                    role: "admin".into(),
                    member_count,
                })
            };
            form.receive(snap, &id, Err("offline".into()));
            assert!(form.error.get().unwrap().contains("offline"));
            assert_eq!(form.admin.get(), None);
            form.receive(snap, &id, details(500));
            assert_eq!(form.error.get(), None);
            assert_eq!(form.admin.get(), Some(true));
            assert_eq!(form.name.get(), "Team");
            let renders = Memo::new(move |previous: Option<&usize>| {
                let _ = form.admin.get();
                previous.copied().unwrap_or_default() + 1
            });
            assert_eq!(renders.get(), 1);
            form.name.set("New".into());
            form.description.set("Unsaved".into());
            form.receive(snap, &id, details(501));
            assert_eq!(renders.get(), 1);
            assert_eq!(form.name.get(), "New");
            assert_eq!(form.description.get(), "Unsaved");
            assert_eq!(snap.with(|s| s.chat(&id).unwrap().member_count), 501);
        });
    }
}

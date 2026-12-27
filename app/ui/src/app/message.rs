//! A message in the feed: its row, read marks, reactions, forwarded and replied messages, the reply
//! bar, attachments and the message menu.

use leptos::ev;
use leptos::html;
use leptos::prelude::*;
use mostik_core::markup::Me;
use mostik_core::*;

use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::settings::MessageStyle;
use crate::{bridge, ops, time};

use super::avatar::{Avatar, display_title, status_badge};
use super::composer::InlineEditor;
use super::feed::{Touch, feed_names, feed_person, feed_receipts, feed_role, touch_of};
use super::file_kind::FileIcon;
use super::state::{Ctx, CtxMenu, CtxTarget, close_menus, ctx, selected_in_message, wants_native_menu};
use super::text::render_text;
use super::viewer::{Gallery, Shown};

/// Avatars under a message with a thread, as in Slack.
const MAX_THREAD_FACES: usize = 5;

/// A message in the feed. Its parts follow `msg` each on its own, so a change rebuilds only what
/// changed: a new reaction keeps the text selected in the message and an open reaction picker.
#[component]
pub(super) fn MessageRow(
    #[prop(into)] msg: Signal<Message>,
    #[prop(into)] grouped: Signal<bool>,
    /// Continues the chain of consecutive messages by one author (the "Separated" style).
    #[prop(into)]
    chained: Signal<bool>,
    /// Ends that chain: the "Separated" style shows the avatar and the bubble's tail here.
    #[prop(into)]
    chain_end: Signal<bool>,
    #[prop(optional)] in_thread: bool,
    /// A copy outside the loaded history (an old pinned message): it is only shown. What changes a
    /// message (reactions, the menu, its thread) works on the loaded ones, so it is not offered.
    #[prop(optional)]
    detached: bool,
    /// What the user is at in it, as its feed tells.
    #[prop(optional, into)]
    touch: Option<Signal<Touch>>,
) -> impl IntoView {
    let c = ctx();
    let names = feed_names(c);
    // What never changes in a message: where it is and who wrote it.
    let (chat_id, ts, author_id, thread_parent) =
        msg.with_untracked(|m| (m.chat_id.clone(), m.ts, m.author.clone(), m.thread_parent));
    let (me_name, me_id) = c.snap.with_untracked(|s| {
        (
            s.user(&s.me).map(|u| u.display_name.clone()).unwrap_or_default(),
            s.me.clone(),
        )
    });
    let mine = author_id == me_id;
    // Direct chats and the chat with oneself are personal; all other chats show who wrote.
    let personal = c.snap.with_untracked(|s| {
        s.chat(&chat_id)
            .is_some_and(|ch| matches!(ch.kind, ChatKind::Direct { .. } | ChatKind::Notes))
    });
    let key = (chat_id.clone(), ts);
    // Who sent the attachments and when: the image viewer's header.
    let from = (author_id.clone(), ts);
    // Only what the line shows of the author: their presence changes as they write, and the
    // avatar would be built again and blink.
    let author = feed_person(c, &author_id);
    // The read tick in the message itself, as in Telegram: two checks when read, one while not
    // yet read, for the user's own messages where Telemost tells reads.
    let read_mark = {
        let me_id = me_id.clone();
        let chat = feed_receipts(c, &chat_id);
        Memo::new(move |_| {
            if !mine || !c.settings.with(|s| s.show_read_receipts) {
                return None;
            }
            let chat = chat.get()?;
            msg.with(|m| {
                receipts::read_status_of(&chat.kind, chat.peer_seen_ts, chat.member_count, &me_id, m)
                    .map(|status| status.is_read())
            })
        })
    };
    let text = Memo::new(move |_| msg.with(|m| (m.text.clone(), m.edited)));
    let important = Memo::new(move |_| msg.with(|m| m.important));
    // A reply shows the original above its text; forwarded messages go below it.
    let replied = Memo::new(move |_| msg.with(|m| m.reply_to().cloned()));
    let forwarded = Memo::new(move |_| {
        msg.with(|m| match m.reply_to() {
            Some(_) => vec![],
            None => m.forwarded.clone(),
        })
    });
    let attachments = Memo::new(move |_| msg.with(|m| m.attachments.clone()));
    // Pictures shown in the feed (not files, and not links when inline media is off).
    let inline_images = Memo::new(move |_| {
        c.settings.with(|s| s.inline_media) && attachments.with(|a| a.iter().any(|x| x.kind == AttachmentKind::Image))
    });
    // Pictures with a caption: the caption (and the time) gets a bubble below the grid, as in Telegram.
    let has_caption =
        Memo::new(move |_| inline_images.get() && text.with(|(t, edited)| !t.trim().is_empty() || *edited));
    let media = Memo::new(move |_| msg.with(|m| m.media.clone()));
    let reactions = Memo::new(move |_| msg.with(|m| m.reactions.clone()));
    // What the user may do in the chat, as far as known: a channel they only read takes no
    // reactions, say. It may change while the message shows.
    let role = feed_role(c, &chat_id);
    let can = move |right: Right| role.get().is_none_or(|r| r.can(right));
    let thread = Memo::new(move |_| msg.with(|m| m.thread.clone().filter(|t| !in_thread && t.reply_count > 0)));
    // A small thread's count may hold deleted replies only: one known to is set right before it shows, the
    // others are asked for with their line in view (see `thread_check`).
    {
        let chat = chat_id.clone();
        Effect::new(move |_| {
            if let Some(t) = thread.get() {
                ops::settle_thread(c, &chat, ts, &t);
            }
        });
    }
    let mentions_me = {
        let (me_id, me_name) = (me_id.clone(), me_name.clone());
        Memo::new(move |_| {
            let me = Me {
                id: &me_id.0,
                name: &me_name,
            };
            !mine && text.with(|(t, _)| names.with(|n| n.with(|who| mostik_core::markup::mentions_me(t, who, me))))
        })
    };
    let touch = touch.unwrap_or_else(|| touch_of(c, chat_id.clone(), ts, in_thread).into());
    let editing = Memo::new(move |_| touch.get().editing);

    let open_thread = move |_| ops::open_thread(c, ts);
    let show_profile = {
        let id = author_id.clone();
        move |_| ops::open_profile(c, id.clone())
    };
    // A right click on the name or avatar opens the person menu, not the message menu.
    let user_ctx = move |e: ev::MouseEvent| {
        e.prevent_default();
        e.stop_propagation();
        c.picker.set(None);
        c.ctx_menu.set(Some(CtxMenu {
            x: e.client_x() as f64,
            y: e.client_y() as f64,
            target: CtxTarget::User(author_id.clone()),
        }));
    };
    // The full time on hover, as in Slack, and whether an own message has been read: written into
    // `data-tip` as the pointer comes, so the rows do not follow every change of the reads. The tip
    // shows after half a second.
    let time_tip = move |e: ev::MouseEvent| {
        if let Some(el) = e
            .current_target()
            .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
        {
            let _ = el.set_attribute("data-tip", &time_tip_text(c, &msg.get_untracked()));
        }
    };
    let gutter = {
        let (show_profile, user_ctx) = (show_profile.clone(), user_ctx.clone());
        move || {
            let separated = c.settings.with(|s| s.message_style == MessageStyle::Separated);
            if !separated && grouped.get() {
                return view! {
                    <span class="msg-hover-time" data-tip-delay="500" on:mouseover=time_tip>
                        <span class="msg-hover-hm">{time::hm(ts)}</span>
                        <ReadMark read=read_mark size=12/>
                    </span>
                }
                .into_any();
            }
            // In the "Separated" style only the last message of a chain shows its author's face.
            if separated && !chain_end.get() {
                return ().into_any();
            }
            let size = if separated { 28 } else { 36 };
            match author.get() {
                Some(u) => view! { <button class="face-btn" on:click=show_profile.clone() on:contextmenu=user_ctx.clone()><Avatar user=u size=size status=!separated/></button> }.into_any(),
                None => view! { <span class="avatar unknown"></span> }.into_any(),
            }
        }
    };
    let header = move || {
        let separated = c.settings.with(|s| s.message_style == MessageStyle::Separated);
        // In the "Separated" style only the first message of a chain names its sender.
        let show = if separated {
            !personal && !chained.get()
        } else {
            !grouped.get()
        };
        show.then(|| {
            let author = author.get();
            let name = author
                .as_ref()
                .map_or_else(|| tr().user.to_owned(), |u| u.display_name.clone());
            let robot = author.as_ref().is_some_and(|u| u.is_robot);
            view! {
                <div class="msg-head">
                    <button class="msg-author" on:click=show_profile.clone() on:contextmenu=user_ctx.clone()>{name}</button>
                    {author.as_ref().and_then(status_badge)}
                    {robot.then(|| view! { <span class="app-tag">{tr().bot}</span> })}
                    <span class="msg-head-time">
                        <span class="msg-time" data-tip-delay="500" on:mouseover=time_tip>{time::hm(ts)}</span>
                        <ReadMark read=read_mark/>
                    </span>
                </div>
            }
        })
    };
    let important_label = move || {
        important.get().then(|| {
            view! { <div class="important-label"><Icon icon=I::Bookmark size=12/><span>{tr().important}</span></div> }
        })
    };
    // Like "Pinned to this conversation" in Slack.
    let pinned = Memo::new(move |_| thread_parent.is_none() && touch.get().pinned);
    let pinned_label = move || {
        pinned.get().then(|| {
            view! { <div class="important-label pinned-label"><Icon icon=I::Pin size=12/><span>{tr().pinned_label}</span></div> }
        })
    };
    let reply_block = {
        let chat = chat_id.clone();
        move || {
            replied
                .get()
                .map(|f| view! { <ReplyBlock f=f chat=chat.clone() thread_parent=thread_parent/> })
        }
    };
    let forwarded_blocks = move || {
        forwarded
            .get()
            .into_iter()
            .map(|f| view! { <ForwardedBlock f=f/> })
            .collect_view()
    };
    // The text is parsed again only when it changes, or the names it may mention do.
    let body = {
        let (me_id, me_name) = (me_id.clone(), me_name.clone());
        move || {
            text.with(|(t, edited)| {
                let me = Me {
                    id: &me_id.0,
                    name: &me_name,
                };
                let body = names.with(|n| n.with(|who| render_text(t, who, me, *edited)));
                (!t.is_empty() || *edited).then(|| view! { <div class="msg-text">{body}</div> })
            })
        }
    };
    let reactions_view = {
        let (key, chat_id) = (key.clone(), chat_id.clone());
        move || {
            let list = reactions.get();
            (!list.is_empty()).then(|| {
                let key = key.clone();
                view! {
                    <div class="reactions">
                        {list.into_iter().map(|r| {
                            let kind = r.kind;
                            let custom = crate::custom::by_kind(c, &chat_id, kind);
                            let title = c.snap.with_untracked(|s| reaction_title(s, &r, custom.as_ref()));
                            // Follows the set: it may arrive after the message, and an emoji may be renamed.
                            let (chat, glyph) = (chat_id.clone(), r.emoji.clone());
                            let glyph = move || match crate::custom::by_kind(c, &chat, kind) {
                                // The button's tooltip says who reacted: the image has none to cover it.
                                Some(e) => crate::custom::image_untitled(&e, "custom-emoji").into_any(),
                                None if mostik_core::custom_emoji::is_custom_reaction(kind) => {
                                    view! { <span class="emoji">"▫️"</span> }.into_any()
                                }
                                None => view! { <span class="emoji">{glyph.clone()}</span> }.into_any(),
                            };
                            view! {
                                <button class=if r.mine { "reaction mine" } else { "reaction" }
                                    title=title disabled=detached || !can(Right::SendReactions)
                                    on:click=move |_| msg.with_untracked(|m| ops::toggle_reaction(c, m, kind))>
                                    {glyph}
                                    <span class="count">{r.count}</span>
                                </button>
                            }
                        }).collect_view()}
                        {(!detached && can(Right::SendReactions)).then(|| view! {
                            <button class="reaction add" title=tr().add_reaction on:click=move |e| { c.picker_at.set(crate::emoji::anchor_of(&e)); c.picker.set(Some(key.clone())) }>
                                <Icon icon=I::SmilePlus size=16/>
                            </button>
                        })}
                    </div>
                }
            })
        }
    };
    // Built once the message has a thread: its parts follow the thread each on its own.
    let has_thread = Memo::new(move |_| thread.with(Option::is_some));
    let thread_view = {
        let chat = chat_id.clone();
        move || {
            has_thread
                .get()
                .then(|| view! { <ThreadLine chat=chat.clone() parent=ts thread=thread detached=detached/> })
        }
    };
    let threaded = !in_thread && chat_id.has_threads();
    let reply_btn = move || {
        threaded.then(|| {
            view! {
                <Show when=move || can(Right::WriteToThread)>
                    <button data-tip=tr().reply_in_thread aria-label=tr().reply_in_thread on:click=open_thread>
                        <Icon icon=I::Threads size=16/>
                    </button>
                </Show>
            }
        })
    };
    let important_tip = move || {
        if important.get() {
            tr().unmark_important
        } else {
            tr().mark_important
        }
    };
    let picker_open = Memo::new(move |_| touch.get().picker);
    // The buttons show under the pointer only: they are built as it first comes, not for every row of a long
    // history.
    let visited = RwSignal::new(false);
    let actions = {
        let key = key.clone();
        move || {
            let key = key.clone();
            (!detached && visited.get()).then(|| view! {
                <div class="msg-actions">
                    <Show when=move || can(Right::SendReactions)>
                        <button data-tip=tr().reaction aria-label=tr().reaction on:click={
                            let key = key.clone();
                            move |e| { c.picker_at.set(crate::emoji::anchor_of(&e)); c.picker.set(Some(key.clone())) }
                        }><Icon icon=I::SmilePlus size=16/></button>
                    </Show>
                    {reply_btn}
                    <Show when=move || can(Right::MarkAsImportant)>
                        <button data-tip=important_tip aria-label=important_tip
                            on:click=move |_| msg.with_untracked(|m| ops::toggle_important(c, m))>
                            <Icon icon=I::Bookmark size=16/>
                        </button>
                    </Show>
                    // "More" is the same menu as the right click, under the button; at the window edge it opens upwards.
                    // Pressing it keeps the text selected in the message, for "Quote selection".
                    <button data-tip=tr().more aria-label=tr().more
                        on:mousedown=|e: ev::MouseEvent| e.prevent_default() on:click=move |e: ev::MouseEvent| {
                        c.picker.set(None);
                        let (x, y) = e
                            .current_target()
                            .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
                            .map_or((e.client_x() as f64, e.client_y() as f64), |el| {
                                let r = el.get_bounding_client_rect();
                                (r.right(), r.bottom() + 4.0)
                            });
                        let quote = selected_in_message(ts);
                        c.ctx_menu.set(Some(CtxMenu { x, y, target: CtxTarget::Message { msg: Box::new(msg.get_untracked()), mine, quote, in_thread } }));
                    }><Icon icon=I::Kebab size=16/></button>
                </div>
            })
        }
    };
    // In the "Separated" style the time and the read tick sit in the bubble itself, after its text.
    let meta = move || {
        view! {
            <div class="msg-meta">
                <span class="msg-time" data-tip-delay="500" on:mouseover=time_tip>{time::hm(ts)}</span>
                <ReadMark read=read_mark/>
            </div>
        }
    };
    // A right click on a message opens the same menu as "More", but at the cursor, as in Slack.
    // Selected text of the message keeps this menu: it offers to quote or copy the selection.
    let on_ctx = move |e: ev::MouseEvent| {
        let quote = selected_in_message(ts);
        if detached || editing.get_untracked() || (quote.is_none() && wants_native_menu(&e)) {
            return;
        }
        e.prevent_default();
        c.picker.set(None);
        c.ctx_menu.set(Some(CtxMenu {
            x: e.client_x() as f64,
            y: e.client_y() as f64,
            target: CtxTarget::Message {
                msg: Box::new(msg.get_untracked()),
                mine,
                quote,
                in_thread,
            },
        }));
    };

    view! {
        <div class=move || {
            let mut cls = String::from("msg chat-msg");
            let touch = touch.get();
            let separated = c.settings.with(|s| s.message_style == MessageStyle::Separated);
            if mine { cls.push_str(" own"); }
            if personal { cls.push_str(" personal"); }
            if inline_images.get() && !touch.editing {
                cls.push_str(" has-images");
                if has_caption.get() {
                    cls.push_str(" has-caption");
                }
            }
            if media.with(|m| matches!(m, Some(Media::Sticker(_)))) {
                cls.push_str(" has-sticker");
            }
            if grouped.get() { cls.push_str(" grouped"); }
            if separated && chained.get() { cls.push_str(" chained"); }
            if separated && chain_end.get() { cls.push_str(" chain-end"); }
            if mentions_me.get() { cls.push_str(" mention-me"); }
            if important.get() { cls.push_str(" important"); }
            if touch.editing { cls.push_str(" editing"); }
            if touch.picker || touch.menu { cls.push_str(" active"); }
            if touch.highlight { cls.push_str(" highlight"); }
            cls
        } data-ts=ts.to_string() on:contextmenu=on_ctx
            on:mouseover=move |_| if !visited.get_untracked() { visited.set(true) }>
            {important_label}
            {pinned_label}
            <div class="msg-row">
                <div class="msg-gutter">{gutter}</div>
                <div class="msg-content">
                    {header}
                    {reply_block}
                    <div class="msg-caption">
                        // The editor depends on `editing` only: changes of the message do not rebuild it.
                        {move || if editing.get() {
                            view! { <InlineEditor msg=msg.get_untracked()/> }.into_any()
                        } else {
                            body.clone().into_any()
                        }}
                        {meta}
                    </div>
                    {move || media.get().map(|m| view! { <MediaView media=m/> })}
                    {forwarded_blocks}
                    {move || view! { <Attachments list=attachments.get() from=from.clone()/> }}
                    {reactions_view}
                    {thread_view}
                </div>
            </div>
            {actions}
            <Show when=move || picker_open.get()>
                <ReactionPicker msg=msg/>
            </Show>
        </div>
    }
}

/// The read tick of an own message, as in Telegram: one check while it is not read yet, two when
/// someone has read it. Nothing when there are no receipts (another's message, a channel, notes).
#[component]
fn ReadMark(#[prop(into)] read: Signal<Option<bool>>, #[prop(default = 14)] size: u32) -> impl IntoView {
    move || {
        read.get().map(|is_read| {
            let (icon, class) = if is_read {
                (I::CheckCheck, "msg-mark read")
            } else {
                (I::Check, "msg-mark")
            };
            view! { <span class=class><Icon icon=icon size=size/></span> }
        })
    }
}

/// The line under a message with a thread, as in Slack: the faces of the latest people who
/// replied, the count of replies and when the last one came. Telemost does not say who replied:
/// the line in view has them asked for while its replies are not loaded (see `ops::want_faces`).
#[component]
fn ThreadLine(chat: ChatId, parent: Timestamp, thread: Memo<Option<ThreadSummary>>, detached: bool) -> impl IntoView {
    let c = ctx();
    // Who replied follows the replies, loaded or found by a page; their faces follow the people, a
    // profile that comes later too. The loaded replies come from one index of the chat, not a pass
    // over the snapshot for each line, and a change of presence only looks the people up again.
    let ids = {
        let key = (chat.clone(), parent);
        Memo::new(move |_| {
            thread.with(|t| {
                let Some(t) = t else { return vec![] };
                let whole = c
                    .thread_pages
                    .with(|all| all.get(&key).is_some_and(ops::ThreadPages::whole));
                c.reply_index.with(|loaded| {
                    let loaded = loaded.get(&parent).map_or(&[][..], Vec::as_slice);
                    c.found_faces
                        .with(|found| ops::faces(t, loaded, found.get(&key), whole))
                })
            })
        })
    };
    let people = Memo::new(move |_| {
        // Made for this line alone outside a feed: a person's face is followed while they are in the line.
        ids.with(|ids| ids.iter().map(|id| feed_person(c, id)).collect::<Vec<_>>())
    });
    let faces = Memo::new(move |_| {
        let known = |people: &Vec<Memo<Option<User>>>| {
            people
                .iter()
                .filter_map(|u| u.get())
                .take(MAX_THREAD_FACES)
                .collect::<Vec<_>>()
        };
        people.with(known)
    });
    let node = NodeRef::<html::Button>::new();
    // Not for a copy outside the loaded history: what is asked for goes to the feed's message.
    if !detached {
        let shown = super::sight::follow(node);
        // Whether the line is counted among those in view (`ops::line_shown`).
        let counted = StoredValue::new(false);
        let key = (chat.clone(), parent);
        // Asked again as the connection comes back.
        Effect::new(move |_| {
            let now = shown.get();
            if counted.get_value() != now {
                counted.set_value(now);
                ops::line_shown(&key, now);
            }
            if now
                && c.online.get()
                && let Some(t) = thread.get()
            {
                // Its page brings who replied too: asked first.
                ops::check_thread(c, key.clone(), &t);
                ops::want_faces(c, key.clone(), &t);
            }
        });
        let key = (chat.clone(), parent);
        on_cleanup(move || {
            if counted.try_get_value() == Some(true) {
                ops::line_shown(&key, false);
            }
        });
    }
    let count = Memo::new(move |_| thread.with(|t| t.as_ref().map_or((0, 0), |t| (t.reply_count, t.last_reply_ts))));
    view! {
        <button class="thread-summary" node_ref=node disabled=detached on:click=move |_| ops::open_thread(c, parent)>
            <span class="thread-faces">
                // A face that comes does not build the others again: their photos would blink.
                <For each=move || faces.get()
                    key=|u| (u.id.clone(), u.display_name.clone(), u.avatar.clone())
                    let:u>
                    <Avatar user=u size=24/>
                </For>
            </span>
            <span class="thread-count">{move || tr().replies(count.get().0)}</span>
            <span class="thread-last">{move || tr().last_reply(&time::relative(count.get().1))}</span>
            <span class="thread-open">{tr().open_thread}</span>
            <Icon icon=I::ChevronRight size=14/>
        </button>
    }
}

/// The hover tip of a message's time, as in Slack: the full date and time and, for an own message
/// someone has read, "(read)" after it in a direct chat. In a group, how many of the members have
/// read it and the latest of them by name, as the reaction tip names people (#49): in a chat of
/// 200, one reader and everyone must not look the same. Telemost names the latest three only.
fn time_tip_text(c: Ctx, msg: &Message) -> String {
    let full = time::full(msg.ts);
    match read_status(c, msg) {
        Some(receipts::ReadStatus::Read {
            count,
            recent,
            everyone,
        }) if count > 0 => {
            let (others, names) = c.snap.with_untracked(|s| {
                // The members besides the author; unknown while the chat has not said.
                let others = s
                    .chat(&msg.chat_id)
                    .map(|ch| ch.member_count.saturating_sub(1))
                    .filter(|n| *n > 0);
                let names: Vec<String> = recent
                    .iter()
                    .filter(|u| **u != s.me)
                    .filter_map(|u| s.user(u).filter(|u| u.has_name()).map(|u| u.display_name.clone()))
                    .collect();
                (others, names)
            });
            let mut tip = format!("{full}\n{}", tr().read_by(count, others, everyone));
            if !names.is_empty() {
                let more = count.saturating_sub(names.len() as u32);
                tip.push('\n');
                tip.push_str(&tr().readers(&names, more));
            }
            tip
        }
        Some(r) if r.is_read() => format!("{full} {}", tr().read_mark),
        _ => full,
    }
}

/// What can be told about the reads of an own message, when the user wants read receipts. The
/// loaded copy is the fresher one: counters change while a menu or a tip is not shown.
fn read_status(c: Ctx, msg: &Message) -> Option<receipts::ReadStatus> {
    if !c.settings.with_untracked(|s| s.show_read_receipts) {
        return None;
    }
    c.snap.with_untracked(|s| {
        let m = s
            .messages
            .iter()
            .find(|m| m.chat_id == msg.chat_id && m.ts == msg.ts)
            .unwrap_or(msg);
        receipts::read_status(s.chat(&msg.chat_id)?, &s.me, m)
    })
}

/// Reaction tooltip: who reacted, as in Slack. Telemost names only the latest people, so the
/// rest are counted; with nobody known it falls back to the reaction's name.
fn reaction_title(s: &Snapshot, r: &Reaction, custom: Option<&mostik_core::custom_emoji::CustomEmoji>) -> String {
    let names: Vec<String> = r
        .users
        .iter()
        .filter(|u| **u != s.me)
        .filter_map(|u| s.user(u).filter(|u| u.has_name()).map(|u| u.display_name.clone()))
        .collect();
    let more = r
        .count
        .saturating_sub(u32::from(r.mine))
        .saturating_sub(names.len() as u32);
    if names.is_empty() && !r.mine {
        return match custom {
            Some(e) => mostik_core::custom_emoji::caption(&e.name),
            None if mostik_core::custom_emoji::is_custom_reaction(r.kind) => tr().unknown_custom_emoji.to_owned(),
            None => reactions::name(r.kind).unwrap_or("").to_owned(),
        };
    }
    tr().reacted(&names, more, r.mine)
}

/// Forwarded message, like a "shared message" in Slack: a bar on the left, author, text and origin.
#[component]
pub(super) fn ForwardedBlock(f: Forwarded) -> impl IntoView {
    let c = ctx();
    let (author, me_name, me_id, chat) = c.snap.with_untracked(|s| {
        (
            s.user(&f.author).cloned(),
            s.user(&s.me).map(|u| u.display_name.clone()).unwrap_or_default(),
            s.me.clone(),
            f.chat_id
                .as_ref()
                .and_then(|id| s.chat(id))
                .map(|ch| (ch.id.clone(), display_title(s, ch), ch.kind.clone())),
        )
    });
    let name = author
        .as_ref()
        .map(|u| u.display_name.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| f.author_name.clone());
    let face = author.unwrap_or_else(|| User::named(f.author.clone(), name.clone()));
    let author_id = f.author.clone();
    // Like the message's own text, it follows the names it mentions and the emoji set.
    let names = feed_names(c);
    let text = (!f.text.is_empty()).then(|| {
        let text = f.text.clone();
        move || {
            let me = Me {
                id: &me_id.0,
                name: &me_name,
            };
            names.with(|n| n.with(|who| render_text(&text, who, me, false)))
        }
    });
    let ts = f.ts;
    let footer = chat.map(|(id, title, kind)| {
        let prefix = if matches!(kind, ChatKind::Group { .. } | ChatKind::Broadcast) {
            "#"
        } else {
            ""
        };
        view! {
            <div class="fwd-footer">
                <button class="link" on:click=move |_| ops::jump_to_message(c, id.clone(), ts, None)>
                    {tr().posted_in(&format!("{prefix}{title}"))}
                </button>
                <span>" | "{time::relative(ts)}</span>
            </div>
        }
    });
    view! {
        <div class="fwd">
            <button class="fwd-head person-link" on:click=move |_| ops::open_profile(c, author_id.clone())>
                <Avatar user=face size=20/><b>{name}</b>
            </button>
            {text.map(|text| view! { <div class="msg-text">{text}</div> })}
            {f.media.clone().map(|m| view! { <MediaView media=m/> })}
            <Attachments list=f.attachments.clone() from=(f.author.clone(), f.ts)/>
            {footer}
        </div>
    }
}

/// What a message is besides text and attachments, in the feed: a voice message, a sticker.
#[component]
fn MediaView(media: Media) -> impl IntoView {
    match media {
        Media::Voice(v) => view! { <super::voice::VoiceCard voice=v/> }.into_any(),
        Media::Sticker(s) => view! { <StickerView sticker=s/> }.into_any(),
        // Its text says so.
        Media::Unsupported => ().into_any(),
    }
}

/// A sticker: its picture from Telemost's public host, unless pictures are off in the feed (then
/// the word). The browser demo has no pictures and shows a stand-in.
#[component]
fn StickerView(sticker: Sticker) -> impl IntoView {
    let c = ctx();
    let inline = c.settings.with_untracked(|s| s.inline_media);
    match sticker.url("middle") {
        Some(src) if c.live && inline => {
            view! { <img class="sticker" src=src alt=tr().sticker title=tr().sticker loading="lazy"/> }.into_any()
        }
        _ if !c.live => view! { <div class="sticker stand-in" title=tr().sticker>"🐱"</div> }.into_any(),
        _ => view! { <div class="msg-text sticker-word">{format!("🖼 {}", tr().sticker)}</div> }.into_any(),
    }
}

/// [`Media`] in one line of a list.
fn media_line(media: &Media) -> String {
    match media {
        Media::Voice(v) => super::voice::voice_line(v),
        Media::Sticker(_) => tr().sticker.to_owned(),
        Media::Unsupported => mostik_core::UNSUPPORTED_TEXT.to_owned(),
    }
}

/// A message in one line of a list: its text without markup, else what it is (a voice message),
/// else the text of the message it forwards or what that one is (`↪ …`), else 📎 for attachments
/// alone.
pub(super) fn message_preview(s: &Snapshot, m: &Message) -> String {
    let text = s.plain(&m.text);
    match m.forwarded.first() {
        _ if !text.is_empty() => text,
        _ if m.media.is_some() => m.media.as_ref().map(media_line).unwrap_or_default(),
        Some(f) => {
            let text = s.plain(&f.text);
            match &f.media {
                Some(media) if text.is_empty() => format!("↪ {}", media_line(media)),
                _ => format!("↪ {text}"),
            }
        }
        None if !m.attachments.is_empty() => "📎".to_owned(),
        None => text,
    }
}

/// The delete dialog's quote, so the user sees which message goes: its text without markup, else
/// its first attachment, else what it forwards (`↪ …`); `None` when there is nothing to show.
pub(super) fn delete_preview(s: &Snapshot, m: &Message) -> Option<String> {
    let text = s.plain(&m.text);
    let line = if !text.trim().is_empty() {
        text
    } else if let Some(media) = &m.media {
        media_line(media)
    } else if let Some(a) = attachment_line(&m.attachments) {
        a
    } else {
        let f = m.forwarded.first()?;
        let text = s.plain(&f.text);
        let what = if !text.trim().is_empty() {
            text
        } else if let Some(media) = &f.media {
            media_line(media)
        } else {
            attachment_line(&f.attachments)?
        };
        format!("↪ {what}")
    };
    Some(line.chars().take(200).collect())
}

/// The first attachment in one line: 🖼 or 📄 and its name.
fn attachment_line(attachments: &[Attachment]) -> Option<String> {
    attachments.first().map(|a| match a.kind {
        AttachmentKind::Image => format!("🖼 {}", a.name),
        AttachmentKind::File => format!("📄 {}", a.name),
    })
}

/// One line about the message a reply answers: the quoted fragment, else its text without markup,
/// else what it is (a voice message), else its first attachment; a deleted message has none of them.
fn reply_snippet(
    s: &Snapshot,
    quote: Option<&str>,
    text: &str,
    media: Option<&Media>,
    attachments: &[Attachment],
) -> String {
    let line = match quote.filter(|q| !q.trim().is_empty()) {
        Some(q) => q.to_owned(),
        None if !text.trim().is_empty() => s.mention_names().with(|who| mostik_core::markup::plain(text, who)),
        None if media.is_some() => media.map(media_line).unwrap_or_default(),
        None => attachment_line(attachments).unwrap_or_else(|| tr().reply_deleted.to_owned()),
    };
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Author's name for a reply: the known person, else the name Telemost sent with the original.
fn reply_author(s: &Snapshot, id: &UserId, sent_name: &str) -> String {
    s.user(id)
        .map(|u| u.display_name.clone())
        .filter(|n| !n.is_empty())
        .or_else(|| Some(sent_name.to_owned()).filter(|n| !n.is_empty()))
        .unwrap_or_else(|| tr().user.to_owned())
}

/// The message a reply answers, above the reply's text, as in Telemost: author and the quoted
/// fragment or the start of the text. A click scrolls the feed to the original.
#[component]
fn ReplyBlock(f: Forwarded, chat: ChatId, thread_parent: Option<Timestamp>) -> impl IntoView {
    let c = ctx();
    let (name, line) = c.snap.with_untracked(|s| {
        (
            reply_author(s, &f.author, &f.author_name),
            reply_snippet(s, f.quote.as_deref(), &f.text, f.media.as_ref(), &f.attachments),
        )
    });
    let ts = f.ts;
    let quoted = f.quote.is_some();
    view! {
        <button class=if quoted { "reply-ref quoted" } else { "reply-ref" } title=tr().go_to_original
            on:click=move |_| ops::jump_to_message(c, chat.clone(), ts, thread_parent)>
            <span class="reply-author">{name}</span>
            <span class="reply-line">{line}</span>
        </button>
    }
}

/// The bar above the field while the user replies: to whom, what, and × to cancel.
#[component]
pub(super) fn ReplyBar(target: ops::ReplyTarget) -> impl IntoView {
    let c = ctx();
    let key = super::drafts::DraftKey::field(target.msg.chat_id.clone(), target.msg.thread_parent);
    let m = &target.msg;
    let (name, line) = c.snap.with_untracked(|s| {
        (
            reply_author(s, &m.author, ""),
            reply_snippet(s, target.quote.as_deref(), &m.text, m.media.as_ref(), &m.attachments),
        )
    });
    let label = if target.quote.is_some() {
        tr().quoting(&name)
    } else {
        tr().replying_to(&name)
    };
    view! {
        <div class="reply-bar">
            <Icon icon=I::Reply size=16/>
            <div class="reply-bar-body">
                <span class="reply-author">{label}</span>
                <span class="reply-line">{line}</span>
            </div>
            <button class="icon-btn" title=tr().cancel_reply on:click=move |_| super::drafts::set_reply(c, &key, None)>
                <Icon icon=I::X size=14/>
            </button>
        </div>
    }
}

pub(super) fn human_size(bytes: u64) -> String {
    tr().size(bytes)
}

/// The attachments of a message `from` its author at its time: pictures in a gallery (or as
/// links), videos with a player, files as cards. A picture opens in the viewer, which pages through
/// the message's pictures.
#[component]
fn Attachments(list: Vec<Attachment>, from: (UserId, Timestamp)) -> impl IntoView {
    let c = ctx();
    (!list.is_empty()).then(|| {
        let inline = c.settings.with_untracked(|s| s.inline_media);
        // Videos follow the setting as it changes: a player is not left in a message after it is
        // turned off. A memo of its own, so that other settings do not make the players anew.
        let inline_videos = Memo::new(move |_| c.settings.with(|s| s.inline_media));
        let pictures: std::sync::Arc<[Shown]> = list
            .iter()
            .filter(|a| a.kind == AttachmentKind::Image)
            .map(|a| Shown {
                file: a.clone(),
                from: Some(from.clone()),
            })
            .collect();
        // The `n`-th picture of the message in the viewer.
        let open = move |n: usize| {
            c.lightbox.set(Some(Gallery {
                items: pictures.clone(),
                index: n,
            }))
        };
        let mut picture = 0;
        let mut next_picture = move || {
            picture += 1;
            picture - 1
        };
        let (images, files): (Vec<_>, Vec<_>) = list
            .into_iter()
            .partition(|a| a.kind == AttachmentKind::Image && inline);
        let image_count = images.len();
        let single = image_count == 1;
        // A neat, filled grid in the "Separated" style: 2 columns for 2 and 4 pictures, 3 for
        // the rest, with the last row stretched to fill it (as albums do in Telegram).
        let grid = match image_count {
            0 | 1 => String::new(),
            2 | 4 => " grid grid-2".to_owned(),
            n if n % 3 == 1 => " grid grid-3 grid-last-1".to_owned(),
            n if n % 3 == 2 => " grid grid-3 grid-last-2".to_owned(),
            _ => " grid grid-3".to_owned(),
        };
        view! {
            <div class=format!("images{grid}")>
                {images.into_iter().map(|a| {
                    let (n, open) = (next_picture(), open.clone());
                    // Original proportions, at most 360×240 (a single image) or 160×160 (a gallery).
                    let (max_w, max_h) = if single { (360.0, 240.0) } else { (160.0, 160.0) };
                    let (w, h) = if a.width > 0 && a.height > 0 {
                        let k = (max_w / a.width as f64).min(max_h / a.height as f64).min(1.0);
                        (a.width as f64 * k, a.height as f64 * k)
                    } else {
                        (max_w, max_h)
                    };
                    let src = if c.live { bridge::file_url(&a.file_id, Some("middle")) } else { String::new() };
                    let full = if c.live { bridge::file_url(&a.file_id, None) } else { String::new() };
                    let (real_w, real_h) = (a.width, a.height);
                    let img = NodeRef::<html::Img>::new();
                    // Telemost's "middle" preview of a very wide or tall image is a crop of its centre:
                    // then the original is shown, otherwise the box shows a magnified piece of it.
                    let check_preview = move |_| {
                        let Some(el) = img.get_untracked() else { return };
                        if real_w == 0 || real_h == 0 || el.natural_height() == 0 || !el.src().contains("size=") {
                            return;
                        }
                        let preview = f64::from(el.natural_width()) / f64::from(el.natural_height());
                        if (preview / (real_w as f64 / real_h as f64) - 1.0).abs() > 0.05 {
                            el.set_src(&full);
                        }
                    };
                    view! {
                        // The press keeps the focus and caret where they are: the viewer gives them back.
                        <button class="image" style:width=format!("{w:.0}px") style:height=format!("{h:.0}px") title=a.name.clone()
                            on:mousedown=|e: ev::MouseEvent| e.prevent_default() on:click=move |_| open(n)>
                            <img node_ref=img src=src alt=a.name.clone() loading="lazy" on:load=check_preview/>
                        </button>
                    }
                }).collect_view()}
            </div>
            {files.into_iter().map(|a| {
                if a.kind == AttachmentKind::Image {
                    // Images outside the feed: a link with the name, they open in the viewer.
                    let (n, open) = (next_picture(), open.clone());
                    return view! {
                        <button class="image-link" on:mousedown=|e: ev::MouseEvent| e.prevent_default()
                            on:click=move |_| open(n)>
                            {format!("🖼 {}", a.name)}
                        </button>
                    }.into_any();
                }
                // A video plays in the message, as in Slack; with pictures shown as links, it is a file.
                if super::video::is_video(&a) {
                    return (move || if inline_videos.get() {
                        view! { <super::video::VideoCard file=a.clone()/> }.into_any()
                    } else {
                        file_card(c, a.clone()).into_any()
                    }).into_any();
                }
                file_card(c, a).into_any()
            }).collect_view()}
        }
    })
}

/// An attachment as a file: its icon, name and size; a press saves it.
fn file_card(c: super::state::Ctx, a: Attachment) -> impl IntoView {
    let file = a.clone();
    let download = move |_| super::downloads::save(c, &file);
    view! {
        <button class="file-card" title=tr().download on:click=download>
            <FileIcon name=a.name.clone()/>
            <span class="file-meta">
                <span class="file-name">{a.name.clone()}</span>
                <span class="file-size">{human_size(a.size)}</span>
            </span>
        </button>
    }
}

/// Reaction picker: the full list of Telemost reactions with search, like the emoji picker in Slack.
#[component]
fn ReactionPicker(msg: Signal<Message>) -> impl IntoView {
    let c = ctx();
    let chat = msg.with_untracked(|m| m.chat_id.clone());
    // The message as it is at the pick: its reactions may have changed while the picker was open.
    let on_pick = Callback::new(move |key: String| {
        c.picker.set(None);
        if let Ok(kind) = key.parse::<u64>() {
            msg.with_untracked(|m| ops::toggle_reaction(c, m, kind));
        }
    });
    view! {
        <crate::emoji::EmojiPicker source=crate::emoji::Source::Reactions anchor=c.picker_at.get_untracked()
            custom=untrack(|| crate::custom::for_chat(c, &chat)) can_add=c.live on_pick=on_pick on_close=Callback::new(move |_| c.picker.set(None))/>
    }
}

/// Message menu items shared by the "More" button and the right click, like "More actions" in Slack.
pub(super) fn message_menu_items(
    c: Ctx,
    msg: Message,
    mine: bool,
    quote: Option<String>,
    in_pane: bool,
) -> impl IntoView {
    let (m_edit, m_del, m_unread, m_link, m_fwd, m_pin) = (
        msg.clone(),
        msg.clone(),
        msg.clone(),
        msg.clone(),
        msg.clone(),
        msg.clone(),
    );
    let in_thread = msg.thread_parent.is_some();
    let pinned = c.snap.with_untracked(|s| s.chat(&msg.chat_id).and_then(|ch| ch.pinned)) == Some(msg.ts);
    // A reply goes to the field it is opened in: the thread's in the pane.
    let (may_reply, may_edit) = c.snap.with_untracked(|s| {
        s.chat(&msg.chat_id)
            .map_or((true, true), |ch| (ch.can_post(in_pane), ch.can(Right::EditMessage)))
    });
    let may_edit = may_edit && msg.editable();
    let copy = |text: String| {
        let _ = window().navigator().clipboard().write_text(&text);
    };
    // Replies go to messages, not to notes; as in Telemost, they lead the menu. Not for the message the
    // thread is under, in the thread: a reply to it would go to the field of the chat, not to the one there.
    let replies = (!msg.is_note() && may_reply && (in_thread || !in_pane)).then(|| {
        let (m_reply, m_quote) = (msg.clone(), msg.clone());
        let selected = quote.clone();
        view! {
            <button class="menu-icon-item" on:click=move |_| { close_menus(c); ops::start_reply(c, m_reply.clone(), None); }>
                {menu_item(I::Reply, tr().reply)}
            </button>
            {selected.map(|q| view! {
                <button class="menu-icon-item" on:click=move |_| { close_menus(c); ops::start_reply(c, m_quote.clone(), Some(q.clone())); }>
                    {menu_item(I::Quote, tr().quote_selection)}
                </button>
            })}
            <div class="menu-sep"></div>
        }
    });
    // Who read an own group message, as far as Telemost tells it.
    let audience = matches!(read_status(c, &msg), Some(receipts::ReadStatus::Read { .. })).then(|| {
        let m = msg.clone();
        view! {
            <button class="menu-icon-item" on:click=move |_| { close_menus(c); c.audience.set(Some(m.clone())); }>
                {menu_item(I::Check, tr().who_read)}
            </button>
        }
    });
    // The plugins' items, before your own message's edit and delete.
    let plugin_items = super::plugins::plugin_menu_items(c, &msg, in_pane);
    view! {
        {replies}
        {audience}
        // Telemost does not make your own message unread, so the item is only for others' messages.
        {(!in_thread && !mine).then(|| view! {
            <button class="menu-icon-item" on:click=move |_| { close_menus(c); ops::mark_unread(c, &m_unread); }>
                {menu_item(I::MarkUnread, tr().mark_unread)}
            </button>
        })}
        <button class="menu-icon-item" on:click=move |_| { close_menus(c); super::menus::copy_link_text(c, &ops::message_link(&m_link)); }>
            {menu_item(I::Link, tr().copy_link)}
        </button>
        // With text of the message selected, the selection, as "Copy" does anywhere else.
        <button class="menu-icon-item" on:click=move |_| {
            close_menus(c);
            copy(quote.clone().unwrap_or_else(|| match msg.media.as_ref().and_then(Media::voice) {
                // A voice message's text is what Telemost made of the speech.
                Some(v) if msg.text.is_empty() => v.text.clone(),
                _ => c.snap.with_untracked(|s| s.mention_names().with(|who| mostik_core::markup::ids_to_names(&msg.text, who).0)),
            }));
        }>{menu_item(I::Copy, tr().copy_text)}</button>
        <div class="menu-sep"></div>
        <button class="menu-icon-item" on:click=move |_| { close_menus(c); c.forwarding.set(Some(m_fwd.clone())); }>
            {menu_item(I::Forward, tr().forward_message)}
        </button>
        {(!in_thread).then(|| view! {
            <button class="menu-icon-item" on:click=move |_| { close_menus(c); ops::pin_message(c, &m_pin, !pinned); }>
                {if pinned { menu_item(I::PinOff, tr().unpin_message) } else { menu_item(I::Pin, tr().pin_message) }}
            </button>
        })}
        {plugin_items}
        {mine.then(|| view! {
            <div class="menu-sep"></div>
            {may_edit.then(|| view! {
                <button class="menu-icon-item" on:click=move |_| {
                    close_menus(c);
                    // The edit before it is still on its way: this one would undo it.
                    if ops::edit_saving(c, &m_edit) {
                        return;
                    }
                    c.editing_in_thread.set(in_pane);
                    c.editing.set(Some(m_edit.clone()));
                }>{menu_item(I::Pencil, tr().edit)}</button>
            })}
            <button class="menu-icon-item danger" on:click=move |_| {
                close_menus(c);
                c.confirm_delete.set(Some(m_del.clone()));
            }>{menu_item(I::Trash, tr().delete_message)}</button>
        })}
    }
}

/// A menu item with its icon, as in Slack's message menu.
fn menu_item(icon: I, label: &'static str) -> impl IntoView {
    view! { <Icon icon=icon size=16/><span>{label}</span> }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_row_tracks_its_id_through_updates_and_removals() {
        Owner::new().with(|| {
            let mut first: ops::Outgoing = serde_json::from_value(serde_json::json!({
                "id": "a", "chat": "chat", "text": "first", "text_part": 0,
                "attempts": 1, "ts": 1, "options": {}
            }))
            .unwrap();
            let second = first.clone();
            first.id = "before".into();
            let outbox = RwSignal::new(vec![first, second.clone()]);
            let row = outgoing_row(outbox, second.id.clone());
            let rendered = Memo::new(move |count: Option<&usize>| {
                row.track();
                count.copied().unwrap_or(0) + 1
            });
            assert_eq!(rendered.get_untracked(), 1);
            outbox.update(|o| o[0].failed = Some("offline".into()));
            outbox.update(|o| {
                o.remove(0);
            });
            assert_eq!(rendered.get_untracked(), 1);
            assert_eq!(row.get_untracked(), Some(second));
            outbox.update(|o| o[0].text = "remaining".into());
            assert_eq!(rendered.get_untracked(), 2);
            assert_eq!(row.get_untracked().unwrap().text, "remaining");
            outbox.update(Vec::clear);
            assert!(row.get_untracked().is_none());
        });
    }

    #[test]
    fn upload_changes_and_unreadable_originals_are_localized() {
        let why = format!("report.pdf: {}", mostik_ipc::cmd::FILE_CHANGED);
        assert_eq!(failure_reason(&why), format!("report.pdf: {}", tr().file_changed));
        assert_eq!(
            ops::in_own_words(mostik_ipc::cmd::INVALID_ORIGINAL),
            tr().invalid_original
        );
    }

    #[test]
    fn a_file_telemost_did_not_take_is_named_with_why() {
        let why = format!("nine.bin: {}", mostik_ipc::cmd::FILE_TOO_LARGE);
        assert_eq!(failure_reason(&why), format!("nine.bin: {}", tr().file_too_large));
        let why = format!("a: b.png: {}409)", mostik_ipc::cmd::UPLOAD_REJECTED);
        assert_eq!(
            failure_reason(&why),
            format!("a: b.png: {}", tr().upload_rejected("409"))
        );
    }

    #[test]
    fn connection_failure_names_the_file_in_the_ui_language() {
        assert_eq!(failure_reason(mostik_ipc::cmd::UPLOAD_OFFLINE), tr().upload_offline);
        assert_eq!(failure_reason(mostik_ipc::cmd::RECONNECTING), tr().upload_offline);
        assert_eq!(ops::in_own_words(mostik_ipc::cmd::RECONNECTING), tr().offline);
        assert_eq!(failure_reason(mostik_ipc::cmd::CONNECTION_CLOSED), tr().upload_offline);
        assert_eq!(failure_reason("session expired"), "session expired");
        let why = format!("a: b.png: {}", mostik_ipc::cmd::UPLOAD_OFFLINE);
        assert_eq!(failure_reason(&why), format!("a: b.png: {}", tr().upload_offline));
    }

    fn message(text: &str, attachments: Vec<Attachment>, forwarded: Vec<Forwarded>) -> Message {
        Message {
            chat_id: ChatId("general".into()),
            ts: 1,
            author: UserId("anna".into()),
            text: text.into(),
            thread_parent: None,
            edited: false,
            important: false,
            reactions: vec![],
            thread: None,
            seq_no: 0,
            attachments,
            forwarded,
            call: None,
            system: None,
            media: None,
            personal_mention: false,
            reads: None,
        }
    }

    fn attachment(kind: AttachmentKind, name: &str) -> Attachment {
        Attachment {
            kind,
            file_id: "f".into(),
            name: name.into(),
            size: 1,
            width: 0,
            height: 0,
            video: None,
        }
    }

    fn forwarded(text: &str, attachments: Vec<Attachment>) -> Forwarded {
        Forwarded {
            author: UserId("boris".into()),
            author_name: "Boris".into(),
            ts: 0,
            chat_id: None,
            text: text.into(),
            attachments,
            quote: None,
            media: None,
            reply: false,
        }
    }

    #[test]
    fn delete_preview_describes_a_message_without_text() {
        let s = mostik_core::mock::demo(1_794_300_000_000_000);
        let preview = |m: Message| delete_preview(&s, &m);
        let pdf = || vec![attachment(AttachmentKind::File, "report.pdf")];
        assert_eq!(preview(message("**Hi**", pdf(), vec![])).as_deref(), Some("Hi"));
        assert_eq!(preview(message("", pdf(), vec![])).as_deref(), Some("📄 report.pdf"));
        let image = vec![attachment(AttachmentKind::Image, "image.png")];
        assert_eq!(preview(message(" ", image, vec![])).as_deref(), Some("🖼 image.png"));
        let fwd = vec![forwarded("Plan", vec![])];
        assert_eq!(preview(message("", vec![], fwd)).as_deref(), Some("↪ Plan"));
        let fwd = vec![forwarded("", pdf())];
        assert_eq!(preview(message("", vec![], fwd)).as_deref(), Some("↪ 📄 report.pdf"));
        assert_eq!(preview(message("", vec![], vec![forwarded("", vec![])])), None);
        assert_eq!(preview(message("", vec![], vec![])), None);
        // A forwarded voice message or sticker has no text: it says what it is.
        let sticker = Forwarded {
            media: Some(Media::Sticker(Sticker {
                id: "a".into(),
                set_id: "b".into(),
            })),
            ..forwarded("", vec![])
        };
        let line = format!("↪ {}", tr().sticker);
        assert_eq!(preview(message("", vec![], vec![sticker.clone()])), Some(line.clone()));
        assert_eq!(message_preview(&s, &message("", vec![], vec![sticker])), line);
    }
}

/// Messages on their way in the open chat, or in its open thread for the thread
/// pane, at the end of the feed: the sender, the text and each file with how far its upload has
/// got, as the official client shows them. A click on the circle of a file cancels it; a message
/// that failed says so, with "Retry" and "Remove".
#[component]
pub(super) fn Outbox(#[prop(optional)] in_thread: bool) -> impl IntoView {
    let c = ctx();
    let here = Memo::new(move |_| {
        let chat = c.current.get();
        let thread = if in_thread { c.thread.get() } else { None };
        if in_thread && thread.is_none() {
            return vec![];
        }
        c.outbox.with(|o| {
            o.iter()
                .filter(|m| m.chat == chat && m.thread == thread)
                .map(|m| m.id.clone())
                .collect::<Vec<_>>()
        })
    });
    view! {
        <For each=move || here.get() key=|id| id.clone() children=move |id| {
            view! { <OutgoingRow id=id/> }
        }/>
    }
}

/// Why a sending failed, in the interface's language where the backend's words are known.
fn failure_reason(why: &str) -> String {
    if matches!(
        why,
        mostik_ipc::cmd::UPLOAD_OFFLINE | mostik_ipc::cmd::RECONNECTING | mostik_ipc::cmd::CONNECTION_CLOSED
    ) {
        return tr().upload_offline.to_owned();
    }
    // Telemost refused the file itself (empty, or of a kind it does not take): a retry cannot help.
    if let Some(name) = why
        .strip_suffix(mostik_ipc::cmd::FILE_REFUSED)
        .and_then(|n| n.strip_suffix(": "))
    {
        return tr().file_refused(name);
    }
    if let Some((name, status)) = why.rsplit_once(mostik_ipc::cmd::UPLOAD_REJECTED)
        && let (Some(name), Some(status)) = (name.strip_suffix(": "), status.strip_suffix(')'))
    {
        return format!("{name}: {}", tr().upload_rejected(status));
    }
    let known = [
        (mostik_ipc::cmd::FILE_TOO_LARGE, tr().file_too_large),
        (mostik_ipc::cmd::UPLOAD_OFFLINE, tr().upload_offline),
        (mostik_ipc::cmd::UPLOAD_STALLED, tr().upload_stalled),
        (mostik_ipc::cmd::FILE_CHANGED, tr().file_changed),
        (mostik_ipc::cmd::FILE_REATTACH, tr().file_reattach),
        (mostik_ipc::cmd::DISK_FULL, tr().disk_full),
        (mostik_ipc::cmd::DISK_BAD_DESTINATION, tr().disk_bad_destination),
        (mostik_ipc::cmd::DISK_FILE_TOO_LARGE, tr().disk_file_too_large),
    ];
    known
        .into_iter()
        .find_map(|(theirs, ours)| {
            let name = why.strip_suffix(theirs)?.strip_suffix(": ")?;
            Some(format!("{name}: {ours}"))
        })
        .unwrap_or_else(|| ops::in_own_words(why))
}

/// A progress event for another row need not clone this one's text, reply or attachments.
fn outgoing_row(outbox: RwSignal<Vec<ops::Outgoing>>, id: String) -> Memo<Option<ops::Outgoing>> {
    Memo::new_owning(move |previous: Option<Option<ops::Outgoing>>| {
        let previous = previous.flatten();
        outbox.with(|rows| {
            let current = rows.iter().find(|m| m.id == id);
            if previous.as_ref() == current {
                (previous, false)
            } else {
                (current.cloned(), true)
            }
        })
    })
}

/// One [`ops::Outgoing`] message.
#[component]
fn OutgoingRow(id: String) -> impl IntoView {
    let c = ctx();
    let me = c.snap.with_untracked(|s| s.user(&s.me).cloned());
    let name = me.as_ref().map(|u| u.display_name.clone()).unwrap_or_default();
    let personal = c.snap.with_untracked(|s| {
        s.chat(&c.current.get_untracked())
            .is_some_and(|ch| matches!(ch.kind, ChatKind::Direct { .. } | ChatKind::Notes))
    });
    let face = move || {
        let size = if c.settings.with(|s| s.message_style == MessageStyle::Separated) {
            28
        } else {
            36
        };
        me.clone().map(|u| view! { <Avatar user=u size=size/> })
    };
    let row = outgoing_row(c.outbox, id);
    view! {
        // A pending message stands alone until sent: its bubble carries its own tail.
        <div class=if personal { "msg chat-msg outgoing own personal chain-end" } else { "msg chat-msg outgoing own chain-end" }>
            <div class="msg-row">
                <div class="msg-gutter">{face}</div>
                {move || row.get().map(|out| outgoing_content(c, out, &name))}
            </div>
        </div>
    }
}

fn outgoing_content(c: Ctx, out: ops::Outgoing, name: &str) -> impl IntoView + use<> {
    let is_text = out.is_text();
    let failed = out.failed;
    let status = match &failed {
        Some(_) => view! { <span class="out-status failed">{tr().not_sent}</span> }.into_any(),
        None => view! { <span class="out-status">{tr().sending}</span> }.into_any(),
    };
    let text = (!out.text.trim().is_empty()).then(|| {
        let who = c.snap.with_untracked(|s| s.mention_names());
        let me = c.snap.with_untracked(|s| s.me.clone());
        let body = who.with(|who| render_text(&out.text, who, Me { id: &me.0, name }, false));
        view! { <div class="msg-text">{body}</div> }
    });
    let id = out.id.clone();
    let files = out
        .files
        .iter()
        .map(|f| {
            let (id, path) = (id.clone(), f.file.path.clone());
            let total = f.file.size.max(1);
            let share = (f.sent.min(total) as f64 / total as f64).clamp(0.0, 1.0);
            // A circle of radius 9: its length is 2πr.
            let length = 2.0 * std::f64::consts::PI * 9.0;
            let dash = format!("{:.1} {length:.1}", share * length);
            let can_cancel = !f.cancelled && !f.done() && failed.is_none();
            // A message that was not sent can go without any of its files: one uploaded whole may
            // still be the one Telemost refused.
            let can_remove = !f.cancelled && failed.is_some();
            let (remove_id, remove_path) = (id.clone(), path.clone());
            let ring = view! {
                <svg class="out-ring" viewBox="0 0 24 24" width="24" height="24">
                    <circle class="out-ring-track" cx="12" cy="12" r="9"/>
                    <circle class="out-ring-fill" cx="12" cy="12" r="9" stroke-dasharray=dash transform="rotate(-90 12 12)"/>
                    {can_cancel.then(|| view! { <path class="out-ring-x" d="M9 9l6 6M15 9l-6 6"/> })}
                </svg>
            };
            view! {
                <div class="file-card out-file" class:cancelled=f.cancelled>
                    <FileIcon name=f.file.name.clone()/>
                    <span class="file-meta">
                        <span class="file-name">{mostik_core::plain_file_name(&f.file.name)}</span>
                        <span class="file-size">{if f.cancelled { tr().upload_cancelled.to_owned() } else { human_size(f.file.size) }}</span>
                    </span>
                    {if can_cancel {
                        view! {
                            <button class="out-cancel" title=tr().cancel_upload on:click=move |_| ops::cancel_file(c, &id, &path)>{ring}</button>
                        }.into_any()
                    } else if can_remove {
                        view! {
                            <button class="icon-btn out-remove" title=tr().remove on:click=move |_| ops::remove_failed_file(c, &remove_id, &remove_path)>
                                <Icon icon=I::X size=16/>
                            </button>
                        }.into_any()
                    } else {
                        view! { <span class="out-cancel">{ring}</span> }.into_any()
                    }}
                </div>
            }
        })
        .collect_view();
    let attempts = out.attempts;
    let actions = failed.map(|why| {
        let (retry, edit, remove) = (id.clone(), id.clone(), id.clone());
        // A text by itself goes back into its field, once that is empty.
        let edit = is_text.then(|| {
            let (editable, in_thread) = (edit.clone(), out.thread.is_some());
            view! {
                <button class="btn small" disabled=move || !ops::can_edit_failed(c, &editable) on:click=move |_| {
                    ops::edit_failed(c, &edit);
                    request_animation_frame(move || super::composer::focus_composer(in_thread));
                }>{tr().edit_text}</button>
            }
        });
        let why = match attempts {
            0 | 1 => failure_reason(&why),
            n => format!("{} ({})", failure_reason(&why), tr().attempt(n)),
        };
        view! {
            <div class="out-failed">
                <span class="out-why">{why}</span>
                <button class="btn small" on:click=move |_| ops::retry_upload(c, &retry)>{tr().retry}</button>
                {edit}
                <button class="btn small" on:click=move |_| ops::drop_upload(c, &remove)>{tr().remove}</button>
            </div>
        }
    });
    view! {
        <div class="msg-content">
            <div class="msg-head">
                <span class="msg-author">{name.to_owned()}</span>
                {status}
            </div>
            {text}
            <div class="attachments">{files}</div>
            {actions}
        </div>
    }
}

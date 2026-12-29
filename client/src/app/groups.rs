//! Групповые чаты: открытие, переписка, участники, роли и права.
//!
//! Решения о правах принимает сервер. Здесь права только повторяются для интерфейса,
//! чтобы показывать пользователю лишь те кнопки, которые сработают.

use std::future::Future;

use super::*;
use crate::api::{P_ADD, P_ADMINS, P_BAN, P_EDIT, P_MUTE, P_REMOVE, ROLE_ADMIN, ROLE_MEMBER, ROLE_OWNER};

/// Всё, что позже этого времени (около 2096 года), считаем «навсегда».
const FOREVER_FROM: i64 = 4_000_000_000;

const PERMS: [(i64, &str); 6] = [
    (P_MUTE, "Заглушать участников"),
    (P_BAN, "Блокировать и разблокировать"),
    (P_ADD, "Добавлять людей"),
    (P_REMOVE, "Удалять участников"),
    (P_EDIT, "Менять название чата"),
    (P_ADMINS, "Назначать админов"),
];

fn now_ts() -> i64 {
    Local::now().timestamp()
}

fn fmt_until(ts: i64) -> String {
    Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|d| {
            if d.date_naive() == Local::now().date_naive() {
                d.format("%H:%M").to_string()
            } else {
                d.format("%d.%m %H:%M").to_string()
            }
        })
        .unwrap_or_default()
}

fn muted_text(until: i64) -> String {
    if until <= now_ts() {
        String::new()
    } else if until >= FOREVER_FROM {
        "заглушён навсегда".into()
    } else {
        format!("заглушён до {}", fmt_until(until))
    }
}

fn readonly_text(until: i64) -> String {
    if until <= now_ts() {
        String::new()
    } else if until >= FOREVER_FROM {
        "Вы заглушены в этом чате: писать нельзя.".into()
    } else {
        format!("Вы заглушены до {}: писать нельзя.", fmt_until(until))
    }
}

/// Что зритель может сделать с участником (повторяет правила сервера).
struct Flags {
    mute: bool,
    unmute: bool,
    kick: bool,
    ban: bool,
    promote: bool,
    demote: bool,
    perms: bool,
    transfer: bool,
}

fn flags(d: &GroupDetail, me: i64, m: &crate::api::GroupMember, now: i64) -> Flags {
    let is_me = m.user.id == me;
    let my = d.my_perms;
    let outranks = !is_me && m.role != ROLE_OWNER && d.my_role > m.role;
    let muted = m.muted_until > now;
    let manages = d.my_role == ROLE_OWNER || (my & P_ADMINS != 0 && m.promoted_by == Some(me));
    Flags {
        mute: my & P_MUTE != 0 && outranks && !muted,
        unmute: my & P_MUTE != 0 && outranks && muted,
        kick: my & P_REMOVE != 0 && outranks,
        ban: my & P_BAN != 0 && outranks,
        promote: !is_me && m.role == ROLE_MEMBER && my & P_ADMINS != 0,
        demote: !is_me && m.role == ROLE_ADMIN && manages,
        perms: !is_me && m.role == ROLE_ADMIN && manages,
        transfer: d.my_role == ROLE_OWNER && !is_me && m.role != ROLE_OWNER,
    }
}

impl App {
    // ───────────── список и открытие ─────────────

    pub(super) fn refresh_groups(self: &Arc<Self>) {
        let Some(api) = self.api() else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            match api.groups().await {
                Ok(g) => {
                    app.st.lock().unwrap().groups = g;
                    app.push_chats();
                }
                Err(e) => app.handle_err(&e),
            }
        });
    }

    pub(super) fn open_group(self: &Arc<Self>, gid: i64) {
        self.reset_compose();
        let summary = {
            let mut st = self.st.lock().unwrap();
            let Some(s) = st.groups.iter().find(|g| g.id == gid).cloned() else { return };
            st.group_open = Some(gid);
            st.peer = None;
            st.messages.clear();
            st.gmessages.clear();
            st.group = None;
            s
        };
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            b.set_messages(ModelRc::new(VecModel::default()));
            b.set_messages_loading(true);
            b.set_chat_error("".into());
            b.set_peer_nick(summary.name.clone().into());
            b.set_peer_username("".into());
            b.set_peer_initial(initial(&summary.name));
            b.set_peer_tone(tone(gid));
            b.set_peer_online(false);
            b.set_peer_status(members_text(summary.member_count).into());
            b.set_chat_is_group(true);
            b.set_chat_is_favorite(false);
            b.set_chat_readonly(readonly_text(summary.muted_until).into());
            b.set_member_open(0);
            b.set_peer_id(-(gid as i32));
        });
        self.push_profile();
        self.load_group(gid, true);
    }

    /// Загружает сведения о группе (участники, права) и, при `history`, переписку.
    pub(super) fn load_group(self: &Arc<Self>, gid: i64, history: bool) {
        let Some(api) = self.api() else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            match api.group(gid).await {
                Ok(d) => {
                    {
                        let mut st = app.st.lock().unwrap();
                        if st.group_open != Some(gid) {
                            return;
                        }
                        st.group = Some(d);
                    }
                    app.push_group_view();
                    app.want_avatars();
                }
                Err(e) if e.unauthorized => return app.handle_err(&e),
                Err(e) if e.not_found => return app.drop_group(gid),
                Err(_) => {}
            }
            if history {
                match api.group_history(gid, 100).await {
                    Ok(msgs) => {
                        {
                            let mut st = app.st.lock().unwrap();
                            if st.group_open != Some(gid) {
                                return;
                            }
                            st.gmessages = msgs;
                        }
                        app.push_messages();
                        let _ = api.group_mark_read(gid).await;
                        app.refresh_groups();
                    }
                    Err(e) if e.unauthorized => app.handle_err(&e),
                    Err(_) => app.ui(|ui| {
                        let b = ui.global::<Backend>();
                        b.set_messages_loading(false);
                        b.set_chat_error("Не удалось загрузить переписку".into());
                    }),
                }
            }
        });
    }

    /// Чат пропал (удалили, вас исключили или вы вышли): закрываем его.
    pub(super) fn drop_group(self: &Arc<Self>, gid: i64) {
        self.reset_compose();
        let was_open = {
            let mut st = self.st.lock().unwrap();
            let open = st.group_open == Some(gid);
            if open {
                st.group_open = None;
                st.group = None;
                st.gmessages.clear();
            }
            st.groups.retain(|g| g.id != gid);
            open
        };
        if was_open {
            self.ui(|ui| {
                let b = ui.global::<Backend>();
                b.set_peer_id(0);
                b.set_chat_is_group(false);
                b.set_chat_readonly("".into());
                b.set_messages(ModelRc::new(VecModel::default()));
                b.set_group_add_open(false);
                b.set_perm_open(false);
                b.set_view(0);
            });
        }
        self.push_chats();
        self.refresh_groups();
    }

    // ───────────── события ─────────────

    pub(super) fn on_group_message(self: &Arc<Self>, m: GroupMessage) {
        let (me, open) = {
            let st = self.st.lock().unwrap();
            (st.me.as_ref().map(|u| u.id).unwrap_or(0), st.group_open)
        };
        if open == Some(m.group_id) {
            let gid = m.group_id;
            let mine = m.from == me;
            let inserted = self.append_group_message(m);
            if !mine {
                if let Some(api) = self.api() {
                    let app = self.clone();
                    self.rt.spawn(async move {
                        let _ = api.group_mark_read(gid).await;
                        app.refresh_groups();
                    });
                    return;
                }
            }
            if inserted {
                self.refresh_groups();
            }
        } else {
            self.refresh_groups();
        }
    }

    pub(super) fn on_group_changed(self: &Arc<Self>, gid: i64) {
        self.refresh_groups();
        if self.st.lock().unwrap().group_open == Some(gid) {
            self.load_group(gid, false);
        }
    }

    pub(super) fn append_group_message(self: &Arc<Self>, m: GroupMessage) -> bool {
        {
            let mut st = self.st.lock().unwrap();
            if st.group_open != Some(m.group_id) || st.gmessages.iter().any(|x| x.id == m.id) {
                return false;
            }
            st.gmessages.push(m);
            st.gmessages.sort_by_key(|x| x.id);
        }
        self.push_messages();
        true
    }

    /// true — открыт групповой чат, и сообщение обработано здесь.
    pub(super) fn send_group_message(self: &Arc<Self>, text: &str, reply_to: Option<i64>, attachment: Option<Vec<u8>>) -> bool {
        let (api, gid, muted_until) = {
            let st = self.st.lock().unwrap();
            (st.api.clone(), st.group_open, st.group.as_ref().map(|g| g.muted_until).unwrap_or(0))
        };
        let Some(gid) = gid else { return false };
        let Some(api) = api else { return true };
        let ro = readonly_text(muted_until);
        if !ro.is_empty() {
            self.ui(move |ui| ui.global::<Backend>().set_chat_error(ro.into()));
            return true;
        }
        self.ui(|ui| ui.global::<Backend>().set_chat_error("".into()));
        let app = self.clone();
        let text = text.to_string();
        self.rt.spawn(async move {
            let image_id = match attachment {
                Some(bytes) => match api.upload_image(bytes).await {
                    Ok(u) => Some(u.id),
                    Err(e) => return app.send_failed(e, text),
                },
                None => None,
            };
            match api.send_group_message(gid, &text, reply_to, image_id).await {
                Ok(m) => {
                    if image_id.is_some() {
                        app.attachment_sent();
                    }
                    if app.append_group_message(m) {
                        app.refresh_groups();
                    }
                }
                Err(e) => {
                    if e.not_found && !e.unauthorized {
                        return app.drop_group(gid);
                    }
                    app.send_failed(e, text);
                }
            }
        });
        true
    }

    // ───────────── панель группы ─────────────

    /// Перерисовывает шапку чата и панель «Чат» по текущим сведениям о группе.
    pub(super) fn push_group_view(&self) {
        let (d, me, photos) = {
            let st = self.st.lock().unwrap();
            let Some(d) = st.group.clone() else { return };
            let photos: Vec<(i64, Option<Buf>)> = d
                .members
                .iter()
                .map(|m| (m.user.id, cached_photo(&st, &m.user)))
                .chain(d.banned.iter().map(|u| (u.id, cached_photo(&st, u))))
                .collect();
            (d, st.me.as_ref().map(|u| u.id).unwrap_or(0), photos)
        };
        self.ui(move |ui| {
            let now = now_ts();
            let photo_of = |id: i64| photos.iter().find(|p| p.0 == id).and_then(|p| p.1.clone());
            let members: Vec<MemberItem> = d
                .members
                .iter()
                .map(|m| {
                    let f = flags(&d, me, m, now);
                    let muted = muted_text(m.muted_until);
                    let (photo, has_photo) = to_image(&photo_of(m.user.id));
                    MemberItem {
                        user_id: m.user.id as i32,
                        nick: m.user.nick.clone().into(),
                        initial: initial(&m.user.nick),
                        tone: tone(m.user.id),
                        photo,
                        has_photo,
                        role_text: match m.role {
                            ROLE_OWNER => "Владелец",
                            ROLE_ADMIN => "Админ",
                            _ => "",
                        }
                        .into(),
                        status: if !muted.is_empty() {
                            muted.into()
                        } else if m.online {
                            "в сети".into()
                        } else {
                            "".into()
                        },
                        online: m.online,
                        is_me: m.user.id == me,
                        can_mute: f.mute,
                        can_unmute: f.unmute,
                        can_kick: f.kick,
                        can_ban: f.ban,
                        can_promote: f.promote,
                        can_demote: f.demote,
                        can_perms: f.perms,
                        can_transfer: f.transfer,
                    }
                })
                .collect();
            let banned: Vec<UserItem> = d.banned.iter().map(|u| user_item(u, &photo_of(u.id))).collect();
            let role = match d.my_role {
                ROLE_OWNER => " · вы владелец",
                ROLE_ADMIN => " · вы админ",
                _ => "",
            };
            let b = ui.global::<Backend>();
            b.set_group_members(ModelRc::new(VecModel::from(members)));
            b.set_group_banned(ModelRc::new(VecModel::from(banned)));
            b.set_group_name(d.name.clone().into());
            b.set_group_count_text(format!("{}{role}", members_text(d.members.len() as i64)).into());
            b.set_group_can_rename(d.my_perms & P_EDIT != 0);
            b.set_group_can_add(d.my_perms & P_ADD != 0);
            b.set_group_is_owner(d.my_role == ROLE_OWNER);
            b.set_peer_nick(d.name.clone().into());
            b.set_peer_initial(initial(&d.name));
            b.set_peer_status(members_text(d.members.len() as i64).into());
            b.set_chat_readonly(readonly_text(d.muted_until).into());
        });
    }

    pub(super) fn open_group_info(self: &Arc<Self>) {
        let gid = {
            let mut st = self.st.lock().unwrap();
            st.perm_editor = None;
            st.add_picks.clear();
            st.group_open
        };
        self.ui(|ui| {
            let b = ui.global::<Backend>();
            b.set_group_error("".into());
            b.set_member_open(0);
            b.set_perm_open(false);
            b.set_group_add_open(false);
        });
        if let Some(g) = gid {
            self.load_group(g, false);
        }
    }

    pub(super) fn set_group_detail(self: &Arc<Self>, d: GroupDetail) {
        {
            let mut st = self.st.lock().unwrap();
            if st.group_open != Some(d.id) {
                return;
            }
            st.group = Some(d);
        }
        self.push_group_view();
        self.refresh_groups();
    }

    /// Выполняет действие над группой, которое возвращает свежие сведения о ней.
    fn group_action<F, Fut>(self: &Arc<Self>, f: F)
    where
        F: FnOnce(Api, i64) -> Fut + Send + 'static,
        Fut: Future<Output = Result<GroupDetail, ApiError>> + Send + 'static,
    {
        let (api, gid) = {
            let st = self.st.lock().unwrap();
            (st.api.clone(), st.group_open)
        };
        let (Some(api), Some(gid)) = (api, gid) else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            match f(api, gid).await {
                Ok(d) => {
                    app.set_group_detail(d);
                    app.ui(|ui| {
                        let b = ui.global::<Backend>();
                        b.set_group_error("".into());
                        b.set_member_open(0);
                    });
                }
                Err(e) if e.unauthorized => app.handle_err(&e),
                Err(e) if e.not_found => app.drop_group(gid),
                Err(e) => app.ui(move |ui| ui.global::<Backend>().set_group_error(e.message.into())),
            }
        });
    }

    pub(super) fn group_rename(self: &Arc<Self>, name: String) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return self.ui(|ui| ui.global::<Backend>().set_group_error("Название не может быть пустым".into()));
        }
        self.group_action(move |api, gid| async move { api.rename_group(gid, &name).await });
    }

    pub(super) fn member_action(self: &Arc<Self>, uid: i64, action: String, arg: i64) {
        match action.as_str() {
            "mute" => self.group_action(move |api, gid| async move { api.mute_group_member(gid, uid, arg).await }),
            "unmute" => self.group_action(move |api, gid| async move { api.mute_group_member(gid, uid, 0).await }),
            "ban" => self.group_action(move |api, gid| async move { api.ban_group_member(gid, uid).await }),
            "unban" => self.group_action(move |api, gid| async move { api.unban_group_member(gid, uid).await }),
            "transfer" => self.group_action(move |api, gid| async move { api.transfer_group(gid, uid).await }),
            "demote" => self.group_action(move |api, gid| async move { api.set_group_role(gid, uid, false, 0).await }),
            "kick" => {
                let (api, gid) = {
                    let st = self.st.lock().unwrap();
                    (st.api.clone(), st.group_open)
                };
                let (Some(api), Some(gid)) = (api, gid) else { return };
                let app = self.clone();
                self.rt.spawn(async move {
                    match api.remove_group_member(gid, uid).await {
                        Ok(()) => {
                            app.ui(|ui| ui.global::<Backend>().set_member_open(0));
                            app.load_group(gid, false);
                            app.refresh_groups();
                        }
                        Err(e) if e.unauthorized => app.handle_err(&e),
                        Err(e) => app.ui(move |ui| ui.global::<Backend>().set_group_error(e.message.into())),
                    }
                });
            }
            "promote" => self.open_perm_editor(uid, true),
            "perms" => self.open_perm_editor(uid, false),
            _ => {}
        }
    }

    // ───────────── права админа ─────────────

    fn open_perm_editor(self: &Arc<Self>, uid: i64, is_new: bool) {
        {
            let mut st = self.st.lock().unwrap();
            let Some(d) = st.group.as_ref() else { return };
            let Some(m) = d.members.iter().find(|m| m.user.id == uid) else { return };
            let ed = PermEditor { uid, nick: m.user.nick.clone(), is_new, mask: if is_new { 0 } else { m.perms } };
            st.perm_editor = Some(ed);
        }
        self.push_perm_editor();
    }

    fn push_perm_editor(&self) {
        let (ed, my) = {
            let st = self.st.lock().unwrap();
            let Some(ed) = st.perm_editor.clone() else { return };
            (ed, st.group.as_ref().map(|g| g.my_perms).unwrap_or(0))
        };
        self.ui(move |ui| {
            let items: Vec<PermItem> = PERMS
                .iter()
                .map(|(bit, label)| {
                    let enabled = my & bit != 0;
                    PermItem {
                        label: if enabled { label.to_string() } else { format!("{label} (нет у вас)") }.into(),
                        on: ed.mask & bit != 0,
                        enabled,
                    }
                })
                .collect();
            let b = ui.global::<Backend>();
            b.set_perm_items(ModelRc::new(VecModel::from(items)));
            b.set_perm_nick(ed.nick.clone().into());
            b.set_perm_is_new(ed.is_new);
            b.set_perm_open(true);
        });
    }

    pub(super) fn toggle_perm(self: &Arc<Self>, i: usize) {
        {
            let mut st = self.st.lock().unwrap();
            let my = st.group.as_ref().map(|g| g.my_perms).unwrap_or(0);
            let Some(ed) = st.perm_editor.as_mut() else { return };
            let Some((bit, _)) = PERMS.get(i) else { return };
            if my & bit == 0 {
                return;
            }
            ed.mask ^= bit;
        }
        self.push_perm_editor();
    }

    pub(super) fn save_perms(self: &Arc<Self>) {
        let Some(ed) = self.st.lock().unwrap().perm_editor.take() else { return };
        self.ui(|ui| ui.global::<Backend>().set_perm_open(false));
        self.group_action(move |api, gid| async move { api.set_group_role(gid, ed.uid, true, ed.mask).await });
    }

    pub(super) fn cancel_perms(self: &Arc<Self>) {
        self.st.lock().unwrap().perm_editor = None;
        self.ui(|ui| ui.global::<Backend>().set_perm_open(false));
    }

    // ───────────── добавление участников ─────────────

    pub(super) fn group_add_start(self: &Arc<Self>) {
        let picks = {
            let mut st = self.st.lock().unwrap();
            let Some(d) = st.group.as_ref() else { return };
            let taken: Vec<i64> = d.members.iter().map(|m| m.user.id).chain(d.banned.iter().map(|u| u.id)).collect();
            let me_id = st.me.as_ref().map(|u| u.id);
            let picks: Vec<PickEntry> = st
                .chats
                .iter()
                .filter(|c| Some(c.user.id) != me_id && !taken.contains(&c.user.id))
                .map(|c| PickEntry {
                    id: c.user.id,
                    nick: c.user.nick.clone(),
                    sub: if is_auto_username(&c.user.username) { String::new() } else { format!("@{}", c.user.username) },
                    on: false,
                })
                .collect();
            st.add_picks = picks.clone();
            picks
        };
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            b.set_group_add_picks(pick_items(&picks));
            b.set_group_add_open(true);
        });
    }

    pub(super) fn group_add_toggle(self: &Arc<Self>, i: usize) {
        let picks = {
            let mut st = self.st.lock().unwrap();
            let Some(p) = st.add_picks.get_mut(i) else { return };
            p.on = !p.on;
            st.add_picks.clone()
        };
        self.ui(move |ui| ui.global::<Backend>().set_group_add_picks(pick_items(&picks)));
    }

    pub(super) fn group_add_cancel(self: &Arc<Self>) {
        self.st.lock().unwrap().add_picks.clear();
        self.ui(|ui| ui.global::<Backend>().set_group_add_open(false));
    }

    pub(super) fn group_add_confirm(self: &Arc<Self>) {
        let ids: Vec<i64> = self.st.lock().unwrap().add_picks.iter().filter(|p| p.on).map(|p| p.id).collect();
        self.group_add_cancel();
        if ids.is_empty() {
            return;
        }
        self.group_action(move |api, gid| async move { api.add_group_members(gid, &ids).await });
    }

    // ───────────── выход и удаление ─────────────

    pub(super) fn leave_group(self: &Arc<Self>) {
        let (api, gid, me) = {
            let st = self.st.lock().unwrap();
            (st.api.clone(), st.group_open, st.me.as_ref().map(|u| u.id))
        };
        let (Some(api), Some(gid), Some(me)) = (api, gid, me) else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            match api.remove_group_member(gid, me).await {
                Ok(()) => app.drop_group(gid),
                Err(e) if e.unauthorized => app.handle_err(&e),
                Err(e) => app.ui(move |ui| ui.global::<Backend>().set_group_error(e.message.into())),
            }
        });
    }

    pub(super) fn delete_group(self: &Arc<Self>) {
        let (api, gid) = {
            let st = self.st.lock().unwrap();
            (st.api.clone(), st.group_open)
        };
        let (Some(api), Some(gid)) = (api, gid) else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            match api.delete_group(gid).await {
                Ok(()) => app.drop_group(gid),
                Err(e) if e.unauthorized => app.handle_err(&e),
                Err(e) => app.ui(move |ui| ui.global::<Backend>().set_group_error(e.message.into())),
            }
        });
    }

    // ───────────── новый чат ─────────────

    pub(super) fn new_group_start(self: &Arc<Self>) {
        let picks = {
            let mut st = self.st.lock().unwrap();
            let me_id = st.me.as_ref().map(|u| u.id);
            let picks: Vec<PickEntry> = st
                .chats
                .iter()
                .filter(|c| Some(c.user.id) != me_id)
                .map(|c| PickEntry {
                    id: c.user.id,
                    nick: c.user.nick.clone(),
                    sub: if is_auto_username(&c.user.username) { String::new() } else { format!("@{}", c.user.username) },
                    on: false,
                })
                .collect();
            st.new_picks = picks.clone();
            picks
        };
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            b.set_new_group_name("".into());
            b.set_new_group_error("".into());
            b.set_new_group_picks(pick_items(&picks));
        });
    }

    pub(super) fn new_group_toggle(self: &Arc<Self>, i: usize) {
        let picks = {
            let mut st = self.st.lock().unwrap();
            let Some(p) = st.new_picks.get_mut(i) else { return };
            p.on = !p.on;
            st.new_picks.clone()
        };
        self.ui(move |ui| ui.global::<Backend>().set_new_group_picks(pick_items(&picks)));
    }

    pub(super) fn create_group(self: &Arc<Self>, name: String) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return self.ui(|ui| ui.global::<Backend>().set_new_group_error("Назовите чат".into()));
        }
        let (api, members) = {
            let st = self.st.lock().unwrap();
            (st.api.clone(), st.new_picks.iter().filter(|p| p.on).map(|p| p.id).collect::<Vec<i64>>())
        };
        let Some(api) = api else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            match api.create_group(&name, &members).await {
                Ok(d) => {
                    if let Ok(list) = api.groups().await {
                        app.st.lock().unwrap().groups = list;
                    }
                    app.push_chats();
                    app.ui(|ui| ui.global::<Backend>().set_view(0));
                    app.open_group(d.id);
                }
                Err(e) if e.unauthorized => app.handle_err(&e),
                Err(e) => app.ui(move |ui| ui.global::<Backend>().set_new_group_error(e.message.into())),
            }
        });
    }
}

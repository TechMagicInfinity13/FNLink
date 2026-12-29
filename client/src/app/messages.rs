//! Сообщения в открытом чате: показ, ответ, правка, удаление, пересылка, режим выбора.
//!
//! Личные и групповые сообщения здесь приводятся к одному виду (`D`), поэтому все действия
//! работают одинаково в обоих типах чатов; различаются только запросы к серверу.

use std::sync::Arc;

use slint::{ComponentHandle, Model, ModelRc, VecModel};

use super::{all_rows, day_label, fmt_time, local_date, pick_items, plural, App, Attachment, Buf, Forward, PickEntry, St, IMAGE_CACHE};
use crate::{
    api::{GroupMessage, Message, Reply, P_REMOVE, ROLE_OWNER},
    avatar, photo, Backend, MsgItem,
};

/// Сообщение в общем виде: личное или из группы.
pub(super) struct D {
    pub id: i64,
    pub from: i64,
    pub body: String,
    pub ts: i64,
    /// в группах — ник автора
    pub sender: String,
    pub edited: bool,
    pub fwd: String,
    pub read_at: i64,
    pub reply: Option<Reply>,
    pub can_delete: bool,
    /// фото: id (0 — нет), размеры и, если уже скачано, сама картинка
    pub image: i64,
    pub image_w: i64,
    pub image_h: i64,
    pub image_buf: Option<Buf>,
}

pub(super) struct View {
    pub msgs: Vec<D>,
    pub me: i64,
    pub read_upto: i64,
    pub group: bool,
    /// «Избранное»: чат с самим собой
    pub favorite: bool,
    pub selected: std::collections::BTreeSet<i64>,
    pub selecting: bool,
    /// как называть автора в плашке «Ответ»
    pub peer_nick: String,
}

/// Одна строка без переносов и не длиннее 140 символов.
pub(super) fn excerpt(s: &str) -> String {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > 140 {
        t.chars().take(139).collect::<String>() + "…"
    } else {
        t
    }
}

fn collect(st: &St) -> View {
    let me = st.me.as_ref().map(|u| u.id).unwrap_or(0);
    if let Some(gid) = st.group_open {
        let (can_mod, my_role) =
            st.group.as_ref().map(|g| (g.my_perms & P_REMOVE != 0, g.my_role)).unwrap_or((false, 0));
        let role_of = |uid: i64| st.group.as_ref().and_then(|g| g.members.iter().find(|m| m.user.id == uid)).map(|m| m.role);
        let msgs = st
            .gmessages
            .iter()
            .filter(|m| m.group_id == gid)
            .map(|m| D {
                id: m.id,
                from: m.from,
                body: m.body.clone(),
                ts: m.created_at,
                sender: m.sender.clone(),
                edited: m.edited_at > 0,
                fwd: m.fwd.clone(),
                read_at: 0,
                reply: m.reply.clone(),
                // чужое можно убрать, если есть право и автор ниже по роли (или уже вышел из чата)
                can_delete: m.from == me
                    || (can_mod && role_of(m.from).map(|r| r < my_role || my_role == ROLE_OWNER).unwrap_or(true)),
                image: m.image,
                image_w: m.image_w,
                image_h: m.image_h,
                image_buf: st.images.get(&m.image).cloned(),
            })
            .collect();
        View {
            msgs,
            me,
            read_upto: 0,
            group: true,
            favorite: false,
            selected: st.selected.clone(),
            selecting: st.selecting,
            peer_nick: String::new(),
        }
    } else {
        let peer = st.peer.as_ref();
        let read_upto =
            peer.and_then(|p| st.chats.iter().find(|c| c.user.id == p.id)).map(|c| c.read_upto).unwrap_or(0);
        let msgs = st
            .messages
            .iter()
            .map(|m| D {
                id: m.id,
                from: m.from,
                body: m.body.clone(),
                ts: m.created_at,
                sender: String::new(),
                edited: m.edited_at > 0,
                fwd: m.fwd.clone(),
                read_at: m.read_at,
                reply: m.reply.clone(),
                can_delete: m.from == me,
                image: m.image,
                image_w: m.image_w,
                image_h: m.image_h,
                image_buf: st.images.get(&m.image).cloned(),
            })
            .collect();
        View {
            msgs,
            me,
            read_upto,
            group: false,
            favorite: peer.map(|p| p.id == me).unwrap_or(false),
            selected: st.selected.clone(),
            selecting: st.selecting,
            peer_nick: peer.map(|p| p.nick.clone()).unwrap_or_default(),
        }
    }
}

/// «Прочитано в 14:32» / «Прочитано вчера в 09:10» / «Не прочитано»
fn read_text(m: &D, read_upto: i64) -> String {
    if m.id > read_upto {
        return "Не прочитано".into();
    }
    if m.read_at <= 0 {
        return "Прочитано".into();
    }
    match local_date(m.read_at) {
        Some(d) if Some(d) == local_date(chrono::Local::now().timestamp()) => format!("Прочитано в {}", fmt_time(m.read_at)),
        Some(d) => format!("Прочитано {} в {}", day_label(d).to_lowercase(), fmt_time(m.read_at)),
        None => "Прочитано".into(),
    }
}

impl App {
    // ───────────── показ ─────────────

    /// Перерисовывает список сообщений открытого чата.
    pub(super) fn push_messages(self: &Arc<Self>) {
        let v = collect(&self.st.lock().unwrap());
        // фото, которых ещё нет в памяти: скачаем и перерисуем список
        let missing: Vec<i64> = v.msgs.iter().filter(|m| m.image > 0 && m.image_buf.is_none()).map(|m| m.image).collect();
        self.ui(move |ui| {
            // серия = подряд идущие сообщения одного автора в один день с паузой меньше 5 минут
            let same_group = |a: &D, b: &D| {
                a.from == b.from && local_date(a.ts) == local_date(b.ts) && (b.ts - a.ts).abs() < 300
            };
            let msgs = &v.msgs;
            let n = msgs.len();
            let items: Vec<MsgItem> = (0..n)
                .map(|i| {
                    let m = &msgs[i];
                    let new_day = i == 0 || local_date(msgs[i - 1].ts) != local_date(m.ts);
                    let mine = m.from == v.me;
                    let reply = m.reply.as_ref();
                    MsgItem {
                        text: m.body.clone().into(),
                        mine,
                        time: fmt_time(m.ts).into(),
                        day: if new_day { local_date(m.ts).map(day_label).unwrap_or_default().into() } else { "".into() },
                        tight: i > 0 && same_group(&msgs[i - 1], m),
                        // время показываем у последнего в серии; изменённое сообщение помечаем всегда
                        show_time: i + 1 == n || !same_group(m, &msgs[i + 1]) || m.edited,
                        // галочки «прочитано» есть только в личных чатах
                        status: if v.group || v.favorite || !mine { 0 } else if m.id <= v.read_upto { 2 } else { 1 },
                        sender: if v.group && !mine { m.sender.clone().into() } else { "".into() },
                        id: m.id as i32,
                        has_reply: reply.is_some(),
                        reply_id: reply.map(|r| r.id as i32).unwrap_or(0),
                        reply_name: reply
                            .map(|r| if r.sender.is_empty() { String::new() } else { r.sender.clone() })
                            .unwrap_or_default()
                            .into(),
                        reply_text: reply
                            .map(|r| {
                                let t = excerpt(&r.body);
                                if t.is_empty() && !r.deleted { "Фото".to_string() } else { t }
                            })
                            .unwrap_or_default()
                            .into(),
                        reply_deleted: reply.map(|r| r.deleted).unwrap_or(false),
                        fwd: m.fwd.clone().into(),
                        edited: m.edited,
                        selected: v.selected.contains(&m.id),
                        read_text: if !v.group && !v.favorite && mine { read_text(m, v.read_upto).into() } else { "".into() },
                        can_edit: mine && m.fwd.is_empty(),
                        can_delete: m.can_delete,
                        has_image: m.image > 0,
                        image_ready: m.image_buf.is_some(),
                        image_w: m.image_w as i32,
                        image_h: m.image_h as i32,
                        image: m.image_buf.as_ref().map(|b| slint::Image::from_rgba8(b.clone())).unwrap_or_default(),
                    }
                })
                .collect();
            let b = ui.global::<Backend>();
            let old = b.get_messages().row_count();
            b.set_messages(ModelRc::new(VecModel::from(items)));
            b.set_messages_loading(false);
            // вниз прокручиваем, только когда сообщений стало больше (новое сообщение, загрузка истории);
            // правка, удаление и «прочитано» позицию не трогают
            if n > old || old == 0 {
                b.set_messages_version(b.get_messages_version() + 1);
            }
        });
        if !missing.is_empty() {
            self.want_images(missing);
        }
    }

    /// Скачивает фото сообщений, которых нет в памяти, и затем перерисовывает список.
    fn want_images(self: &Arc<Self>, ids: Vec<i64>) {
        let (api, todo) = {
            let mut st = self.st.lock().unwrap();
            let Some(api) = st.api.clone() else { return };
            let mut todo = Vec::new();
            for id in ids {
                if !st.images.contains_key(&id) && st.image_loading.insert(id) {
                    todo.push(id);
                }
            }
            (api, todo)
        };
        for id in todo {
            let app = self.clone();
            let api = api.clone();
            self.rt.spawn(async move {
                let buf = match api.image(id).await {
                    Ok(bytes) => tokio::task::spawn_blocking(move || avatar::decode(&bytes)).await.ok().flatten(),
                    Err(_) => None,
                };
                let loaded = buf.is_some();
                {
                    let mut st = app.st.lock().unwrap();
                    st.image_loading.remove(&id);
                    if let Some(b) = buf {
                        st.images.insert(id, b);
                        st.image_order.push(id);
                        while st.image_order.len() > IMAGE_CACHE {
                            let old = st.image_order.remove(0);
                            st.images.remove(&old);
                        }
                    }
                }
                // при ошибке заново не пробуем, пока список не перерисуют по другому поводу
                if loaded {
                    app.push_messages();
                }
            });
        }
    }

    /// Открывает фото сообщения на весь экран.
    pub(super) fn open_image(self: &Arc<Self>, msg_id: i64) {
        let Some((m, _)) = self.find(msg_id) else { return };
        let Some(buf) = m.image_buf else { return };
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            b.set_viewer_image(slint::Image::from_rgba8(buf));
            b.set_viewer_open(true);
        });
    }

    // ───────────── фото для отправки ─────────────

    /// «Прикрепить фото»: диалог выбора файла, уменьшение и сжатие, затем фото ждёт отправки рядом с полем ввода.
    pub(super) fn pick_photo(self: &Arc<Self>) {
        {
            let st = self.st.lock().unwrap();
            if st.editing.is_some() {
                return; // у отправленного сообщения фото не меняется
            }
        }
        self.ui(|ui| {
            let b = ui.global::<Backend>();
            b.set_attach_busy(true);
            b.set_chat_error("".into());
        });
        let app = self.clone();
        self.rt.spawn(async move {
            let fail = |app: &Arc<App>, msg: String| {
                app.ui(move |ui| {
                    let b = ui.global::<Backend>();
                    b.set_attach_busy(false);
                    b.set_chat_error(msg.into());
                })
            };
            match photo::pick().await {
                Ok(None) => app.ui(|ui| ui.global::<Backend>().set_attach_busy(false)), // диалог закрыли
                Ok(Some(bytes)) => {
                    let size = bytes.len();
                    let for_thumb = bytes.clone();
                    let thumb = tokio::task::spawn_blocking(move || avatar::decode(&for_thumb)).await.ok().flatten();
                    let Some(thumb) = thumb else { return fail(&app, "Не удалось показать фото".into()) };
                    app.st.lock().unwrap().attachment = Some(Attachment { bytes });
                    app.ui(move |ui| {
                        let b = ui.global::<Backend>();
                        b.set_attach_thumb(slint::Image::from_rgba8(thumb));
                        b.set_attach_info(format!("Фото · {} КБ", size.div_ceil(1024)).into());
                        b.set_attach_active(true);
                        b.set_attach_busy(false);
                    });
                }
                Err(msg) => fail(&app, msg),
            }
        });
    }

    pub(super) fn cancel_attach(self: &Arc<Self>) {
        self.attachment_sent();
    }

    /// Убирает выбранное фото (после отправки или по кнопке отмены).
    pub(super) fn attachment_sent(self: &Arc<Self>) {
        self.st.lock().unwrap().attachment = None;
        self.ui(|ui| ui.global::<Backend>().set_attach_active(false));
    }

    /// Обновляет только отметки выбора (без перерисовки списка и прокрутки).
    pub(super) fn push_selection(&self) {
        let v = collect(&self.st.lock().unwrap());
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            let model = b.get_messages();
            for i in 0..model.row_count() {
                if let Some(mut it) = model.row_data(i) {
                    let on = v.selected.contains(&(it.id as i64));
                    if it.selected != on {
                        it.selected = on;
                        model.set_row_data(i, it);
                    }
                }
            }
            let can_delete = !v.selected.is_empty() && v.msgs.iter().filter(|m| v.selected.contains(&m.id)).all(|m| m.can_delete);
            b.set_selecting(v.selecting);
            b.set_selected_count(v.selected.len() as i32);
            b.set_selection_can_delete(can_delete);
        });
    }

    /// Сбрасывает ответ, правку, выбор и окна. Вызывается при смене чата.
    pub(super) fn reset_compose(self: &Arc<Self>) {
        let was_editing = {
            let mut st = self.st.lock().unwrap();
            let e = st.editing.take().is_some();
            st.replying = None;
            st.selecting = false;
            st.selected.clear();
            st.forward = None;
            st.pending_delete = None;
            st.attachment = None;
            e
        };
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            b.set_reply_active(false);
            b.set_edit_active(false);
            b.set_selecting(false);
            b.set_selected_count(0);
            b.set_menu_open(false);
            b.set_forward_open(false);
            b.set_confirm_open(false);
            b.set_attach_active(false);
            b.set_attach_busy(false);
            b.set_viewer_open(false);
            b.set_jump_target(0);
            if was_editing {
                b.set_draft("".into());
            }
        });
    }

    // ───────────── переход к сообщению ─────────────

    /// Клик по цитате: прокрутить к исходному сообщению и подсветить его.
    /// Грузятся только последние 100 сообщений, поэтому слишком давнее может не найтись.
    pub(super) fn jump_request(self: &Arc<Self>, id: i64) {
        let found = {
            let st = self.st.lock().unwrap();
            st.messages.iter().any(|m| m.id == id) || st.gmessages.iter().any(|m| m.id == id)
        };
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            if found {
                b.set_chat_error("".into());
                b.set_jump_target(id as i32);
                b.set_jump_seq(b.get_jump_seq() + 1);
            } else {
                b.set_chat_error("Это сообщение слишком давнее: старые сообщения пока не подгружаются.".into());
            }
        });
    }

    // ───────────── меню сообщения ─────────────

    pub(super) fn msg_action(self: &Arc<Self>, id: i64, action: String) {
        match action.as_str() {
            "reply" => self.start_reply(id),
            "edit" => self.start_edit(id),
            "forward" => self.start_forward(vec![id]),
            "select" => {
                {
                    let mut st = self.st.lock().unwrap();
                    st.selecting = true;
                    st.selected.clear();
                    st.selected.insert(id);
                }
                self.push_selection();
            }
            "delete" => self.ask_delete(vec![id]),
            _ => {}
        }
    }

    fn find(&self, id: i64) -> Option<(D, String)> {
        let v = collect(&self.st.lock().unwrap());
        let nick = v.peer_nick.clone();
        v.msgs.into_iter().find(|m| m.id == id).map(|m| (m, nick))
    }

    fn start_reply(self: &Arc<Self>, id: i64) {
        let Some((m, peer_nick)) = self.find(id) else { return };
        let (me, was_editing, group) = {
            let mut st = self.st.lock().unwrap();
            let was = st.editing.take().is_some();
            st.replying = Some(id);
            (st.me.as_ref().map(|u| u.id).unwrap_or(0), was, st.group_open.is_some())
        };
        let name = if m.from == me {
            "Вы".to_string()
        } else if group {
            m.sender.clone()
        } else {
            peer_nick
        };
        let text = if m.body.trim().is_empty() && m.image > 0 { "Фото".to_string() } else { excerpt(&m.body) };
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            b.set_edit_active(false);
            b.set_reply_name(name.into());
            b.set_reply_text(text.into());
            b.set_reply_active(true);
            if was_editing {
                b.set_draft("".into());
            }
        });
    }

    fn start_edit(self: &Arc<Self>, id: i64) {
        let Some((m, _)) = self.find(id) else { return };
        let me = self.st.lock().unwrap().me.as_ref().map(|u| u.id).unwrap_or(0);
        if m.from != me || !m.fwd.is_empty() {
            return;
        }
        {
            let mut st = self.st.lock().unwrap();
            st.editing = Some(id);
            st.replying = None;
        }
        let body = m.body.clone();
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            b.set_reply_active(false);
            b.set_reply_text(excerpt(&body).into());
            b.set_draft(body.into());
            b.set_edit_active(true);
            b.set_chat_error("".into());
        });
    }

    pub(super) fn cancel_reply(self: &Arc<Self>) {
        self.st.lock().unwrap().replying = None;
        self.ui(|ui| ui.global::<Backend>().set_reply_active(false));
    }

    pub(super) fn cancel_edit(self: &Arc<Self>) {
        self.st.lock().unwrap().editing = None;
        self.ui(|ui| {
            let b = ui.global::<Backend>();
            b.set_edit_active(false);
            b.set_draft("".into());
        });
    }

    /// Сохраняет правку; вызывается из `send_message`, пока включён режим правки.
    pub(super) fn submit_edit(self: &Arc<Self>, mid: i64, text: String) {
        let (api, group) = {
            let st = self.st.lock().unwrap();
            (st.api.clone(), st.group_open)
        };
        let Some(api) = api else { return };
        self.ui(|ui| ui.global::<Backend>().set_chat_error("".into()));
        let app = self.clone();
        self.rt.spawn(async move {
            let res = match group {
                Some(gid) => api.edit_group_message(gid, mid, &text).await.map(|m| {
                    app.replace_group_message(m);
                }),
                None => api.edit_message(mid, &text).await.map(|m| {
                    app.replace_message(m);
                }),
            };
            match res {
                Ok(()) => {
                    {
                        let mut st = app.st.lock().unwrap();
                        st.editing = None;
                    }
                    app.ui(|ui| ui.global::<Backend>().set_edit_active(false));
                    if group.is_some() {
                        app.refresh_groups();
                    } else {
                        app.refresh_chats();
                    }
                }
                Err(e) => {
                    if e.unauthorized {
                        return app.handle_err(&e);
                    }
                    let msg = format!("Не изменено: {}", e.message);
                    app.ui(move |ui| {
                        let b = ui.global::<Backend>();
                        b.set_chat_error(msg.into());
                        if b.get_draft().is_empty() {
                            b.set_draft(text.into());
                        }
                    });
                }
            }
        });
    }

    // ───────────── выбор ─────────────

    pub(super) fn toggle_select(self: &Arc<Self>, id: i64) {
        {
            let mut st = self.st.lock().unwrap();
            if !st.selecting {
                return;
            }
            if !st.selected.remove(&id) {
                st.selected.insert(id);
            }
            if st.selected.is_empty() {
                st.selecting = false; // сняли последнюю галочку: выходим из режима выбора
            }
        }
        self.push_selection();
    }

    pub(super) fn cancel_select(self: &Arc<Self>) {
        {
            let mut st = self.st.lock().unwrap();
            st.selecting = false;
            st.selected.clear();
        }
        self.push_selection();
    }

    pub(super) fn delete_selected(self: &Arc<Self>) {
        let ids: Vec<i64> = self.st.lock().unwrap().selected.iter().copied().collect();
        if !ids.is_empty() {
            self.ask_delete(ids);
        }
    }

    pub(super) fn forward_selected(self: &Arc<Self>) {
        let ids: Vec<i64> = self.st.lock().unwrap().selected.iter().copied().collect();
        if !ids.is_empty() {
            self.start_forward(ids);
        }
    }

    // ───────────── удаление ─────────────

    fn ask_delete(self: &Arc<Self>, ids: Vec<i64>) {
        let group = self.st.lock().unwrap().group_open.is_some();
        let text = {
            let what = if ids.len() == 1 { "сообщение".to_string() } else { plural(ids.len(), "сообщение", "сообщения", "сообщений") };
            let who = if group { "у всех участников чата" } else { "у собеседника" };
            if ids.len() == 1 {
                format!("Удалить {what}? Оно исчезнет {who}.")
            } else {
                format!("Удалить {what}? Они исчезнут {who}.")
            }
        };
        self.st.lock().unwrap().pending_delete = Some(ids);
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            b.set_confirm_text(text.into());
            b.set_confirm_open(true);
        });
    }

    pub(super) fn confirm_no(self: &Arc<Self>) {
        self.st.lock().unwrap().pending_delete = None;
        self.ui(|ui| ui.global::<Backend>().set_confirm_open(false));
    }

    pub(super) fn confirm_yes(self: &Arc<Self>) {
        let (api, group, ids) = {
            let mut st = self.st.lock().unwrap();
            (st.api.clone(), st.group_open, st.pending_delete.take())
        };
        self.ui(|ui| ui.global::<Backend>().set_confirm_open(false));
        let (Some(api), Some(ids)) = (api, ids) else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            let res = match group {
                Some(gid) => api.delete_group_messages(gid, &ids).await,
                None => api.delete_messages(&ids).await,
            };
            match res {
                Ok(()) => {
                    app.remove_messages(&ids);
                    if group.is_some() {
                        app.refresh_groups();
                    } else {
                        app.refresh_chats();
                    }
                }
                Err(e) => {
                    if e.unauthorized {
                        return app.handle_err(&e);
                    }
                    let msg = format!("Не удалено: {}", e.message);
                    app.ui(move |ui| ui.global::<Backend>().set_chat_error(msg.into()));
                }
            }
        });
    }

    /// Убирает сообщения из открытого чата и помечает ответы на них как «удалено».
    pub(super) fn remove_messages(self: &Arc<Self>, ids: &[i64]) {
        {
            let mut st = self.st.lock().unwrap();
            st.messages.retain(|m| !ids.contains(&m.id));
            st.gmessages.retain(|m| !ids.contains(&m.id));
            for r in st.messages.iter_mut().filter_map(|m| m.reply.as_mut()) {
                if ids.contains(&r.id) {
                    r.deleted = true;
                    r.body.clear();
                }
            }
            for r in st.gmessages.iter_mut().filter_map(|m| m.reply.as_mut()) {
                if ids.contains(&r.id) {
                    r.deleted = true;
                    r.body.clear();
                }
            }
            st.selected.retain(|i| !ids.contains(i));
            if st.selected.is_empty() {
                st.selecting = false;
            }
        }
        self.push_messages();
        self.push_selection();
    }

    // ───────────── пересылка ─────────────

    fn start_forward(self: &Arc<Self>, mut ids: Vec<i64>) {
        ids.sort_unstable();
        let picks = {
            let mut st = self.st.lock().unwrap();
            let from: (&'static str, i64) = if let Some(g) = st.group_open {
                ("group", g)
            } else if let Some(p) = &st.peer {
                ("dm", p.id)
            } else {
                return;
            };
            let picks: Vec<PickEntry> = all_rows(&st)
                .into_iter()
                .map(|r| PickEntry { id: r.id, nick: r.name, sub: r.sub, on: false })
                .collect();
            st.forward = Some(Forward { from, ids, picks: picks.clone() });
            picks
        };
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            b.set_forward_picks(pick_items(&picks));
            b.set_forward_count(0);
            b.set_forward_error("".into());
            b.set_forward_open(true);
        });
    }

    pub(super) fn forward_toggle(self: &Arc<Self>, idx: usize) {
        let (picks, count) = {
            let mut st = self.st.lock().unwrap();
            let Some(f) = st.forward.as_mut() else { return };
            let Some(p) = f.picks.get_mut(idx) else { return };
            p.on = !p.on;
            (f.picks.clone(), f.picks.iter().filter(|p| p.on).count())
        };
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            b.set_forward_picks(pick_items(&picks));
            b.set_forward_count(count as i32);
        });
    }

    pub(super) fn forward_cancel(self: &Arc<Self>) {
        self.st.lock().unwrap().forward = None;
        self.ui(|ui| ui.global::<Backend>().set_forward_open(false));
    }

    pub(super) fn forward_confirm(self: &Arc<Self>) {
        let (api, from, ids, targets) = {
            let st = self.st.lock().unwrap();
            let Some(f) = st.forward.as_ref() else { return };
            let targets: Vec<(i64, String)> = f.picks.iter().filter(|p| p.on).map(|p| (p.id, p.nick.clone())).collect();
            (st.api.clone(), f.from, f.ids.clone(), targets)
        };
        let Some(api) = api else { return };
        if targets.is_empty() {
            return;
        }
        let app = self.clone();
        self.rt.spawn(async move {
            let mut done: Vec<i64> = Vec::new();
            let mut failed: Option<String> = None;
            for (tid, name) in &targets {
                let to = if *tid < 0 { ("group", -*tid) } else { ("dm", *tid) };
                match api.forward(from, &ids, to).await {
                    Ok(()) => done.push(*tid),
                    Err(e) if e.unauthorized => return app.handle_err(&e),
                    Err(e) => {
                        failed = Some(format!("Не удалось переслать в «{name}»: {}", e.message));
                        break;
                    }
                }
            }
            if let Some(msg) = failed {
                // уже отправленные чаты снимаем с выбора, чтобы повторная попытка их не продублировала
                let (picks, count) = {
                    let mut st = app.st.lock().unwrap();
                    let Some(f) = st.forward.as_mut() else { return };
                    for p in f.picks.iter_mut().filter(|p| done.contains(&p.id)) {
                        p.on = false;
                    }
                    (f.picks.clone(), f.picks.iter().filter(|p| p.on).count())
                };
                app.ui(move |ui| {
                    let b = ui.global::<Backend>();
                    b.set_forward_picks(pick_items(&picks));
                    b.set_forward_count(count as i32);
                    b.set_forward_error(msg.into());
                });
                app.refresh_chats();
                app.refresh_groups();
                return;
            }
            {
                let mut st = app.st.lock().unwrap();
                st.forward = None;
                st.selecting = false;
                st.selected.clear();
            }
            app.ui(|ui| ui.global::<Backend>().set_forward_open(false));
            app.push_selection();
            app.refresh_chats();
            app.refresh_groups();
            // переслали в один чат — открываем его, как в Telegram
            if let [(tid, _)] = targets.as_slice() {
                app.open_chat(*tid);
            }
        });
    }

    // ───────────── события и локальные обновления ─────────────

    /// Подставляет в открытый чат изменённое сообщение и обновляет цитаты на него.
    pub(super) fn replace_message(self: &Arc<Self>, m: Message) {
        {
            let mut st = self.st.lock().unwrap();
            for x in st.messages.iter_mut() {
                if x.id == m.id {
                    *x = m.clone();
                }
                if let Some(r) = x.reply.as_mut().filter(|r| r.id == m.id) {
                    r.body = m.body.clone();
                }
            }
        }
        self.push_messages();
    }

    pub(super) fn replace_group_message(self: &Arc<Self>, m: GroupMessage) {
        {
            let mut st = self.st.lock().unwrap();
            for x in st.gmessages.iter_mut() {
                if x.id == m.id {
                    *x = m.clone();
                }
                if let Some(r) = x.reply.as_mut().filter(|r| r.id == m.id) {
                    r.body = m.body.clone();
                }
            }
        }
        self.push_messages();
    }

    pub(super) fn on_message_edited(self: &Arc<Self>, m: Message) {
        let (me, peer) = {
            let st = self.st.lock().unwrap();
            (st.me.as_ref().map(|u| u.id).unwrap_or(0), st.peer.as_ref().map(|u| u.id))
        };
        let other = if m.from == me { m.to } else { m.from };
        if Some(other) == peer {
            self.replace_message(m);
        }
        self.refresh_chats();
    }

    pub(super) fn on_messages_deleted(self: &Arc<Self>, ids: Vec<i64>) {
        self.remove_messages(&ids);
        self.refresh_chats();
    }

    pub(super) fn on_group_message_edited(self: &Arc<Self>, m: GroupMessage) {
        let open = self.st.lock().unwrap().group_open;
        if open == Some(m.group_id) {
            self.replace_group_message(m);
        }
        self.refresh_groups();
    }

    pub(super) fn on_group_messages_deleted(self: &Arc<Self>, gid: i64, ids: Vec<i64>) {
        let open = self.st.lock().unwrap().group_open;
        if open == Some(gid) {
            self.remove_messages(&ids);
        }
        self.refresh_groups();
    }

    /// Собеседник прочитал наши сообщения до `up_to`: запоминаем время прочтения.
    pub(super) fn apply_read(&self, up_to: i64, at: i64) {
        let mut st = self.st.lock().unwrap();
        let me = st.me.as_ref().map(|u| u.id).unwrap_or(0);
        for m in st.messages.iter_mut().filter(|m| m.from == me && m.id <= up_to && m.read_at == 0) {
            m.read_at = at;
        }
    }

    pub(super) fn on_profile_changed(self: &Arc<Self>, uid: i64) {
        let (is_me, group) = {
            let st = self.st.lock().unwrap();
            (st.me.as_ref().map(|u| u.id) == Some(uid), st.group_open)
        };
        self.refresh_chats();
        self.refresh_requests();
        if let Some(g) = group {
            self.load_group(g, false);
        }
        if is_me {
            self.refresh_me();
        }
    }
}

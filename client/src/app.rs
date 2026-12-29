//! Логика приложения: связывает интерфейс (Slint) с сетью (REST + WebSocket).
//!
//! Потоки: интерфейс живёт в главном потоке, сеть — в tokio. Состояние лежит в `St` под мьютексом
//! (мьютекс никогда не держится через `.await`), в интерфейс данные попадают через
//! `upgrade_in_event_loop`.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex},
};

mod groups;
mod messages;
mod profile;

use chrono::{Datelike, Local, NaiveDate, TimeZone};
use slint::{ComponentHandle, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};
use tokio::{runtime::Handle, task::JoinHandle};

use crate::{
    api::{Api, ApiError, Chat, Folder, GroupDetail, GroupMessage, GroupSummary, IncomingRequest, Message, User},
    store::{self},
    themes,
    ws::{self, Event},
    Backend, ChatItem, FolderItem, MainWindow, MemberItem, PermItem, PickItem, RequestItem, UserItem,
};

/// Строка для выбора в списках с галочками (папки, новый чат, добавление в чат).
#[derive(Clone)]
struct PickEntry {
    id: i64, // человек — id пользователя, группа — минус id группы
    nick: String,
    sub: String,
    on: bool,
}

struct Editor {
    id: i64, // 0 — новая папка
    picks: Vec<PickEntry>,
}

/// Редактор прав админа (назначение или изменение).
#[derive(Clone)]
struct PermEditor {
    uid: i64,
    nick: String,
    is_new: bool,
    mask: i64,
}

/// Строка списка чатов: человек или группа.
#[derive(Clone)]
struct Row {
    id: i64, // у групп отрицательный
    name: String,
    username: String,
    sub: String,
    last: String,
    ts: i64,
    unread: i64,
    online: bool,
    group: bool,
    photo: Option<Buf>,
    /// «Избранное» — личный чат с самим собой
    favorite: bool,
}

/// Фото, выбранное для отправки (уже уменьшенное и сжатое).
struct Attachment {
    bytes: Vec<u8>,
}

/// Картинка аватарки, готовая к передаче в интерфейс (создать `slint::Image` можно только в потоке UI).
type Buf = SharedPixelBuffer<Rgba8Pixel>;

/// Что и куда пересылаем (окно «Переслать»).
struct Forward {
    from: (&'static str, i64), // ("dm", id собеседника) или ("group", id группы)
    ids: Vec<i64>,
    picks: Vec<PickEntry>,
}

#[derive(Default)]
struct St {
    api: Option<Api>,
    me: Option<User>,
    peer: Option<User>,
    messages: Vec<Message>,
    chats: Vec<Chat>,
    folders: Vec<Folder>,
    folder: i64, // 0 — «Все»
    query: String,
    editor: Option<Editor>,
    unread_only: bool,
    // группы
    groups: Vec<GroupSummary>,
    group_open: Option<i64>,
    group: Option<GroupDetail>,
    gmessages: Vec<GroupMessage>,
    perm_editor: Option<PermEditor>,
    add_picks: Vec<PickEntry>,
    new_picks: Vec<PickEntry>,
    // аватарки: id человека → (версия, картинка)
    avatars: HashMap<i64, (i64, Buf)>,
    avatar_loading: HashSet<i64>,
    requests: Vec<IncomingRequest>,
    search: Option<User>,
    // действия с сообщениями
    selecting: bool,
    selected: BTreeSet<i64>,
    replying: Option<i64>,
    editing: Option<i64>,
    forward: Option<Forward>,
    pending_delete: Option<Vec<i64>>,
    // фото в сообщениях: id фото → картинка (хранится не больше IMAGE_CACHE штук, старые вытесняются)
    images: HashMap<i64, Buf>,
    image_order: Vec<i64>,
    image_loading: HashSet<i64>,
    attachment: Option<Attachment>,
    ws: Option<JoinHandle<()>>,
    ticker: Option<JoinHandle<()>>,
}

pub struct App {
    rt: Handle,
    ui: slint::Weak<MainWindow>,
    dir: PathBuf,
    st: Mutex<St>,
    themes: Vec<themes::ThemeDef>,
}

// ───────────── форматирование ─────────────

fn initial(s: &str) -> SharedString {
    s.trim().chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "?".into()).into()
}

/// Цвет аватарки зависит от id: у соседних пользователей он разный.
fn tone(id: i64) -> i32 {
    id.rem_euclid(6) as i32
}

fn fmt_time(ts: i64) -> String {
    Local.timestamp_opt(ts, 0).single().map(|d| d.format("%H:%M").to_string()).unwrap_or_default()
}

fn fmt_chat_time(ts: i64) -> String {
    match Local.timestamp_opt(ts, 0).single() {
        Some(d) if d.date_naive() == Local::now().date_naive() => d.format("%H:%M").to_string(),
        Some(d) => d.format("%d.%m").to_string(),
        None => String::new(),
    }
}

/// Текст сообщения для списка чатов: фото без подписи — «Фото», с подписью — «Фото: подпись».
fn message_text(body: &str, image: i64) -> String {
    let flat = body.replace('\n', " ");
    if image > 0 {
        if flat.trim().is_empty() {
            "Фото".into()
        } else {
            format!("Фото: {flat}")
        }
    } else {
        flat
    }
}

/// В «Избранном» приставку «Вы:» не пишем: там все сообщения свои.
fn preview(m: &Message, me: i64, favorite: bool) -> String {
    let text = message_text(&m.body, m.image);
    if m.from == me && !favorite {
        format!("Вы: {text}")
    } else {
        text
    }
}

const MONTHS: [&str; 12] = [
    "января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря",
];

fn local_date(ts: i64) -> Option<NaiveDate> {
    Local.timestamp_opt(ts, 0).single().map(|d| d.date_naive())
}

/// «Сегодня», «Вчера», «12 марта», «12 марта 2025»
fn day_label(d: NaiveDate) -> String {
    let today = Local::now().date_naive();
    let month = MONTHS[d.month0() as usize];
    if d == today {
        "Сегодня".into()
    } else if Some(d) == today.pred_opt() {
        "Вчера".into()
    } else if d.year() == today.year() {
        format!("{} {month}", d.day())
    } else {
        format!("{} {month} {}", d.day(), d.year())
    }
}

/// «в сети», «был(а) 5 мин назад», «был(а) вчера в 21:40»
fn status_text(c: &Chat) -> String {
    if c.online {
        return "в сети".into();
    }
    let Some(ts) = c.last_seen else { return "не в сети".into() };
    let diff = (Local::now().timestamp() - ts).max(0);
    if diff < 60 {
        return "был(а) только что".into();
    }
    if diff < 3600 {
        return format!("был(а) {} мин назад", diff / 60);
    }
    let Some(d) = Local.timestamp_opt(ts, 0).single() else { return "не в сети".into() };
    let today = Local::now().date_naive();
    if d.date_naive() == today {
        format!("был(а) в {}", d.format("%H:%M"))
    } else if Some(d.date_naive()) == today.pred_opt() {
        format!("был(а) вчера в {}", d.format("%H:%M"))
    } else {
        format!("был(а) {} {}", d.day(), MONTHS[d.month0() as usize])
    }
}

/// Автоматический юзернейм (user_12345678): технический, в интерфейсе его не показываем.
fn is_auto_username(u: &str) -> bool {
    u.strip_prefix("user_").map(|r| r.len() == 8 && r.chars().all(|c| c.is_ascii_digit())).unwrap_or(false)
}

fn plural(n: usize, one: &str, few: &str, many: &str) -> String {
    let (m10, m100) = (n % 10, n % 100);
    let word = if m10 == 1 && m100 != 11 {
        one
    } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
        few
    } else {
        many
    };
    format!("{n} {word}")
}

fn contacts_text(n: usize) -> String {
    plural(n, "чат", "чата", "чатов")
}

fn members_text(n: i64) -> String {
    plural(n.max(0) as usize, "участник", "участника", "участников")
}

fn group_preview(m: &GroupMessage, me: i64) -> String {
    let text = message_text(&m.body, m.image);
    if m.from == me {
        format!("Вы: {text}")
    } else {
        format!("{}: {text}", m.sender)
    }
}

/// Сколько фото из сообщений держим в памяти расшифрованными (старые вытесняются и при необходимости скачиваются снова).
const IMAGE_CACHE: usize = 24;

/// Сервер, к которому подключается приложение. Поля выбора сервера в интерфейсе нет.
const DEFAULT_SERVER: &str = "https://fnlink2.duckdns.org";

/// Адрес сервера. Порядок выбора:
///  1. переменная окружения `FNLINK_SERVER` (для разработки: `FNLINK_SERVER=http://127.0.0.1:3000`);
///  2. адрес, заданный при сборке переменной `FNLINK_DEFAULT_SERVER`;
///  3. `DEFAULT_SERVER`.
fn server_url() -> String {
    if let Ok(v) = std::env::var("FNLINK_SERVER") {
        if !v.trim().is_empty() {
            return v.trim().to_string();
        }
    }
    option_env!("FNLINK_DEFAULT_SERVER").unwrap_or(DEFAULT_SERVER).to_string()
}

/// Фото из кэша, если оно есть и актуально (версия совпадает).
fn cached_photo(st: &St, u: &User) -> Option<Buf> {
    st.avatars.get(&u.id).filter(|a| u.avatar > 0 && a.0 == u.avatar).map(|a| a.1.clone())
}

/// Картинка для интерфейса и признак «фото есть». Вызывать в потоке UI.
fn to_image(b: &Option<Buf>) -> (slint::Image, bool) {
    match b {
        Some(buf) => (slint::Image::from_rgba8(buf.clone()), true),
        None => (slint::Image::default(), false),
    }
}

fn user_item(u: &User, photo: &Option<Buf>) -> UserItem {
    let (photo, has_photo) = to_image(photo);
    UserItem {
        id: u.id as i32,
        nick: u.nick.clone().into(),
        username: u.username.clone().into(),
        initial: initial(&u.nick),
        tone: tone(u.id),
        photo,
        has_photo,
    }
}

fn pick_items(picks: &[PickEntry]) -> ModelRc<PickItem> {
    let items: Vec<PickItem> = picks
        .iter()
        .map(|p| PickItem {
            nick: p.nick.clone().into(),
            username: p.sub.clone().into(),
            initial: initial(&p.nick),
            tone: tone(p.id.abs()),
            selected: p.on,
        })
        .collect();
    ModelRc::new(VecModel::from(items))
}

// ───────────── фильтрация списка ─────────────

/// Все диалоги: друзья и группы вместе, свежие сверху.
fn all_rows(st: &St) -> Vec<Row> {
    let me = st.me.as_ref().map(|u| u.id).unwrap_or(0);
    let open_peer = st.peer.as_ref().map(|u| u.id);
    let mut rows: Vec<Row> = Vec::new();
    for c in &st.chats {
        let favorite = c.user.id == me;
        rows.push(Row {
            id: c.user.id,
            name: if favorite { "Избранное".into() } else { c.user.nick.clone() },
            username: if favorite { String::new() } else { c.user.username.clone() },
            sub: if favorite || is_auto_username(&c.user.username) { String::new() } else { format!("@{}", c.user.username) },
            last: c.last_message.as_ref().map(|m| preview(m, me, favorite)).unwrap_or_else(|| {
                if favorite {
                    "Заметки, фото и сообщения для себя".to_string()
                } else {
                    String::new()
                }
            }),
            ts: c.last_message.as_ref().map(|m| m.created_at).unwrap_or(0),
            unread: if Some(c.user.id) == open_peer { 0 } else { c.unread },
            online: c.online && !favorite,
            group: false,
            photo: if favorite { None } else { cached_photo(st, &c.user) },
            favorite,
        });
    }
    for g in &st.groups {
        rows.push(Row {
            id: -g.id,
            name: g.name.clone(),
            username: String::new(),
            sub: format!("Чат · {}", members_text(g.member_count)),
            last: g.last_message.as_ref().map(|m| group_preview(m, me)).unwrap_or_else(|| members_text(g.member_count)),
            ts: g.last_message.as_ref().map(|m| m.created_at).unwrap_or(0),
            unread: if st.group_open == Some(g.id) { 0 } else { g.unread },
            online: false,
            group: true,
            photo: None,
            favorite: false,
        });
    }
    // «Избранное» всегда первое; дальше свежие сверху (стабильная сортировка: чаты без сообщений внизу в исходном порядке)
    rows.sort_by(|a, b| (!a.favorite).cmp(&!b.favorite).then(b.ts.cmp(&a.ts)));
    rows
}

/// Поиск: с «@» — по юзернейму, без — по названию или нику (по всем чатам, независимо от папки).
/// Без поиска — выбранная папка (или все чаты). Дальше — фильтр «Непрочитанные».
fn visible_rows(st: &St) -> Vec<Row> {
    let mut rows = all_rows(st);
    let q = st.query.trim().to_lowercase();
    if !q.is_empty() {
        rows.retain(|r| match q.strip_prefix('@') {
            Some(name) => !r.group && r.username.to_lowercase().contains(name),
            None => r.name.to_lowercase().contains(&q),
        });
    } else if st.folder != 0 {
        if let Some(f) = st.folders.iter().find(|f| f.id == st.folder) {
            rows.retain(|r| f.members.contains(&r.id));
        }
    }
    if st.unread_only {
        rows.retain(|r| r.unread > 0);
    }
    rows
}

/// Если ищут «@name», которого нет среди друзей, — предложим поискать на сервере.
fn remote_candidate(st: &St) -> String {
    let q = st.query.trim().to_lowercase();
    let Some(name) = q.strip_prefix('@') else { return String::new() };
    let valid = (3..=32).contains(&name.len())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    let mine = st.me.as_ref().map(|m| m.username == name).unwrap_or(false);
    let known = st.chats.iter().any(|c| c.user.username == name);
    if valid && !mine && !known {
        name.to_string()
    } else {
        String::new()
    }
}

impl App {
    pub fn new(rt: Handle, ui: slint::Weak<MainWindow>, dir: PathBuf) -> Arc<Self> {
        let themes = themes::load_all(Some(&dir.join("themes")));
        Arc::new(App { rt, ui, dir, st: Mutex::new(St::default()), themes })
    }

    fn ui(&self, f: impl FnOnce(MainWindow) + Send + 'static) {
        let _ = self.ui.upgrade_in_event_loop(f);
    }

    fn api(&self) -> Option<Api> {
        self.st.lock().unwrap().api.clone()
    }

    /// Применить тему по id ("system" — по настройке ОС). Вызывать из потока интерфейса.
    fn apply_theme(&self, ui: &MainWindow, id: &str) {
        let b = ui.global::<Backend>();
        let def = themes::resolve(&self.themes, id);
        themes::apply(ui, def);
        b.set_theme_id(def.id.clone().into());
        b.set_themes(ModelRc::new(VecModel::from(themes::items(&self.themes))));
    }

    // ───────────── привязка колбэков интерфейса ─────────────

    pub fn bind(self: &Arc<Self>, ui: &MainWindow) {
        let b = ui.global::<Backend>();
        let saved = store::load(&self.dir);
        self.apply_theme(ui, &saved.theme_id());
        b.set_server(crate::api::normalize_server(&server_url()).into());
        b.set_profile_open(saved.profile_open); // плашка профиля остаётся открытой между запусками

        macro_rules! on {
            ($setter:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {{
                let $app = self.clone();
                b.$setter(move |$($arg),*| $body);
            }};
        }
        // адрес из интерфейса не используется: сервер всегда один (см. server_url)
        on!(on_login, |a, _server, user, pw| a.login(server_url(), user.to_string(), pw.to_string()));
        on!(on_register, |a, _server, nick, pw, pw2| {
            a.register(server_url(), nick.to_string(), pw.to_string(), pw2.to_string())
        });
        on!(on_logout, |a| a.logout_local(""));
        on!(on_retry, |a| a.retry());
        on!(on_theme_changed, |a, id| {
            let id = id.to_string();
            store::update(&a.dir, |s| s.theme_id = id.clone());
            if let Some(ui) = a.ui.upgrade() {
                a.apply_theme(&ui, &id);
            }
        });
        on!(on_search_changed, |a, q| a.search_changed(q.to_string()));
        on!(on_select_folder, |a, id| a.select_folder(id as i64));
        on!(on_unread_only_changed, |a, v| a.set_unread_only(v));
        on!(on_open_chat, |a, id| a.open_chat(id as i64));
        on!(on_close_chat, |a| a.close_chat());
        on!(on_open_group_info, |a| a.open_group_info());
        on!(on_group_rename, |a, name| a.group_rename(name.to_string()));
        on!(on_member_action, |a, uid, action, arg| a.member_action(uid as i64, action.to_string(), arg as i64));
        on!(on_toggle_perm, |a, i| a.toggle_perm(i as usize));
        on!(on_save_perms, |a| a.save_perms());
        on!(on_cancel_perms, |a| a.cancel_perms());
        on!(on_group_add_start, |a| a.group_add_start());
        on!(on_group_add_toggle, |a, i| a.group_add_toggle(i as usize));
        on!(on_group_add_confirm, |a| a.group_add_confirm());
        on!(on_group_add_cancel, |a| a.group_add_cancel());
        on!(on_leave_group, |a| a.leave_group());
        on!(on_delete_group, |a| a.delete_group());
        on!(on_new_group_start, |a| a.new_group_start());
        on!(on_new_group_toggle, |a, i| a.new_group_toggle(i as usize));
        on!(on_create_group, |a, name| a.create_group(name.to_string()));
        on!(on_send_message, |a, text| a.send_message(text.to_string()));
        on!(on_find_user, |a, name| a.find_user(name.to_string()));
        on!(on_add_friend, |a, name| a.add_friend(name.to_string()));
        on!(on_accept_request, |a, id| a.answer_request(id as i64, true));
        on!(on_decline_request, |a, id| a.answer_request(id as i64, false));
        on!(on_save_nick, |a, nick| a.save_nick(nick.to_string()));
        on!(on_save_username, |a, name| a.save_username(name.to_string()));
        on!(on_new_folder, |a| a.open_editor(0));
        on!(on_edit_folder, |a, id| a.open_editor(id as i64));
        on!(on_toggle_pick, |a, i| a.toggle_pick(i as usize));
        on!(on_save_folder, |a, name| a.save_folder(name.to_string()));
        on!(on_delete_folder, |a, id| a.delete_folder(id as i64));
        on!(on_cancel_folder, |a| a.close_editor());
        // профиль
        on!(on_profile_open_changed, |_a, open| store::update(&_a.dir, |s| s.profile_open = open));
        on!(on_pick_photo, |a| a.pick_photo());
        on!(on_cancel_attach, |a| a.cancel_attach());
        on!(on_open_image, |a, id| a.open_image(id as i64));
        on!(on_pick_avatar, |a| a.pick_avatar());
        on!(on_remove_avatar, |a| a.remove_avatar());
        on!(on_save_bio, |a, bio| a.save_bio(bio.to_string()));
        // действия с сообщениями
        on!(on_jump_request, |a, id| a.jump_request(id as i64));
        on!(on_msg_action, |a, id, action| a.msg_action(id as i64, action.to_string()));
        on!(on_toggle_select, |a, id| a.toggle_select(id as i64));
        on!(on_cancel_select, |a| a.cancel_select());
        on!(on_delete_selected, |a| a.delete_selected());
        on!(on_forward_selected, |a| a.forward_selected());
        on!(on_cancel_reply, |a| a.cancel_reply());
        on!(on_cancel_edit, |a| a.cancel_edit());
        on!(on_forward_toggle, |a, i| a.forward_toggle(i as usize));
        on!(on_forward_confirm, |a| a.forward_confirm());
        on!(on_forward_cancel, |a| a.forward_cancel());
        on!(on_confirm_yes, |a| a.confirm_yes());
        on!(on_confirm_no, |a| a.confirm_no());
    }

    // ───────────── авторизация ─────────────

    pub fn restore_session(self: &Arc<Self>) {
        let saved = store::load(&self.dir);
        let Some(token) = saved.token.clone() else { return };
        let server = server_url();
        if crate::api::normalize_server(&saved.server) != crate::api::normalize_server(&server) {
            // сессия осталась от другого сервера (например, от старой версии): её токен чужому серверу не отправляем
            store::update(&self.dir, |s| s.token = None);
            return;
        }
        self.ui(|ui| ui.global::<Backend>().set_restoring(true));
        let app = self.clone();
        self.rt.spawn(async move {
            let api = Api::new(&server, Some(token.clone()));
            match api.me().await {
                Ok(me) => app.start_session(api.base().to_string(), token, me),
                Err(e) => {
                    if e.unauthorized {
                        store::update(&app.dir, |s| s.token = None);
                    }
                    let msg = if e.unauthorized { "Сессия истекла, войдите снова".to_string() } else { e.message };
                    app.ui(move |ui| {
                        let b = ui.global::<Backend>();
                        b.set_restoring(false);
                        b.set_error(msg.into());
                    });
                }
            }
        });
    }

    fn begin_auth(&self) {
        self.ui(|ui| {
            let b = ui.global::<Backend>();
            b.set_busy(true);
            b.set_error("".into());
        });
    }

    fn fail_auth(&self, msg: String) {
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            b.set_busy(false);
            b.set_error(msg.into());
        });
    }

    fn login(self: &Arc<Self>, server: String, username: String, password: String) {
        if username.trim().is_empty() || password.is_empty() {
            return self.fail_auth("Введите ник и пароль".into());
        }
        self.begin_auth();
        let app = self.clone();
        self.rt.spawn(async move {
            let api = Api::new(&server, None);
            match api.login(&username, &password).await {
                Ok(r) => app.start_session(api.base().to_string(), r.token, r.user),
                Err(e) => app.fail_auth(e.message),
            }
        });
    }

    fn register(self: &Arc<Self>, server: String, nick: String, pw: String, pw2: String) {
        if nick.trim().is_empty() {
            return self.fail_auth("Введите ник".into());
        }
        if pw != pw2 {
            return self.fail_auth("Пароли не совпадают".into());
        }
        self.begin_auth();
        let app = self.clone();
        self.rt.spawn(async move {
            let api = Api::new(&server, None);
            match api.register(&nick, &pw, &pw2).await {
                Ok(r) => app.start_session(api.base().to_string(), r.token, r.user),
                Err(e) => app.fail_auth(e.message),
            }
        });
    }

    fn start_session(self: &Arc<Self>, server: String, token: String, me: User) {
        {
            let (srv, tok) = (server.clone(), token.clone());
            store::update(&self.dir, move |s| {
                s.server = srv;
                s.token = Some(tok);
            });
        }
        let api = Api::new(&server, Some(token));
        {
            let mut st = self.st.lock().unwrap();
            if let Some(h) = st.ws.take() {
                h.abort();
            }
            if let Some(h) = st.ticker.take() {
                h.abort();
            }
            *st = St::default();
            let app = self.clone();
            st.ws = Some(self.rt.spawn(ws::run(api.ws_url(), move |ev| app.on_event(ev))));
            // раз в минуту пересчитываем «был(а) N мин назад»
            let app = self.clone();
            st.ticker = Some(self.rt.spawn(async move {
                let mut iv = tokio::time::interval(std::time::Duration::from_secs(60));
                iv.tick().await;
                loop {
                    iv.tick().await;
                    app.push_chats();
                }
            }));
            st.api = Some(api);
            st.me = Some(me.clone());
        }
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            b.set_busy(false);
            b.set_restoring(false);
            b.set_error("".into());
            b.set_server(server.into());
            b.set_me_nick(me.nick.clone().into());
            b.set_me_username(me.username.clone().into());
            b.set_me_initial(initial(&me.nick));
            b.set_me_tone(tone(me.id));
            b.set_me_username_temp(is_auto_username(&me.username));
            b.set_me_bio(me.bio.clone().into());
            b.set_me_has_photo(false);
            b.set_peer_id(0);
            b.set_view(0);
            b.set_folder(0);
            b.set_query("".into());
            b.set_list_error("".into());
            b.set_chats_loading(true);
            b.set_connected(true);
            b.set_logged_in(true);
        });
        self.load_all();
    }

    fn load_all(self: &Arc<Self>) {
        self.want_avatars();
        self.refresh_chats();
        self.refresh_groups();
        self.refresh_requests();
        self.refresh_folders();
    }

    fn retry(self: &Arc<Self>) {
        self.ui(|ui| {
            let b = ui.global::<Backend>();
            b.set_list_error("".into());
            b.set_chats_loading(true);
        });
        self.load_all();
    }

    fn logout_local(self: &Arc<Self>, message: &str) {
        {
            let mut st = self.st.lock().unwrap();
            if let Some(h) = st.ws.take() {
                h.abort();
            }
            if let Some(h) = st.ticker.take() {
                h.abort();
            }
            *st = St::default();
        }
        store::update(&self.dir, |s| s.token = None);
        let message = message.to_string();
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            b.set_logged_in(false);
            b.set_busy(false);
            b.set_peer_id(0);
            b.set_view(0);
            b.set_folder(0);
            b.set_query("".into());
            b.set_chats(ModelRc::new(VecModel::default()));
            b.set_folders(ModelRc::new(VecModel::default()));
            b.set_messages(ModelRc::new(VecModel::default()));
            b.set_requests(ModelRc::new(VecModel::default()));
            b.set_search_found(false);
            b.set_friends_info("".into());
            b.set_friends_query("".into());
            b.set_settings_info("".into());
            b.set_chat_error("".into());
            b.set_editor_open(false);
            b.set_chat_is_group(false);
            b.set_chat_readonly("".into());
            b.set_group_add_open(false);
            b.set_perm_open(false);
            b.set_me_has_photo(false);
            b.set_peer_has_photo(false);
            b.set_menu_open(false);
            b.set_reply_active(false);
            b.set_edit_active(false);
            b.set_selecting(false);
            b.set_forward_open(false);
            b.set_confirm_open(false);
            b.set_error(message.into());
        });
    }

    fn handle_err(self: &Arc<Self>, e: &ApiError) {
        if e.unauthorized {
            self.logout_local("Сессия истекла, войдите снова");
        } else {
            eprintln!("api error: {e}");
        }
    }

    // ───────────── события WebSocket ─────────────

    fn on_event(self: &Arc<Self>, ev: Event) {
        match ev {
            Event::Connected { resync } => {
                self.ui(|ui| ui.global::<Backend>().set_connected(true));
                if resync {
                    self.load_all();
                    let (peer, group) = {
                        let st = self.st.lock().unwrap();
                        (st.peer.clone(), st.group_open)
                    };
                    if let Some(p) = peer {
                        self.load_history(p.id);
                    }
                    if let Some(g) = group {
                        self.load_group(g, true);
                    }
                }
            }
            Event::Disconnected => self.ui(|ui| ui.global::<Backend>().set_connected(false)),
            Event::Message(m) => self.on_incoming(m),
            Event::GroupMessage(m) => self.on_group_message(m),
            Event::GroupChanged(g) => self.on_group_changed(g),
            Event::MessageEdited(m) => self.on_message_edited(m),
            Event::MessagesDeleted(ids) => self.on_messages_deleted(ids),
            Event::GroupMessageEdited(m) => self.on_group_message_edited(m),
            Event::GroupMessagesDeleted { group_id, ids } => self.on_group_messages_deleted(group_id, ids),
            Event::ProfileChanged(uid) => self.on_profile_changed(uid),
            Event::FriendRequest => self.refresh_requests(),
            Event::FriendAccepted => self.refresh_chats(),
            Event::Presence { user_id, online, last_seen } => {
                {
                    let mut st = self.st.lock().unwrap();
                    for c in st.chats.iter_mut().filter(|c| c.user.id == user_id) {
                        c.online = online;
                        if last_seen.is_some() {
                            c.last_seen = last_seen;
                        }
                    }
                }
                self.push_chats();
            }
            Event::Read { user_id, up_to, at } => {
                let is_peer = {
                    let mut st = self.st.lock().unwrap();
                    for c in st.chats.iter_mut().filter(|c| c.user.id == user_id) {
                        c.read_upto = c.read_upto.max(up_to);
                    }
                    st.peer.as_ref().map(|u| u.id) == Some(user_id)
                };
                if is_peer {
                    self.apply_read(up_to, at);
                    self.push_messages();
                }
            }
        }
    }

    fn on_incoming(self: &Arc<Self>, m: Message) {
        let (me, peer) = {
            let st = self.st.lock().unwrap();
            (st.me.as_ref().map(|u| u.id), st.peer.as_ref().map(|u| u.id))
        };
        let Some(me) = me else { return };
        let other = if m.from == me { m.to } else { m.from };
        if Some(other) == peer {
            let inserted = self.append_message(m.clone());
            if m.from != me {
                if let Some(api) = self.api() {
                    let app = self.clone();
                    self.rt.spawn(async move {
                        let _ = api.mark_read(other).await;
                        app.refresh_chats();
                    });
                    return;
                }
            }
            if inserted {
                self.refresh_chats();
            }
        } else {
            self.refresh_chats();
        }
    }

    // ───────────── чаты, папки, поиск ─────────────

    fn refresh_chats(self: &Arc<Self>) {
        let Some(api) = self.api() else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            match api.chats().await {
                Ok(chats) => {
                    {
                        let mut st = app.st.lock().unwrap();
                        // у открытого собеседника мог измениться профиль
                        if let Some(p) = st.peer.as_mut() {
                            if let Some(c) = chats.iter().find(|c| c.user.id == p.id) {
                                *p = c.user.clone();
                            }
                        }
                        st.chats = chats;
                    }
                    app.push_chats();
                    app.push_profile();
                    app.want_avatars();
                }
                Err(e) if e.unauthorized => app.handle_err(&e),
                Err(e) => {
                    // список уже на экране — не затираем его из-за временного сбоя
                    let empty = app.st.lock().unwrap().chats.is_empty();
                    if empty {
                        app.ui(move |ui| {
                            let b = ui.global::<Backend>();
                            b.set_chats_loading(false);
                            b.set_list_error(e.message.into());
                        });
                    }
                }
            }
        });
    }

    fn refresh_folders(self: &Arc<Self>) {
        let Some(api) = self.api() else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            match api.folders().await {
                Ok(folders) => {
                    {
                        let mut st = app.st.lock().unwrap();
                        st.folders = folders;
                        if st.folder != 0 && !st.folders.iter().any(|f| f.id == st.folder) {
                            st.folder = 0;
                        }
                    }
                    app.push_chats();
                }
                Err(e) => app.handle_err(&e),
            }
        });
    }

    fn search_changed(self: &Arc<Self>, q: String) {
        self.st.lock().unwrap().query = q;
        self.push_chats();
    }

    fn set_unread_only(self: &Arc<Self>, v: bool) {
        self.st.lock().unwrap().unread_only = v;
        self.push_chats();
    }

    fn select_folder(self: &Arc<Self>, id: i64) {
        {
            let mut st = self.st.lock().unwrap();
            st.folder = if id == 0 || st.folders.iter().any(|f| f.id == id) { id } else { 0 };
        }
        self.push_chats();
    }

    /// Перерисовывает список чатов и рейку папок по текущему состоянию.
    fn push_chats(&self) {
        let (rows, remote, peer_online, peer_status, dm_open) = {
            let st = self.st.lock().unwrap();
            let peer = st.peer.as_ref().map(|u| u.id);
            let peer_chat = peer.and_then(|p| st.chats.iter().find(|c| c.user.id == p));
            let peer_online = peer_chat.map(|c| c.online).unwrap_or(false);
            let peer_status = peer_chat.map(status_text).unwrap_or_default();
            (visible_rows(&st), remote_candidate(&st), peer_online, peer_status, peer.is_some())
        };
        self.ui(move |ui| {
            let items: Vec<ChatItem> = rows
                .iter()
                .map(|r| {
                    let (photo, has_photo) = to_image(&r.photo);
                    ChatItem {
                        id: r.id as i32,
                        nick: r.name.clone().into(),
                        username: if is_auto_username(&r.username) { "".into() } else { r.username.clone().into() },
                        initial: initial(&r.name),
                        tone: tone(r.id.abs()),
                        last: r.last.clone().into(),
                        time: if r.ts > 0 { fmt_chat_time(r.ts).into() } else { "".into() },
                        unread: r.unread as i32,
                        online: r.online,
                        group: r.group,
                        photo,
                        has_photo,
                        favorite: r.favorite,
                    }
                })
                .collect();
            let b = ui.global::<Backend>();
            b.set_chats(ModelRc::new(VecModel::from(items)));
            b.set_remote_username(remote.into());
            b.set_chats_loading(false);
            b.set_list_error("".into());
            if dm_open {
                b.set_peer_online(peer_online);
                b.set_peer_status(peer_status.into());
            }
        });
        self.push_folders();
    }

    fn push_folders(&self) {
        let (items, total, current, name) = {
            let st = self.st.lock().unwrap();
            let rows = all_rows(&st);
            let total: i64 = rows.iter().map(|r| r.unread).sum();
            let items: Vec<(i64, String, usize, i64)> = st
                .folders
                .iter()
                .map(|f| {
                    let inside: Vec<&Row> = rows.iter().filter(|r| f.members.contains(&r.id)).collect();
                    (f.id, f.name.clone(), inside.len(), inside.iter().map(|r| r.unread).sum())
                })
                .collect();
            let name = st.folders.iter().find(|f| f.id == st.folder).map(|f| f.name.clone()).unwrap_or_default();
            (items, total, st.folder, name)
        };
        self.ui(move |ui| {
            let folders: Vec<FolderItem> = items
                .into_iter()
                .map(|(id, name, count, unread)| FolderItem {
                    id: id as i32,
                    name: name.into(),
                    count_text: contacts_text(count).into(),
                    unread: unread as i32,
                })
                .collect();
            let b = ui.global::<Backend>();
            b.set_folders(ModelRc::new(VecModel::from(folders)));
            b.set_total_unread(total as i32);
            b.set_folder(current as i32);
            b.set_folder_name(name.into());
        });
    }

    // ───────────── редактор папок ─────────────

    fn open_editor(self: &Arc<Self>, id: i64) {
        let (name, picks) = {
            let mut st = self.st.lock().unwrap();
            let folder = st.folders.iter().find(|f| f.id == id).cloned();
            let members = folder.as_ref().map(|f| f.members.clone()).unwrap_or_default();
            let name = folder.map(|f| f.name).unwrap_or_default();
            let picks: Vec<PickEntry> = all_rows(&st)
                .into_iter()
                .filter(|r| !r.favorite)
                .map(|r| PickEntry { on: members.contains(&r.id), id: r.id, nick: r.name, sub: r.sub })
                .collect();
            st.editor = Some(Editor { id, picks: picks.clone() });
            (name, picks)
        };
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            b.set_editor_id(id as i32);
            b.set_editor_name(name.into());
            b.set_folder_error("".into());
            b.set_editor_picks(pick_items(&picks));
            b.set_editor_open(true);
        });
    }

    fn toggle_pick(self: &Arc<Self>, idx: usize) {
        let picks = {
            let mut st = self.st.lock().unwrap();
            let Some(ed) = st.editor.as_mut() else { return };
            let Some(p) = ed.picks.get_mut(idx) else { return };
            p.on = !p.on;
            ed.picks.clone()
        };
        self.ui(move |ui| ui.global::<Backend>().set_editor_picks(pick_items(&picks)));
    }

    fn close_editor(self: &Arc<Self>) {
        self.st.lock().unwrap().editor = None;
        self.ui(|ui| {
            let b = ui.global::<Backend>();
            b.set_editor_open(false);
            b.set_folder_error("".into());
        });
    }

    fn save_folder(self: &Arc<Self>, name: String) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return self.ui(|ui| ui.global::<Backend>().set_folder_error("Назовите папку".into()));
        }
        let (api, id, members) = {
            let st = self.st.lock().unwrap();
            let Some(ed) = st.editor.as_ref() else { return };
            let members: Vec<i64> = ed.picks.iter().filter(|p| p.on).map(|p| p.id).collect();
            (st.api.clone(), ed.id, members)
        };
        let Some(api) = api else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            let res =
                if id == 0 { api.create_folder(&name, &members).await } else { api.update_folder(id, &name, &members).await };
            match res {
                Ok(_) => {
                    app.close_editor();
                    app.refresh_folders();
                }
                Err(e) if e.unauthorized => app.handle_err(&e),
                Err(e) => app.ui(move |ui| ui.global::<Backend>().set_folder_error(e.message.into())),
            }
        });
    }

    fn delete_folder(self: &Arc<Self>, id: i64) {
        let Some(api) = self.api() else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            match api.delete_folder(id).await {
                Ok(()) => {
                    {
                        let mut st = app.st.lock().unwrap();
                        if st.folder == id {
                            st.folder = 0;
                        }
                    }
                    app.refresh_folders();
                }
                Err(e) => app.handle_err(&e),
            }
        });
    }

    // ───────────── сообщения ─────────────

    /// true, если сообщение новое (его ещё не было в списке).
    fn append_message(self: &Arc<Self>, m: Message) -> bool {
        {
            let mut st = self.st.lock().unwrap();
            if st.messages.iter().any(|x| x.id == m.id) {
                return false;
            }
            st.messages.push(m);
            st.messages.sort_by_key(|x| x.id);
        }
        self.push_messages();
        true
    }

    fn load_history(self: &Arc<Self>, peer_id: i64) {
        let Some(api) = self.api() else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            match api.history(peer_id, 100).await {
                Ok(msgs) => {
                    {
                        let mut st = app.st.lock().unwrap();
                        if st.peer.as_ref().map(|u| u.id) != Some(peer_id) {
                            return; // пока грузилось, пользователь ушёл в другой чат
                        }
                        st.messages = msgs;
                    }
                    app.push_messages();
                    let _ = api.mark_read(peer_id).await;
                    app.refresh_chats();
                }
                Err(e) if e.unauthorized => app.handle_err(&e),
                Err(_) => app.ui(|ui| {
                    let b = ui.global::<Backend>();
                    b.set_messages_loading(false);
                    b.set_chat_error("Не удалось загрузить переписку".into());
                }),
            }
        });
    }

    fn open_chat(self: &Arc<Self>, id: i64) {
        if id < 0 {
            return self.open_group(-id);
        }
        self.reset_compose();
        let me_id = self.st.lock().unwrap().me.as_ref().map(|u| u.id).unwrap_or(0);
        let favorite = id == me_id;
        let (user, online, status) = {
            let mut st = self.st.lock().unwrap();
            let Some((user, online, status)) = st
                .chats
                .iter()
                .find(|c| c.user.id == id)
                .map(|c| (c.user.clone(), c.online && !favorite, if favorite { "личные заметки".to_string() } else { status_text(c) }))
            else {
                return;
            };
            st.peer = Some(user.clone());
            st.messages.clear();
            st.group_open = None;
            st.group = None;
            st.gmessages.clear();
            (user, online, status)
        };
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            b.set_messages(ModelRc::new(VecModel::default()));
            b.set_messages_loading(true);
            b.set_chat_error("".into());
            b.set_peer_nick(if favorite { "Избранное".into() } else { user.nick.clone().into() });
            b.set_peer_username(user.username.clone().into());
            b.set_peer_initial(if favorite { "И".into() } else { initial(&user.nick) });
            b.set_peer_tone(tone(user.id));
            b.set_peer_online(online);
            b.set_peer_status(status.into());
            b.set_chat_is_favorite(favorite);
            b.set_chat_is_group(false);
            b.set_chat_readonly("".into());
            b.set_peer_id(user.id as i32);
        });
        self.push_profile();
        self.load_history(id);
    }

    fn close_chat(self: &Arc<Self>) {
        self.reset_compose();
        {
            let mut st = self.st.lock().unwrap();
            st.peer = None;
            st.messages.clear();
            st.group_open = None;
            st.group = None;
            st.gmessages.clear();
        }
        self.ui(|ui| {
            let b = ui.global::<Backend>();
            b.set_chat_is_group(false);
            b.set_chat_is_favorite(false);
            b.set_chat_readonly("".into());
            b.set_peer_id(0);
            b.set_messages(ModelRc::new(VecModel::default()));
            b.set_messages_loading(false);
            b.set_chat_error("".into());
        });
        self.push_chats();
    }

    fn send_message(self: &Arc<Self>, text: String) {
        let text = text.trim().to_string();
        // режим правки: это не новое сообщение, а изменение старого
        let (editing, replying, attachment) = {
            let mut st = self.st.lock().unwrap();
            if text.is_empty() && st.attachment.is_none() {
                return;
            }
            (st.editing, st.replying.take(), st.attachment.as_ref().map(|a| a.bytes.clone()))
        };
        if let Some(mid) = editing {
            if text.is_empty() {
                return; // текст при правке стирать нельзя (у сообщения с фото можно, но это редкий случай)
            }
            return self.submit_edit(mid, text);
        }
        if replying.is_some() {
            self.ui(|ui| ui.global::<Backend>().set_reply_active(false));
        }
        if self.send_group_message(&text, replying, attachment.clone()) {
            return;
        }
        let (api, peer) = {
            let st = self.st.lock().unwrap();
            (st.api.clone(), st.peer.clone())
        };
        let (Some(api), Some(peer)) = (api, peer) else { return };
        self.ui(|ui| ui.global::<Backend>().set_chat_error("".into()));
        let app = self.clone();
        self.rt.spawn(async move {
            // фото сначала загружается на сервер, потом сообщение ссылается на него
            let image_id = match attachment {
                Some(bytes) => match api.upload_image(bytes).await {
                    Ok(u) => Some(u.id),
                    Err(e) => return app.send_failed(e, text),
                },
                None => None,
            };
            match api.send_message(peer.id, &text, replying, image_id).await {
                Ok(m) => {
                    if image_id.is_some() {
                        app.attachment_sent();
                    }
                    if app.append_message(m) {
                        app.refresh_chats();
                    }
                }
                Err(e) => app.send_failed(e, text),
            }
        });
    }

    /// Общая реакция на ошибку отправки: выход при недействительном входе, иначе сообщение и возврат текста в поле.
    pub(super) fn send_failed(self: &Arc<Self>, e: ApiError, text: String) {
        if e.unauthorized {
            return self.handle_err(&e);
        }
        let msg = format!("Не отправлено: {}", e.message);
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            b.set_chat_error(msg.into());
            if b.get_draft().is_empty() {
                b.set_draft(text.into()); // вернуть текст в поле ввода
            }
        });
    }

    // ───────────── друзья ─────────────

    fn refresh_requests(self: &Arc<Self>) {
        let Some(api) = self.api() else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            match api.incoming_requests().await {
                Ok(reqs) => {
                    app.st.lock().unwrap().requests = reqs;
                    app.push_requests();
                    app.want_avatars();
                }
                Err(e) => app.handle_err(&e),
            }
        });
    }

    fn push_requests(&self) {
        let reqs: Vec<(IncomingRequest, Option<Buf>)> = {
            let st = self.st.lock().unwrap();
            st.requests.iter().map(|r| (r.clone(), cached_photo(&st, &r.from))).collect()
        };
        self.ui(move |ui| {
            let items: Vec<RequestItem> = reqs
                .iter()
                .map(|(r, ph)| {
                    let (photo, has_photo) = to_image(ph);
                    RequestItem {
                        request_id: r.request_id as i32,
                        nick: r.from.nick.clone().into(),
                        username: r.from.username.clone().into(),
                        initial: initial(&r.from.nick),
                        tone: tone(r.from.id),
                        photo,
                        has_photo,
                    }
                })
                .collect();
            ui.global::<Backend>().set_requests(ModelRc::new(VecModel::from(items)));
        });
    }

    /// Найденный по юзернейму человек (или сообщение под полем поиска).
    fn set_friends_info(self: &Arc<Self>, found: Option<User>, info: String) {
        let photo = {
            let mut st = self.st.lock().unwrap();
            st.search = found.clone();
            found.as_ref().and_then(|u| cached_photo(&st, u))
        };
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            match found {
                Some(u) => {
                    b.set_search_user(user_item(&u, &photo));
                    b.set_search_found(true);
                }
                None => b.set_search_found(false),
            }
            b.set_friends_info(info.into());
        });
        self.want_avatars();
    }

    fn find_user(self: &Arc<Self>, name: String) {
        let name = name.trim().trim_start_matches('@').to_lowercase();
        if name.is_empty() {
            return;
        }
        let Some(api) = self.api() else { return };
        self.set_friends_info(None, "Ищем…".into());
        let app = self.clone();
        self.rt.spawn(async move {
            match api.find_user(&name).await {
                Ok(u) => {
                    let my_id = app.st.lock().unwrap().me.as_ref().map(|m| m.id);
                    if Some(u.id) == my_id {
                        app.set_friends_info(None, "Это ваш аккаунт.".into());
                    } else {
                        app.set_friends_info(Some(u), "".into());
                    }
                }
                Err(e) if e.unauthorized => app.handle_err(&e),
                Err(e) => app.set_friends_info(None, e.message),
            }
        });
    }

    fn add_friend(self: &Arc<Self>, username: String) {
        let Some(api) = self.api() else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            match api.send_friend_request(&username).await {
                Ok(status) if status == "accepted" => {
                    app.set_friends_info(None, "Вы теперь друзья.".into());
                    app.refresh_chats();
                    app.refresh_requests();
                }
                Ok(_) => app.set_friends_info(None, "Заявка отправлена. Чат появится, когда её примут.".into()),
                Err(e) if e.unauthorized => app.handle_err(&e),
                Err(e) => app.set_friends_info(None, e.message),
            }
        });
    }

    fn answer_request(self: &Arc<Self>, id: i64, accept: bool) {
        let Some(api) = self.api() else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            let res = if accept { api.accept_request(id).await } else { api.decline_request(id).await };
            match res {
                Ok(()) => {
                    app.refresh_requests();
                    if accept {
                        app.refresh_chats();
                    }
                }
                Err(e) => app.handle_err(&e),
            }
        });
    }

    // ───────────── профиль ─────────────

    fn set_settings_info(&self, info: String) {
        self.ui(move |ui| ui.global::<Backend>().set_settings_info(info.into()));
    }

    fn apply_me(self: &Arc<Self>, me: User) {
        self.st.lock().unwrap().me = Some(me.clone());
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            b.set_me_nick(me.nick.clone().into());
            b.set_me_username(me.username.clone().into());
            b.set_me_initial(initial(&me.nick));
            b.set_me_tone(tone(me.id));
            b.set_me_username_temp(is_auto_username(&me.username));
            b.set_me_bio(me.bio.clone().into());
        });
        self.push_profile();
        self.want_avatars();
    }

    fn save_nick(self: &Arc<Self>, nick: String) {
        let Some(api) = self.api() else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            match api.set_nick(nick.trim()).await {
                Ok(me) => {
                    app.apply_me(me);
                    app.set_settings_info("Ник сохранён.".into());
                }
                Err(e) if e.unauthorized => app.handle_err(&e),
                Err(e) => app.set_settings_info(e.message),
            }
        });
    }

    fn save_username(self: &Arc<Self>, username: String) {
        let Some(api) = self.api() else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            let name = username.trim().trim_start_matches('@').to_lowercase();
            match api.set_username(&name).await {
                Ok(me) => {
                    app.apply_me(me);
                    app.set_settings_info("Юзернейм сохранён.".into());
                }
                Err(e) if e.unauthorized => app.handle_err(&e),
                Err(e) => app.set_settings_info(e.message),
            }
        });
    }
}

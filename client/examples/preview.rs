//! Рисует экраны интерфейса в PNG без окна и без сервера (программный рендерер).
//!   cargo run -p fnlink-client --example preview -- <экран> <ширина> <высота> <файл.png>
//! Экраны: auth, chat, nochat, folder, search, searchnick, friends, settings, editor,
//!         empty, emptyfolder, loading, error, offline

use std::{cell::RefCell, fs::File, io::BufWriter, rc::Rc};

use fnlink_client::{Backend, ChatItem, FolderItem, MainWindow, MemberItem, MsgItem, PermItem, PickItem, RequestItem, UserItem};
use slint::{
    platform::{
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
        Clipboard, Platform, PointerEventButton, WindowAdapter, WindowEvent,
    },
    ComponentHandle, Image, LogicalPosition, ModelRc, PhysicalSize, Rgb8Pixel, Rgba8Pixel, SharedPixelBuffer, SharedString,
    VecModel,
};

/// Платформа для рендера без окна; буфер обмена запоминаем, чтобы проверить «Копировать текст».
struct P(Rc<MinimalSoftwareWindow>, Rc<RefCell<String>>);
impl Platform for P {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
    fn set_clipboard_text(&self, text: &str, _clipboard: Clipboard) {
        *self.1.borrow_mut() = text.to_string();
    }
    fn clipboard_text(&self, _clipboard: Clipboard) -> Option<String> {
        Some(self.1.borrow().clone())
    }
}

/// Тестовая «фотография»: диагональный градиент.
fn fake_photo(a: [u8; 3], b: [u8; 3]) -> Image {
    let n = 128u32;
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(n, n);
    for (i, px) in buf.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = ((i as u32 % n) as f32, (i as u32 / n) as f32);
        let t = (x + y) / (2.0 * n as f32);
        let mix = |c: usize| (a[c] as f32 * (1.0 - t) + b[c] as f32 * t) as u8;
        *px = Rgba8Pixel { r: mix(0), g: mix(1), b: mix(2), a: 255 };
    }
    Image::from_rgba8(buf)
}

fn ini(s: &str) -> SharedString {
    s.chars().next().unwrap().to_uppercase().to_string().into()
}

fn chat(id: i32, nick: &str, user: &str, last: &str, time: &str, unread: i32, online: bool) -> ChatItem {
    ChatItem {
        id,
        nick: nick.into(),
        username: user.into(),
        initial: ini(nick),
        tone: id % 6,
        last: last.into(),
        time: time.into(),
        unread,
        online,
        group: false,
        ..Default::default()
    }
}

fn group_chat(id: i32, name: &str, last: &str, time: &str, unread: i32) -> ChatItem {
    let mut c = chat(id, name, "", last, time, unread, false);
    c.group = true;
    c
}

fn member(id: i32, nick: &str, role: &str, status: &str, online: bool, me: bool, can: &str) -> MemberItem {
    let has = |c: &str| can.split(',').any(|x| x == c);
    MemberItem {
        user_id: id,
        nick: nick.into(),
        initial: ini(nick),
        tone: id % 6,
        role_text: role.into(),
        status: status.into(),
        online,
        is_me: me,
        can_mute: has("mute"),
        can_unmute: has("unmute"),
        can_kick: has("kick"),
        can_ban: has("ban"),
        can_promote: has("promote"),
        can_demote: has("demote"),
        can_perms: has("perms"),
        can_transfer: has("transfer"),
        ..Default::default()
    }
}

// serie: (день-разделитель, продолжает серию, показывать время, статус 0/1/2)
fn msg2(text: &str, mine: bool, time: &str, day: &str, tight: bool, show_time: bool, status: i32) -> MsgItem {
    MsgItem { text: text.into(), mine, time: time.into(), day: day.into(), tight, show_time, status, sender: "".into(), ..Default::default() }
}

/// Сообщения для проверки ответов, пересылки, правки, времени прочтения.
fn rich() -> Vec<MsgItem> {
    let mut v = vec![
        msg2("ты на физру завтра идёшь?", false, "21:48", "Вчера", false, true, 0),
        msg2("Да, если не отменят. Ольга Петровна писала, что в зале ремонт", true, "21:55", "", false, true, 2),
        msg2("Значит на улице. Возьми кроссовки, а не сменку", false, "13:54", "Сегодня", false, true, 0),
        msg2("Контрольная переносится на четверг, всем передайте", false, "13:58", "", false, true, 0),
        msg2("Спасибо, посмотрю вечером и отвечу", true, "14:00", "", false, true, 2),
        msg2("давай в 6 у школы", true, "14:02", "", false, true, 1),
        msg2("это про что было?", false, "14:05", "", false, true, 0),
    ];
    for (i, m) in v.iter_mut().enumerate() {
        m.id = i as i32 + 1;
        m.can_delete = m.mine;
        m.can_edit = m.mine;
    }
    v[1].read_text = "Прочитано вчера в 21:58".into();
    v[2].has_reply = true;
    v[2].reply_name = "Вы".into();
    v[2].reply_text = "Да, если не отменят. Ольга Петровна писала, что в зале ремонт".into();
    v[3].fwd = "Ольга Петровна".into();
    v[4].edited = true;
    v[4].read_text = "Прочитано в 14:03".into();
    v[4].has_reply = true;
    v[4].reply_name = "Марат Юсупов".into();
    v[4].reply_text = "Контрольная переносится на четверг, всем передайте".into();
    v[5].read_text = "Не прочитано".into();
    v[6].has_reply = true;
    v[6].reply_deleted = true;
    v
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

fn favorites() -> ChatItem {
    let mut c = chat(1, "Избранное", "", "Заметки, фото и сообщения для себя", "", 0, false);
    c.favorite = true;
    c
}

fn all_chats() -> Vec<ChatItem> {
    vec![
        favorites(),
        group_chat(-1, "11Б класс", "Ольга Петровна: Контрольная в четверг", "13:05", 2),
        chat(2, "Марат Юсупов", "marat_yusupov", "Вы: давай в 6 у школы", "14:02", 0, true),
        chat(3, "Лена Охотникова", "lena_okh", "Скинь фото доски, пожалуйста", "13:40", 3, true),
        chat(5, "Ольга Петровна (физика)", "olga_petrovna", "Контрольная переносится на четверг", "12:15", 1, false),
        chat(4, "Тимофей", "timofey_s", "Вы: ок", "вчера", 0, false),
        chat(
            7,
            "Константин Святославович Вознесенский-Ковальчук",
            "konstantin_voznesensky_kovalchuk",
            "Привет! Как ты там, давно не писали друг другу и вообще",
            "пн",
            0,
            false,
        ),
        chat(8, "Саша К.", "", "", "", 0, true),
    ]
}

thread_local! {
    static CLICK: RefCell<Option<(f32, f32)>> = const { RefCell::new(None) };
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    // темы: встроенные + (необязательно) папка пользовательских из FNLINK_THEMES_DIR
    let user_dir = std::env::var_os("FNLINK_THEMES_DIR").map(std::path::PathBuf::from);
    let all_themes = fnlink_client::themes::load_all(user_dir.as_deref());
    if a.get(1).map(String::as_str) == Some("list") {
        for t in &all_themes {
            let issues = t.audit();
            println!("{:<12} {:<10} {}", t.id, if t.dark { "тёмная" } else { "светлая" }, if issues.is_empty() { "контраст ок".to_string() } else { format!("ПРОБЛЕМЫ: {}", issues.len()) });
            for i in &issues {
                println!("    - {i}");
            }
        }
        return;
    }
    let (screen, w, h, out) = (
        a.get(1).map(String::as_str).unwrap_or("chat"),
        a.get(2).and_then(|x| x.parse::<u32>().ok()).unwrap_or(1000),
        a.get(3).and_then(|x| x.parse::<u32>().ok()).unwrap_or(680),
        a.get(4).map(String::as_str).unwrap_or("preview.png"),
    );

    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let clip = Rc::new(RefCell::new(String::new()));
    slint::platform::set_platform(Box::new(P(window.clone(), clip.clone()))).unwrap();
    let ui = MainWindow::new().unwrap();
    window.set_size(PhysicalSize::new(w, h));
    let b = ui.global::<Backend>();

    // 5-й аргумент: id темы (paper, pine, graphite…); «dark» и «light» — для краткости
    let theme_id = match a.get(5).map(String::as_str) {
        Some("dark") => fnlink_client::themes::DEFAULT_DARK,
        Some("light") | None => fnlink_client::themes::DEFAULT_LIGHT,
        Some(id) => id,
    };
    let def = fnlink_client::themes::resolve(&all_themes, theme_id);
    fnlink_client::themes::apply(&ui, def);
    b.set_theme_id(def.id.clone().into());
    b.set_themes(model(fnlink_client::themes::items(&all_themes)));
    b.set_server("https://fnlink2.duckdns.org".into());
    if screen == "auth" {
        b.set_error("Неверный логин или пароль".into());
    } else {
        b.set_logged_in(true);
        b.set_me_nick("Аня Воронцова".into());
        b.set_me_username("anya_vor".into());
        b.set_me_initial("А".into());
        b.set_me_tone(1);
        b.set_chats(model(all_chats()));
        b.set_total_unread(4);
        b.set_folders(model(vec![
            FolderItem { id: 1, name: "Школа".into(), count_text: "3 контакта".into(), unread: 4 },
            FolderItem { id: 2, name: "Волейбол".into(), count_text: "1 контакт".into(), unread: 0 },
            FolderItem { id: 3, name: "Подготовка к ОГЭ".into(), count_text: "2 контакта".into(), unread: 0 },
        ]));
        b.set_requests(model(vec![RequestItem {
            request_id: 1,
            nick: "Егор Лисин".into(),
            username: "egor_lisin".into(),
            initial: "Е".into(),
            tone: 3,
            ..Default::default()
        }]));

        let open_chat = |b: &Backend| {
            b.set_peer_id(2);
            b.set_peer_nick("Марат Юсупов".into());
            b.set_peer_username("marat_yusupov".into());
            b.set_peer_initial("М".into());
            b.set_peer_tone(2);
            b.set_peer_online(true);
            b.set_peer_status("в сети".into());
            b.set_messages(model(vec![
                msg2("ты на физру завтра идёшь?", false, "21:48", "Вчера", false, false, 0),
                msg2("если да, возьми кроссовки", false, "21:49", "", true, true, 0),
                msg2("Да, если не отменят. Ольга Петровна писала, что в зале ремонт", true, "21:55", "", false, true, 2),
                msg2("Значит на улице. Возьми кроссовки, а не сменку", false, "13:54", "Сегодня", false, true, 0),
                msg2("Скинул план подготовки: https://example.org/materials/oge/2026/matematika/variant-14-razbor-zadach.pdf", false, "13:58", "", false, true, 0),
                msg2("Спасибо!", true, "14:00", "", false, false, 2),
                msg2("Посмотрю вечером", true, "14:00", "", true, false, 2),
                msg2("давай в 6 у школы", true, "14:02", "", true, true, 1),
            ]));
        };

        let open_rich = |b: &Backend| {
            open_chat(b);
            b.set_messages(model(rich()));
            b.set_peer_bio("Девятый «Б», волейбол по вторникам. Пишите после 18:00.".into());
            b.set_peer_handle("@marat_yusupov".into());
            b.set_peer_photo(fake_photo([230, 140, 60], [120, 60, 160]));
            b.set_peer_has_photo(true);
        };
        match screen {
            "rich" => open_rich(&b),
            "profile" => {
                open_rich(&b);
                b.set_profile_open(true);
            }
            "profilenarrow" => {
                open_rich(&b);
                b.set_view(5);
            }
            "reply" => {
                open_rich(&b);
                b.set_reply_active(true);
                b.set_reply_name("Марат Юсупов".into());
                b.set_reply_text("Контрольная переносится на четверг, всем передайте".into());
            }
            "edit" => {
                open_rich(&b);
                b.set_edit_active(true);
                b.set_reply_text("Спасибо, посмотрю вечером и отвечу".into());
                b.set_draft("Спасибо, посмотрю вечером и отвечу завтра".into());
            }
            "select" => {
                open_rich(&b);
                let m = b.get_messages();
                let mut items: Vec<MsgItem> = (0..slint::Model::row_count(&m)).filter_map(|i| slint::Model::row_data(&m, i)).collect();
                items[1].selected = true;
                items[5].selected = true;
                b.set_messages(model(items));
                b.set_selecting(true);
                b.set_selected_count(2);
                b.set_selection_can_delete(true);
            }
            "forward" | "confirm" => {
                open_rich(&b);
                if screen == "forward" {
                    let picks: Vec<PickItem> = all_chats()
                        .iter()
                        .enumerate()
                        .map(|(i, c)| PickItem {
                            nick: c.nick.clone(),
                            username: if c.username.is_empty() { "".into() } else { format!("@{}", c.username).into() },
                            initial: c.initial.clone(),
                            tone: c.tone,
                            selected: i == 0 || i == 2,
                        })
                        .collect();
                    b.set_forward_picks(model(picks));
                    b.set_forward_count(2);
                    b.set_forward_open(true);
                } else {
                    b.set_confirm_text("Удалить сообщение? Оно исчезнет у собеседника.".into());
                    b.set_confirm_open(true);
                }
            }
            "menu" | "menu-mine" | "copy" => {
                open_rich(&b);
                // правый клик по сообщению; координаты можно задать через FN_CLICK="x,y"
                let (x, y) = std::env::var("FN_CLICK")
                    .ok()
                    .and_then(|v| v.split_once(',').map(|(x, y)| (x.parse::<f32>().unwrap(), y.parse::<f32>().unwrap())))
                    .unwrap_or(if screen == "menu" { (620.0, 300.0) } else { (900.0, 420.0) });
                CLICK.with(|c| *c.borrow_mut() = Some((x, y)));
            }
            "jump" => {
                open_chat(&b);
                let mut v: Vec<MsgItem> = Vec::new();
                v.push(msg2("Это то самое сообщение, на которое ответили", false, "09:00", "Сегодня", false, true, 0));
                for i in 0..14 {
                    v.push(msg2(&format!("Сообщение номер {} между ними", i + 1), i % 3 == 0, "10:00", "", false, true, if i % 3 == 0 { 2 } else { 0 }));
                }
                let mut last = msg2("Да-да, я про то, что было утром", true, "14:20", "", false, true, 1);
                last.has_reply = true;
                last.reply_id = std::env::var("FN_REPLY_ID").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
                last.reply_name = "Марат Юсупов".into();
                last.reply_text = "Это то самое сообщение, на которое ответили".into();
                v.push(last);
                for (i, m) in v.iter_mut().enumerate() {
                    m.id = i as i32 + 1;
                }
                b.set_messages(model(v));
                b.set_messages_version(1); // прокрутить в конец, как при открытии чата
            }
            "photomsg" => {
                open_chat(&b);
                let mut v = rich();
                v.truncate(3);
                let mut photo = msg2("", false, "15:10", "", false, true, 0);
                photo.id = 20;
                photo.has_image = true;
                photo.image_ready = true;
                photo.image_w = 1280;
                photo.image_h = 853;
                photo.image = fake_photo([60, 140, 200], [30, 90, 60]);
                let mut mine = msg2("Вот, смотри, какой вид с горы", true, "15:12", "", false, true, 2);
                mine.id = 21;
                mine.has_image = true;
                mine.image_ready = true;
                mine.image_w = 900;
                mine.image_h = 1200;
                mine.image = fake_photo([230, 140, 60], [120, 60, 160]);
                let mut loading = msg2("А это ещё грузится", false, "15:13", "", false, true, 0);
                loading.id = 22;
                loading.has_image = true;
                loading.image_ready = false;
                loading.image_w = 1280;
                loading.image_h = 720;
                v.push(photo);
                v.push(mine);
                v.push(loading);
                b.set_messages(model(v));
            }
            "attach" => {
                open_rich(&b);
                b.set_attach_active(true);
                b.set_attach_thumb(fake_photo([60, 140, 200], [30, 90, 60]));
                b.set_attach_info("Фото · 238 КБ".into());
                b.set_draft("Смотри, какая красота".into());
            }
            "fav" => {
                b.set_peer_id(1);
                b.set_chat_is_favorite(true);
                b.set_peer_nick("Избранное".into());
                b.set_peer_initial("И".into());
                b.set_peer_status("личные заметки".into());
                let mut note = msg2("Купить: молоко, хлеб, батарейки для пульта", true, "09:12", "Сегодня", false, true, 0);
                note.id = 1;
                let mut photo = msg2("Расписание звонков", true, "09:14", "", false, true, 0);
                photo.id = 2;
                photo.has_image = true;
                photo.image_ready = true;
                photo.image_w = 1000;
                photo.image_h = 700;
                photo.image = fake_photo([200, 160, 60], [80, 60, 30]);
                let mut fwd = msg2("Контрольная переносится на четверг, всем передайте", true, "09:20", "", false, true, 0);
                fwd.id = 3;
                fwd.fwd = "Ольга Петровна".into();
                b.set_messages(model(vec![note, photo, fwd]));
            }
            "viewer" => {
                open_chat(&b);
                b.set_viewer_image(fake_photo([60, 140, 200], [30, 90, 60]));
                b.set_viewer_open(true);
            }
            "photos" => {
                open_rich(&b);
                let mut chats = all_chats();
                chats[1].photo = fake_photo([230, 140, 60], [120, 60, 160]);
                chats[1].has_photo = true;
                chats[2].photo = fake_photo([60, 160, 200], [20, 90, 70]);
                chats[2].has_photo = true;
                b.set_chats(model(chats));
                b.set_me_photo(fake_photo([200, 80, 120], [60, 60, 200]));
                b.set_me_has_photo(true);
                b.set_me_bio("Люблю математику и волейбол".into());
            }
            "settingsphoto" => {
                b.set_view(2);
                b.set_me_photo(fake_photo([200, 80, 120], [60, 60, 200]));
                b.set_me_has_photo(true);
                b.set_me_bio("Люблю математику и волейбол".into());
            }
            "chat" => open_chat(&b),
            "folder" => {
                b.set_folder(1);
                b.set_folder_name("Школа".into());
                b.set_chats(model(vec![all_chats()[1].clone(), all_chats()[2].clone(), all_chats()[3].clone()]));
                open_chat(&b);
            }
            "search" => {
                b.set_query("@ma".into());
                b.set_search_focused(true);
                b.set_chats(model(vec![all_chats()[0].clone()]));
                b.set_remote_username("ma".into());
                open_chat(&b);
            }
            "searchnick" => {
                b.set_query("оль".into());
                b.set_chats(model(vec![all_chats()[2].clone()]));
            }
            "friends" => {
                b.set_view(1);
                b.set_friends_query("zoya_m".into());
                b.set_search_found(true);
                b.set_search_user(UserItem { id: 9, nick: "Зоя Миронова".into(), username: "zoya_m".into(), initial: "З".into(), tone: 3, ..Default::default() });
            }
            "settings" => {
                b.set_view(2);
                b.set_settings_info("Ник сохранён.".into());
            }
            "editor" => {
                b.set_view(2);
                b.set_editor_open(true);
                b.set_editor_name("Школа".into());
                let picks: Vec<PickItem> = all_chats()
                    .iter()
                    .enumerate()
                    .map(|(i, c)| PickItem {
                        nick: c.nick.clone(),
                        username: c.username.clone(),
                        initial: c.initial.clone(),
                        tone: c.tone,
                        selected: i == 1 || i == 2,
                    })
                    .collect();
                b.set_editor_picks(model(picks));
            }
            "empty" => {
                b.set_chats(model(Vec::<ChatItem>::new()));
                b.set_folders(model(Vec::<FolderItem>::new()));
                b.set_total_unread(0);
                b.set_requests(model(Vec::<RequestItem>::new()));
            }
            "emptyfolder" => {
                b.set_folder(2);
                b.set_folder_name("Волейбол".into());
                b.set_chats(model(Vec::<ChatItem>::new()));
            }
            "loading" => {
                b.set_chats(model(Vec::<ChatItem>::new()));
                b.set_chats_loading(true);
            }
            "error" => {
                b.set_chats(model(Vec::<ChatItem>::new()));
                b.set_list_error("Нет связи с сервером".into());
                b.set_connected(false);
            }
            "offline" => {
                b.set_connected(false);
                open_chat(&b);
            }
            "group" | "muted" | "groupinfo" | "perms" => {
                b.set_peer_id(-1);
                b.set_peer_nick("11Б класс".into());
                b.set_peer_initial("1".into());
                b.set_peer_tone(1);
                b.set_chat_is_group(true);
                b.set_peer_status("24 участника".into());
                b.set_messages(model(vec![
                    {
                        let mut m = msg2("Контрольная переносится на четверг", false, "13:02", "Сегодня", false, false, 0);
                        m.sender = "Ольга Петровна".into();
                        m
                    },
                    {
                        let mut m = msg2("Поэтому в среду можно не готовиться к ней, лучше повторить прошлую тему", false, "13:03", "", true, true, 0);
                        m.sender = "Ольга Петровна".into();
                        m
                    },
                    {
                        let mut m = msg2("Спасибо, а задачи из учебника с какой страницы?", false, "13:05", "", false, true, 0);
                        m.sender = "Марат Юсупов".into();
                        m
                    },
                    msg2("Со 112-й, номера 4–9", true, "13:06", "", false, true, 0),
                ]));
                if screen == "muted" {
                    b.set_chat_readonly("Вы заглушены до 14:30: писать нельзя.".into());
                }
                if screen == "groupinfo" || screen == "perms" {
                    b.set_view(3);
                    b.set_group_name("11Б класс".into());
                    b.set_group_count_text("24 участника · вы владелец".into());
                    b.set_group_can_rename(true);
                    b.set_group_can_add(true);
                    b.set_group_is_owner(true);
                    b.set_member_open(4);
                    b.set_group_members(model(vec![
                        member(7, "Ольга Петровна", "Владелец", "в сети", true, false, ""),
                        member(1, "Аня Воронцова", "Админ", "", false, true, ""),
                        member(2, "Марат Юсупов", "Админ", "в сети", true, false, "perms,demote,transfer"),
                        member(4, "Тимофей", "", "заглушён до 14:30", false, false, "unmute,promote,kick,ban,transfer"),
                        member(8, "Саша К.", "", "", false, false, "mute,promote,kick,ban,transfer"),
                    ]));
                    b.set_group_banned(model(vec![UserItem { id: 9, nick: "Зоя Миронова".into(), username: "zoya_m".into(), initial: "З".into(), tone: 3, ..Default::default() }]));
                }
                if screen == "perms" {
                    b.set_perm_open(true);
                    b.set_perm_is_new(true);
                    b.set_perm_nick("Саша К.".into());
                    b.set_perm_items(model(vec![
                        PermItem { label: "Заглушать участников".into(), on: true, enabled: true },
                        PermItem { label: "Блокировать и разблокировать".into(), on: false, enabled: true },
                        PermItem { label: "Добавлять людей".into(), on: true, enabled: true },
                        PermItem { label: "Удалять участников".into(), on: false, enabled: false },
                        PermItem { label: "Менять название чата (нет у вас)".into(), on: false, enabled: false },
                        PermItem { label: "Назначать админов (нет у вас)".into(), on: false, enabled: false },
                    ]));
                    b.set_member_open(0);
                }
            }
            "newgroup" => {
                b.set_view(4);
                b.set_new_group_name("Физика, 11Б".into());
                let picks: Vec<PickItem> = all_chats()
                    .iter()
                    .filter(|c| !c.group)
                    .enumerate()
                    .map(|(i, c)| PickItem {
                        nick: c.nick.clone(),
                        username: if c.username.is_empty() { "".into() } else { format!("@{}", c.username).into() },
                        initial: c.initial.clone(),
                        tone: c.tone,
                        selected: i == 0 || i == 1,
                    })
                    .collect();
                b.set_new_group_picks(model(picks));
            }
            _ => {}
        }
    }

    {
        let weak = ui.as_weak();
        ui.global::<Backend>().on_jump_request(move |id| {
            let ui = weak.upgrade().unwrap();
            let b = ui.global::<Backend>();
            b.set_jump_target(id);
            b.set_jump_seq(b.get_jump_seq() + 1);
        });
    }
    ui.show().unwrap();
    slint::platform::update_timers_and_animations();
    let mut buf = vec![Rgb8Pixel::default(); (w * h) as usize];
    // левый клик в точке FN_LCLICK="x,y"; FN_WAIT — сколько миллисекунд ждать после (анимации идут в реальном времени)
    if let Some((x, y)) = std::env::var("FN_LCLICK")
        .ok()
        .and_then(|v| v.split_once(',').map(|(x, y)| (x.parse::<f32>().unwrap(), y.parse::<f32>().unwrap())))
    {
        for _ in 0..3 {
            window.draw_if_needed(|r| {
                r.render(&mut buf, w as usize);
            });
            slint::platform::update_timers_and_animations();
        }
        // прокрутка колесом мыши (FN_SCROLL=dy, отрицательное — вниз)
        if let Some(dy) = std::env::var("FN_SCROLL").ok().and_then(|v| v.parse::<f32>().ok()) {
            window.dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(200.0, 300.0) });
            window.dispatch_event(WindowEvent::PointerScrolled { position: LogicalPosition::new(200.0, 300.0), delta_x: 0.0, delta_y: dy });
            for _ in 0..3 {
                slint::platform::update_timers_and_animations();
                window.draw_if_needed(|r| {
                    r.render(&mut buf, w as usize);
                });
            }
        }
        if std::env::var("FN_BEFORE").is_ok() {
            // снимок до клика
            let mut bytes = Vec::with_capacity(buf.len() * 3);
            for p in &buf {
                bytes.extend_from_slice(&[p.r, p.g, p.b]);
            }
            let mut enc = png::Encoder::new(BufWriter::new(File::create(std::env::var("FN_BEFORE").unwrap()).unwrap()), w, h);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().unwrap().write_image_data(&bytes).unwrap();
        }
        let pos = LogicalPosition::new(x, y);
        window.dispatch_event(WindowEvent::PointerMoved { position: pos });
        window.dispatch_event(WindowEvent::PointerPressed { position: pos, button: PointerEventButton::Left });
        window.dispatch_event(WindowEvent::PointerReleased { position: pos, button: PointerEventButton::Left });
        let wait: u64 = std::env::var("FN_WAIT").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
        let start = std::time::Instant::now();
        while start.elapsed().as_millis() < wait as u128 {
            slint::platform::update_timers_and_animations();
            window.draw_if_needed(|r| {
                r.render(&mut buf, w as usize);
            });
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        println!("jump-target = {}", ui.global::<Backend>().get_jump_target());
    }
    // имитация правого клика (и, для «copy», нажатия на пункт меню)
    if let Some((x, y)) = CLICK.with(|c| c.borrow_mut().take()) {
        for _ in 0..2 {
            window.draw_if_needed(|r| {
                r.render(&mut buf, w as usize);
            });
            slint::platform::update_timers_and_animations();
        }
        let pos = LogicalPosition::new(x, y);
        window.dispatch_event(WindowEvent::PointerMoved { position: pos });
        window.dispatch_event(WindowEvent::PointerPressed { position: pos, button: PointerEventButton::Right });
        window.dispatch_event(WindowEvent::PointerReleased { position: pos, button: PointerEventButton::Right });
        slint::platform::update_timers_and_animations();
        println!("menu-open = {}", ui.global::<Backend>().get_menu_open());
        if screen == "copy" {
            for _ in 0..2 {
                window.draw_if_needed(|r| {
                    r.render(&mut buf, w as usize);
                });
                slint::platform::update_timers_and_animations();
            }
            // пункт «Копировать текст» — по FN_ITEM="x,y"
            let (ix, iy) = std::env::var("FN_ITEM")
                .ok()
                .and_then(|v| v.split_once(',').map(|(x, y)| (x.parse::<f32>().unwrap(), y.parse::<f32>().unwrap())))
                .unwrap_or((x + 20.0, y + 60.0));
            let p2 = LogicalPosition::new(ix, iy);
            window.dispatch_event(WindowEvent::PointerMoved { position: p2 });
            window.dispatch_event(WindowEvent::PointerPressed { position: p2, button: PointerEventButton::Left });
            window.dispatch_event(WindowEvent::PointerReleased { position: p2, button: PointerEventButton::Left });
            slint::platform::update_timers_and_animations();
            println!("menu-open after click = {}", ui.global::<Backend>().get_menu_open());
            println!("clipboard = {:?}", clip.borrow());
        }
    }
    for _ in 0..3 {
        window.draw_if_needed(|r| {
            r.render(&mut buf, w as usize);
        });
        slint::platform::update_timers_and_animations();
    }

    let mut bytes = Vec::with_capacity(buf.len() * 3);
    for p in &buf {
        bytes.extend_from_slice(&[p.r, p.g, p.b]);
    }
    let mut enc = png::Encoder::new(BufWriter::new(File::create(out).unwrap()), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&bytes).unwrap();
    println!("saved {out}");
}

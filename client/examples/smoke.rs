//! Проверка сетевого слоя клиента против живого сервера (http://127.0.0.1:3000).

use std::time::Duration;

use fnlink_client::{
    api::Api,
    ws::{self, Event},
};
use tokio::sync::mpsc::unbounded_channel;

async fn expect(rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>, want: &str) {
    loop {
        let got = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .unwrap_or_else(|_| panic!("не дождались события {want}"))
            .unwrap();
        if got == want || (want.ends_with('*') && got.starts_with(&want[..want.len() - 1])) {
            println!("  ✓ событие: {got}");
            return;
        }
    }
}

#[tokio::main]
async fn main() {
    let base = "http://127.0.0.1:3000";
    let anon = Api::new(base, None);
    // ники уникальны, поэтому при повторных запусках берём новые
    let sfx = std::process::id();
    let (na, nb) = (format!("Аня {sfx}"), format!("Борис {sfx}"));
    let un = format!("boris_{sfx}");

    let ra = anon.register(&na, "password1", "password1").await.expect("register A");
    let rb = anon.register(&nb, "password2", "password2").await.expect("register B");
    println!("✓ регистрация: {} ({}), {} ({})", ra.user.nick, ra.user.username, rb.user.nick, rb.user.username);

    let a = Api::new(base, Some(ra.token));
    let b = Api::new(base, Some(rb.token));
    println!("✓ смена username: {}", b.set_username(&un).await.unwrap().username);
    println!("✓ занятый username -> {:?}", a.set_username(&un).await.unwrap_err().message);
    let bad = anon.login(&nb, "wrongpass").await.unwrap_err();
    println!("✓ неверный пароль -> {:?} (unauthorized={})", bad.message, bad.unauthorized);

    let (tx, mut rx) = unbounded_channel();
    tokio::spawn(ws::run(b.ws_url(), move |ev| {
        let _ = tx.send(match ev {
            Event::Connected { .. } => "connected".to_string(),
            Event::Disconnected => "disconnected".into(),
            Event::Message(m) => format!("message:{}", m.body),
            Event::FriendRequest => "friend_request".into(),
            Event::FriendAccepted => "friend_accepted".into(),
            Event::Presence { user_id, online, .. } => format!("presence:{user_id}:{online}"),
            Event::Read { user_id, up_to, .. } => format!("read:{user_id}:{up_to}"),
            Event::GroupMessage(m) => format!("group_message:{}", m.body),
            Event::GroupChanged(g) => format!("group_changed:{g}"),
            Event::MessageEdited(m) => format!("edited:{}", m.body),
            Event::MessagesDeleted(ids) => format!("deleted:{}", ids.len()),
            Event::GroupMessageEdited(m) => format!("group_edited:{}", m.body),
            Event::GroupMessagesDeleted { ids, .. } => format!("group_deleted:{}", ids.len()),
            Event::ProfileChanged(u) => format!("profile:{u}"),
        });
    }));
    expect(&mut rx, "connected").await;

    let found = a.find_user(&un).await.unwrap();
    println!("✓ поиск: {} (@{})", found.nick, found.username);
    println!("✓ написать не другу -> {:?}", a.send_message(found.id, "привет", None).await.unwrap_err().message);
    println!("✓ заявка: {}", a.send_friend_request(&un).await.unwrap());
    expect(&mut rx, "friend_request").await;

    let reqs = b.incoming_requests().await.unwrap();
    println!("✓ входящих заявок: {} (от {})", reqs.len(), reqs[0].from.nick);
    b.accept_request(reqs[0].request_id).await.unwrap();

    // онлайн-статус: Аня подключается — Борис получает событие; отключается — снова событие
    let a_ws = tokio::spawn(ws::run(a.ws_url(), |_| {}));
    expect(&mut rx, &format!("presence:{}:true", ra.user.id)).await;
    assert!(b.chats().await.unwrap()[0].online);
    println!("✓ /chats: Аня online=true");
    a_ws.abort();
    expect(&mut rx, &format!("presence:{}:false", ra.user.id)).await;
    assert!(!b.chats().await.unwrap()[0].online);
    println!("✓ /chats: Аня online=false");

    // папки
    let f = b.create_folder("Школа", &[ra.user.id, 99999]).await.unwrap();
    assert_eq!(f.members, vec![ra.user.id], "посторонний id должен отфильтроваться");
    println!("✓ папка «{}» создана, участники: {:?} (чужой id отброшен)", f.name, f.members);
    let f2 = b.update_folder(f.id, "Школа 11Б", &[]).await.unwrap();
    println!("✓ переименована: «{}», участников: {}", f2.name, f2.members.len());
    println!("✓ пустое название -> {:?}", b.create_folder("   ", &[]).await.unwrap_err().message);
    assert!(a.folders().await.unwrap().is_empty());
    println!("✓ чужие папки не видны");
    assert_eq!(b.folders().await.unwrap().len(), 1);
    b.delete_folder(f.id).await.unwrap();
    println!("✓ удалена; повторно -> {:?}", b.delete_folder(f.id).await.unwrap_err().message);

    let m = a.send_message(found.id, "привет, Борис!", None).await.unwrap();
    println!("✓ отправлено, id={}", m.id);
    expect(&mut rx, "message:привет, Борис!").await;

    let chats = b.chats().await.unwrap();
    println!("✓ чаты Бориса: {} (непрочитанных: {})", chats[0].user.nick, chats[0].unread);
    assert_eq!(chats[0].unread, 1);
    println!("✓ история: {:?}", b.history(ra.user.id, 50).await.unwrap().iter().map(|m| m.body.clone()).collect::<Vec<_>>());
    b.mark_read(ra.user.id).await.unwrap();
    let ca = a.chats().await.unwrap();
    assert_eq!(ca[0].read_upto, m.id, "у Ани сообщение должно отметиться прочитанным");
    println!("✓ статус прочтения: read_upto={} (id сообщения {})", ca[0].read_upto, m.id);
    assert!(b.chats().await.unwrap()[0].last_seen.is_some(), "после выхода Ани из сети у неё должен быть last_seen");
    println!("✓ last_seen Ани записан (виден Борису)");
    assert_eq!(b.chats().await.unwrap()[0].unread, 0);
    println!("✓ после прочтения непрочитанных: 0");
    println!("ws url: {}", b.ws_url().split('?').next().unwrap());

    // ───── ответ, правка, время прочтения ─────
    let reply = b.send_message(ra.user.id, "ответ Борису", Some(m.id)).await.unwrap();
    let r = reply.reply.as_ref().expect("у ответа есть цитата");
    assert_eq!((r.id, r.sender.as_str(), r.body.as_str(), r.deleted), (m.id, na.as_str(), "привет, Борис!", false));
    println!("✓ ответ: цитата «{}» от {}", r.body, r.sender);
    expect(&mut rx, "message:ответ Борису").await;

    let edited = a.edit_message(m.id, "привет, Борис! (ред.)").await.unwrap();
    assert!(edited.edited_at > 0);
    expect(&mut rx, "edited:привет, Борис! (ред.)").await;
    println!("✓ правка видна по WebSocket, edited_at={}", edited.edited_at);
    let hist = a.history(found.id, 50).await.unwrap();
    let mine = hist.iter().find(|x| x.id == m.id).unwrap();
    assert!(mine.read_at > 0, "время прочтения должно сохраниться");
    println!("✓ время прочтения: read_at={}", mine.read_at);
    let quoted = hist.iter().find(|x| x.id == reply.id).unwrap().reply.clone().unwrap();
    assert_eq!(quoted.body, "привет, Борис! (ред.)");
    println!("✓ цитата показывает исправленный текст");

    // ───── «о себе» и аватарка ─────
    a.set_bio("Люблю горы").await.unwrap();
    expect(&mut rx, &format!("profile:{}", ra.user.id)).await;
    assert_eq!(b.chats().await.unwrap()[0].user.bio, "Люблю горы");
    println!("✓ «о себе» дошло до друга");

    let src = image::RgbaImage::from_fn(300, 200, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 90, 255]));
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(src).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let ready = fnlink_client::avatar::prepare(&png).unwrap();
    println!("✓ аватарка подготовлена: {} байт (из {})", ready.len(), png.len());
    let me_a = a.upload_avatar(ready).await.unwrap();
    assert!(me_a.avatar > 0);
    expect(&mut rx, &format!("profile:{}", ra.user.id)).await;
    let ver = b.chats().await.unwrap()[0].user.avatar;
    assert_eq!(ver, me_a.avatar);
    let got = fnlink_client::avatar::decode(&b.avatar(ra.user.id).await.unwrap()).unwrap();
    assert_eq!((got.width(), got.height()), (256, 256));
    println!("✓ друг скачал и расшифровал аватарку {}×{}, версия {ver}", got.width(), got.height());
    a.delete_avatar().await.unwrap();
    expect(&mut rx, &format!("profile:{}", ra.user.id)).await;
    assert_eq!(b.chats().await.unwrap()[0].user.avatar, 0);
    assert!(b.avatar(ra.user.id).await.unwrap_err().not_found);
    println!("✓ аватарка удалена");

    // ───── пересылка и удаление ─────
    b.forward(("dm", ra.user.id), &[m.id, reply.id], ("dm", ra.user.id)).await.unwrap();
    expect(&mut rx, "message:привет, Борис! (ред.)").await;
    expect(&mut rx, "message:ответ Борису").await;
    let hist = b.history(ra.user.id, 50).await.unwrap();
    let fw: Vec<_> = hist.iter().filter(|x| !x.fwd.is_empty()).collect();
    assert_eq!(fw.iter().map(|x| x.fwd.as_str()).collect::<Vec<_>>(), vec![na.as_str(), nb.as_str()]);
    println!("✓ переслано 2: «переслано от» = {:?}", fw.iter().map(|x| x.fwd.clone()).collect::<Vec<_>>());
    assert!(b.edit_message(fw[0].id, "x").await.is_err());
    println!("✓ пересланное изменить нельзя");

    let ids: Vec<i64> = fw.iter().map(|x| x.id).collect();
    b.delete_messages(&ids).await.unwrap();
    expect(&mut rx, "deleted:2").await;
    assert!(b.history(ra.user.id, 50).await.unwrap().iter().all(|x| x.fwd.is_empty()));
    println!("✓ удаление: событие deleted и сообщения исчезли");
    println!("✓ чужое удалить нельзя -> {:?}", b.delete_messages(&[m.id]).await.unwrap_err().message);
    a.delete_messages(&[m.id]).await.unwrap();
    expect(&mut rx, "deleted:1").await;
    let left = b.history(ra.user.id, 50).await.unwrap();
    let q = left.iter().find(|x| x.id == reply.id).unwrap().reply.clone().unwrap();
    assert!(q.deleted);
    println!("✓ ответ на удалённое помечен как «удалено»");

    // ───── группа ─────
    let g = a.create_group("Проверка", &[rb.user.id]).await.unwrap();
    expect(&mut rx, &format!("group_changed:{}", g.id)).await;
    let g1 = a.send_group_message(g.id, "g1", None).await.unwrap();
    expect(&mut rx, "group_message:g1").await;
    b.send_group_message(g.id, "g2", Some(g1.id)).await.unwrap();
    expect(&mut rx, "group_message:g2").await;
    a.edit_group_message(g.id, g1.id, "g1!").await.unwrap();
    expect(&mut rx, "group_edited:g1!").await;
    let gh = b.group_history(g.id, 50).await.unwrap();
    assert_eq!(gh.iter().find(|x| x.body == "g2").unwrap().reply.as_ref().unwrap().body, "g1!");
    println!("✓ группа: ответ, правка и цитата работают");
    a.delete_group_messages(g.id, &[g1.id]).await.unwrap();
    expect(&mut rx, "group_deleted:1").await;
    println!("✓ группа: удаление дошло до участника");
    println!("ВСЁ РАБОТАЕТ");
}

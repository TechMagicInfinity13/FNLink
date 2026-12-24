//! Профиль: аватарки (загрузка, кэш, показ) и «о себе».
//!
//! Сервер отдаёт в `User.avatar` версию картинки. Пока версия в кэше совпадает, картинку
//! заново не качаем; когда она меняется (у человека новая аватарка), скачиваем снова.

use std::sync::Arc;

use slint::ComponentHandle;

use super::{cached_photo, is_auto_username, to_image, App, Buf};
use crate::{api::Api, avatar, Backend};

impl App {
    /// Докачивает аватарки всех людей, которых мы сейчас знаем (друзья, участники групп,
    /// заявки, результат поиска, мы сами), если в кэше нет актуальной версии.
    pub(super) fn want_avatars(self: &Arc<Self>) {
        let (api, need) = {
            let mut st = self.st.lock().unwrap();
            let Some(api) = st.api.clone() else { return };
            let mut users: Vec<(i64, i64)> = Vec::new();
            let mut add = |u: &crate::api::User| users.push((u.id, u.avatar));
            if let Some(u) = &st.me {
                add(u);
            }
            if let Some(u) = &st.peer {
                add(u);
            }
            st.chats.iter().for_each(|c| add(&c.user));
            if let Some(g) = &st.group {
                g.members.iter().for_each(|m| add(&m.user));
                g.banned.iter().for_each(&mut add);
            }
            st.requests.iter().for_each(|r| add(&r.from));
            if let Some(u) = &st.search {
                add(u);
            }
            // на одного человека — одна загрузка, самой новой версии
            users.sort_unstable_by_key(|&(id, ver)| (id, std::cmp::Reverse(ver)));
            users.dedup_by_key(|&mut (id, _)| id);
            let need: Vec<(i64, i64)> = users
                .into_iter()
                .filter(|&(id, ver)| {
                    ver > 0 && st.avatars.get(&id).map(|a| a.0 != ver).unwrap_or(true) && !st.avatar_loading.contains(&id)
                })
                .collect();
            for &(id, _) in &need {
                st.avatar_loading.insert(id);
            }
            (api, need)
        };
        for (id, ver) in need {
            self.fetch_avatar(api.clone(), id, ver);
        }
    }

    fn fetch_avatar(self: &Arc<Self>, api: Api, id: i64, ver: i64) {
        let app = self.clone();
        self.rt.spawn(async move {
            let buf: Option<Buf> = match api.avatar(id).await {
                Ok(bytes) => tokio::task::spawn_blocking(move || avatar::decode(&bytes)).await.ok().flatten(),
                Err(_) => None,
            };
            let loaded = buf.is_some();
            {
                let mut st = app.st.lock().unwrap();
                st.avatar_loading.remove(&id);
                if let Some(b) = buf {
                    st.avatars.insert(id, (ver, b));
                }
            }
            if loaded {
                app.refresh_visuals();
            }
        });
    }

    /// Перерисовывает всё, где показываются аватарки (после загрузки новой картинки).
    fn refresh_visuals(self: &Arc<Self>) {
        self.push_chats();
        self.push_requests();
        self.push_profile();
        self.push_group_view();
        let search = self.st.lock().unwrap().search.clone();
        if let Some(u) = search {
            let photo = {
                let st = self.st.lock().unwrap();
                cached_photo(&st, &u)
            };
            self.ui(move |ui| {
                let b = ui.global::<Backend>();
                if b.get_search_found() {
                    b.set_search_user(super::user_item(&u, &photo));
                }
            });
        }
    }

    /// Профиль «меня» и открытого собеседника: фото, «о себе», юзернейм.
    pub(super) fn push_profile(&self) {
        let (me_bio, me_photo, peer) = {
            let st = self.st.lock().unwrap();
            let me_photo = st.me.as_ref().and_then(|u| cached_photo(&st, u));
            let me_bio = st.me.as_ref().map(|u| u.bio.clone()).unwrap_or_default();
            let peer = st.peer.as_ref().map(|u| {
                let handle = if is_auto_username(&u.username) { String::new() } else { format!("@{}", u.username) };
                (u.bio.clone(), cached_photo(&st, u), handle)
            });
            (me_bio, me_photo, peer)
        };
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            let (img, has) = to_image(&me_photo);
            b.set_me_photo(img);
            b.set_me_has_photo(has);
            b.set_me_bio(me_bio.into());
            match peer {
                Some((bio, photo, handle)) => {
                    let (img, has) = to_image(&photo);
                    b.set_peer_photo(img);
                    b.set_peer_has_photo(has);
                    b.set_peer_bio(bio.into());
                    b.set_peer_handle(handle.into());
                }
                None => {
                    b.set_peer_has_photo(false);
                    b.set_peer_bio("".into());
                    b.set_peer_handle("".into());
                }
            }
        });
    }

    pub(super) fn refresh_me(self: &Arc<Self>) {
        let Some(api) = self.api() else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            match api.me().await {
                Ok(me) => app.apply_me(me),
                Err(e) => app.handle_err(&e),
            }
        });
    }

    fn avatar_done(&self, info: String) {
        self.ui(move |ui| {
            let b = ui.global::<Backend>();
            b.set_avatar_busy(false);
            b.set_settings_info(info.into());
        });
    }

    /// «Загрузить фото»: диалог выбора файла, обрезка до квадрата, отправка на сервер.
    pub(super) fn pick_avatar(self: &Arc<Self>) {
        let Some(api) = self.api() else { return };
        self.ui(|ui| {
            let b = ui.global::<Backend>();
            b.set_avatar_busy(true);
            b.set_settings_info("".into());
        });
        let app = self.clone();
        self.rt.spawn(async move {
            match avatar::pick().await {
                Ok(None) => app.avatar_done(String::new()), // диалог закрыли
                Ok(Some(bytes)) => match api.upload_avatar(bytes).await {
                    Ok(me) => {
                        app.apply_me(me);
                        app.avatar_done("Фото обновлено.".into());
                    }
                    Err(e) if e.unauthorized => app.handle_err(&e),
                    Err(e) => app.avatar_done(e.message),
                },
                Err(msg) => app.avatar_done(msg),
            }
        });
    }

    pub(super) fn remove_avatar(self: &Arc<Self>) {
        let Some(api) = self.api() else { return };
        self.ui(|ui| ui.global::<Backend>().set_avatar_busy(true));
        let app = self.clone();
        self.rt.spawn(async move {
            match api.delete_avatar().await {
                Ok(me) => {
                    app.apply_me(me);
                    app.avatar_done("Фото удалено.".into());
                }
                Err(e) if e.unauthorized => app.handle_err(&e),
                Err(e) => app.avatar_done(e.message),
            }
        });
    }

    pub(super) fn save_bio(self: &Arc<Self>, bio: String) {
        let Some(api) = self.api() else { return };
        let app = self.clone();
        self.rt.spawn(async move {
            match api.set_bio(bio.trim()).await {
                Ok(me) => {
                    app.apply_me(me);
                    app.avatar_done("«О себе» сохранено.".into());
                }
                Err(e) if e.unauthorized => app.handle_err(&e),
                Err(e) => app.avatar_done(e.message),
            }
        });
    }
}

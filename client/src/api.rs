//! REST-клиент к серверу FNLink.

use std::fmt;

use serde::{de::DeserializeOwned, Deserialize};
use serde_json::json;

#[derive(Deserialize, Clone, Debug)]
pub struct User {
    pub id: i64,
    pub nick: String,
    pub username: String,
    /// «О себе»
    #[serde(default)]
    pub bio: String,
    /// версия аватарки (0 — нет); картинка: `Api::avatar`
    #[serde(default)]
    pub avatar: i64,
}

/// Цитата сообщения, на которое ответили.
#[derive(Deserialize, Clone, Debug)]
pub struct Reply {
    pub id: i64,
    #[serde(default)]
    pub sender: String,
    #[serde(default)]
    pub body: String,
    /// оригинал удалён
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Message {
    pub id: i64,
    pub from: i64,
    pub to: i64,
    pub body: String,
    pub created_at: i64,
    #[serde(default)]
    pub edited_at: i64,
    /// ник первого автора, если сообщение переслано
    #[serde(default)]
    pub fwd: String,
    /// когда собеседник прочитал (0 — неизвестно)
    #[serde(default)]
    pub read_at: i64,
    #[serde(default)]
    pub reply: Option<Reply>,
    /// id фото (0 — без фото) и его размеры
    #[serde(default)]
    pub image: i64,
    #[serde(default)]
    pub image_w: i64,
    #[serde(default)]
    pub image_h: i64,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Chat {
    pub user: User,
    pub last_message: Option<Message>,
    pub unread: i64,
    #[serde(default)]
    pub online: bool,
    /// когда собеседник был в сети в последний раз (unix-время)
    #[serde(default)]
    pub last_seen: Option<i64>,
    /// id последнего нашего сообщения, прочитанного собеседником
    #[serde(default)]
    pub read_upto: i64,
}

// ───────── групповые чаты ─────────

pub const P_MUTE: i64 = 1;
pub const P_BAN: i64 = 2;
pub const P_ADD: i64 = 4;
pub const P_REMOVE: i64 = 8;
pub const P_EDIT: i64 = 16;
pub const P_ADMINS: i64 = 32;
pub const ROLE_MEMBER: i64 = 0;
pub const ROLE_ADMIN: i64 = 1;
pub const ROLE_OWNER: i64 = 2;

#[derive(Deserialize, Clone, Debug)]
pub struct GroupMessage {
    pub id: i64,
    pub group_id: i64,
    pub from: i64,
    pub sender: String,
    pub body: String,
    pub created_at: i64,
    #[serde(default)]
    pub edited_at: i64,
    #[serde(default)]
    pub fwd: String,
    #[serde(default)]
    pub reply: Option<Reply>,
    #[serde(default)]
    pub image: i64,
    #[serde(default)]
    pub image_w: i64,
    #[serde(default)]
    pub image_h: i64,
}

/// Ответ сервера на загрузку фото.
#[derive(Deserialize, Clone, Debug)]
pub struct Uploaded {
    pub id: i64,
    pub w: i64,
    pub h: i64,
}

#[derive(Deserialize, Clone, Debug)]
pub struct GroupSummary {
    pub id: i64,
    pub name: String,
    pub my_role: i64,
    pub my_perms: i64,
    pub muted_until: i64,
    pub member_count: i64,
    pub last_message: Option<GroupMessage>,
    pub unread: i64,
}

#[derive(Deserialize, Clone, Debug)]
pub struct GroupMember {
    pub user: User,
    pub role: i64,
    pub perms: i64,
    pub muted_until: i64,
    pub promoted_by: Option<i64>,
    pub online: bool,
}

#[derive(Deserialize, Clone, Debug)]
pub struct GroupDetail {
    pub id: i64,
    pub name: String,
    pub owner_id: i64,
    pub my_role: i64,
    pub my_perms: i64,
    pub muted_until: i64,
    pub members: Vec<GroupMember>,
    pub banned: Vec<User>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Folder {
    pub id: i64,
    pub name: String,
    pub members: Vec<i64>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct IncomingRequest {
    pub request_id: i64,
    pub from: User,
}

#[derive(Deserialize, Debug)]
pub struct AuthResp {
    pub token: String,
    pub user: User,
}

#[derive(Debug)]
pub struct ApiError {
    /// 401: токен недействителен, нужно войти заново
    pub unauthorized: bool,
    /// 404: нет такого чата / участника (например, вас удалили из чата)
    pub not_found: bool,
    pub message: String,
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

#[derive(Clone)]
pub struct Api {
    http: reqwest::Client,
    base: String,
    token: Option<String>,
}

/// "example.com:3000/" → "http://example.com:3000"
pub fn normalize_server(input: &str) -> String {
    let s = input.trim().trim_end_matches('/');
    if s.starts_with("http://") || s.starts_with("https://") {
        s.to_string()
    } else {
        format!("http://{s}")
    }
}

impl Api {
    pub fn new(server: &str, token: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .expect("http client");
        Api { http, base: normalize_server(server), token }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn ws_url(&self) -> String {
        let rest = self.base.split_once("://").map(|x| x.1).unwrap_or(&self.base);
        let scheme = if self.base.starts_with("https://") { "wss" } else { "ws" };
        format!("{scheme}://{rest}/ws?token={}", self.token.clone().unwrap_or_default())
    }

    async fn send<T: DeserializeOwned>(&self, req: reqwest::RequestBuilder) -> Result<T, ApiError> {
        let req = match &self.token {
            Some(t) => req.bearer_auth(t),
            None => req,
        };
        let resp = req.send().await.map_err(|_| ApiError {
            unauthorized: false,
            not_found: false,
            message: "Нет связи с сервером".into(),
        })?;
        let status = resp.status();
        if status.is_success() {
            resp.json::<T>().await.map_err(|_| ApiError {
                unauthorized: false,
                not_found: false,
                message: "Сервер ответил что-то непонятное".into(),
            })
        } else {
            #[derive(Deserialize)]
            struct Body {
                error: String,
            }
            let message = resp
                .json::<Body>()
                .await
                .map(|b| b.error)
                .unwrap_or_else(|_| format!("Ошибка сервера ({status})"));
            Err(ApiError { unauthorized: status.as_u16() == 401, not_found: status.as_u16() == 404, message })
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    pub async fn register(&self, nick: &str, pw: &str, pw2: &str) -> Result<AuthResp, ApiError> {
        let body = json!({ "nick": nick, "password": pw, "password2": pw2 });
        self.send(self.http.post(self.url("/register")).json(&body)).await
    }

    pub async fn login(&self, nick: &str, pw: &str) -> Result<AuthResp, ApiError> {
        let body = json!({ "nick": nick, "password": pw });
        self.send(self.http.post(self.url("/login")).json(&body)).await
    }

    pub async fn me(&self) -> Result<User, ApiError> {
        self.send(self.http.get(self.url("/me"))).await
    }

    pub async fn set_nick(&self, nick: &str) -> Result<User, ApiError> {
        self.send(self.http.put(self.url("/me/nick")).json(&json!({ "nick": nick }))).await
    }

    pub async fn set_bio(&self, bio: &str) -> Result<User, ApiError> {
        self.send(self.http.put(self.url("/me/bio")).json(&json!({ "bio": bio }))).await
    }

    /// `png` — готовая PNG- или JPEG-картинка (до 512 КБ, до 1024×1024).
    pub async fn upload_avatar(&self, png: Vec<u8>) -> Result<User, ApiError> {
        self.send(self.http.put(self.url("/me/avatar")).header("Content-Type", "application/octet-stream").body(png)).await
    }

    pub async fn delete_avatar(&self) -> Result<User, ApiError> {
        self.send(self.http.delete(self.url("/me/avatar"))).await
    }

    /// Байты аватарки (PNG или JPEG).
    pub async fn avatar(&self, user: i64) -> Result<Vec<u8>, ApiError> {
        self.get_bytes(&format!("/users/{user}/avatar")).await
    }

    /// GET с токеном, ответ как есть (картинка). 404 помечается в `ApiError::not_found`.
    async fn get_bytes(&self, path: &str) -> Result<Vec<u8>, ApiError> {
        let fail = |m: &str| ApiError { unauthorized: false, not_found: false, message: m.into() };
        let mut req = self.http.get(self.url(path));
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        let resp = req.send().await.map_err(|_| fail("Нет связи с сервером"))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(ApiError { unauthorized: status.as_u16() == 401, not_found: status.as_u16() == 404, message: "не найдено".into() });
        }
        resp.bytes().await.map(|b| b.to_vec()).map_err(|_| fail("Не удалось скачать файл"))
    }

    pub async fn set_username(&self, username: &str) -> Result<User, ApiError> {
        self.send(self.http.put(self.url("/me/username")).json(&json!({ "username": username }))).await
    }

    pub async fn find_user(&self, username: &str) -> Result<User, ApiError> {
        self.send(self.http.get(self.url(&format!("/users/by-username/{username}")))).await
    }

    /// Возвращает "pending" или "accepted" (если встречная заявка уже была).
    pub async fn send_friend_request(&self, username: &str) -> Result<String, ApiError> {
        let v: serde_json::Value = self
            .send(self.http.post(self.url("/friends/requests")).json(&json!({ "username": username })))
            .await?;
        Ok(v["status"].as_str().unwrap_or("pending").to_string())
    }

    pub async fn incoming_requests(&self) -> Result<Vec<IncomingRequest>, ApiError> {
        self.send(self.http.get(self.url("/friends/requests"))).await
    }

    pub async fn accept_request(&self, id: i64) -> Result<(), ApiError> {
        self.send::<serde_json::Value>(self.http.post(self.url(&format!("/friends/requests/{id}/accept"))))
            .await
            .map(|_| ())
    }

    pub async fn decline_request(&self, id: i64) -> Result<(), ApiError> {
        self.send::<serde_json::Value>(self.http.post(self.url(&format!("/friends/requests/{id}/decline"))))
            .await
            .map(|_| ())
    }

    pub async fn chats(&self) -> Result<Vec<Chat>, ApiError> {
        self.send(self.http.get(self.url("/chats"))).await
    }

    pub async fn history(&self, peer: i64, limit: i64) -> Result<Vec<Message>, ApiError> {
        self.send(self.http.get(self.url(&format!("/messages/{peer}?limit={limit}")))).await
    }

    pub async fn send_message(&self, to: i64, body: &str, reply_to: Option<i64>, image_id: Option<i64>) -> Result<Message, ApiError> {
        self.send(self.http.post(self.url("/messages")).json(&json!({ "to": to, "body": body, "reply_to": reply_to, "image_id": image_id })))
            .await
    }

    /// Загружает готовое фото (JPEG до 400 КБ); id потом указывается в `send_message`.
    pub async fn upload_image(&self, jpeg: Vec<u8>) -> Result<Uploaded, ApiError> {
        self.send(self.http.post(self.url("/images")).header("Content-Type", "application/octet-stream").body(jpeg)).await
    }

    /// Байты фото из сообщения.
    pub async fn image(&self, id: i64) -> Result<Vec<u8>, ApiError> {
        self.get_bytes(&format!("/images/{id}")).await
    }

    pub async fn edit_message(&self, id: i64, body: &str) -> Result<Message, ApiError> {
        self.send(self.http.put(self.url(&format!("/messages/by-id/{id}"))).json(&json!({ "body": body }))).await
    }

    pub async fn delete_messages(&self, ids: &[i64]) -> Result<(), ApiError> {
        self.send::<serde_json::Value>(self.http.post(self.url("/messages/delete")).json(&json!({ "ids": ids })))
            .await
            .map(|_| ())
    }

    /// Переслать сообщения `ids` из чата `from` в чат `to`. Чат — пара (вид, id):
    /// ("dm", id собеседника) или ("group", id группы).
    pub async fn forward(&self, from: (&str, i64), ids: &[i64], to: (&str, i64)) -> Result<(), ApiError> {
        let body = json!({
            "from": { "kind": from.0, "id": from.1 },
            "ids": ids,
            "to": { "kind": to.0, "id": to.1 },
        });
        self.send::<serde_json::Value>(self.http.post(self.url("/forward")).json(&body)).await.map(|_| ())
    }

    pub async fn mark_read(&self, peer: i64) -> Result<(), ApiError> {
        self.send::<serde_json::Value>(self.http.post(self.url(&format!("/messages/{peer}/read"))))
            .await
            .map(|_| ())
    }

    pub async fn folders(&self) -> Result<Vec<Folder>, ApiError> {
        self.send(self.http.get(self.url("/folders"))).await
    }

    pub async fn create_folder(&self, name: &str, members: &[i64]) -> Result<Folder, ApiError> {
        self.send(self.http.post(self.url("/folders")).json(&json!({ "name": name, "members": members }))).await
    }

    pub async fn update_folder(&self, id: i64, name: &str, members: &[i64]) -> Result<Folder, ApiError> {
        self.send(self.http.put(self.url(&format!("/folders/{id}"))).json(&json!({ "name": name, "members": members })))
            .await
    }

    pub async fn delete_folder(&self, id: i64) -> Result<(), ApiError> {
        self.send::<serde_json::Value>(self.http.delete(self.url(&format!("/folders/{id}")))).await.map(|_| ())
    }

    // ───────── группы ─────────

    pub async fn groups(&self) -> Result<Vec<GroupSummary>, ApiError> {
        self.send(self.http.get(self.url("/groups"))).await
    }

    pub async fn group(&self, id: i64) -> Result<GroupDetail, ApiError> {
        self.send(self.http.get(self.url(&format!("/groups/{id}")))).await
    }

    pub async fn create_group(&self, name: &str, members: &[i64]) -> Result<GroupDetail, ApiError> {
        self.send(self.http.post(self.url("/groups")).json(&json!({ "name": name, "members": members }))).await
    }

    pub async fn rename_group(&self, id: i64, name: &str) -> Result<GroupDetail, ApiError> {
        self.send(self.http.put(self.url(&format!("/groups/{id}"))).json(&json!({ "name": name }))).await
    }

    pub async fn add_group_members(&self, id: i64, user_ids: &[i64]) -> Result<GroupDetail, ApiError> {
        self.send(self.http.post(self.url(&format!("/groups/{id}/members"))).json(&json!({ "user_ids": user_ids })))
            .await
    }

    /// Свой id — выйти из чата, чужой — удалить участника.
    pub async fn remove_group_member(&self, id: i64, user: i64) -> Result<(), ApiError> {
        self.send::<serde_json::Value>(self.http.delete(self.url(&format!("/groups/{id}/members/{user}"))))
            .await
            .map(|_| ())
    }

    pub async fn set_group_role(&self, id: i64, user: i64, admin: bool, perms: i64) -> Result<GroupDetail, ApiError> {
        let role = if admin { "admin" } else { "member" };
        self.send(self.http.post(self.url(&format!("/groups/{id}/members/{user}/role"))).json(&json!({ "role": role, "perms": perms })))
            .await
    }

    /// seconds: -1 навсегда, 0 снять заглушение
    pub async fn mute_group_member(&self, id: i64, user: i64, seconds: i64) -> Result<GroupDetail, ApiError> {
        self.send(self.http.post(self.url(&format!("/groups/{id}/members/{user}/mute"))).json(&json!({ "seconds": seconds })))
            .await
    }

    pub async fn ban_group_member(&self, id: i64, user: i64) -> Result<GroupDetail, ApiError> {
        self.send(self.http.post(self.url(&format!("/groups/{id}/members/{user}/ban")))).await
    }

    pub async fn unban_group_member(&self, id: i64, user: i64) -> Result<GroupDetail, ApiError> {
        self.send(self.http.delete(self.url(&format!("/groups/{id}/bans/{user}")))).await
    }

    pub async fn transfer_group(&self, id: i64, user: i64) -> Result<GroupDetail, ApiError> {
        self.send(self.http.post(self.url(&format!("/groups/{id}/transfer"))).json(&json!({ "user_id": user }))).await
    }

    pub async fn delete_group(&self, id: i64) -> Result<(), ApiError> {
        self.send::<serde_json::Value>(self.http.delete(self.url(&format!("/groups/{id}")))).await.map(|_| ())
    }

    pub async fn group_history(&self, id: i64, limit: i64) -> Result<Vec<GroupMessage>, ApiError> {
        self.send(self.http.get(self.url(&format!("/groups/{id}/messages?limit={limit}")))).await
    }

    pub async fn send_group_message(&self, id: i64, body: &str, reply_to: Option<i64>, image_id: Option<i64>) -> Result<GroupMessage, ApiError> {
        self.send(
            self.http
                .post(self.url(&format!("/groups/{id}/messages")))
                .json(&json!({ "body": body, "reply_to": reply_to, "image_id": image_id })),
        )
        .await
    }

    pub async fn edit_group_message(&self, gid: i64, id: i64, body: &str) -> Result<GroupMessage, ApiError> {
        self.send(self.http.put(self.url(&format!("/groups/{gid}/messages/{id}"))).json(&json!({ "body": body }))).await
    }

    pub async fn delete_group_messages(&self, gid: i64, ids: &[i64]) -> Result<(), ApiError> {
        self.send::<serde_json::Value>(self.http.post(self.url(&format!("/groups/{gid}/messages/delete"))).json(&json!({ "ids": ids })))
            .await
            .map(|_| ())
    }

    pub async fn group_mark_read(&self, id: i64) -> Result<(), ApiError> {
        self.send::<serde_json::Value>(self.http.post(self.url(&format!("/groups/{id}/read")))).await.map(|_| ())
    }
}

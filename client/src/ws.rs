//! WebSocket-соединение с сервером: события в реальном времени, автопереподключение.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio_tungstenite::{connect_async, tungstenite::Message as WsMsg};

use crate::api::{GroupMessage, Message, User};

pub enum Event {
    /// `resync = true`, если до этого связь обрывалась: нужно перезагрузить данные.
    Connected { resync: bool },
    Disconnected,
    Message(Message),
    FriendRequest,
    FriendAccepted,
    Presence { user_id: i64, online: bool, last_seen: Option<i64> },
    Read { user_id: i64, up_to: i64, at: i64 },
    GroupMessage(GroupMessage),
    GroupChanged(i64),
    MessageEdited(Message),
    MessagesDeleted(Vec<i64>),
    GroupMessageEdited(GroupMessage),
    GroupMessagesDeleted { group_id: i64, ids: Vec<i64> },
    ProfileChanged(i64),
}

#[derive(Deserialize)]
#[allow(dead_code)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Wire {
    Message { message: Message },
    FriendRequest { from: User },
    FriendAccepted { user: User },
    Presence {
        user_id: i64,
        online: bool,
        #[serde(default)]
        last_seen: Option<i64>,
    },
    Read {
        user_id: i64,
        up_to: i64,
        #[serde(default)]
        at: i64,
    },
    GroupMessage { message: GroupMessage },
    GroupChanged { group_id: i64 },
    MessageEdited { message: Message },
    MessagesDeleted { ids: Vec<i64> },
    GroupMessageEdited { message: GroupMessage },
    GroupMessagesDeleted { group_id: i64, ids: Vec<i64> },
    ProfileChanged { user_id: i64 },
}

pub async fn run(url: String, on_event: impl Fn(Event) + Send + 'static) {
    let mut delay = 1u64;
    let mut dirty = false;
    loop {
        match connect_async(url.as_str()).await {
            Ok((stream, _)) => {
                delay = 1;
                on_event(Event::Connected { resync: dirty });
                let (mut sink, mut read) = stream.split();
                // keep-alive: мобильные сети любят молча рвать «тихие» соединения
                let mut ping = tokio::time::interval(Duration::from_secs(25));
                loop {
                    tokio::select! {
                        frame = read.next() => match frame {
                            Some(Ok(WsMsg::Text(text))) => {
                                match serde_json::from_str::<Wire>(text.as_str()) {
                                    Ok(Wire::Message { message }) => on_event(Event::Message(message)),
                                    Ok(Wire::FriendRequest { .. }) => on_event(Event::FriendRequest),
                                    Ok(Wire::FriendAccepted { .. }) => on_event(Event::FriendAccepted),
                                    Ok(Wire::Presence { user_id, online, last_seen }) => on_event(Event::Presence { user_id, online, last_seen }),
                                    Ok(Wire::Read { user_id, up_to, at }) => on_event(Event::Read { user_id, up_to, at }),
                                    Ok(Wire::GroupMessage { message }) => on_event(Event::GroupMessage(message)),
                                    Ok(Wire::GroupChanged { group_id }) => on_event(Event::GroupChanged(group_id)),
                                    Ok(Wire::MessageEdited { message }) => on_event(Event::MessageEdited(message)),
                                    Ok(Wire::MessagesDeleted { ids }) => on_event(Event::MessagesDeleted(ids)),
                                    Ok(Wire::GroupMessageEdited { message }) => on_event(Event::GroupMessageEdited(message)),
                                    Ok(Wire::GroupMessagesDeleted { group_id, ids }) => on_event(Event::GroupMessagesDeleted { group_id, ids }),
                                    Ok(Wire::ProfileChanged { user_id }) => on_event(Event::ProfileChanged(user_id)),
                                    Err(_) => {}
                                }
                            }
                            Some(Ok(WsMsg::Close(_))) | Some(Err(_)) | None => break,
                            Some(Ok(_)) => {}
                        },
                        _ = ping.tick() => {
                            if sink.send(WsMsg::Ping(Default::default())).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            }
            Err(_) => {}
        }
        dirty = true;
        on_event(Event::Disconnected);
        tokio::time::sleep(Duration::from_secs(delay)).await;
        delay = (delay * 2).min(15);
    }
}

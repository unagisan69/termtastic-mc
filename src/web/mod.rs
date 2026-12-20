use std::{convert::Infallible, sync::Arc, time::Duration};

use anyhow::{Context, Result, anyhow, bail, ensure};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header,
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::{Value, json};
use tokio::{
    net::TcpListener,
    sync::{Mutex, mpsc, watch},
    task::JoinSet,
    time::timeout,
};
use tokio_graceful_shutdown::SubsystemHandle;

use crate::{
    meshcore::companion::{ChannelChange, ChannelJoin, MAX_TEXT, RadioParameters},
    meshtastic::types::CommandToMeshtastic as Command,
    state::{State, StateAction},
    types::{Chat, ConnectionState, DeliveryState, Message, Node},
};

mod views;

#[derive(Clone, Debug)]
pub enum RadioControl {
    Channel(ChannelChange),
    Send(Chat, String),
    Rename(String),
    Radio(RadioParameters),
    Announce,
}

pub struct Web {
    listener: TcpListener,
    session: Arc<Session>,
}

struct Session {
    host: String,
    origin: String,
    state: watch::Receiver<State>,
    actions: mpsc::UnboundedSender<StateAction>,
    commands: mpsc::UnboundedSender<Command>,
    spot: Mutex<(String, i64)>,
}

impl Web {
    pub fn new(
        listener: TcpListener,
        state: watch::Receiver<State>,
        actions: mpsc::UnboundedSender<StateAction>,
        commands: mpsc::UnboundedSender<Command>,
    ) -> Self {
        let host = listener.local_addr().expect("bound web listener").to_string();
        Self {
            listener,
            session: Arc::new(Session {
                origin: format!("http://{host}"),
                host,
                state,
                actions,
                commands,
                spot: Mutex::new(("Current location".into(), jiff::Timestamp::now().as_second())),
            }),
        }
    }

    pub async fn run(self, subsystem: &mut SubsystemHandle) -> Result<()> {
        tracing::info!(url = %self.session.origin, "MeshCore web interface");
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                _ = subsystem.on_shutdown_requested() => return Ok(()),
                result = self.listener.accept(), if connections.len() < 32 => {
                    let (stream, _) = result?;
                    let session = Arc::clone(&self.session);
                    connections.spawn(async move {
                        let service = service_fn(move |request| {
                            let session = Arc::clone(&session);
                            async move { Ok::<_, Infallible>(session.respond(request).await) }
                        });
                        let _ = http1::Builder::new()
                            .timer(TokioTimer::new())
                            .header_read_timeout(Duration::from_secs(5))
                            .keep_alive(false)
                            .serve_connection(TokioIo::new(stream), service)
                            .await;
                    });
                }
                _ = connections.join_next(), if !connections.is_empty() => {}
            }
        }
    }
}

impl Session {
    async fn respond(&self, request: Request<Incoming>) -> Response<Full<Bytes>> {
        let headers = request.headers();
        let verified_host = headers.get(header::HOST).and_then(|value| value.to_str().ok()) == Some(&self.host);
        let cross_origin = headers
            .get(header::ORIGIN)
            .is_some_and(|value| value != self.origin.as_str())
            || headers.get("sec-fetch-site").is_some_and(|value| value == "cross-site");
        if !verified_host || cross_origin {
            return json_response(
                StatusCode::FORBIDDEN,
                json!({"error": "Open the local Termtastic MC URL"}),
            );
        }

        let path = request.uri().path();
        match *request.method() {
            Method::GET => {
                if let Some((mime, asset)) = asset(path) {
                    return response(StatusCode::OK, mime, Bytes::from_static(asset));
                }
                let query = request.uri().query().unwrap_or_default();
                let chat = url::form_urlencoded::parse(query.as_bytes())
                    .find_map(|(key, value)| (key == "chat").then(|| parse_chat(&value)).flatten());
                let spot = self.spot.lock().await;
                let state = self.state.borrow();
                let payload = match path {
                    "/api/state" => views::snapshot(&state, chat),
                    "/api/nodes" => views::nodes(&state),
                    "/api/map" => views::map(&state),
                    "/api/signal" => views::signal(&state, &spot),
                    "/api/settings" => views::settings(&state),
                    _ => return json_response(StatusCode::NOT_FOUND, json!({"error": "Unknown page"})),
                };
                json_response(StatusCode::OK, payload)
            }
            Method::POST => {
                if headers
                    .get(header::CONTENT_TYPE)
                    .is_none_or(|kind| kind != "application/json")
                    || headers.get("x-termtastic-web").is_none_or(|value| value != "1")
                {
                    return json_response(
                        StatusCode::FORBIDDEN,
                        json!({"error": "Use the Termtastic MC web interface"}),
                    );
                }
                let path = path.to_owned();
                let body = timeout(
                    Duration::from_secs(5),
                    Limited::new(request.into_body(), 4096).collect(),
                )
                .await;
                let Ok(Ok(body)) = body else {
                    return json_response(
                        StatusCode::BAD_REQUEST,
                        json!({"error": "Request body too large or incomplete"}),
                    );
                };
                let Ok(body) = serde_json::from_slice(&body.to_bytes()) else {
                    return json_response(StatusCode::BAD_REQUEST, json!({"error": "Invalid JSON"}));
                };
                match self.post(&path, body).await {
                    Ok(payload) => json_response(StatusCode::OK, payload),
                    Err(error) => json_response(StatusCode::BAD_REQUEST, json!({"error": error.to_string()})),
                }
            }
            _ => json_response(StatusCode::METHOD_NOT_ALLOWED, json!({"error": "Method not supported"})),
        }
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value> {
        match path {
            "/api/send" => {
                let chat = requested_chat(&body)?;
                let text = field(&body, "text")?.trim();
                ensure!(
                    !text.is_empty() && text.len() <= MAX_TEXT && !text.contains('\0'),
                    "Use a message of 1–{MAX_TEXT} UTF-8 bytes"
                );
                self.control(RadioControl::Send(chat, text.to_owned())).await
            }
            "/api/join" => {
                let channel = match field(&body, "type")? {
                    "public" => ChannelJoin::public_or_hashtag("Public")?,
                    "hashtag" => {
                        let name = field(&body, "name")?.trim().trim_start_matches('#');
                        ChannelJoin::public_or_hashtag(&format!("#{name}"))?
                    }
                    "private" => {
                        let name = field(&body, "name")?.trim();
                        let key = field(&body, "key")?.trim();
                        ensure!(
                            !key.is_empty() && !name.starts_with('#') && !name.eq_ignore_ascii_case("Public"),
                            "Enter a private channel name and its shared key"
                        );
                        ChannelJoin::from_input(name.to_owned(), key)?
                    }
                    _ => bail!("Unknown channel type"),
                };
                if field(&body, "type")? != "private" {
                    let state = self.state.borrow();
                    if let Some(channel) = state
                        .channels
                        .values()
                        .find(|current| current.is_enabled && current.name == channel.name)
                    {
                        return Ok(json!({"chat": chat_id(Chat::Channel(channel.key))}));
                    }
                }
                self.control(RadioControl::Channel(ChannelChange::Add(channel))).await
            }
            "/api/leave" => {
                let Chat::Channel(id) = requested_chat(&body)? else {
                    bail!("Choose a channel")
                };
                ensure!(body["confirm"] == true, "Confirm that you want to leave the channel");
                self.control(RadioControl::Channel(ChannelChange::Leave(id))).await
            }
            "/api/settings/announce" => self.control(RadioControl::Announce).await,
            "/api/settings/name" => {
                let name = field(&body, "name")?.trim();
                ensure!(
                    (1..=31).contains(&name.len()) && !name.chars().any(char::is_control),
                    "Use a node name of 1–31 UTF-8 bytes"
                );
                self.control(RadioControl::Rename(name.to_owned())).await
            }
            "/api/settings/radio" => {
                let radio: RadioParameters = serde_json::from_value(body).context("Enter all radio parameters")?;
                ensure!(
                    (100.0..=1000.0).contains(&radio.frequency_mhz)
                        && [15.625, 31.25, 62.5, 125.0, 250.0, 500.0].contains(&radio.bandwidth_khz)
                        && (5..=12).contains(&radio.spreading_factor)
                        && (5..=8).contains(&radio.coding_rate),
                    "Invalid LoRa radio parameters"
                );
                self.control(RadioControl::Radio(radio)).await
            }
            "/api/spot" => {
                let label = field(&body, "label")?.trim();
                ensure!((1..=120).contains(&label.len()), "Enter a spot name");
                *self.spot.lock().await = (label.to_owned(), jiff::Timestamp::now().as_second());
                Ok(json!({}))
            }
            _ => self.chat_action(path, body),
        }
    }

    async fn control(&self, control: RadioControl) -> Result<Value> {
        let (reply, mut response) = mpsc::channel(1);
        {
            let state = self.state.borrow();
            connected(&state)?;
            self.commands
                .send(Command::WebControl(control, reply))
                .map_err(|_| anyhow!("MeshCore session closed"))?;
        }
        timeout(Duration::from_secs(15), response.recv())
            .await
            .context("Timed out waiting for the companion")?
            .context("The companion disconnected")?
    }

    fn chat_action(&self, path: &str, body: Value) -> Result<Value> {
        let state = self.state.borrow();
        match path {
            "/api/dm" => {
                let node = find_contact(&state, field(&body, "key")?)?;
                Ok(json!({"chat": chat_id(Chat::Direct(node.key))}))
            }
            "/api/read" => {
                let chat = requested_chat(&body)?;
                if let Some(last) = state.chats.get(&chat).and_then(|chat| chat.ids.last()) {
                    let _ = self.actions.send(StateAction::ChatMarkRead(chat, *last));
                }
                Ok(json!({}))
            }
            "/api/reply" => {
                let message = requested_message(&state, &body)?;
                let (_, text) = message_content(&state, message);
                let line = text.lines().next().unwrap_or_default();
                let draft = field(&body, "draft")?;
                let space = MAX_TEXT.saturating_sub(draft.len() + 3);
                let end = line.floor_char_boundary(line.len().min(space));
                ensure!(end > 0, "Shorten your draft to include a reply");
                Ok(json!({"text": format!("> {}\n{draft}", &line[..end])}))
            }
            "/api/message-dm" => {
                let message = requested_message(&state, &body)?;
                let (name, _) = message_content(&state, message);
                if let Chat::Direct(id) = requested_chat(&body)? {
                    return Ok(json!({"chat": chat_id(Chat::Direct(id))}));
                }
                let matches = state
                    .nodes
                    .values()
                    .filter(|node| contact(&state, node) && node.long_name() == name);
                if let Some(key) = body["key"].as_str() {
                    let node = matches
                        .filter(|node| node_key(node) == key)
                        .next()
                        .context("Choose a matching contact")?;
                    return Ok(json!({"chat": chat_id(Chat::Direct(node.key))}));
                }
                let candidates: Vec<_> = matches
                    .map(|node| json!({"name": name, "key": node_key(node)}))
                    .collect();
                Ok(json!({"name": name, "candidates": candidates}))
            }
            _ => bail!("Unknown action"),
        }
    }
}

fn field<'a>(body: &'a Value, name: &str) -> Result<&'a str> {
    body[name].as_str().with_context(|| format!("Missing {name}"))
}

fn connected(state: &State) -> Result<u32> {
    ensure!(
        matches!(state.connection_state, ConnectionState::Connected),
        "Connect to the MeshCore companion first"
    );
    state.my_node_key.context("Waiting for the companion identity")
}

fn contact(state: &State, node: &Node) -> bool {
    state.my_node_key != Some(node.key) && node.user.as_ref().is_some_and(|user| user.public_key.len() == 32)
}

fn node_key(node: &Node) -> String {
    node.user
        .as_ref()
        .map(|user| user.public_key.iter().map(|byte| format!("{byte:02x}")).collect())
        .unwrap_or_default()
}

fn node_name(state: &State, id: u32) -> String {
    state
        .nodes
        .get(&id)
        .map(Node::long_name)
        .unwrap_or_else(|| format!("MeshCore {id:08x}"))
}

fn message_content<'a>(state: &State, message: &'a Message) -> (String, &'a str) {
    // Channel messages have no authenticated sender ID. MeshCore prepends a display name.
    if message.from == 0 {
        if let Some((name, text)) = message.text.split_once(": ")
            && (1..=31).contains(&name.len())
            && !name.chars().any(char::is_control)
        {
            return (name.to_owned(), text);
        }
        return ("Unknown sender".into(), &message.text);
    }
    (node_name(state, message.from), &message.text)
}

fn find_contact<'a>(state: &'a State, key: &str) -> Result<&'a Node> {
    state
        .nodes
        .values()
        .find(|node| contact(state, node) && node_key(node).eq_ignore_ascii_case(key))
        .context("This contact is unavailable on the companion")
}

fn chat_id(chat: Chat) -> String {
    match chat {
        Chat::Channel(id) => format!("channel:{id}"),
        Chat::Direct(id) => format!("dm:{id}"),
    }
}

fn parse_chat(input: &str) -> Option<Chat> {
    let (kind, id) = input.split_once(':')?;
    let id = id.parse().ok()?;
    match kind {
        "channel" => Some(Chat::Channel(id)),
        "dm" => Some(Chat::Direct(id)),
        _ => None,
    }
}

fn requested_chat(body: &Value) -> Result<Chat> {
    parse_chat(field(body, "chat")?).context("Choose a conversation")
}

fn requested_message<'a>(state: &'a State, body: &Value) -> Result<&'a Message> {
    let chat = requested_chat(body)?;
    let id = field(body, "message")?.parse()?;
    ensure!(
        state.chats.get(&chat).is_some_and(|chat| chat.ids.contains(&id)),
        "That message is unavailable"
    );
    state.messages.get(&id).context("That message is unavailable")
}

fn response(status: StatusCode, mime: &str, bytes: Bytes) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, "no-store")
        .header("x-content-type-options", "nosniff")
        .header("cross-origin-resource-policy", "same-origin")
        .header("content-security-policy", "default-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'")
        .body(Full::new(bytes))
        .expect("valid web response")
}

fn json_response(status: StatusCode, value: Value) -> Response<Full<Bytes>> {
    response(status, "application/json", Bytes::from(value.to_string()))
}

fn asset(path: &str) -> Option<(&'static str, &'static [u8])> {
    let javascript = "text/javascript; charset=utf-8";
    Some(match path {
        "/" => ("text/html; charset=utf-8", include_bytes!("static/index.html")),
        "/style.css" => ("text/css; charset=utf-8", include_bytes!("static/style.css")),
        "/favicon.png" => ("image/png", include_bytes!("static/favicon.png")),
        "/app.js" => (javascript, include_bytes!("static/app.js")),
        "/signal.js" => (javascript, include_bytes!("static/signal.js")),
        "/map.js" => (javascript, include_bytes!("static/map.js")),
        "/channels.js" => (javascript, include_bytes!("static/channels.js")),
        "/emoji.js" => (javascript, include_bytes!("static/emoji.js")),
        "/settings.js" => (javascript, include_bytes!("static/settings.js")),
        "/start.js" => (javascript, include_bytes!("static/start.js")),
        _ => return None,
    })
}

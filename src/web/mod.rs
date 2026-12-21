use std::{
    convert::Infallible,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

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
    Announce(bool),
    Retry(u32),
}

pub struct Listener {
    socket: TcpListener,
    hostname: Option<String>,
}

impl Listener {
    pub async fn bind(port: u16, hostname: Option<String>) -> Result<Self> {
        if let Some(name) = &hostname {
            ensure!(
                name.len() <= 253
                    && name.split('.').all(|label| {
                        !label.is_empty()
                            && label.len() <= 63
                            && !label.starts_with('-')
                            && !label.ends_with('-')
                            && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                    }),
                "Enter a DNS hostname for --web-lan"
            );
        }
        let address = if hostname.is_some() {
            Ipv4Addr::UNSPECIFIED
        } else {
            Ipv4Addr::LOCALHOST
        };
        let socket = TcpListener::bind((address, port))
            .await
            .context("Could not start the web interface")?;
        Ok(Self { socket, hostname })
    }
}

pub struct Web {
    listener: Listener,
    session: Arc<Session>,
}

struct Session {
    state: watch::Receiver<State>,
    actions: mpsc::UnboundedSender<StateAction>,
    commands: mpsc::UnboundedSender<Command>,
    spot: Mutex<(String, i64)>,
}

impl Web {
    pub fn new(
        listener: Listener,
        state: watch::Receiver<State>,
        actions: mpsc::UnboundedSender<StateAction>,
        commands: mpsc::UnboundedSender<Command>,
    ) -> Self {
        Self {
            listener,
            session: Arc::new(Session {
                state,
                actions,
                commands,
                spot: Mutex::new(("Current location".into(), jiff::Timestamp::now().as_second())),
            }),
        }
    }

    pub async fn run(self, subsystem: &mut SubsystemHandle) -> Result<()> {
        let address = self.listener.socket.local_addr()?;
        let hostname = self.listener.hostname.map(Arc::<str>::from);
        tracing::info!(%address, lan_hostname = hostname.as_deref(), "MeshCore web interface");
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                _ = subsystem.on_shutdown_requested() => return Ok(()),
                result = self.listener.socket.accept(), if connections.len() < 32 => {
                    let (stream, peer) = result?;
                    let local = stream.local_addr()?;
                    if !local_network(peer.ip()) || !local_network(local.ip()) {
                        continue;
                    }
                    let session = Arc::clone(&self.session);
                    let hostname = hostname.clone();
                    connections.spawn(async move {
                        let service = service_fn(move |request| {
                            let session = Arc::clone(&session);
                            let hostname = hostname.clone();
                            async move { Ok::<_, Infallible>(session.respond(request, local, hostname.as_deref()).await) }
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

fn local_network(address: IpAddr) -> bool {
    matches!(address, IpAddr::V4(ip) if ip.is_loopback() || ip.is_private() || ip.is_link_local())
}

fn request_allowed(headers: &header::HeaderMap, local: SocketAddr, hostname: Option<&str>) -> bool {
    let Some(host) = headers.get(header::HOST).and_then(|value| value.to_str().ok()) else {
        return false;
    };
    let Ok(authority) = host.parse::<http::uri::Authority>() else {
        return false;
    };
    let name = authority.host();
    let valid_host = !host.contains('@')
        && (authority.port_u16() == Some(local.port()) || (name == host && local.port() == 80))
        && (name.parse::<IpAddr>().ok() == Some(local.ip())
            || (local.ip().is_loopback() && name.eq_ignore_ascii_case("localhost"))
            || hostname.is_some_and(|allowed| name.eq_ignore_ascii_case(allowed)));
    valid_host
        && headers
            .get(header::ORIGIN)
            .is_none_or(|value| value == format!("http://{host}").as_str())
        && headers.get("sec-fetch-site").is_none_or(|value| value != "cross-site")
}

impl Session {
    async fn respond(
        &self,
        request: Request<Incoming>,
        local: SocketAddr,
        hostname: Option<&str>,
    ) -> Response<Full<Bytes>> {
        let headers = request.headers();
        if !request_allowed(headers, local, hostname) {
            return json_response(
                StatusCode::FORBIDDEN,
                json!({"error": "Open the configured Termtastic MC hostname or its local IP address"}),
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
            "/api/settings/announce" => self.control(RadioControl::Announce(body["flood"] == true)).await,
            "/api/settings/adverts" => {
                let connect = body["connect"].as_bool().context("Missing startup advert preference")?;
                let hourly = body["hourly"].as_bool().context("Missing hourly advert preference")?;
                let mut config = self.state.borrow().app_general_config.clone();
                config.meshcore_connect_advert = connect;
                config.meshcore_hourly_advert = hourly;
                self.actions
                    .send(StateAction::AppGeneralConfigSet(config))
                    .map_err(|_| anyhow!("Settings service closed"))?;
                Ok(json!({}))
            }
            "/api/retry" => {
                let packet_id = {
                    let state = self.state.borrow();
                    let chat = requested_chat(&body)?;
                    let message = requested_message(&state, &body)?;
                    ensure!(
                        chat.is_direct()
                            && state.my_node_key == Some(message.from)
                            && message
                                .delivery_state
                                .as_ref()
                                .is_some_and(DeliveryState::meshcore_can_retry),
                        "Select an unacknowledged direct message"
                    );
                    message.packet_id
                };
                self.control(RadioControl::Retry(packet_id)).await
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_requests_require_a_known_host_and_same_origin() {
        let local = "192.168.1.20:8080".parse().unwrap();
        let mut headers = header::HeaderMap::new();
        headers.insert(header::HOST, "clockworkpi.local:8080".parse().unwrap());
        assert!(request_allowed(&headers, local, Some("clockworkpi.local")));
        assert!(!request_allowed(&headers, local, None));
        headers.insert(header::ORIGIN, "https://other.example".parse().unwrap());
        assert!(!request_allowed(&headers, local, Some("clockworkpi.local")));
        headers.insert(header::ORIGIN, "http://clockworkpi.local:8080".parse().unwrap());
        assert!(request_allowed(&headers, local, Some("clockworkpi.local")));
        headers.remove(header::ORIGIN);
        headers.insert(header::HOST, "192.168.1.20:8080".parse().unwrap());
        assert!(request_allowed(&headers, local, Some("clockworkpi.local")));
        headers.insert(header::HOST, "other.example:8080".parse().unwrap());
        assert!(!request_allowed(&headers, local, Some("clockworkpi.local")));
        assert!(local_network("192.168.1.10".parse().unwrap()));
        assert!(!local_network("8.8.8.8".parse().unwrap()));
    }
}

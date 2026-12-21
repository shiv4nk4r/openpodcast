//! Peer-to-peer studio networking via iroh (QUIC + hole punching + public relays).
//! Invite tickets carry an iroh endpoint ticket, studio password, and settings.
//! Same-LAN uses a direct path; cross-network falls back to n0 relays.
//!
//! Protocol (length-prefixed JSON frames on a bi-directional QUIC stream):
//! - Hello { password, name, participant_id }
//! - Admit / Deny / Waiting
//! - PreviewFrame, ClockSync, RecordStart / RecordStop
//! - FileOffer / FileChunk / FileDone
//! - Reaction, Leave, PeerList

use crate::models::{InviteTicket, StudioSettings};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::Utc;
use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr};
use iroh_tickets::endpoint::EndpointTicket;
use parking_lot::Mutex;
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

/// Application-Layer Protocol Negotiation for OpenPodcast studio sessions.
pub const ALPN: &[u8] = b"openpodcast/1";

/// Max guests in addition to the host (total people = 1 + MAX_GUESTS).
pub const MAX_GUESTS: usize = 3;

const ONLINE_TIMEOUT: Duration = Duration::from_secs(25);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PeerMessage {
    Hello {
        password: String,
        name: String,
        participant_id: String,
        /// Empty / "studio" = normal lobby join. "transfer" = deliver HQ tracks only.
        #[serde(default)]
        purpose: String,
    },
    Admit {
        participant_id: String,
    },
    Deny {
        reason: String,
    },
    Waiting {
        participant_id: String,
        name: String,
        /// Host display name (so guests see the real name, not a stale ticket).
        #[serde(default)]
        host_name: String,
    },
    PreviewFrame {
        participant_id: String,
        jpeg_b64: Option<String>,
        pcm_b64: Option<String>,
    },
    ClockSync {
        host_unix_ms: i64,
    },
    /// Host started the pre-roll countdown (guests mirror the 5–1 UI).
    RecordCountdown {
        seconds: u32,
    },
    RecordStart {
        session_id: String,
        started_at_ms: i64,
    },
    RecordStop,
    FileOffer {
        participant_id: String,
        file_name: String,
        size: u64,
        sha256: String,
        /// Guest resumes from this byte if a prior upload was interrupted.
        #[serde(default)]
        resume_from: u64,
    },
    FileChunk {
        file_name: String,
        offset: u64,
        data_b64: String,
    },
    FileDone {
        file_name: String,
        #[serde(default)]
        last: Option<bool>,
    },
    /// Host confirms the actual resume cursor and, separately, the completed file.
    FileAck {
        file_name: String,
        received: u64,
        #[serde(default)]
        complete: Option<bool>,
    },
    Reaction {
        from: String,
        emoji: String,
    },
    Leave {
        participant_id: String,
    },
    PeerList {
        peers: Vec<PeerInfo>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerInfo {
    pub id: String,
    pub name: String,
    pub role: String,
    pub admitted: bool,
}

/// Live studio preview payload pushed to the UI over a broadcast bus.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreviewEvent {
    pub participant_id: String,
    pub jpeg_b64: Option<String>,
    pub pcm_b64: Option<String>,
}

/// Full studio roster (host + guests) for every participant's stage.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RosterEvent {
    pub peers: Vec<PeerInfo>,
}

/// Host → guest record control (start/stop HQ local capture).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecordEvent {
    Countdown {
        seconds: u32,
    },
    Start {
        session_id: String,
        started_at_ms: i64,
    },
    Stop,
}

/// Guest → host HQ track transfer progress.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferEvent {
    pub participant_id: String,
    pub file_name: String,
    pub status: String,
    /// Bytes sent for the current file (or overall when overall_* set).
    pub bytes_received: u64,
    pub total_bytes: u64,
    /// Aggregate across all files in this sync (preferred for UI %).
    #[serde(default)]
    pub overall_bytes: u64,
    #[serde(default)]
    pub overall_total: u64,
}

pub type PreviewBus = tokio::sync::broadcast::Sender<PreviewEvent>;
pub type RosterBus = tokio::sync::broadcast::Sender<RosterEvent>;
pub type RecordBus = tokio::sync::broadcast::Sender<RecordEvent>;
pub type TransferBus = tokio::sync::broadcast::Sender<TransferEvent>;
pub type GuestSend = Arc<tokio::sync::Mutex<iroh::endpoint::SendStream>>;

/// Bi-directional peer session over iroh QUIC.
pub struct PeerStream {
    pub(crate) _endpoint: Endpoint,
    pub(crate) _conn: iroh::endpoint::Connection,
    pub(crate) send: iroh::endpoint::SendStream,
    pub(crate) recv: iroh::endpoint::RecvStream,
}

/// Keeps the guest↔host QUIC session alive after join (Waiting / Admit).
pub struct GuestSession {
    acks: FileAcks,
    _endpoint: Endpoint,
    _conn: iroh::endpoint::Connection,
    send: GuestSend,
    reader: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for GuestSession {
    fn drop(&mut self) {
        if let Some(h) = self.reader.take() {
            h.abort();
        }
    }
}

impl GuestSession {
    pub fn transfer_handles(&self) -> (GuestSend, FileAcks) {
        (self.send.clone(), self.acks.resubscribe())
    }

    pub fn send_handle(&self) -> GuestSend {
        self.send.clone()
    }
}

pub async fn send_preview_on(
    send: GuestSend,
    participant_id: String,
    jpeg_b64: Option<String>,
    pcm_b64: Option<String>,
) -> Result<(), String> {
    let mut guard = send.lock().await;
    write_frame(
        &mut guard,
        &PeerMessage::PreviewFrame {
            participant_id,
            jpeg_b64,
            pcm_b64,
        },
    )
    .await
}

impl PeerStream {
    /// Hold the connection open; forward host preview/admit/roster/record frames to UI buses.
    pub fn hold_open(
        self,
        preview_tx: PreviewBus,
        roster_tx: RosterBus,
        record_tx: RecordBus,
        aec: Arc<crate::aec::AecEngine>,
    ) -> GuestSession {
        let PeerStream {
            _endpoint,
            _conn,
            send,
            mut recv,
        } = self;
        let send = Arc::new(tokio::sync::Mutex::new(send));
        let (ack_tx, acks) = tokio::sync::broadcast::channel(16);
        let reader = tokio::spawn(async move {
            loop {
                match read_frame(&mut recv).await {
                    Ok(PeerMessage::PreviewFrame {
                        participant_id,
                        jpeg_b64,
                        pcm_b64,
                    }) => {
                        if let Some(ref pcm) = pcm_b64 {
                            aec.feed_render_b64(pcm);
                        }
                        let _ = preview_tx.send(PreviewEvent {
                            participant_id,
                            jpeg_b64,
                            pcm_b64,
                        });
                    }
                    Ok(PeerMessage::Admit { participant_id }) => {
                        let _ = preview_tx.send(PreviewEvent {
                            participant_id: format!("__admit__:{participant_id}"),
                            jpeg_b64: None,
                            pcm_b64: None,
                        });
                    }
                    Ok(PeerMessage::PeerList { peers }) => {
                        let _ = roster_tx.send(RosterEvent { peers });
                    }
                    Ok(PeerMessage::RecordCountdown { seconds }) => {
                        let _ = record_tx.send(RecordEvent::Countdown { seconds });
                    }
                    Ok(PeerMessage::RecordStart {
                        session_id,
                        started_at_ms,
                    }) => {
                        let _ = record_tx.send(RecordEvent::Start {
                            session_id,
                            started_at_ms,
                        });
                    }
                    Ok(PeerMessage::RecordStop) => {
                        let _ = record_tx.send(RecordEvent::Stop);
                    }
                    Ok(PeerMessage::FileAck { file_name, received, complete }) => {
                        let _ = ack_tx.send((file_name, received, complete));
                    }
                    Ok(PeerMessage::Leave { .. }) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });
        GuestSession {
            _endpoint,
            _conn,
            send,
            acks,
            reader: Some(reader),
        }
    }
}

pub struct StudioHost {
    pub password: String,
    pub ticket: InviteTicket,
    pub peers: Arc<Mutex<HashMap<String, PeerInfo>>>,
    endpoint: Endpoint,
    shutdown: Arc<Mutex<Option<mpsc::Sender<()>>>>,
    /// Shared with the accept loop so renamed hosts show up for new joiners.
    live_host_name: Arc<Mutex<String>>,
    guest_sends: Arc<Mutex<HashMap<String, GuestSend>>>,
    /// Host session folder that receives guest HQ tracks during/after a take.
    track_inbox: Arc<Mutex<Option<PathBuf>>>,
    /// Active take: (session_id, wall-clock started_at_ms). Late admits get RecordStart.
    active_take: Arc<Mutex<Option<(String, i64)>>>,
    _preview_tx: PreviewBus,
    _roster_tx: RosterBus,
}

/// Wait until the endpoint has a relay URL (required for cross-network dials).
pub async fn wait_until_dialable(endpoint: &Endpoint) -> Result<(), String> {
    let _ = tokio::time::timeout(ONLINE_TIMEOUT, endpoint.online()).await;
    let deadline = tokio::time::Instant::now() + ONLINE_TIMEOUT;
    loop {
        let addr = endpoint.addr();
        if addr.relay_urls().next().is_some() {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(
                "Could not reach an iroh relay. Check that this computer is online (not captive Wi‑Fi) and try again."
                    .into(),
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

impl StudioHost {
    pub async fn start(
        studio: StudioSettings,
        host_name: String,
        preview_tx: PreviewBus,
        roster_tx: RosterBus,
        transfer_tx: TransferBus,
        aec: Arc<crate::aec::AecEngine>,
    ) -> Result<Self, String> {
        let endpoint = Endpoint::builder(presets::N0)
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .map_err(|e| format!("Failed to start studio network: {e}"))?;

        wait_until_dialable(&endpoint).await?;

        let password: String = rand::thread_rng()
            .sample_iter(&rand::distributions::Alphanumeric)
            .take(12)
            .map(char::from)
            .collect();

        let iroh_ticket = EndpointTicket::new(endpoint.addr()).to_string();
        let ticket = InviteTicket {
            version: 2,
            iroh_ticket,
            password: password.clone(),
            studio,
            host_name: host_name.clone(),
            created_at: Utc::now(),
        };

        let peers = Arc::new(Mutex::new(HashMap::new()));
        let guest_sends = Arc::new(Mutex::new(HashMap::new()));
        let track_inbox = Arc::new(Mutex::new(None));
        let active_take = Arc::new(Mutex::new(None));
        let (tx, mut rx) = mpsc::channel::<()>(1);
        let peers_c = peers.clone();
        let guest_sends_c = guest_sends.clone();
        let track_inbox_c = track_inbox.clone();
        let transfer_tx_c = transfer_tx.clone();
        let password_c = password.clone();
        let host_name_c = Arc::new(Mutex::new(host_name));
        let host_name_accept = host_name_c.clone();
        let preview_tx_c = preview_tx.clone();
        let roster_tx_c = roster_tx.clone();
        let aec_c = aec.clone();
        let ep_accept = endpoint.clone();
        let ep_keepalive = endpoint.clone();

        // End the relay task together with the accept loop.
        let keepalive = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(20)).await;
                let _ = tokio::time::timeout(Duration::from_secs(8), ep_keepalive.online()).await;
            }
        });

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = rx.recv() => {
                        ep_accept.close().await;
                        break;
                    }
                    incoming = ep_accept.accept() => {
                        let Some(incoming) = incoming else { break };
                        let peers = peers_c.clone();
                        let guest_sends = guest_sends_c.clone();
                        let track_inbox = track_inbox_c.clone();
                        let transfer_tx = transfer_tx_c.clone();
                        let password = password_c.clone();
                        let host_name = host_name_accept.lock().clone();
                        let live_host_name = host_name_accept.clone();
                        let preview_tx = preview_tx_c.clone();
                        let roster_tx = roster_tx_c.clone();
                        let aec = aec_c.clone();
                        tokio::spawn(async move {
                            let accepting = match incoming.accept() {
                                Ok(a) => a,
                                Err(e) => {
                                    tracing::warn!("guest accept failed: {e}");
                                    return;
                                }
                            };
                            match accepting.await {
                                Ok(conn) => {
                                    if let Err(e) = handle_guest(
                                        conn,
                                        password,
                                        host_name,
                                        live_host_name,
                                        peers,
                                        guest_sends,
                                        track_inbox,
                                        transfer_tx,
                                        preview_tx,
                                        roster_tx,
                                        aec,
                                    )
                                    .await
                                    {
                                        tracing::warn!("guest session ended: {e}");
                                    }
                                }
                                Err(e) => {
                                    tracing::warn!("guest connection failed: {e}");
                                }
                            }
                        });
                    }
                }
            }
            keepalive.abort();
        });

        Ok(Self {
            password,
            ticket,
            peers,
            endpoint,
            shutdown: Arc::new(Mutex::new(Some(tx))),
            live_host_name: host_name_c,
            guest_sends,
            track_inbox,
            active_take,
            _preview_tx: preview_tx,
            _roster_tx: roster_tx,
        })
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub fn encode_ticket(&self) -> Result<String, String> {
        let mut ticket = self.ticket.clone();
        // Refresh dialing info (relay URL / direct addrs may have updated).
        ticket.iroh_ticket = EndpointTicket::new(self.endpoint.addr()).to_string();
        encode_ticket(&ticket)
    }

    pub fn update_studio_settings(&mut self, settings: StudioSettings) {
        self.ticket.studio = settings;
    }

    pub fn set_host_name(&mut self, host_name: String) {
        *self.live_host_name.lock() = host_name.clone();
        self.ticket.host_name = host_name;
    }

    pub fn admit(&self, participant_id: &str) -> Result<(), String> {
        let mut peers = self.peers.lock();
        let admitted = peers.values().filter(|p| p.admitted).count();
        let already = peers.get(participant_id).map(|p| p.admitted).unwrap_or(false);
        if !already && admitted >= MAX_GUESTS {
            return Err(format!(
                "Studio is full (max {MAX_GUESTS} guests / {} people).",
                MAX_GUESTS + 1
            ));
        }
        if let Some(p) = peers.get_mut(participant_id) {
            p.admitted = true;
            Ok(())
        } else {
            Err("Guest not found".into())
        }
    }

    pub fn peer_list(&self) -> Vec<PeerInfo> {
        self.peers.lock().values().cloned().collect()
    }

    pub fn roster_with_host(&self) -> Vec<PeerInfo> {
        build_roster(&self.peers, &self.live_host_name.lock())
    }

    pub fn guest_send_handles(&self) -> Vec<GuestSend> {
        admitted_sends(&self.peers, &self.guest_sends, None)
    }

    pub fn guest_send(&self, participant_id: &str) -> Option<GuestSend> {
        self.guest_sends.lock().get(participant_id).cloned()
    }

    pub fn admitted_guest_ids(&self) -> Vec<String> {
        self.peers
            .lock()
            .values()
            .filter(|p| p.admitted)
            .map(|p| p.id.clone())
            .collect()
    }

    pub fn set_track_inbox(&self, dir: Option<PathBuf>) {
        *self.track_inbox.lock() = dir;
    }

    pub fn set_active_take(&self, take: Option<(String, i64)>) {
        *self.active_take.lock() = take;
    }

    pub fn active_take(&self) -> Option<(String, i64)> {
        self.active_take.lock().clone()
    }

    pub async fn send_record_start_to(
        &self,
        participant_id: &str,
        session_id: String,
        started_at_ms: i64,
    ) {
        let send = self.guest_sends.lock().get(participant_id).cloned();
        let Some(send) = send else { return };
        let msg = PeerMessage::RecordStart {
            session_id,
            started_at_ms,
        };
        let mut guard = send.lock().await;
        if let Err(e) = write_frame(&mut guard, &msg).await {
            tracing::warn!("RecordStart to {participant_id} failed: {e}");
        }
    }

    pub async fn broadcast_record_start(&self, session_id: String, started_at_ms: i64) {
        self.set_active_take(Some((session_id.clone(), started_at_ms)));
        let targets = self.guest_send_handles();
        let msg = PeerMessage::RecordStart {
            session_id,
            started_at_ms,
        };
        for send in targets {
            let mut guard = send.lock().await;
            if let Err(e) = write_frame(&mut guard, &msg).await {
                tracing::warn!("RecordStart send failed: {e}");
            }
        }
    }

    pub async fn broadcast_record_stop(&self) {
        self.set_active_take(None);
        let targets = self.guest_send_handles();
        let msg = PeerMessage::RecordStop;
        for send in targets {
            let mut guard = send.lock().await;
            if let Err(e) = write_frame(&mut guard, &msg).await {
                tracing::warn!("RecordStop send failed: {e}");
            }
        }
    }

    pub fn shutdown(&self) {
        if let Some(tx) = self.shutdown.lock().take() {
            let _ = tx.try_send(());
        }
        self.guest_sends.lock().clear();
        *self.track_inbox.lock() = None;
    }
}

fn build_roster(peers: &Mutex<HashMap<String, PeerInfo>>, host_name: &str) -> Vec<PeerInfo> {
    let mut list = vec![PeerInfo {
        id: "host".into(),
        name: host_name.to_string(),
        role: "Host".into(),
        admitted: true,
    }];
    list.extend(peers.lock().values().cloned());
    list
}

fn admitted_sends(
    peers: &Mutex<HashMap<String, PeerInfo>>,
    sends: &Mutex<HashMap<String, GuestSend>>,
    except: Option<&str>,
) -> Vec<GuestSend> {
    let peers = peers.lock();
    let sends = sends.lock();
    peers.values()
        .filter(|p| p.admitted && except != Some(p.id.as_str()))
        .filter_map(|p| sends.get(&p.id).cloned())
        .collect()
}

async fn publish_roster(
    peers: &Mutex<HashMap<String, PeerInfo>>,
    guest_sends: &Mutex<HashMap<String, GuestSend>>,
    host_name: &str,
    roster_tx: &RosterBus,
) {
    let list = build_roster(peers, host_name);
    let _ = roster_tx.send(RosterEvent {
        peers: list.clone(),
    });
    let targets = admitted_sends(peers, guest_sends, None);
    let msg = PeerMessage::PeerList { peers: list };
    for send in targets {
        let mut guard = send.lock().await;
        if let Err(e) = write_frame(&mut guard, &msg).await {
            tracing::warn!("roster send failed: {e}");
        }
    }
}

async fn forward_preview_except(
    peers: &Mutex<HashMap<String, PeerInfo>>,
    guest_sends: &Mutex<HashMap<String, GuestSend>>,
    except_id: &str,
    participant_id: String,
    jpeg_b64: Option<String>,
    pcm_b64: Option<String>,
) {
    let targets = admitted_sends(peers, guest_sends, Some(except_id));
    if targets.is_empty() {
        return;
    }
    let msg = PeerMessage::PreviewFrame {
        participant_id,
        jpeg_b64,
        pcm_b64,
    };
    for send in targets {
        let mut guard = send.lock().await;
        if let Err(e) = write_frame(&mut guard, &msg).await {
            tracing::warn!("forward preview failed: {e}");
        }
    }
}

fn safe_track_file_name(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    if base.is_empty() || base.contains("..") {
        return None;
    }
    let ok = (base.contains("-audio.") || base.contains("-video."))
        && (base.ends_with(".wav")
            || base.ends_with(".webm")
            || base.ends_with(".mp4")
            || base.ends_with(".mkv"));
    ok.then(|| base.to_string())
}

async fn handle_guest(
    conn: iroh::endpoint::Connection,
    password: String,
    host_name: String,
    live_host_name: Arc<Mutex<String>>,
    peers: Arc<Mutex<HashMap<String, PeerInfo>>>,
    guest_sends: Arc<Mutex<HashMap<String, GuestSend>>>,
    track_inbox: Arc<Mutex<Option<PathBuf>>>,
    transfer_tx: TransferBus,
    preview_tx: PreviewBus,
    roster_tx: RosterBus,
    aec: Arc<crate::aec::AecEngine>,
) -> Result<(), String> {
    let (send, mut recv) = conn
        .accept_bi()
        .await
        .map_err(|e| format!("accept stream: {e}"))?;
    let send = Arc::new(tokio::sync::Mutex::new(send));

    let msg = read_frame(&mut recv).await?;
    match msg {
        PeerMessage::Hello {
            password: pw,
            name,
            participant_id,
            purpose,
        } => {
            if pw != password {
                let mut s = send.lock().await;
                write_frame(
                    &mut s,
                    &PeerMessage::Deny {
                        reason: "Invalid studio password".into(),
                    },
                )
                .await?;
                return Ok(());
            }

            let transfer_only = purpose == "transfer";
            if transfer_only {
                if track_inbox.lock().is_none() {
                    let mut s = send.lock().await;
                    write_frame(
                        &mut s,
                        &PeerMessage::Deny {
                            reason: "Host is not collecting tracks for this session right now."
                                .into(),
                        },
                    )
                    .await?;
                    return Ok(());
                }
                tracing::info!(%participant_id, %name, "guest transfer hello");
                {
                    let mut s = send.lock().await;
                    write_frame(
                        &mut s,
                        &PeerMessage::Admit {
                            participant_id: participant_id.clone(),
                        },
                    )
                    .await?;
                }
            } else {
                if peers.lock().len() >= MAX_GUESTS {
                    let mut s = send.lock().await;
                    write_frame(
                        &mut s,
                        &PeerMessage::Deny {
                            reason: format!("Studio is full (max {MAX_GUESTS} guests)."),
                        },
                    )
                    .await?;
                    return Ok(());
                }
                tracing::info!(%participant_id, %name, "guest hello — waiting for admit");
                peers.lock().insert(
                    participant_id.clone(),
                    PeerInfo {
                        id: participant_id.clone(),
                        name: name.clone(),
                        role: "Guest".into(),
                        admitted: false,
                    },
                );
                guest_sends
                    .lock()
                    .insert(participant_id.clone(), send.clone());
                {
                    let mut s = send.lock().await;
                    write_frame(
                        &mut s,
                        &PeerMessage::Waiting {
                            participant_id: participant_id.clone(),
                            name,
                            host_name: host_name.clone(),
                        },
                    )
                    .await?;
                }
                {
                    let name = live_host_name.lock().clone();
                    publish_roster(&peers, &guest_sends, &name, &roster_tx).await;
                }
                loop {
                    let admitted = peers
                        .lock()
                        .get(&participant_id)
                        .map(|p| p.admitted)
                        .unwrap_or(false);
                    if admitted {
                        let mut s = send.lock().await;
                        write_frame(
                            &mut s,
                            &PeerMessage::Admit {
                                participant_id: participant_id.clone(),
                            },
                        )
                        .await?;
                        break;
                    }
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_millis(200)) => {}
                        _ = conn.closed() => {
                            peers.lock().remove(&participant_id);
                            guest_sends.lock().remove(&participant_id);
                            let name = live_host_name.lock().clone();
                            publish_roster(&peers, &guest_sends, &name, &roster_tx).await;
                            return Ok(());
                        }
                    }
                }
                {
                    let name = live_host_name.lock().clone();
                    publish_roster(&peers, &guest_sends, &name, &roster_tx).await;
                }
            }

            // Shared loop: live studio media + (resumable) HQ track receive.
            let mut incoming: HashMap<String, IncomingTrack> = HashMap::new();
            loop {
                match read_frame(&mut recv).await {
                    Ok(PeerMessage::Leave { .. }) => {
                        if !transfer_only {
                            peers.lock().remove(&participant_id);
                            guest_sends.lock().remove(&participant_id);
                            let name = live_host_name.lock().clone();
                            publish_roster(&peers, &guest_sends, &name, &roster_tx).await;
                        }
                        break;
                    }
                    Ok(PeerMessage::PreviewFrame {
                        participant_id: pid,
                        jpeg_b64,
                        pcm_b64,
                    }) => {
                        if transfer_only || pid != participant_id {
                            continue;
                        }
                        if let Some(ref pcm) = pcm_b64 {
                            aec.feed_render_b64(pcm);
                        }
                        let _ = preview_tx.send(PreviewEvent {
                            participant_id: pid.clone(),
                            jpeg_b64: jpeg_b64.clone(),
                            pcm_b64: pcm_b64.clone(),
                        });
                        forward_preview_except(
                            &peers,
                            &guest_sends,
                            &pid,
                            pid.clone(),
                            jpeg_b64,
                            pcm_b64,
                        )
                        .await;
                    }
                    Ok(PeerMessage::FileOffer {
                        participant_id: pid,
                        file_name,
                        size,
                        sha256,
                        resume_from,
                    }) => {
                        let Some(safe) = safe_track_file_name(&file_name) else { continue };
                        if pid != participant_id || pid == "host" || !safe.starts_with(&format!("{pid}-")) {
                            continue;
                        }
                        let Some(dir) = track_inbox.lock().clone() else { continue };
                        let track = IncomingTrack::open(dir, &safe, size, resume_from, sha256)?;
                        let start = track.received;
                        incoming.insert(safe.clone(), track);
                        {
                            let mut s = send.lock().await;
                            write_frame(&mut s, &PeerMessage::FileAck {
                                file_name: safe.clone(),
                                received: start,
                                complete: Some(false),
                            }).await?;
                        }
                        report_track(&transfer_tx, &pid, &safe, start, size, "receiving");
                    }
                    Ok(PeerMessage::FileChunk { file_name, offset, data_b64 }) => {
                        if let Some(track) = incoming.get_mut(&file_name) {
                            let bytes = base64::engine::general_purpose::STANDARD
                                .decode(&data_b64).map_err(|e| e.to_string())?;
                            track.append(offset, &bytes)?;
                            report_track(&transfer_tx, &participant_id, &file_name,
                                track.received, track.size, "receiving");
                        }
                    }
                    Ok(PeerMessage::FileDone { file_name, last }) => {
                        if let Some(track) = incoming.remove(&file_name) {
                            let size = track.size;
                            // Verification may read a large file. Keep it off the network runtime.
                            let result = tokio::task::spawn_blocking(move || track.finish())
                                .await.map_err(|e| e.to_string())?;
                            let status = if result.is_err() {
                                "error"
                            } else if last.unwrap_or_else(|| file_name.contains("-video.")) {
                                "done"
                            } else {
                                "file_saved"
                            };
                            let received = if result.is_ok() { size } else { 0 };
                            {
                                let mut s = send.lock().await;
                                write_frame(&mut s, &PeerMessage::FileAck {
                                    file_name: file_name.clone(),
                                    received,
                                    complete: Some(true),
                                }).await?;
                            }
                            report_track(&transfer_tx, &participant_id, &file_name, received, size, status);
                            if let Err(e) = result {
                                tracing::warn!("Could not finalize guest track: {e}");
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(_) => {
                        if !transfer_only {
                            peers.lock().remove(&participant_id);
                            guest_sends.lock().remove(&participant_id);
                            let name = live_host_name.lock().clone();
                            publish_roster(&peers, &guest_sends, &name, &roster_tx).await;
                        }
                        break;
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn report_track(tx: &TransferBus, pid: &str, name: &str, bytes: u64, size: u64, status: &str) {
    let _ = tx.send(TransferEvent {
        participant_id: pid.into(),
        file_name: name.into(),
        status: status.into(),
        bytes_received: bytes,
        total_bytes: size,
        overall_bytes: bytes,
        overall_total: size,
    });
}

struct IncomingTrack {
    file: std::fs::File,
    partial: PathBuf,
    destination: PathBuf,
    size: u64,
    received: u64,
    sha256: String,
}

impl IncomingTrack {
    fn open(dir: PathBuf, name: &str, size: u64, resume: u64, sha256: String) -> Result<Self, String> {
        let destination = dir.join(name);
        let partial = dir.join(format!("{name}.part"));
        let existing = std::fs::metadata(&partial).map(|m| m.len()).unwrap_or(0);
        let received = resume.min(existing).min(size);
        let file = open_track_file(&partial, received)?;
        Ok(Self { file, partial, destination, size, received, sha256 })
    }

    fn append(&mut self, offset: u64, bytes: &[u8]) -> Result<(), String> {
        if offset != self.received || bytes.len() as u64 > self.size - self.received {
            return Err("Out-of-order or oversized guest track chunk".into());
        }
        self.file.write_all(bytes).map_err(|e| e.to_string())?;
        self.received += bytes.len() as u64;
        Ok(())
    }

    fn finish(self) -> Result<(), String> {
        use sha2::{Digest, Sha256};
        use std::io::Read;
        if self.received != self.size || self.size == 0 {
            return Err("Incomplete guest track".into());
        }
        self.file.sync_all().map_err(|e| e.to_string())?;
        drop(self.file);
        let mut source = std::fs::File::open(&self.partial).map_err(|e| e.to_string())?;
        let mut hash = Sha256::new();
        let mut buf = vec![0; 256 * 1024];
        loop {
            let n = source.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 { break; }
            hash.update(&buf[..n]);
        }
        drop(source);
        if hex::encode(hash.finalize()) != self.sha256 {
            let _ = std::fs::remove_file(&self.partial);
            return Err("Guest track checksum mismatch".into());
        }
        std::fs::rename(self.partial, self.destination).map_err(|e| e.to_string())
    }
}

fn open_track_file(path: &PathBuf, resume_from: u64) -> Result<std::fs::File, String> {
    use std::io::{Seek, SeekFrom};
    if resume_from == 0 {
        return std::fs::File::create(path).map_err(|e| e.to_string());
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .read(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    f.set_len(resume_from).map_err(|e| e.to_string())?;
    f.seek(SeekFrom::Start(resume_from))
        .map_err(|e| e.to_string())?;
    Ok(f)
}

pub async fn join_studio(
    ticket: &InviteTicket,
    name: String,
    participant_id: String,
) -> Result<(PeerStream, String), String> {
    if ticket.version != 2 || ticket.iroh_ticket.trim().is_empty() {
        return Err(
            "This invite is from an older OpenPodcast build (LAN-only). Both host and guest need the latest app for cross-network studios."
                .into(),
        );
    }

    let addr = parse_iroh_addr(&ticket.iroh_ticket)?;
    if addr.relay_urls().next().is_none() && addr.ip_addrs().next().is_none() {
        return Err(
            "Invite has no network addresses. Ask the host to copy a fresh invite (host must be online)."
                .into(),
        );
    }
    if addr.relay_urls().next().is_none() {
        tracing::warn!("invite has no relay URL — cross-network join may fail");
    }

    let endpoint = Endpoint::bind(presets::N0)
        .await
        .map_err(|e| format!("Failed to start guest network: {e}"))?;
    // Guest also needs relay/STUN before dialing across NATs.
    wait_until_dialable(&endpoint).await?;

    let password = ticket.password.clone();
    let connect = async {
        let conn = endpoint
            .connect(addr, ALPN)
            .await
            .map_err(|e| format!("Could not reach host: {e}"))?;
        let (mut send, recv) = conn
            .open_bi()
            .await
            .map_err(|e| format!("Could not open studio stream: {e}"))?;
        write_frame(
            &mut send,
            &PeerMessage::Hello {
                password,
                name,
                participant_id,
                purpose: String::new(),
            },
        )
        .await?;
        // Wait until the host registers us (do not drop before this — that raced
        // and left both sides thinking nobody else was in the studio).
        let mut recv = recv;
        let host_name = match read_frame(&mut recv).await? {
            PeerMessage::Waiting { host_name, .. } => {
                if host_name.trim().is_empty() {
                    ticket.host_name.clone()
                } else {
                    host_name
                }
            }
            PeerMessage::Deny { reason } => {
                return Err(reason);
            }
            other => {
                return Err(format!("Unexpected host response while joining: {other:?}"));
            }
        };
        Ok::<_, String>((
            PeerStream {
                _endpoint: endpoint.clone(),
                _conn: conn,
                send,
                recv,
            },
            host_name,
        ))
    };

    match tokio::time::timeout(CONNECT_TIMEOUT, connect).await {
        Ok(Ok(pair)) => Ok(pair),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(
            "Timed out reaching the host. Ask them to Copy invite again while the studio is open, keep both apps online, and allow OpenPodcast through the firewall."
                .into(),
        ),
    }
}

/// Reconnect only to push HQ tracks — no lobby seat required.
pub async fn join_for_transfer(
    ticket: &InviteTicket,
    name: String,
    participant_id: String,
) -> Result<PeerStream, String> {
    if ticket.version != 2 || ticket.iroh_ticket.trim().is_empty() {
        return Err("Need a current invite while the host is still collecting tracks.".into());
    }
    let addr = parse_iroh_addr(&ticket.iroh_ticket)?;
    let endpoint = Endpoint::bind(presets::N0)
        .await
        .map_err(|e| format!("Failed to start transfer network: {e}"))?;
    wait_until_dialable(&endpoint).await?;
    let password = ticket.password.clone();
    let connect = async {
        let conn = endpoint
            .connect(addr, ALPN)
            .await
            .map_err(|e| format!("Could not reach host: {e}"))?;
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| format!("Could not open transfer stream: {e}"))?;
        write_frame(
            &mut send,
            &PeerMessage::Hello {
                password,
                name,
                participant_id: participant_id.clone(),
                purpose: "transfer".into(),
            },
        )
        .await?;
        match read_frame(&mut recv).await? {
            PeerMessage::Admit { .. } => {}
            PeerMessage::Deny { reason } => return Err(reason),
            other => {
                return Err(format!("Unexpected host response for transfer: {other:?}"));
            }
        }
        Ok(PeerStream {
            _endpoint: endpoint.clone(),
            _conn: conn,
            send,
            recv,
        })
    };
    match tokio::time::timeout(CONNECT_TIMEOUT, connect).await {
        Ok(Ok(stream)) => Ok(stream),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(
            "Timed out reaching host for track delivery. Host must keep the studio open (or reopen collection)."
                .into(),
        ),
    }
}

fn parse_iroh_addr(s: &str) -> Result<EndpointAddr, String> {
    let ticket = EndpointTicket::from_str(s.trim())
        .map_err(|e| format!("Invalid iroh invite ticket: {e}"))?;
    Ok(ticket.endpoint_addr().clone())
}

pub fn encode_ticket(ticket: &InviteTicket) -> Result<String, String> {
    let json = serde_json::to_vec(ticket).map_err(|e| e.to_string())?;
    Ok(format!("opcast_{}", URL_SAFE_NO_PAD.encode(json)))
}

pub fn decode_ticket(s: &str) -> Result<InviteTicket, String> {
    let raw = s.trim();
    let b64 = raw
        .strip_prefix("opcast_")
        .ok_or_else(|| "Invalid invite: missing opcast_ prefix".to_string())?;
    let bytes = URL_SAFE_NO_PAD
        .decode(b64)
        .map_err(|e| format!("Invalid invite encoding: {e}"))?;

    // Peek version before full deserialize so v1 tickets get a clear message.
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) {
        let version = v.get("version").and_then(|x| x.as_u64()).unwrap_or(1);
        if version < 2 || v.get("iroh_ticket").and_then(|x| x.as_str()).unwrap_or("").is_empty()
        {
            return Err(
                "This invite is from an older OpenPodcast build (LAN-only). Both host and guest need the latest app for cross-network studios."
                    .into(),
            );
        }
    }

    serde_json::from_slice(&bytes).map_err(|e| format!("Invalid invite payload: {e}"))
}

pub async fn fanout_preview(
    targets: Vec<GuestSend>,
    participant_id: String,
    jpeg_b64: Option<String>,
    pcm_b64: Option<String>,
) -> Result<(), String> {
    if targets.is_empty() {
        return Ok(());
    }
    let msg = PeerMessage::PreviewFrame {
        participant_id,
        jpeg_b64,
        pcm_b64,
    };
    for send in targets {
        let mut guard = send.lock().await;
        if let Err(e) = write_frame(&mut guard, &msg).await {
            tracing::warn!("preview send to guest failed: {e}");
        }
    }
    Ok(())
}

pub async fn fanout_message(targets: Vec<GuestSend>, msg: PeerMessage) {
    for send in targets {
        let mut guard = send.lock().await;
        if let Err(e) = write_frame(&mut guard, &msg).await {
            tracing::warn!("fanout failed: {e}");
        }
    }
}

pub(crate) async fn write_frame(
    send: &mut iroh::endpoint::SendStream,
    msg: &PeerMessage,
) -> Result<(), String> {
    let data = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
    let len = (data.len() as u32).to_be_bytes();
    send.write_all(&len)
        .await
        .map_err(|e| e.to_string())?;
    send.write_all(&data)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

async fn read_frame(recv: &mut iroh::endpoint::RecvStream) -> Result<PeerMessage, String> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .map_err(|e| e.to_string())?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > 16 * 1024 * 1024 {
        return Err("Frame too large".into());
    }
    let mut buf = vec![0u8; len];
    recv.read_exact(&mut buf)
        .await
        .map_err(|e| e.to_string())?;
    serde_json::from_slice(&buf).map_err(|e| e.to_string())
}

pub type FileAcks = tokio::sync::broadcast::Receiver<(String, u64, Option<bool>)>;

async fn confirmed_offset(acks: &mut FileAcks, name: &str, complete: bool) -> Result<u64, String> {
    let wait = if complete { 180 } else { 20 };
    tokio::time::timeout(Duration::from_secs(wait), async {
        loop {
            let (file, bytes, done) = acks.recv().await.map_err(|e| e.to_string())?;
            if file != name { continue; }
            // Legacy hosts only acknowledge the offer, never the final file.
            let done = done.ok_or_else(|| "Host update required for verified uploads".to_string())?;
            if done == complete {
                return Ok::<u64, String>(bytes);
            }
        }
    }).await.map_err(|_| "Host did not confirm the file. Check that both apps are updated.".to_string())?
}

pub async fn send_file_on(
    send: GuestSend,
    acks: &mut FileAcks,
    last: bool,
    participant_id: &str,
    path: &PathBuf,
    resume_from: u64,
    progress_key: Option<(String, String)>,
    // (bus, bytes already completed before this file, grand total of all files)
    progress_tx: Option<(TransferBus, u64, u64)>,
) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    use tokio::io::{AsyncReadExt, AsyncSeekExt};

    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|e| format!("track stat: {e}"))?;
    let size = meta.len();
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("track.bin")
        .to_string();
    let resume_from = resume_from.min(size);

    // Stream hash then stream send — keep multi-GB podcasts off the heap.
    let mut hasher = Sha256::new();
    {
        let mut f = tokio::fs::File::open(path)
            .await
            .map_err(|e| format!("open track: {e}"))?;
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = f.read(&mut buf).await.map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
    }
    let sha = hex::encode(hasher.finalize());

    let mut guard = send.lock().await;
    write_frame(
        &mut guard,
        &PeerMessage::FileOffer {
            participant_id: participant_id.into(),
            file_name: file_name.clone(),
            size,
            sha256: sha,
            resume_from,
        },
    )
    .await?;

    let resume_from = confirmed_offset(acks, &file_name, false).await?;
    if resume_from > size {
        return Err("Host returned an invalid transfer offset".into());
    }
    if let Some((id, name)) = progress_key.as_ref() {
        crate::transfer_queue::update_offset(id, name, resume_from)?;
    }

    let mut f = tokio::fs::File::open(path)
        .await
        .map_err(|e| format!("open track: {e}"))?;
    f.seek(std::io::SeekFrom::Start(resume_from))
        .await
        .map_err(|e| e.to_string())?;
    // 256 KiB chunks — fewer JSON frames for hour-long takes.
    let mut buf = vec![0u8; 256 * 1024];
    let mut offset = resume_from;
    let mut since_persist = 0u64;
    let emit = |bytes: u64, status: &str| {
        if let Some((tx, base, grand)) = progress_tx.as_ref() {
            let overall = base.saturating_add(bytes);
            let _ = tx.send(TransferEvent {
                participant_id: participant_id.to_string(),
                file_name: file_name.clone(),
                status: status.into(),
                bytes_received: bytes,
                total_bytes: size,
                overall_bytes: overall,
                overall_total: (*grand).max(1),
            });
        }
    };
    emit(resume_from, "sending");
    loop {
        let n = f.read(&mut buf).await.map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        write_frame(
            &mut guard,
            &PeerMessage::FileChunk {
                file_name: file_name.clone(),
                offset,
                data_b64: base64::engine::general_purpose::STANDARD.encode(&buf[..n]),
            },
        )
        .await?;
        offset += n as u64;
        since_persist += n as u64;
        emit(offset, "sending");
        // Persist resume cursor every ~2 MiB so a drop mid-podcast can continue.
        if since_persist >= 2 * 1024 * 1024 {
            since_persist = 0;
            if let Some((id, name)) = progress_key.as_ref() {
                let _ = crate::transfer_queue::update_offset(id, name, offset);
            }
        }
    }
    write_frame(
        &mut guard,
        &PeerMessage::FileDone {
            file_name: file_name.clone(),
            last: Some(last),
        },
    )
    .await?;
    let confirmed = confirmed_offset(acks, &file_name, true).await?;
    if confirmed != size || confirmed == 0 {
        return Err("Host could not verify the saved track".into());
    }
    if let Some((id, name)) = progress_key.as_ref() {
        crate::transfer_queue::update_offset(id, name, confirmed)?;
    }
    emit(size, "done");
    Ok(())
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::StudioSettings;

    #[test]
    fn incomplete_chunks_do_not_replace_existing_media() {
        use sha2::{Digest, Sha256};
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        let name = "guest-video.webm";
        let dest = dir.join(name);
        std::fs::write(&dest, b"old").unwrap();
        let hash = hex::encode(Sha256::digest(b"abcdef"));
        let mut track = IncomingTrack::open(dir.clone(), name, 6, 0, hash.clone()).unwrap();
        assert!(track.append(2, b"abc").is_err());
        assert!(track.append(0, b"oversize").is_err());
        track.append(0, b"abc").unwrap();
        assert!(track.finish().is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"old");

        // Guest thought five bytes were sent but the host only has three.
        let mut resumed = IncomingTrack::open(dir.clone(), name, 6, 5, hash.clone()).unwrap();
        assert_eq!(resumed.received, 3);
        resumed.append(3, b"def").unwrap();
        resumed.finish().unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"abcdef");

        let mut corrupt = IncomingTrack::open(dir.clone(), name, 6, 0, hash).unwrap();
        corrupt.append(0, b"abcdez").unwrap();
        assert!(corrupt.finish().is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"abcdef");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn ack_must_match_file_and_stage() {
        let (tx, mut rx) = tokio::sync::broadcast::channel(8);
        tx.send(("other".to_string(), 100, Some(true))).unwrap();
        tx.send(("track".to_string(), 15, Some(false))).unwrap();
        tx.send(("track".to_string(), 30, Some(true))).unwrap();
        assert_eq!(confirmed_offset(&mut rx, "track", true).await.unwrap(), 30);
        tx.send(("old".to_string(), 0, None)).unwrap();
        assert!(confirmed_offset(&mut rx, "old", false).await.is_err());
    }

    #[test]
    fn rejects_v1_lan_ticket() {
        let v1 = serde_json::json!({
            "version": 1,
            "host_addrs": ["192.168.0.1"],
            "port": 1234,
            "password": "x",
            "studio": {
                "name": "T",
                "mode": "audio_video",
                "frame_rate": 30,
                "resolution": "1080p"
            },
            "host_name": "Host",
            "created_at": "2026-11-02T00:00:00Z"
        });
        let enc = format!(
            "opcast_{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&v1).unwrap())
        );
        let err = decode_ticket(&enc).unwrap_err();
        assert!(err.contains("older OpenPodcast"), "{err}");
    }

    #[tokio::test]
    #[ignore = "Requires live iroh relay connectivity"]
    async fn host_guest_iroh_hello() {
        let aec = crate::aec::AecEngine::new().unwrap();
        let studio = StudioSettings {
            name: "Test".into(),
            mode: crate::models::StudioMode::AudioVideo,
            frame_rate: 30,
            resolution: "1080p".into(),
        };
        let (preview_tx, _preview_rx) = tokio::sync::broadcast::channel(16);
        let (roster_tx, _roster_rx) = tokio::sync::broadcast::channel(8);
        let (transfer_tx, _transfer_rx) = tokio::sync::broadcast::channel(8);
        let (record_tx, _record_rx) = tokio::sync::broadcast::channel(8);
        let host = StudioHost::start(
            studio,
            "Host".into(),
            preview_tx.clone(),
            roster_tx.clone(),
            transfer_tx,
            aec.clone(),
        )
        .await
        .expect("host start");
        let invite = host.encode_ticket().expect("encode");
        let ticket = decode_ticket(&invite).expect("decode");
        assert_eq!(ticket.version, 2);
        assert!(!ticket.iroh_ticket.is_empty());

        let (stream, host_name) = join_studio(&ticket, "Guest".into(), "guest-1".into())
            .await
            .expect("guest join");
        assert_eq!(host_name, "Host");
        // Give host accept loop a moment to register the peer
        tokio::time::sleep(Duration::from_millis(500)).await;
        let peers = host.peer_list();
        assert!(
            peers.iter().any(|p| p.id == "guest-1" && !p.admitted),
            "expected waiting guest in peer list: {peers:?}"
        );
        let _session = stream.hold_open(preview_tx, roster_tx, record_tx, aec);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            host.peer_list().iter().any(|p| p.id == "guest-1"),
            "guest must stay visible while session is held open"
        );
        assert!(host.guest_send_handles().is_empty());
        host.admit("guest-1").expect("admit");
        assert_eq!(host.guest_send_handles().len(), 1);
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(
            host.peer_list()
                .iter()
                .any(|p| p.id == "guest-1" && p.admitted),
            "expected admitted guest: {:?}",
            host.peer_list()
        );
        let roster = host.roster_with_host();
        assert!(roster.iter().any(|p| p.id == "host"));
        assert!(roster.iter().any(|p| p.id == "guest-1" && p.admitted));

        // Fill remaining guest slots, then admit must refuse a 4th guest.
        for i in 2..=MAX_GUESTS {
            let id = format!("guest-{i}");
            host.peers.lock().insert(
                id.clone(),
                PeerInfo {
                    id: id.clone(),
                    name: format!("Guest {i}"),
                    role: "Guest".into(),
                    admitted: false,
                },
            );
            host.admit(&id).expect("admit within cap");
        }
        host.peers.lock().insert(
            "guest-overflow".into(),
            PeerInfo {
                id: "guest-overflow".into(),
                name: "Too Many".into(),
                role: "Guest".into(),
                admitted: false,
            },
        );
        let err = host.admit("guest-overflow").expect_err("4th guest blocked");
        assert!(err.contains("full"), "{err}");

        drop(_session);
        host.shutdown();
    }
}

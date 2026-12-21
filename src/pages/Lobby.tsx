import { useEffect, useRef, useState } from "react";
import { useNavigate } from "react-router-dom";
import {
  IconCamera,
  IconCameraOff,
  IconChevronDown,
  IconEar,
  IconHeadphones,
  IconMicrophone,
  IconMicrophoneOff,
  IconSettings,
  IconVolume,
  IconWaveSine,
} from "@tabler/icons-react";
import { api } from "../api";
import { LiveCameraPreview } from "../components/LiveCameraPreview";
import { Select } from "../components/Select";
import { VoiceProfileSelect } from "../components/VoiceProfileSelect";
import { pickPreferred, useDeviceList } from "../hooks/useDeviceList";
import { useLocalMedia } from "../hooks/useLocalMedia";
import {
  DEFAULT_EQ_PROFILE_ID,
  resolveEqProfile,
  type EqBandType,
  type EqProfile,
} from "../lib/eq";
import {
  FRAME_RATE_OPTIONS,
  RESOLUTION_OPTIONS,
} from "../lib/studioQuality";
import { useApp } from "../state";
import type { StudioMode } from "../types";

function settingsToEqProfile(
  activeId: string,
  saved: {
    id: string;
    name: string;
    bands: {
      id: string;
      type: string;
      frequency: number;
      gain: number;
      q: number;
      enabled: boolean;
    }[];
    bypass: boolean;
  }[],
): EqProfile {
  return resolveEqProfile(
    activeId,
    saved.map((p) => ({
      ...p,
      bands: p.bands.map((b) => ({ ...b, type: b.type as EqBandType })),
    })),
  );
}

type Panel = "host" | "invite";

const DEFAULT_STUDIO_SETTINGS = {
  name: "Untitled Recording",
  mode: "audio_video" as StudioMode,
  frame_rate: 30,
  resolution: "1080p",
};

export default function Lobby({ initialPanel }: { initialPanel?: Panel }) {
  const { studio, settings, setStudio, persistSettings } = useApp();
  const navigate = useNavigate();
  const [panel, setPanel] = useState<Panel>(initialPanel ?? "host");
  const [quality, setQuality] = useState(studio?.settings ?? DEFAULT_STUDIO_SETTINGS);
  const [deviceError, setDeviceError] = useState("");
  const [bootError, setBootError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [joinError, setJoinError] = useState<string | null>(null);
  const [invite, setInvite] = useState("");
  const videoMode = quality.mode === "audio_video";
  const resolution = quality.resolution;
  const fps = quality.frame_rate;
  const canEditQuality = panel === "host" && !busy;

  const deviceList = useDeviceList();
  const initialEq = settingsToEqProfile(
    settings.active_eq_profile_id || DEFAULT_EQ_PROFILE_ID,
    settings.eq_profiles ?? [],
  );
  const [speakerId, setSpeakerId] = useState(settings.preferred_speaker_id ?? "");
  const media = useLocalMedia({
    speakerId,
    video: videoMode,
    audio: true,
    // Native AEC3 cleans outbound PCM against the same remote PCM we play.
    echoCancellation: false,
    skipAutoStart: true,
    resolution,
    frameRate: fps,
    eqProfile: initialEq,
  });

  const [name, setName] = useState(settings.display_name || "");
  const nameEdited = useRef(false);
  const [headphones, setHeadphones] = useState(!settings.echo_cancellation);
  useEffect(() => setHeadphones(!settings.echo_cancellation), [settings.echo_cancellation]);

  // Headphones → no speaker loop → disable AEC. Speakers → enable AEC3.
  useEffect(() => {
    void api.setNativeAec(!headphones).catch(() => undefined);
  }, [headphones]);

  const [audioId, setAudioId] = useState(settings.preferred_mic_id ?? "");
  const [videoId, setVideoId] = useState(settings.preferred_camera_id ?? "");
  const [camOn, setCamOn] = useState(true);
  const [micOn, setMicOn] = useState(true);
  const [qualityOpen, setQualityOpen] = useState(false);
  const qualityRef = useRef<HTMLDivElement | null>(null);

  // Avoid speaker feedback if they leave the lobby with monitor still on.
  const setMonitoring = media.setMonitoring;
  useEffect(() => {
    return () => {
      void setMonitoring(false);
    };
  }, [setMonitoring]);

  async function toggleMicTest() {
    await media.setMonitoring(!media.monitoring);
  }

  const micTestBlock = (
    <div className="rs-mic-test">
      <div className="rs-mic-test-row">
        <button
          type="button"
          className={`rs-mic-test-btn${media.monitoring ? " is-active" : ""}`}
          onClick={() => void toggleMicTest()}
          disabled={!media.ready || !micOn || busy}
          title={micOn ? "Listen to your microphone" : "Unmute your microphone to test it"}
          aria-pressed={media.monitoring}
        >
          <IconEar size={18} stroke={1.75} />
          {media.monitoring ? "Stop mic test" : "Test microphone"}
        </button>
        <VoiceProfileSelect
          className="rs-mic-profile"
          disabled={!media.ready}
          applyToMedia={media.applyEqProfile}
        />
      </div>
      {media.monitoring && (
        <p className="rs-mic-test-hint">
          Speak normally — you should hear yourself in the speakers
          {!headphones ? " (use headphones to avoid feedback)" : ""}.
        </p>
      )}
    </div>
  );

  // Settings load async after mount; don't keep the default "Host" placeholder.
  useEffect(() => {
    const next = settings.display_name?.trim();
    if (next && !nameEdited.current) setName(next);
  }, [settings.display_name]);

  useEffect(() => {
    const nextMic = pickPreferred(deviceList.mics, settings.preferred_mic_id);
    const nextCam = pickPreferred(deviceList.cameras, settings.preferred_camera_id);
    const nextOut = pickPreferred(deviceList.speakers, settings.preferred_speaker_id);
    if (nextMic && nextMic !== audioId) setAudioId(nextMic);
    if (nextCam && nextCam !== videoId) setVideoId(nextCam);
    if (nextOut && nextOut !== speakerId) setSpeakerId(nextOut);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [deviceList.mics, deviceList.cameras, deviceList.speakers, settings.preferred_mic_id,
    settings.preferred_camera_id, settings.preferred_speaker_id]);

  useEffect(() => {
    if (!audioId && !videoId) return;
    void media.start({
      audio: audioId || undefined,
      video: videoMode ? videoId || undefined : undefined,
    });
  }, [audioId, videoId, videoMode, resolution, fps]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    media.toggleTrack("video", camOn);
  }, [camOn]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    if (!micOn) void setMonitoring(false);
    media.toggleTrack("audio", micOn);
  }, [micOn]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    if (!qualityOpen) return;
    const onDoc = (e: MouseEvent) => {
      if (!qualityRef.current?.contains(e.target as Node)) {
        setQualityOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setQualityOpen(false);
    };
    document.addEventListener("mousedown", onDoc);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDoc);
      document.removeEventListener("keydown", onKey);
    };
  }, [qualityOpen]);

  function applyQuality(next: { resolution?: string; frameRate?: number }) {
    setQuality((prev) => ({
      ...prev,
      resolution: next.resolution ?? prev.resolution,
      frame_rate: next.frameRate ?? prev.frame_rate,
    }));
  }

  async function persistDevices(next?: {
    mic?: string;
    camera?: string;
    speaker?: string;
    displayName?: string;
  }) {
    await persistSettings({
      display_name:
        (next?.displayName ?? name).trim() ||
        (panel === "invite" ? "Guest" : "Host"),
      echo_cancellation: !headphones,
      preferred_mic_id: next?.mic ?? (audioId || null),
      preferred_camera_id: next?.camera ?? (videoId || null),
      preferred_speaker_id: next?.speaker ?? (speakerId || null),
    });
  }

  async function joinAsHost() {
    setBusy(true);
    setBootError(null);
    try {
      const displayName = name.trim() || settings.display_name || "Host";
      await persistDevices({ displayName });
      const res = await api.createStudio(quality, displayName);
      setStudio({
        role: "host",
        sessionId: res.session_id,
        participantId: "host",
        invite: res.invite,
        settings: quality,
        micOn,
        camOn,
        displayName,
      });
      await media.setMonitoring(false);
      navigate("/studio");
    } catch (e) {
      setBootError(String(e).replace(/^Error:\s*/i, ""));
    } finally {
      setBusy(false);
    }
  }

  async function joinWithInvite() {
    const ticket = invite.trim();
    if (!ticket) {
      setJoinError("Paste an invite to join.");
      return;
    }
    setBusy(true);
    setJoinError(null);
    try {
      await persistDevices();
      if (studio) {
        await api.leaveStudio();
        setStudio(null);
      }
      const displayName = name.trim() || settings.display_name || "Guest";
      const res = await api.joinStudio(ticket, displayName);
      setStudio({
        role: "guest",
        micOn,
        camOn,
        sessionId: res.session_id,
        participantId: res.participant_id,
        settings: res.studio,
        displayName,
        hostName: res.host_name || "Host",
        invite: ticket,
      });
      await media.setMonitoring(false);
      navigate("/studio");
    } catch (e) {
      setJoinError(String(e).replace(/^Error:\s*/i, ""));
    } finally {
      setBusy(false);
    }
  }

  function showInvitePanel() {
    setQualityOpen(false);
    // Swap left panel only — keep camera / devices mounted
    setJoinError(null);
    setPanel("invite");
  }

  function showHostPanel() {
    setJoinError(null);
    setPanel("host");
  }

  return (
    <div className="rs-lobby">
      <header className="rs-lobby-top">
        <div className="rs-rec-brand">
          <span className="rs-rec-dot" />
          OpenPodcast
        </div>
        <button
          type="button"
          className="rs-rec-back"
          disabled={busy}
          onClick={() => navigate("/settings")}
        >
          <IconSettings size={16} stroke={1.75} />
          Settings
        </button>
      </header>

      <div className="rs-lobby-shell">
        <section className="rs-lobby-left">
          {panel === "host" ? (
            <>
              <p className="rs-lobby-eyebrow">
                Host a recording
              </p>
              <h1 className="rs-lobby-title">Check your camera and mic</h1>
              {bootError && <p role="alert" className="rs-join-error">{bootError}</p>}

              <div className="rs-name-row">
                <input
                  className="rs-name-input"
                  value={name}
                  onChange={(e) => { nameEdited.current = true; setName(e.target.value); }}
                  aria-label="Your name"
                  disabled={busy}
                  placeholder="Your name"
                />
                <span className="rs-role-pill">Host</span>
              </div>

              <div className="rs-headphone-toggle">
                <button
                  type="button"
                  aria-pressed={!headphones}
                  className={!headphones ? "is-active" : ""}
                  disabled={busy}
                  onClick={() => setHeadphones(false)}
                >
                  <IconVolume size={16} stroke={1.75} />
                  Speakers
                </button>
                <button
                  type="button"
                  aria-pressed={headphones}
                  className={headphones ? "is-active" : ""}
                  disabled={busy}
                  onClick={() => setHeadphones(true)}
                >
                  <IconHeadphones size={16} stroke={1.75} />
                  Headphones
                </button>
              </div>

              {micTestBlock}

              <button
                type="button"
                className="rs-join-btn"
                disabled={busy}
                onClick={() => void joinAsHost()}
              >
                {busy ? "Opening studio…" : "Open studio"}
              </button>

              <p className="rs-lobby-foot">
                You are joining as a host.{" "}
                <button type="button" className="rs-link" disabled={busy} onClick={showInvitePanel}>
                  Join with invite
                </button>
              </p>
            </>
          ) : (
            <>
              <p className="rs-lobby-eyebrow">You’re joining with an invite</p>
              <h1 className="rs-lobby-title">Check your camera and mic</h1>

              <div className="rs-name-row">
                <input
                  className="rs-name-input"
                  value={name}
                  onChange={(e) => { nameEdited.current = true; setName(e.target.value); }}
                  aria-label="Your name"
                  disabled={busy}
                  placeholder="Your name"
                />
                <span className="rs-role-pill">Guest</span>
              </div>

              <div className="rs-name-row rs-invite-row">
                <input
                  className="rs-name-input"
                  aria-label="Studio invite"
                  disabled={busy}
                  value={invite}
                  onChange={(e) => setInvite(e.target.value)}
                  placeholder="Paste invite (opcast_…)"
                  autoFocus
                  spellCheck={false}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && invite.trim() && !busy) {
                      void joinWithInvite();
                    }
                  }}
                />
              </div>

              <div className="rs-headphone-toggle">
                <button
                  type="button"
                  aria-pressed={!headphones}
                  className={!headphones ? "is-active" : ""}
                  disabled={busy}
                  onClick={() => setHeadphones(false)}
                >
                  <IconVolume size={16} stroke={1.75} />
                  Speakers
                </button>
                <button
                  type="button"
                  aria-pressed={headphones}
                  className={headphones ? "is-active" : ""}
                  disabled={busy}
                  onClick={() => setHeadphones(true)}
                >
                  <IconHeadphones size={16} stroke={1.75} />
                  Headphones
                </button>
              </div>

              {micTestBlock}

              {joinError && <p className="rs-join-error">{joinError}</p>}

              <button
                type="button"
                className="rs-join-btn"
                disabled={busy || !invite.trim()}
                onClick={() => void joinWithInvite()}
              >
                {busy ? "Connecting (up to 45s)…" : "Join Studio"}
              </button>

              <p className="rs-lobby-foot">
                Works across networks — host and guest must both be online.{" "}
                <button type="button" className="rs-link" disabled={busy} onClick={showHostPanel}>
                  Back to host studio
                </button>
              </p>
            </>
          )}
        </section>

        <section className="rs-lobby-right">
          <div className="rs-preview-card">
            {(media.error || deviceList.error || deviceError || (!deviceList.loading && !audioId && !videoId)) && (
              <div role="alert" className="rs-device-warning">
                {media.error || deviceList.error || deviceError || "Connect a microphone or camera and check device permissions."}
                <button type="button" className="rs-link" onClick={() => {
                  setDeviceError("");
                  void deviceList.refresh();
                  void media.start({ audio: audioId, video: videoId });
                }}>Retry</button>
              </div>
            )}
            <div
              className={`rs-preview-frame${qualityOpen ? " is-quality-open" : ""}`}
            >
              <div className="rs-preview-media">
                {videoMode && camOn ? (
                  <LiveCameraPreview
                    className="rs-preview-video"
                    setVideoEl={media.setVideoEl}
                  />
                ) : (
                  <div className="rs-preview-fallback">
                    {(name || "Y").slice(0, 1).toUpperCase()}
                  </div>
                )}
              </div>
              <div className="rs-quality" ref={qualityRef}>
                <button
                  type="button"
                  className={`rs-preview-badge${canEditQuality ? " is-editable" : ""}`}
                  disabled={!canEditQuality}
                  aria-expanded={qualityOpen}
                  aria-haspopup="dialog"
                  title={
                    canEditQuality
                      ? "Change resolution and frame rate"
                      : "Recording quality (set by host)"
                  }
                  onClick={() => {
                    if (canEditQuality) setQualityOpen((v) => !v);
                  }}
                >
                  {resolution} / {fps}fps
                  {canEditQuality && (
                    <IconChevronDown size={12} stroke={2.25} />
                  )}
                </button>
                {qualityOpen && canEditQuality && (
                  <div className="rs-quality-menu" role="dialog" aria-label="Recording quality">
                    <Select
                      label="Resolution"
                      value={resolution}
                      onChange={(value) => void applyQuality({ resolution: value })}
                      options={RESOLUTION_OPTIONS.map((o) => ({
                        value: o.value,
                        label: o.label,
                        description: o.description,
                      }))}
                    />
                    <Select
                      label="Frame rate"
                      value={String(fps)}
                      onChange={(value) =>
                        void applyQuality({ frameRate: Number(value) })
                      }
                      options={FRAME_RATE_OPTIONS.map((o) => ({
                        value: o.value,
                        label: o.label,
                        description: o.description,
                      }))}
                    />
                  </div>
                )}
              </div>
              <div className="rs-preview-controls">
                <button
                  type="button"
                  className={`rs-circle-btn ${!camOn ? "is-off" : ""}`}
                  disabled={busy}
                  aria-pressed={camOn}
                  aria-label={camOn ? "Turn camera off" : "Turn camera on"}
                  onClick={() => setCamOn((v) => !v)}
                  title="Camera"
                >
                  {camOn ? (
                    <IconCamera size={18} stroke={1.75} />
                  ) : (
                    <IconCameraOff size={18} stroke={1.75} />
                  )}
                </button>
                <button
                  type="button"
                  className={`rs-circle-btn ${!micOn ? "is-off" : ""}`}
                  disabled={busy}
                  aria-pressed={micOn}
                  aria-label={micOn ? "Mute microphone" : "Unmute microphone"}
                  onClick={() => setMicOn((v) => !v)}
                  title="Mic"
                >
                  {micOn ? (
                    <IconMicrophone size={18} stroke={1.75} />
                  ) : (
                    <IconMicrophoneOff size={18} stroke={1.75} />
                  )}
                </button>
              </div>
            </div>

            <div className="rs-device-stack">
              <Select
                label="Camera"
                icon={<IconCamera size={18} stroke={1.75} />}
                disabled={busy}
                value={videoId}
                onChange={async (id) => {
                  setVideoId(id);
                  await persistDevices({ camera: id }).catch((e) => setDeviceError(String(e)));
                }}
                options={deviceList.cameras.map((d) => ({
                  value: d.deviceId,
                  label: d.label,
                }))}
                emptyLabel="No camera found"
              />
              <div className="rs-mic-block">
                <Select
                  label="Microphone"
                  icon={<IconMicrophone size={18} stroke={1.75} />}
                  disabled={busy}
                  value={audioId}
                  onChange={async (id) => {
                    setAudioId(id);
                    await persistDevices({ mic: id }).catch((e) => setDeviceError(String(e)));
                  }}
                  options={deviceList.mics.map((d) => ({
                    value: d.deviceId,
                    label: d.label,
                  }))}
                  emptyLabel="No microphone found"
                />
                <div className="rs-inline-meter" aria-label="Microphone level">
                  <span style={{ width: `${Math.round(media.level * 100)}%` }} />
                </div>
              </div>
              <Select
                label="Speakers"
                icon={<IconVolume size={18} stroke={1.75} />}
                disabled={busy}
                value={speakerId}
                onChange={async (id) => {
                  setSpeakerId(id);
                  await persistDevices({ speaker: id }).catch((e) => setDeviceError(String(e)));
                }}
                options={deviceList.speakers.map((d) => ({
                  value: d.deviceId,
                  label: d.label,
                }))}
                emptyLabel="System default"
                placeholder="System default"
              />
            </div>
          </div>
        </section>
      </div>

      <nav className="rs-lobby-nav" aria-label="More">
        <button type="button" disabled={busy} onClick={() => navigate("/recordings")}>
          <IconWaveSine size={16} stroke={1.75} />
          Past recordings
        </button>
      </nav>
    </div>
  );
}

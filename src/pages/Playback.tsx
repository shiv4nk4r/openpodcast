import { convertFileSrc } from "@tauri-apps/api/core";
import { useEffect, useMemo, useRef, useState } from "react";
import { useNavigate, useParams } from "react-router-dom";
import {
  IconArrowLeft,
  IconChevronDown,
  IconFolderOpen,
  IconPlayerPause,
  IconPlayerPlay,
  IconTrash,
  IconVideo,
} from "@tabler/icons-react";
import { api } from "../api";
import { DeleteRecordingDialog } from "../components/DeleteRecordingDialog";
import { intervalsFromEvents, isPresentAt } from "../lib/presence";
import { formatDuration, seekPosition, trackPosition } from "../lib/playback";
import { useApp } from "../state";
import { useTheme } from "../theme";
import type {
  Participant,
  PresenceEvent,
  RenderLayout,
  SessionRecord,
} from "../types";

interface MediaTrack {
  participant_id: string;
  name: string;
  role: string;
  videoUrl: string | null;
  audioUrl: string | null;
}

type Waveform = { peaks: number[]; duration: number };

export default function Playback() {
  const { id } = useParams();
  const navigate = useNavigate();
  const { refreshSessions } = useApp();
  const { theme } = useTheme();
  const [session, setSession] = useState<SessionRecord | null>(null);
  const [tracks, setTracks] = useState<MediaTrack[]>([]);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [playError, setPlayError] = useState("");
  const [playing, setPlaying] = useState(false);
  const [t, setT] = useState(0);
  const [mediaDuration, setMediaDuration] = useState(0);
  const [peaksByTrack, setPeaksByTrack] = useState<
    Record<string, Waveform>
  >({});
  const [editingName, setEditingName] = useState(false);
  const [nameDraft, setNameDraft] = useState("");
  const [renaming, setRenaming] = useState(false);
  const [deleteOpen, setDeleteOpen] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [previewLayout, setPreviewLayout] = useState<RenderLayout>("dynamic");
  const [presenceEvents, setPresenceEvents] = useState<PresenceEvent[]>([]);
  const [audioOffsetsMs, setAudioOffsetsMs] = useState<Record<string, number>>({});
  const [offsetsMs, setOffsetsMs] = useState<Record<string, number>>({});
  const [nleBusy, setNleBusy] = useState(false);
  const [nleMsg, setNleMsg] = useState<string | null>(null);
  const [sessionDetailsOpen, setSessionDetailsOpen] = useState(false);
  const [activeSpeakerId, setActiveSpeakerId] = useState<string | null>(null);
  const nameInputRef = useRef<HTMLInputElement | null>(null);

  const videoRefs = useRef<Map<string, HTMLVideoElement>>(new Map());
  const audioRefs = useRef<Map<string, HTMLAudioElement>>(new Map());
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const duration = session?.duration_secs || mediaDuration || 1;
  const cursor = useRef(0);
  const failed = useRef(new WeakSet<HTMLMediaElement>());
  const [canvasSize, setCanvasSize] = useState(0);

  const participants: Participant[] = useMemo(() => {
    if (session?.participants?.length) return session.participants;
    return tracks.map((tr) => ({
      id: tr.participant_id,
      name: tr.name,
      role: tr.role || "Guest",
      resolution: session?.resolution ?? "1080p",
    }));
  }, [session, tracks]);

  useEffect(() => {
    if (!id) return;
    let disposed = false;
    setLoading(true);
    setLoadError(null);
    setPlayError("");
    setPlaying(false);
    cursor.current = 0;
    setT(0);
    setSession(null);
    setTracks([]);
    setMediaDuration(0);
    setNleMsg(null);
    (async () => {
      try {
        const [record, tl, media] = await Promise.all([
          api.getSession(id), api.getSessionTimeline(id).catch(() => null), api.getSessionMedia(id),
        ]);
        if (disposed) return;
        if (!record) throw new Error("This recording is no longer available.");
        const s = record.participants?.length ? record : { ...record, participants: tl?.participants ?? [] };
        setSession(s);
        setPresenceEvents(tl?.presence_events ?? []);
        setOffsetsMs(tl?.offsets_ms ?? {});
        setAudioOffsetsMs(tl?.audio_offsets_ms ?? {});
        const nameById = new Map(
          (s?.participants ?? []).map((p) => [p.id, p] as const),
        );
        const mapped: MediaTrack[] = media.map((m) => {
          const meta = nameById.get(m.participant_id);
          return {
            participant_id: m.participant_id,
            name: meta?.name ?? m.participant_id,
            role: meta?.role ?? "Guest",
            videoUrl: m.video_path ? convertFileSrc(m.video_path) : null,
            audioUrl: m.audio_path ? convertFileSrc(m.audio_path) : null,
          };
        });
        for (const p of s?.participants ?? []) {
          if (!mapped.some((m) => m.participant_id === p.id)) {
            mapped.push({
              participant_id: p.id,
              name: p.name,
              role: p.role,
              videoUrl: null,
              audioUrl: null,
            });
          }
        }
        mapped.sort((a, b) => Number(b.role === "Host") - Number(a.role === "Host"));
        setTracks(mapped);
        if (!mapped.some((m) => m.videoUrl || m.audioUrl)) {
          setLoadError("No playable media found for this recording.");
        }
      } catch (e) {
        if (!disposed) setLoadError(String(e));
      } finally {
        if (!disposed) setLoading(false);
      }
    })();
    return () => { disposed = true; };
  }, [id]);

  const presenceIntervals = useMemo(
    () => intervalsFromEvents(presenceEvents, duration * 1000),
    [presenceEvents, duration],
  );

  const hasPresence = presenceEvents.length > 0;

  const visibleTracks = useMemo(() => {
    const playable = tracks.filter((tr) => tr.videoUrl || tr.audioUrl);
    const time = Math.max(0, Math.min(t, duration - 0.001)) * 1000;
    const present = playable.filter((tr) =>
      time >= (offsetsMs[tr.participant_id] ?? 0) &&
      isPresentAt(presenceIntervals, tr.participant_id, time),
    );
    if (present.length === 0) return present;
    if (previewLayout === "dynamic") {
      const speaker =
        (activeSpeakerId &&
          present.find((tr) => tr.participant_id === activeSpeakerId)) ||
        present[0];
      const rest = present.filter(
        (tr) => tr.participant_id !== speaker.participant_id,
      );
      return [speaker, ...rest];
    }
    if (previewLayout === "normal") {
      const host =
        present.find((tr) => /host/i.test(tr.role)) ?? present[0];
      const rest = present.filter(
        (tr) => tr.participant_id !== host.participant_id,
      );
      return [host, ...rest];
    }
    return present;
  }, [
    tracks,
    duration,
    offsetsMs,
    presenceIntervals,
    t,
    previewLayout,
    activeSpeakerId,
  ]);

  // Read small peak arrays from the native worker instead of decoding entire
  // recordings (including multi-gigabyte videos) on the webview heap.
  useEffect(() => {
    let cancelled = false;
    setPeaksByTrack({});
    if (!id) return;
    const sessionId = id;
    void (async () => {
      for (const tr of tracks) {
        if (cancelled) break;
        if (!tr.audioUrl) continue;
        const wave = await api.waveform(sessionId, tr.participant_id).catch(() => null);
        if (wave && !cancelled) {
          setPeaksByTrack((prev) => ({ ...prev, [tr.participant_id]: wave }));
        }
      }
    })();
    return () => { cancelled = true; };
  }, [tracks, id]);

  function setVideoRef(pid: string, el: HTMLVideoElement | null) {
    if (el) videoRefs.current.set(pid, el);
    else videoRefs.current.delete(pid);
  }

  function setAudioRef(pid: string, el: HTMLAudioElement | null) {
    if (el) audioRefs.current.set(pid, el);
    else audioRefs.current.delete(pid);
  }

  function pauseAll() {
    videoRefs.current.forEach((v) => v.pause());
    audioRefs.current.forEach((a) => a.pause());
  }

  function seek(time: number) {
    cursor.current = seekPosition(time, duration);
    setT(cursor.current);
    setPlaying(false);
  }

  function togglePlayback() {
    if (!playing && cursor.current >= duration) {
      cursor.current = 0;
      setT(0);
    }
    setPlaying((prev) => !prev);
  }

  function onMediaError(el: HTMLMediaElement, pid: string) {
    if (failed.current.has(el)) return;
    failed.current.add(el);
    const video = videoRefs.current.get(pid);
    if (el === audioRefs.current.get(pid) && video) {
      video.muted = false;
      setPlayError("A WAV track could not play. Using camera audio where available.");
    } else {
      setPlayError("A track could not play. Check the original files in the recording folder.");
    }
  }

  useEffect(() => {
    let raf = 0;
    const from = cursor.current;
    const start = performance.now();
    let disposed = false;
    const sync = (el: HTMLMediaElement, pid: string, video: boolean, time: number) => {
      if (failed.current.has(el) || el.readyState < 1) return;
      const offset = (video ? offsetsMs : audioOffsetsMs)[pid] ?? 0;
      const pos = trackPosition(time, offset, el.duration);
      const shouldPlay = playing && time < duration && pos.active &&
        isPresentAt(presenceIntervals, pid, time * 1000);
      if (!shouldPlay && !el.paused) el.pause();
      const tolerance = playing && !el.paused ? 0.18 : 0.01;
      if ((!playing || shouldPlay || !pos.active) && !el.seeking &&
          Math.abs(el.currentTime - pos.local) > tolerance) {
        el.currentTime = pos.local;
      }
      if (shouldPlay && el.paused && !el.ended) {
        void el.play().catch((e) => {
          if (!disposed && e.name !== "AbortError") onMediaError(el, pid);
        });
      }
    };
    const tick = () => {
      const time = playing ? Math.min(duration, from + (performance.now() - start) / 1000) : from;
      cursor.current = time;
      videoRefs.current.forEach((v, pid) => sync(v, pid, true, time));
      audioRefs.current.forEach((a, pid) => sync(a, pid, false, time));
      if (playing) setT(time);
      if (previewLayout === "dynamic") {
        let speaker: string | null = null;
        let best = 0.02;
        for (const [pid, wave] of Object.entries(peaksByTrack)) {
          if (!isPresentAt(presenceIntervals, pid, time * 1000)) continue;
          const local = time - (audioOffsetsMs[pid] ?? 0) / 1000;
          const level = wave.peaks[Math.floor(local / wave.duration * wave.peaks.length)] ?? 0;
          if (level > best) {
            best = level;
            speaker = pid;
          }
        }
        if (speaker) setActiveSpeakerId(speaker);
      }
      if (!playing) return;
      if (time >= duration) {
        setPlaying(false);
        pauseAll();
      } else {
        raf = requestAnimationFrame(tick);
      }
    };
    tick();
    return () => {
      disposed = true;
      cancelAnimationFrame(raf);
    };
  }, [playing, playing ? null : t, duration, previewLayout, presenceIntervals,
    offsetsMs, audioOffsetsMs, peaksByTrack, tracks, mediaDuration]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const observer = new ResizeObserver(() => setCanvasSize((n) => n + 1));
    observer.observe(canvas);
    return () => observer.disconnect();
  }, []);

  // Draw real waveforms
  useEffect(() => {
    const c = canvasRef.current;
    if (!c) return;
    const ctx = c.getContext("2d");
    if (!ctx) return;
    const styles = getComputedStyle(document.documentElement);
    const bg = styles.getPropertyValue("--surface-2").trim() || "#f7f8fb";
    const label = styles.getPropertyValue("--ink-soft").trim() || "#3d4658";
    const muted = styles.getPropertyValue("--ink-muted").trim() || "#5b6578";
    const waveA = styles.getPropertyValue("--green").trim() || "#16a34a";
    const waveB = styles.getPropertyValue("--violet").trim() || "#6366f1";
    const dpr = window.devicePixelRatio || 1;
    const cssW = c.clientWidth || 1200;
    const cssH = c.clientHeight || 96;
    c.width = Math.floor(cssW * dpr);
    c.height = Math.floor(cssH * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.fillStyle = bg;
    ctx.fillRect(0, 0, cssW, cssH);

    const ids = Object.keys(peaksByTrack);
    const lanes = Math.max(ids.length, 1);
    const laneH = cssH / lanes;

    ids.forEach((pid, idx) => {
      const { peaks, duration: length } = peaksByTrack[pid];
      const offset = (audioOffsetsMs[pid] ?? 0) / 1000;
      const yMid = laneH * idx + laneH / 2;
      ctx.fillStyle = idx % 2 === 0 ? waveA : waveB;
      const n = peaks.length;
      for (let i = 0; i < n; i++) {
        const x = ((offset + (i / n) * length) / duration) * cssW;
        const amp = Math.max(1, peaks[i] * (laneH * 0.42));
        ctx.fillRect(x, yMid - amp, Math.max(1, (cssW * length) / duration / n - 0.5), amp * 2);
      }
      const tr = tracks.find((track) => track.participant_id === pid);
      if (tr) {
        ctx.fillStyle = label;
        ctx.font = "600 11px Manrope, ui-sans-serif, system-ui";
        ctx.fillText(tr.name, 8, laneH * idx + 14);
      }
    });

    if (ids.length === 0) {
      ctx.fillStyle = muted;
      ctx.font = "13px Manrope, ui-sans-serif, system-ui";
      ctx.fillText("Waveform loads when audio is available…", 16, cssH / 2);
    }
  }, [peaksByTrack, tracks, audioOffsetsMs, duration, theme, canvasSize]);

  function onMediaMeta(el: HTMLMediaElement, offsetMs = 0) {
    if (Number.isFinite(el.duration) && el.duration > 0) {
      setMediaDuration((d) => Math.max(d, el.duration + offsetMs / 1000));
    }
  }

  async function openFolder() {
    if (!id) return;
    try {
      await api.revealSessionFolder(id);
    } catch (e) {
      alert(String(e));
    }
  }

  function beginRename() {
    if (!session || renaming) return;
    setNameDraft(session.name);
    setEditingName(true);
  }

  useEffect(() => {
    if (!editingName) return;
    const el = nameInputRef.current;
    if (!el) return;
    el.focus();
    el.select();
  }, [editingName]);

  async function commitRename() {
    if (!id || !session || renaming) return;
    const next = nameDraft.trim();
    setEditingName(false);
    if (!next || next === session.name) {
      setNameDraft(session.name);
      return;
    }
    setRenaming(true);
    try {
      const updated = await api.renameSession(id, next);
      setSession(updated);
      await refreshSessions();
    } catch (e) {
      alert(String(e));
      setNameDraft(session.name);
    } finally {
      setRenaming(false);
    }
  }

  function cancelRename() {
    setEditingName(false);
    setNameDraft(session?.name ?? "");
  }

  async function confirmDelete() {
    if (!id || deleting) return;
    setDeleting(true);
    try {
      pauseAll();
      setPlaying(false);
      await api.deleteSession(id);
      await refreshSessions();
      navigate("/recordings", { replace: true });
    } catch (e) {
      alert(String(e));
      setDeleting(false);
      setDeleteOpen(false);
    }
  }

  async function exportForPremiere() {
    if (!id || nleBusy) return;
    setNleBusy(true);
    setNleMsg(null);
    try {
      const path = await api.exportNleTimeline(id, {
        resolution: session?.resolution || "1080p",
        fps: session?.frame_rate || 30,
      });
      setNleMsg(`Export ready. ${path}`);
    } catch (e) {
      setNleMsg(String(e).replace(/^Error:\s*/i, ""));
    } finally {
      setNleBusy(false);
    }
  }

  const playable = tracks.filter((tr) => tr.videoUrl || tr.audioUrl);
  const stageCount = Math.min(Math.max(visibleTracks.length, 1), 6);

  return (
    <>
    <div className="editor playback">
      <div className="editor-top">
        <button
          type="button"
          className="bar-btn"
          onClick={() => navigate("/recordings")}
        >
          <IconArrowLeft size={16} stroke={1.75} />
          Back
        </button>
        {editingName ? (
          <input
            ref={nameInputRef}
            className="playback-title-input"
            value={nameDraft}
            aria-label="Recording name"
            disabled={renaming}
            onChange={(e) => setNameDraft(e.target.value)}
            onBlur={() => void commitRename()}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                e.currentTarget.blur();
              } else if (e.key === "Escape") {
                e.preventDefault();
                cancelRename();
              }
            }}
          />
        ) : (
          <button
            type="button"
            className="playback-title-btn"
            title="Click to rename"
            onClick={beginRename}
          >
            {session?.name ?? "Recording"}
          </button>
        )}
        <span className="playback-meta-chip">
          {formatDuration(duration)} · {session?.resolution ?? "—"} ·{" "}
          {session ? new Date(session.created_at).toLocaleString() : ""}
        </span>
        <div className="spacer" />
        <button type="button" className="bar-btn" onClick={() => void openFolder()}>
          <IconFolderOpen size={16} stroke={1.75} />
          Folder
        </button>
        <button
          type="button"
          className="bar-btn bar-btn-danger"
          disabled={nleBusy || !session}
          onClick={() => { setPlaying(false); setDeleteOpen(true); }}
        >
          <IconTrash size={16} stroke={1.75} />
          Delete
        </button>
      </div>

      <div className="editor-left playback-left">
        {participants.map((p) => (
          <div key={p.id} className="avatar" title={`${p.name} · ${p.role}`}>
            {p.name.slice(0, 2).toUpperCase()}
          </div>
        ))}
      </div>

      <div className="playback-stage">
        <div
          className="playback-layout-pills"
          role="tablist"
          aria-label="Preview layout"
        >
          {(
            [
              { id: "dynamic", label: "Dynamic" },
              { id: "equal", label: "Equal" },
              { id: "normal", label: "Normal" },
            ] as const
          ).map((opt) => (
            <button
              key={opt.id}
              type="button"
              role="tab"
              aria-selected={previewLayout === opt.id}
              className={`playback-layout-pill${
                previewLayout === opt.id ? " is-active" : ""
              }`}
              onClick={() => setPreviewLayout(opt.id)}
            >
              {opt.label}
            </button>
          ))}
        </div>
        <div
          className={`editor-canvas playback-canvas is-layout-${previewLayout} is-count-${stageCount}${
            visibleTracks.length > 1 || previewLayout !== "equal"
              ? " is-grid"
              : ""
          }`}
        >
          {loadError && (
            <div className="tile empty" style={{ maxWidth: "70%" }}>
              {loadError}
            </div>
          )}
          {loading && <div role="status" className="tile empty">Loading tracks…</div>}
          {!loading && !loadError && playable.length === 0 && (
            <div className="tile empty" style={{ maxWidth: "70%" }}>
              No playable tracks
            </div>
          )}
          {!loadError && playable.length > 0 && visibleTracks.length === 0 && (
            <div className="tile empty" style={{ maxWidth: "70%" }}>
              Nobody on stage at this moment
            </div>
          )}
          {playable.map((tr) => {
            const stageIdx = visibleTracks.findIndex(
              (v) => v.participant_id === tr.participant_id,
            );
            const onStage = stageIdx >= 0;
            return (
              <div
                className={`tile${onStage && stageIdx === 0 && previewLayout !== "equal" ? " is-speaker" : ""}${onStage ? "" : " is-offstage"}`}
                key={tr.participant_id}
                style={onStage ? { order: stageIdx } : undefined}
              >
                {tr.videoUrl ? (
                  <video
                    ref={(el) => setVideoRef(tr.participant_id, el)}
                    src={tr.videoUrl}
                    playsInline
                    preload="auto"
                    muted={!!tr.audioUrl}
                    onError={(e) => onMediaError(e.currentTarget, tr.participant_id)}
                    onLoadedMetadata={(e) => onMediaMeta(e.currentTarget, offsetsMs[tr.participant_id])}
                  />
                ) : (
                  <div className="empty">{tr.name}</div>
                )}
                {tr.audioUrl && (
                  <audio
                    ref={(el) => setAudioRef(tr.participant_id, el)}
                    src={tr.audioUrl}
                    preload="auto"
                    onError={(e) => onMediaError(e.currentTarget, tr.participant_id)}
                    onLoadedMetadata={(e) => onMediaMeta(e.currentTarget, audioOffsetsMs[tr.participant_id])}
                  />
                )}
                <div className="name-tag">
                  {tr.name}
                  {tr.role ? ` · ${tr.role}` : ""}
                </div>
              </div>
            );
          })}
        </div>
      </div>

      <aside className="playback-side">
        {playError && <p role="alert" className="playback-render-msg">{playError}</p>}
        <h3>Export</h3>
        <p className="playback-hint">
          Export synced tracks for Premiere Pro, DaVinci Resolve or Final Cut Pro.
        </p>
        <button
          type="button"
          className="btn btn-primary playback-render-btn"
          disabled={!playable.length || nleBusy}
          onClick={() => void exportForPremiere()}
        >
          <IconVideo size={16} stroke={1.75} />
          {nleBusy ? "Exporting…" : "Export timeline"}
        </button>
        <p className="playback-hint" style={{ marginTop: 8 }}>
          Import .xml in Premiere, .otio in Resolve or .fcpxml in Final Cut.
        </p>
        {nleMsg && <p role="status" className="playback-render-msg">{nleMsg}</p>}
        {hasPresence && (
          <p className="playback-hint" style={{ marginTop: 10 }}>
            {presenceEvents.length} presence event
            {presenceEvents.length === 1 ? "" : "s"} on this take.
          </p>
        )}

        <button
          type="button"
          className={`playback-side-toggle${sessionDetailsOpen ? " is-open" : ""}`}
          aria-expanded={sessionDetailsOpen}
          onClick={() => setSessionDetailsOpen((v) => !v)}
        >
          <span>Session details</span>
          <IconChevronDown size={16} stroke={2} />
        </button>
        {sessionDetailsOpen && (
          <dl className="playback-dl">
            <div>
              <dt>Title</dt>
              <dd>{session?.name ?? "—"}</dd>
            </div>
            <div>
              <dt>Duration</dt>
              <dd>{formatDuration(duration)}</dd>
            </div>
            <div>
              <dt>Quality</dt>
              <dd>
                {session?.resolution ?? "—"} · {session?.frame_rate ?? 30}fps
              </dd>
            </div>
            <div>
              <dt>Mode</dt>
              <dd>
                {session?.mode === "audio_only"
                  ? "Audio only"
                  : "Audio + video"}
              </dd>
            </div>
            <div>
              <dt>Recorded</dt>
              <dd>
                {session
                  ? new Date(session.created_at).toLocaleString()
                  : "—"}
              </dd>
            </div>
          </dl>
        )}

        <h3>Who was here</h3>
        <p className="playback-hint">
          People in this studio session (host, guests, lobby).
        </p>
        <ul className="playback-people">
          {participants.length === 0 && (
            <li className="playback-people-empty">No participant metadata saved.</li>
          )}
          {participants.map((p) => (
            <li key={p.id}>
              <span className="playback-avatar">{p.name.slice(0, 1).toUpperCase()}</span>
              <div>
                <strong>{p.name}</strong>
                <small>
                  {p.role}
                  {p.resolution ? ` · ${p.resolution}` : ""}
                </small>
              </div>
            </li>
          ))}
        </ul>
      </aside>

      <div className="timeline playback-timeline">
        <div className="transport">
          <button
            type="button"
            className="btn btn-secondary"
            onClick={togglePlayback}
            disabled={!playable.length}
          >
            {playing ? (
              <IconPlayerPause size={16} stroke={1.75} />
            ) : (
              <IconPlayerPlay size={16} stroke={1.75} />
            )}
            {playing ? "Pause" : "Play"}
          </button>
          <span style={{ color: "var(--text-muted)", fontSize: "0.85rem" }}>
            {formatDuration(t)} / {formatDuration(duration)}
          </span>
        </div>
        <div
          className="wave-track"
          role="slider"
          tabIndex={playable.length ? 0 : -1}
          aria-label="Seek recording"
          aria-valuemin={0}
          aria-valuemax={duration}
          aria-valuenow={Math.min(t, duration)}
          aria-valuetext={formatDuration(t)}
          onKeyDown={(e) => {
            if (e.key === "ArrowRight") seek(t + 5);
            else if (e.key === "ArrowLeft") seek(t - 5);
            else if (e.key === "Home") seek(0);
            else if (e.key === "End") seek(duration);
            else if (e.key === " ") togglePlayback();
            else return;
            e.preventDefault();
          }}
          onClick={(e) => {
            if (!playable.length) return;
            const rect = e.currentTarget.getBoundingClientRect();
            seek(((e.clientX - rect.left) / Math.max(1, rect.width)) * duration);
          }}
        >
          <canvas className="wave-canvas" ref={canvasRef} />
          <div className="playhead" style={{ left: `${(t / duration) * 100}%` }} />
        </div>
      </div>
    </div>
    <DeleteRecordingDialog
      open={deleteOpen}
      recordingName={session?.name ?? "this recording"}
      busy={deleting}
      onClose={() => {
        if (!deleting) setDeleteOpen(false);
      }}
      onConfirm={confirmDelete}
    />
    </>
  );
}

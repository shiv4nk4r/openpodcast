import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { api } from "./api";
import type { AppSettings, SessionRecord, StudioRuntime } from "./types";

interface AppCtx {
  settings: AppSettings;
  sessions: SessionRecord[];
  sessionsError: string | null;
  sessionsLoading: boolean;
  studio: StudioRuntime | null;
  refreshSettings: () => Promise<void>;
  refreshSessions: () => Promise<void>;
  persistSettings: (patch: Partial<AppSettings>) => Promise<AppSettings>;
  setStudio: (s: StudioRuntime | null) => void;
}

const Ctx = createContext<AppCtx | null>(null);

const defaultSettings: AppSettings = {
  display_name: "Host",
  recording_folder: null,
  drive_connected: false,
  ai_base_url: null,
  ai_has_key: false,
  echo_cancellation: true,
  preferred_camera_id: null,
  preferred_mic_id: null,
  favorite_camera_ids: [],
  favorite_mic_ids: [],
  preferred_speaker_id: null,
  theme: "light",
  eq_profiles: [],
  active_eq_profile_id: "broadcast",
};

export function AppProvider({ children }: { children: ReactNode }) {
  const [settings, setSettings] = useState<AppSettings>(defaultSettings);
  const [sessions, setSessions] = useState<SessionRecord[]>([]);
  const [studio, setStudio] = useState<StudioRuntime | null>(null);
  const settingsRef = useRef(settings);
  const settingsQueue = useRef(Promise.resolve());
  const sessionsRequest = useRef(0);
  const [sessionsError, setSessionsError] = useState<string | null>(null);
  const [sessionsLoading, setSessionsLoading] = useState(true);

  // Queue reads and saves together so rapid preference changes merge into
  // the last successful save, even before React has committed a render.
  const refreshSettings = useCallback(() => {
    settingsQueue.current = settingsQueue.current.then(async () => {
      const next = await api.getSettings();
      settingsRef.current = next;
      setSettings(next);
    }).catch(() => undefined);
    return settingsQueue.current;
  }, []);

  const persistSettings = useCallback((patch: Partial<AppSettings>) => {
    const task = settingsQueue.current.then(async () => {
      const saved = await api.saveSettings({ ...settingsRef.current, ...patch });
      settingsRef.current = saved;
      setSettings(saved);
      return saved;
    });
    settingsQueue.current = task.then(() => undefined, () => undefined);
    return task;
  }, []);

  const refreshSessions = useCallback(async () => {
    const request = ++sessionsRequest.current;
    setSessionsLoading(true);
    try {
      const list = await api.listSessions();
      if (request === sessionsRequest.current) {
        setSessions(list);
        setSessionsError(null);
      }
    } catch (e) {
      if (request === sessionsRequest.current) setSessionsError(String(e));
    } finally {
      if (request === sessionsRequest.current) setSessionsLoading(false);
    }
  }, []);

  useEffect(() => {
    refreshSettings();
    refreshSessions();
  }, [refreshSettings, refreshSessions]);

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void (async () => {
      try {
        const { listen } = await import("@tauri-apps/api/event");
        unlisten = await listen<{ ok: boolean }>("drive-oauth-done", async (ev) => {
          if (!disposed && ev.payload?.ok) {
            await refreshSettings();
          }
        });
        if (disposed) unlisten?.();
      } catch {
        /* browser preview */
      }
    })();
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [refreshSettings]);

  const value = useMemo(
    () => ({
      settings,
      sessions,
      sessionsError,
      sessionsLoading,
      studio,
      refreshSettings,
      refreshSessions,
      persistSettings,
      setStudio,
    }),
    [
      settings,
      sessions,
      sessionsError,
      sessionsLoading,
      studio,
      refreshSettings,
      refreshSessions,
      persistSettings,
    ],
  );

  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}

export function useApp() {
  const ctx = useContext(Ctx);
  if (!ctx) throw new Error("useApp outside provider");
  return ctx;
}

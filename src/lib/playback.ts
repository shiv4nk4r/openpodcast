export function formatDuration(seconds: number): string {
  const elapsed = Number.isFinite(seconds) ? Math.max(0, Math.floor(seconds)) : 0;
  const pad = (n: number) => String(n).padStart(2, "0");
  const hours = Math.floor(elapsed / 3600);
  const minutes = Math.floor(elapsed / 60) % 60;
  return `${hours ? hours + ":" + pad(minutes) : minutes}:${pad(elapsed % 60)}`;
}

export function trackPosition(timeline: number, offsetMs: number, duration: number) {
  const time = timeline - Math.max(0, offsetMs) / 1000;
  const end = Number.isFinite(duration) && duration > 0 ? duration : Infinity;
  return {
    local: Math.min(end, Math.max(0, time)),
    active: time >= 0 && time < end,
  };
}

export function seekPosition(seconds: number, duration: number) {
  return Math.max(0, Math.min(seconds, duration));
}

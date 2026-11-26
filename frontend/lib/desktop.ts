// Pont vers Tauri (no-op dans un navigateur classique).
const isTauri = () => typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

export async function bringToFront(): Promise<void> {
  if (!isTauri()) return;
  const { invoke } = await import("@tauri-apps/api/core");
  await invoke("bring_to_front");
}

export async function onSystemResumed(cb: () => void): Promise<() => void> {
  if (!isTauri()) return () => {};
  const { listen } = await import("@tauri-apps/api/event");
  return listen("system-resumed", cb);
}

export function speak(text: string, audioUrl: string | null, apiBase: string): void {
  if (audioUrl) {
    const a = new Audio(`${apiBase}${audioUrl}`);
    a.play().catch(() => speakSystem(text));
    return;
  }
  speakSystem(text);
}

function speakSystem(text: string): void {
  const u = new SpeechSynthesisUtterance(text);
  u.lang = "fr-FR";
  speechSynthesis.cancel();
  speechSynthesis.speak(u);
}

/** HUD : zones qui captent les clics (le reste de l'écran les laisse passer vers les apps). */
export async function setHudRegions(regions: { x: number; y: number; w: number; h: number }[]): Promise<void> {
  if (!isTauri()) return;
  const { invoke } = await import("@tauri-apps/api/core");
  await invoke("set_hud_regions", { regions }).catch(() => {});
}

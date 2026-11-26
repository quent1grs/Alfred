"use client";

// HUD : fenêtre transparente plein écran au-dessus de tout (fenêtre Tauri « hud »).
// Les clics traversent l'écran, sauf sur les éléments du HUD (zones envoyées à Tauri).
import { useEffect, useRef, useState } from "react";
import { API, getToken } from "../../lib/api";
import { setHudRegions } from "../../lib/desktop";

type Field = { key: string; label: string; value: string | boolean; type: string };
type Card = { id: string; kind: string; title?: string; lines?: string[]; meta?: string; text?: string;
              action_id?: string; fields?: Field[]; action?: string };
type Shown = Card & { leaving?: boolean };
type Subtitle = { who: string; text: string; at: number };
type Status = { state: string; detail?: string };
type Msg = { type: string; op?: string; card?: Card; cards?: Card[]; id?: string; who?: string; text?: string;
             state?: string; detail?: string; status?: Status; result?: { status?: string; error?: string } };

const SUBTITLE_MS = 9000;
const LEAVE_MS = 260;

export default function Hud() {
  const [cards, setCards] = useState<Shown[]>([]);
  const [subtitle, setSubtitle] = useState<Subtitle | null>(null);
  const [status, setStatus] = useState<Status>({ state: "idle" });
  const [editing, setEditing] = useState<Record<string, Record<string, string | boolean>>>({});
  const [saving, setSaving] = useState<Record<string, string>>({});
  const ws = useRef<WebSocket | null>(null);
  const root = useRef<HTMLDivElement | null>(null);

  // retrait animé : la carte reste le temps de son animation de sortie
  const leave = (id: string) => {
    setCards((cs) => cs.map((c) => (c.id === id ? { ...c, leaving: true } : c)));
    setTimeout(() => setCards((cs) => cs.filter((c) => c.id !== id)), LEAVE_MS);
    setEditing((e) => { const { [id]: _, ...rest } = e; return rest; });
  };
  const leaveAll = () => {
    setCards((cs) => cs.map((c) => ({ ...c, leaving: true })));
    setTimeout(() => setCards([]), LEAVE_MS);
    setEditing({}); setSubtitle(null); setStatus({ state: "idle" });
  };

  useEffect(() => {
    const t = new URLSearchParams(window.location.hash.slice(1)).get("t");
    if (t) {                         // jeton transmis par Tauri au lancement : rangé, puis effacé de l'adresse
      localStorage.setItem("akastan_token", t);
      history.replaceState(null, "", window.location.pathname);
    }
    let stopped = false;
    let retry = 1000;
    const open = () => {
      const s = new WebSocket(`${API.replace(/^http/, "ws")}/ws?token=${encodeURIComponent(getToken())}`);
      ws.current = s;
      s.onopen = () => { retry = 1000; s.send(JSON.stringify({ type: "hud_hello" })); };
      s.onmessage = (e) => {
        const m: Msg & { home?: boolean } = JSON.parse(e.data);
        if (m.type === "presence") {                 // la case « À la maison » suit Akastan
          if ("__TAURI_INTERNALS__" in window)
            import("@tauri-apps/api/core").then(({ invoke }) => invoke("set_presence_check", { home: !!m.home }).catch(() => {}));
          return;
        }
        if (m.type !== "hud") return;
        switch (m.op) {
          case "snapshot":
            setCards(m.cards ?? []);
            if (m.status) setStatus(m.status);
            break;
          case "card":
          case "confirm":
            if (m.card) setCards((cs) => {
              const i = cs.findIndex((c) => c.id === m.card!.id);
              if (i < 0) return [...cs, m.card!];
              const next = cs.slice(); next[i] = m.card!; return next;   // mise à jour en place, sans clignoter
            });
            break;
          case "remove":
            if (m.id) leave(m.id);
            break;
          case "edit_result":
            if (m.id) {
              const ok = m.result?.status !== "failed";
              setSaving((s) => ({ ...s, [m.id!]: ok ? "Enregistré" : (m.result?.error ?? "Échec") }));
              if (ok) setEditing((e) => { const { [m.id!]: _, ...rest } = e; return rest; });
              setTimeout(() => setSaving((s) => { const { [m.id!]: _, ...rest } = s; return rest; }), 2200);
            }
            break;
          case "subtitle":                 // pas de sous-titres : choix de Monsieur (inutiles à l'écran)
            break;
          case "status":
            setStatus({ state: m.state ?? "idle", detail: m.detail });
            break;
          case "clear":
            leaveAll();
            break;
        }
      };
      s.onclose = () => { if (!stopped) setTimeout(open, (retry = Math.min(retry * 2, 30000))); };
    };
    open();
    let unlistenClear = () => {};
    if ("__TAURI_INTERNALS__" in window) {          // « Effacer le HUD » depuis la barre de menu
      import("@tauri-apps/api/event").then(({ listen }) =>
        Promise.all([
          listen("hud-clear", () => { leaveAll(); ws.current?.send(JSON.stringify({ type: "hud_dismiss_all" })); }),
          listen("hud-listen", () => ws.current?.send(JSON.stringify({ type: "hud_listen" }))),  // ⌥ Espace
          listen<boolean>("presence-toggle", (e) => ws.current?.send(JSON.stringify({ type: "presence_set", home: e.payload }))),
        ]).then((us) => (unlistenClear = () => us.forEach((u) => u()))));
    }
    return () => { stopped = true; ws.current?.close(); unlistenClear(); };
  }, []);

  useEffect(() => {
    if (!subtitle) return;
    const t = setTimeout(() => setSubtitle((s) => (s && s.at === subtitle.at ? null : s)), SUBTITLE_MS);
    return () => clearTimeout(t);
  }, [subtitle]);

  // zones cliquables envoyées à Tauri : survolées, elles captent les clics ; ailleurs, ils traversent
  useEffect(() => {
    const send = () => {
      const els = root.current?.querySelectorAll("[data-hit]") ?? [];
      setHudRegions(Array.from(els).map((el) => {
        const r = el.getBoundingClientRect();
        return { x: r.left, y: r.top, w: r.width, h: r.height };
      }));
    };
    send();
    window.addEventListener("resize", send);
    const t = setInterval(send, 500);
    return () => { window.removeEventListener("resize", send); clearInterval(t); };
  });

  const say = (msg: object) => ws.current?.send(JSON.stringify(msg));
  const dismiss = (id: string) => { leave(id); say({ type: "hud_dismiss", id }); };
  const ask = (c: Card) => say({ type: "hud_ask", id: c.id, title: c.title });
  const listen = () => say({ type: "hud_listen" });
  const startEdit = (c: Card) =>
    setEditing((e) => ({ ...e, [c.id]: Object.fromEntries((c.fields ?? []).map((f) => [f.key, f.value])) }));
  const setValue = (id: string, key: string, v: string | boolean) =>
    setEditing((e) => ({ ...e, [id]: { ...e[id], [key]: v } }));
  const save = (id: string) => { setSaving((s) => ({ ...s, [id]: "Enregistrement…" })); say({ type: "hud_edit", id, values: editing[id] }); };
  const cancelEdit = (id: string) => setEditing((e) => { const { [id]: _, ...rest } = e; return rest; });

  const confirm = cards.find((c) => c.kind === "confirm");
  const panels = cards.filter((c) => c.kind !== "confirm");
  const decide = (approve: boolean) => {
    if (!confirm?.action_id) return;
    say({ type: "hud_confirm", action_id: confirm.action_id, approve });
    leave(confirm.id);
  };

  const active = status.state !== "idle";
  return (
    <div className={`hud ${active ? "on" : ""}`} ref={root}>
      {active ? (
        <>
      <span className="hud-corner tl" aria-hidden="true" /><span className="hud-corner tr" aria-hidden="true" />
      <span className="hud-corner bl" aria-hidden="true" /><span className="hud-corner br" aria-hidden="true" />

      {status.state !== "idle" && (
        <button type="button" className={`hud-status glass ${status.state}`} data-hit onClick={listen} aria-label="Parler à Alfred">
          <span className="hud-dot" />
          <span className="hud-name">Alfred</span>
          <span className="hud-wave" aria-hidden="true">{[5, 11, 16, 8, 13, 6].map((h, i) => <span key={i} style={{ height: h }} />)}</span>
          <span className="hud-detail">{status.detail || (status.state === "listening" ? "à l'écoute" : "parle")}</span>
        </button>
      )}

      <div className="hud-panels">
        {panels.map((c) => {
          const ed = editing[c.id];
          return (
            <section key={c.id} className={`hud-panel glass ${c.leaving ? "leaving" : ""}`} data-hit>
              <div className="hud-panel-head">
                <h2>{c.title}</h2>
                {c.meta && <span className="hud-meta">{c.meta}</span>}
                {c.fields && !ed && (
                  <button type="button" className="hud-icon" onClick={() => startEdit(c)} aria-label={`Modifier ${c.title}`}>
                    <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="M12 20h9"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z"/></svg>
                  </button>
                )}
                <button type="button" className="hud-icon" onClick={() => dismiss(c.id)} aria-label={`Fermer ${c.title}`}>
                  <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18"/></svg>
                </button>
              </div>

              {!ed && (
                <button type="button" className="hud-panel-body" onClick={() => ask(c)} aria-label={`Demander des détails : ${c.title}`}>
                  {(c.lines ?? []).map((l, i) => <p key={i} style={{ animationDelay: `${60 + i * 45}ms` }}>{l}</p>)}
                  {!c.lines?.length && (c.fields ?? []).map((f) => (
                    <p key={f.key}><span className="hud-label">{f.label}</span>{typeof f.value === "boolean" ? (f.value ? "oui" : "non") : String(f.value || "—")}</p>
                  ))}
                </button>
              )}

              {ed && (
                <form className="hud-form" onSubmit={(e) => { e.preventDefault(); save(c.id); }}>
                  {(c.fields ?? []).map((f) => {
                    const id = `${c.id}-${f.key}`;
                    const v = ed[f.key];
                    if (f.type === "checkbox") return (
                      <label key={f.key} htmlFor={id} className="hud-check">
                        <input id={id} type="checkbox" checked={!!v} onChange={(e) => setValue(c.id, f.key, e.target.checked)} />{f.label}
                      </label>
                    );
                    return (
                      <div key={f.key} className="hud-field">
                        <label htmlFor={id}>{f.label}</label>
                        {f.type === "textarea"
                          ? <textarea id={id} rows={3} value={String(v ?? "")} onChange={(e) => setValue(c.id, f.key, e.target.value)} />
                          : <input id={id} type={f.type} value={String(v ?? "")} onChange={(e) => setValue(c.id, f.key, e.target.value)} />}
                      </div>
                    );
                  })}
                  <div className="hud-actions">
                    <button type="submit" className="primary">Enregistrer</button>
                    <button type="button" onClick={() => cancelEdit(c.id)}>Annuler</button>
                  </div>
                </form>
              )}
              {saving[c.id] && <p className="hud-saved" role="status">{saving[c.id]}</p>}
            </section>
          );
        })}
      </div>

      {confirm && (
        <section className={`hud-confirm glass ${confirm.leaving ? "leaving" : ""}`} aria-live="assertive" data-hit>
          <h2>Confirmation demandée</h2>
          <p>{confirm.text}</p>
          <div className="hud-actions">
            <button type="button" className="primary" onClick={() => decide(true)}>Confirmer</button>
            <button type="button" onClick={() => decide(false)}>Annuler</button>
            <span>ou dites « je confirme »</span>
          </div>
        </section>
      )}
        </>
      ) : null}
    </div>
  );
}

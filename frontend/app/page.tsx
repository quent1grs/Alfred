"use client";

// Fenêtre des réglages d'Alfred (ouverte depuis la barre de menu). Au quotidien, seul le HUD s'affiche.
import { useCallback, useEffect, useState } from "react";
import { api } from "@/lib/api";

type Values = Record<string, string | boolean | null>;
type Settings = {
  values: Values;
  status: { passphrase_set: boolean; elevenlabs: boolean; voice_id_set: boolean; lines: string[]; home: boolean;
            wake_listening: boolean; local_active: boolean };
  connectors: { name: string; enabled: boolean; poll_minutes: number; at?: string; ok?: boolean; error?: string }[];
  mcp: { name: string; command: string; args: string[]; autonomous_tools: string[]; sensitivity: string; env_keys: string[] }[];
};
type Section = "alfred" | "connecteurs" | "journal";

const BRAINS = [["claude", "Abonnement Claude"], ["eden", "Eden AI"], ["smartagt", "SmartAGT"], ["local", "Local"]];
const CONNECTOR_NAMES: Record<string, string> = { gmail: "Gmail", calendar: "Agenda", bank: "Banque", github: "GitHub" };

function ago(iso?: string): string {
  if (!iso) return "jamais";
  const m = Math.round((Date.now() - new Date(iso).getTime()) / 60000);
  return m < 1 ? "à l'instant" : m < 60 ? `il y a ${m} min` : `il y a ${Math.round(m / 60)} h`;
}

export default function SettingsApp() {
  const [section, setSection] = useState<Section>("alfred");
  const [data, setData] = useState<Settings | null>(null);
  const [notice, setNotice] = useState<string>("");
  const [logs, setLogs] = useState<string[]>([]);

  const load = useCallback(() => api<Settings>("/api/settings").then(setData).catch(() => setNotice("Akastan injoignable")), []);
  useEffect(() => { load(); }, [load]);
  useEffect(() => {
    if (section !== "journal") return;
    const get = () => api<{ lines: string[] }>("/api/logs?lines=300").then((r) => setLogs(r.lines)).catch(() => {});
    get();
    const t = setInterval(get, 4000);
    return () => clearInterval(t);
  }, [section]);

  const save = async (key: string, value: string | boolean) => {
    try {
      const r = await api<{ restart_needed: boolean }>("/api/settings", { json: { key, value } });
      setNotice(r.restart_needed ? "Enregistré — pris en compte au prochain démarrage d'Akastan." : "Enregistré.");
      load();
    } catch { setNotice("Valeur refusée."); }
  };
  const run = async (path: string, label: string) => {
    try { await api(path, { method: "POST" }); setNotice(label); } catch { setNotice("Action impossible pour l'instant."); }
  };

  return (
    <div className="st-window">
      <nav className="st-nav" aria-label="Réglages">
        <button type="button" aria-current={section === "alfred" ? "page" : undefined} onClick={() => setSection("alfred")}>Alfred</button>
        <button type="button" aria-current={section === "connecteurs" ? "page" : undefined} onClick={() => setSection("connecteurs")}>Connecteurs</button>
        <button type="button" aria-current={section === "journal" ? "page" : undefined} onClick={() => setSection("journal")}>Journal</button>
      </nav>
      <main className="st-main">
        {notice && <p className="st-notice" role="status">{notice}</p>}
        {!data && <p className="st-muted">Chargement…</p>}
        {data && section === "alfred" && <AlfredPane d={data} save={save} run={run} />}
        {data && section === "connecteurs" && <ConnectorsPane d={data} reload={load} notify={setNotice} />}
        {section === "journal" && (
          <>
            <header className="st-head"><div><h1>Journal</h1><p className="st-muted">Activité récente d'Akastan (sans contenu des conversations).</p></div></header>
            <pre className="st-log">{logs.join("\n") || "Aucune ligne."}</pre>
          </>
        )}
      </main>
    </div>
  );
}

function Row({ label, children, htmlFor }: { label: string; children: React.ReactNode; htmlFor?: string }) {
  return <div className="st-row">{htmlFor ? <label htmlFor={htmlFor}>{label}</label> : <span>{label}</span>}<div>{children}</div></div>;
}

function AlfredPane({ d, save, run }: { d: Settings; save: (k: string, v: string | boolean) => void; run: (p: string, l: string) => void }) {
  const v = d.values;
  return (
    <>
      <header className="st-head">
        <div><h1>Alfred</h1><p className="st-muted">Voix, cerveau et rendez-vous de votre majordome.</p></div>
        <div className="st-buttons">
          <button type="button" onClick={() => run("/api/voice/test-call", "Appel de test lancé.")}>Appel test</button>
          <button type="button" className="primary" onClick={() => run("/api/voice/debrief", "Débrief lancé.")}>Débrief maintenant</button>
        </div>
      </header>

      <h2>Conversation</h2>
      <div className="st-group">
        <Row label="Cerveau">
          <div className="st-seg" role="radiogroup" aria-label="Cerveau d'Alfred">
            {BRAINS.map(([k, label]) => (
              <button key={k} type="button" role="radio" aria-checked={v.voice_brain === k} onClick={() => save("voice_brain", k)}>{label}</button>
            ))}
          </div>
        </Row>
        <Row label="Voix">{d.status.voice_id_set ? "ElevenLabs" : "Kokoro (locale)"}</Row>
        <Row label="Transcription en continu après la phrase secrète" htmlFor="stt">
          <input id="stt" type="checkbox" checked={v.voice_stt_after_unlock === "elevenlabs"}
                 onChange={(e) => save("voice_stt_after_unlock", e.target.checked ? "elevenlabs" : "local")} />
        </Row>
      </div>

      <h2>À la maison</h2>
      <div className="st-group">
        <Row label="Présence">{d.status.home ? "À la maison" : "Absent"} <span className="st-muted">· barre de menu</span></Row>
        <Row label="Le solliciter en disant « Alfred »" htmlFor="wake">
          <input id="wake" type="checkbox" checked={!!v.voice_wake_word} onChange={(e) => save("voice_wake_word", e.target.checked)} />
        </Row>
        <Row label="Casque (permet de lui couper la parole)" htmlFor="bargein">
          <input id="bargein" type="checkbox" checked={!!v.voice_local_barge_in} onChange={(e) => save("voice_local_barge_in", e.target.checked)} />
        </Row>
        <Row label="Raccourci">⌥ Espace</Row>
      </div>

      <h2>Débrief et météo</h2>
      <div className="st-group">
        <Row label="Appeler chaque soir à" htmlFor="debrief">
          <input id="debrief" type="time" defaultValue={String(v.voice_debrief_time ?? "")}
                 onBlur={(e) => save("voice_debrief_time", e.target.value)} />
        </Row>
        <Row label="Ville" htmlFor="city">
          <input id="city" type="text" defaultValue={String(v.home_city ?? "")} onBlur={(e) => save("home_city", e.target.value)} />
        </Row>
      </div>

      <h2>Sécurité et appel</h2>
      <div className="st-group">
        <Row label="Phrase secrète">{d.status.passphrase_set ? "Définie" : "Non définie (backend/.env)"}</Row>
        <Row label="Lignes d'appel">{d.status.lines.length ? d.status.lines.map((l) => (l === "linphone" ? "Linphone" : "OVH")).join(", puis ") : "Aucune"}</Row>
      </div>
    </>
  );
}

function ConnectorsPane({ d, reload, notify }: { d: Settings; reload: () => void; notify: (s: string) => void }) {
  const [form, setForm] = useState({ name: "", command: "", key: "", value: "", tools: "", sensitive: true });
  const add = async (e: React.FormEvent) => {
    e.preventDefault();
    const [command, ...args] = form.command.trim().split(/\s+/);
    try {
      await api("/api/mcp", { json: { name: form.name.trim(), command, args, env: form.key ? { [form.key.trim()]: form.value } : {},
        autonomous_tools: form.tools.split(",").map((t) => t.trim()).filter(Boolean), sensitive: form.sensitive } });
      setForm({ name: "", command: "", key: "", value: "", tools: "", sensitive: true });
      notify("Connecteur ajouté — actif au prochain démarrage d'Akastan.");
      reload();
    } catch { notify("Connecteur refusé : vérifiez le nom et la variable."); }
  };
  const remove = async (name: string) => { await api(`/api/mcp/${encodeURIComponent(name)}`, { method: "DELETE" }); reload(); };
  return (
    <>
      <header className="st-head"><div><h1>Connecteurs</h1><p className="st-muted">Ce qu'Alfred surveille et consulte. Les actions sensibles demandent votre accord.</p></div></header>
      <h2>Connectés</h2>
      <div className="st-group">
        {d.connectors.map((c) => (
          <div key={c.name} className="st-row">
            <span>{CONNECTOR_NAMES[c.name] ?? c.name}<small className="st-muted"> · toutes les {c.poll_minutes} min</small></span>
            <div className="st-muted">{!c.enabled ? "non configuré" : c.ok === false ? `erreur : ${c.error ?? ""}` : `à jour ${ago(c.at)}`}</div>
          </div>
        ))}
        {d.mcp.map((m) => (
          <div key={m.name} className="st-row">
            <span>{m.name}<small className="st-muted"> · MCP</small></span>
            <div><button type="button" onClick={() => remove(m.name)}>Retirer</button></div>
          </div>
        ))}
      </div>

      <h2>Ajouter un connecteur MCP</h2>
      <form className="st-group st-form" onSubmit={add}>
        <Row label="Nom" htmlFor="m-name"><input id="m-name" required value={form.name} placeholder="notion" onChange={(e) => setForm({ ...form, name: e.target.value })} /></Row>
        <Row label="Commande" htmlFor="m-cmd"><input id="m-cmd" required value={form.command} placeholder="npx -y @notionhq/notion-mcp-server" onChange={(e) => setForm({ ...form, command: e.target.value })} /></Row>
        <Row label="Variable de la clé" htmlFor="m-key"><input id="m-key" value={form.key} placeholder="NOTION_TOKEN" onChange={(e) => setForm({ ...form, key: e.target.value.toUpperCase() })} /></Row>
        <Row label="Clé (rangée dans .env, jamais réaffichée)" htmlFor="m-val"><input id="m-val" type="password" autoComplete="off" value={form.value} onChange={(e) => setForm({ ...form, value: e.target.value })} /></Row>
        <Row label="Outils sans validation" htmlFor="m-tools"><input id="m-tools" value={form.tools} placeholder="search" onChange={(e) => setForm({ ...form, tools: e.target.value })} /></Row>
        <Row label="Données sensibles" htmlFor="m-sens"><input id="m-sens" type="checkbox" checked={form.sensitive} onChange={(e) => setForm({ ...form, sensitive: e.target.checked })} /></Row>
        <div className="st-row"><span /><div><button type="submit" className="primary">Ajouter</button></div></div>
      </form>
    </>
  );
}

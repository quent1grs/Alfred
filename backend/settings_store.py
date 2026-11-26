"""Réglages modifiables depuis l'app (barre de menu > Réglages) : écrits dans backend/.env, jamais réaffichés.

Seule une liste blanche de réglages non secrets est modifiable et lisible. Les clés des connecteurs MCP
sont rangées dans .env (AKASTAN_MCP_<SERVEUR>_<CLÉ>) et mcp_servers.json n'en garde qu'une référence
${AKASTAN_MCP_…}, résolue au lancement du serveur.
"""
from __future__ import annotations

import json
import os
import re
from pathlib import Path
from typing import Any

from dotenv import dotenv_values

ENV_PATH = Path(".env")

# réglage -> (type, valeurs permises ou None, redémarrage nécessaire)
EDITABLE: dict[str, tuple[type, set[str] | None, bool]] = {
    "voice_brain": (str, {"claude", "eden", "smartagt", "local"}, False),
    "voice_claude_model": (str, None, False),
    "edenai_model": (str, None, False),
    "voice_debrief_time": (str, None, True),
    "voice_stt_after_unlock": (str, {"elevenlabs", "local"}, False),
    "voice_wake_word": (bool, None, False),
    "voice_local_barge_in": (bool, None, False),
    "home_city": (str, None, False),
    "calendar_source": (str, {"auto", "mac", "ics", "google"}, True),
}
_NAME = re.compile(r"^[a-z][a-z0-9_-]{0,31}$")
_KEY = re.compile(r"^[A-Z][A-Z0-9_]{0,63}$")


def _env_line(key: str, value: str) -> str:
    return f"{key}={value}"


def write_env(key: str, value: str, path: Path | None = None) -> None:
    """Remplace (ou ajoute) une ligne KEY=… de .env, en gardant le reste du fichier et ses commentaires."""
    path = path or ENV_PATH                       # lu à l'appel (et non figé à l'import)
    if "\n" in value or "\r" in value:
        raise ValueError("valeur sur une seule ligne")
    lines = path.read_text().splitlines() if path.exists() else []
    pat = re.compile(rf"^\s*{re.escape(key)}\s*=")
    for i, line in enumerate(lines):
        if pat.match(line):
            lines[i] = _env_line(key, value)
            break
    else:
        lines.append(_env_line(key, value))
    path.write_text("\n".join(lines) + "\n")
    os.chmod(path, 0o600)


def coerce(key: str, value: Any) -> Any:
    if key not in EDITABLE:
        raise KeyError(key)
    typ, allowed, _ = EDITABLE[key]
    if typ is bool:
        v = value if isinstance(value, bool) else str(value).lower() in ("1", "true", "oui", "on")
    else:
        v = str(value or "").strip()
        if allowed and v not in allowed:
            raise ValueError(f"{key} : valeur inconnue")
        if key == "voice_debrief_time" and v and not re.fullmatch(r"([01]?\d|2[0-3]):[0-5]\d", v):
            raise ValueError("heure attendue au format HH:MM")
    return v


def save_setting(settings: Any, key: str, value: Any) -> bool:
    """Écrit le réglage dans .env et l'applique tout de suite ; True si un redémarrage est nécessaire."""
    v = coerce(key, value)
    write_env(f"AKASTAN_{key.upper()}", ("true" if v else "false") if isinstance(v, bool) else v)
    setattr(settings, key, v if v != "" else None)
    return EDITABLE[key][2]


def editable_values(settings: Any) -> dict[str, Any]:
    return {k: getattr(settings, k, None) for k in EDITABLE}


# ------------------------------------------------------------------ connecteurs MCP
def mcp_servers(path: Path) -> dict[str, dict]:
    return json.loads(path.read_text()).get("servers", {}) if path.exists() else {}


def mcp_public(path: Path) -> list[dict[str, Any]]:
    """Les serveurs MCP, sans aucune valeur secrète (seuls les noms des variables)."""
    return [{"name": n, "command": c.get("command"), "args": c.get("args", []),
             "autonomous_tools": c.get("autonomous_tools", []), "sensitivity": c.get("sensitivity", "SENSITIVE"),
             "env_keys": sorted((c.get("env") or {}).keys())} for n, c in mcp_servers(path).items()]


def add_mcp(path: Path, name: str, command: str, args: list[str], env: dict[str, str],
            autonomous_tools: list[str], sensitive: bool, env_path: Path | None = None) -> None:
    if not _NAME.match(name):
        raise ValueError("nom : minuscules, chiffres, - ou _")
    refs = {}
    for k, v in env.items():
        if not _KEY.match(k):
            raise ValueError(f"variable invalide : {k}")
        var = f"AKASTAN_MCP_{name.upper().replace('-', '_')}_{k}"
        write_env(var, str(v), env_path)            # la valeur reste dans .env
        refs[k] = "${" + var + "}"                   # mcp_servers.json ne garde que la référence
    data = json.loads(path.read_text()) if path.exists() else {"servers": {}}
    data.setdefault("servers", {})[name] = {"command": command, "args": list(args), "env": refs,
                                           "sensitivity": "SENSITIVE" if sensitive else "PUBLIC",
                                           "autonomous_tools": list(autonomous_tools)}
    path.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n")


def remove_mcp(path: Path, name: str) -> None:
    data = json.loads(path.read_text()) if path.exists() else {"servers": {}}
    data.get("servers", {}).pop(name, None)
    path.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n")


def resolve_env(env: dict[str, str] | None, env_path: Path | None = None) -> dict[str, str] | None:
    """${VAR} -> valeur lue dans l'environnement ou backend/.env (pour lancer un serveur MCP)."""
    if not env:
        return env
    env_path = env_path or ENV_PATH
    file_vals = dotenv_values(env_path) if env_path.exists() else {}
    out = {}
    for k, v in env.items():
        m = re.fullmatch(r"\$\{([A-Z0-9_]+)\}", str(v))
        out[k] = (os.environ.get(m.group(1)) or file_vals.get(m.group(1)) or "") if m else str(v)
    return out


def tail_log(path: Path, lines: int = 200) -> list[str]:
    """Dernières lignes du journal, sans jeton ni transcription."""
    if not path.exists():
        return []
    rows = path.read_text(errors="replace").splitlines()[-max(1, min(lines, 1000)):]
    return [re.sub(r"(token=|Bearer )\S+", r"\1…", r) for r in rows if "Transcription" not in r]

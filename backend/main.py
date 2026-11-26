"""API FastAPI + WebSocket de l'app desktop + webhooks (GitHub, WhatsApp)."""
from __future__ import annotations

import asyncio
import hmac
import json
import logging
from contextlib import asynccontextmanager
from pathlib import Path
from typing import Any, Literal

from fastapi import Depends, FastAPI, Header, HTTPException, Query, Request, WebSocket, WebSocketDisconnect
from fastapi.middleware.cors import CORSMiddleware
from fastapi.responses import FileResponse, PlainTextResponse, Response
from pydantic import BaseModel
from sqlalchemy import select, update

from config import get_settings
from connectors.github import verify_signature
from container import App
from db import FeedItem, Task
from domain import Alert, Level
from outputs.hub import action_dict, feed_dict
from outputs.tts import AUDIO_DIR
from router.llm_router import PrivacyBlocked, Tier
from scheduler import build_scheduler

logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(name)s: %(message)s")
settings = get_settings()
app_state = App(settings)


@asynccontextmanager
async def lifespan(_: FastAPI):
    await app_state.start()
    await app_state.update_wake()
    sched = await build_scheduler(app_state)
    sched.start()
    try:
        yield
    finally:
        sched.shutdown(wait=False)
        app_state.wake.stop()
        await app_state.local_voice.stop()
        await app_state.stop()


api = FastAPI(title="Akastan", lifespan=lifespan)
api.add_middleware(CORSMiddleware, allow_origins=["http://localhost:3310", "http://127.0.0.1:3310", "tauri://localhost",
                                                  "http://tauri.localhost"],
                   allow_methods=["*"], allow_headers=["*"])


def _check_token(token: str | None) -> bool:
    return bool(token) and hmac.compare_digest(token, settings.api_token)


async def auth(authorization: str | None = Header(None)) -> None:
    if not _check_token((authorization or "").removeprefix("Bearer ").strip()):
        raise HTTPException(401, "token invalide")


# ------------------------------------------------------------------ dashboard
@api.get("/api/health")
async def health() -> dict:
    return {"ok": True, "connectors": {n: c.enabled for n, c in app_state.connectors.items()},
            "channels": {"discord": app_state.discord.enabled, "whatsapp": app_state.whatsapp.enabled,
                         "voice_call": app_state.voice.enabled}}


@api.get("/api/dashboard", dependencies=[Depends(auth)])
async def dashboard() -> dict[str, Any]:
    async with app_state.db.session() as s:
        feed = (await s.scalars(select(FeedItem).where(FeedItem.dismissed.is_(False))
                                .order_by(FeedItem.level.desc(), FeedItem.created_at.desc()).limit(50))).all()
        tasks = (await s.scalars(select(Task).where(Task.done.is_(False)).order_by(Task.created_at))).all()
    snapshots = {}
    for name, c in app_state.connectors.items():
        try:
            snapshots[name] = await c.snapshot()
        except Exception as exc:
            snapshots[name] = {"error": str(exc)[:200]}
    return {"feed": [feed_dict(f) for f in feed],
            "pending": [action_dict(a) for a in await app_state.actions.list("pending")],
            "tasks": [{"id": t.id, "title": t.title, "due": t.due} for t in tasks],
            "snapshots": snapshots,
            "connectors": {n: {"enabled": c.enabled, "poll_minutes": c.poll_minutes,
                               **app_state.poll_status.get(n, {})} for n, c in app_state.connectors.items()}}


@api.post("/api/feed/{item_id}/dismiss", dependencies=[Depends(auth)])
async def dismiss(item_id: str) -> dict:
    async with app_state.db.session() as s:
        await s.execute(update(FeedItem).where(FeedItem.id == item_id).values(dismissed=True))
        await s.commit()
    return {"ok": True}


class AckIn(BaseModel):
    topic: str


@api.post("/api/alerts/ack", dependencies=[Depends(auth)])
async def ack(body: AckIn) -> dict:
    return {"ok": await app_state.memory.ack(body.topic)}


class TaskIn(BaseModel):
    title: str
    due: str | None = None


@api.post("/api/tasks", dependencies=[Depends(auth)])
async def add_task(body: TaskIn) -> dict:
    return await app_state.actions.request("tasks.add", body.model_dump(exclude_none=True), origin="ui")


@api.post("/api/tasks/{task_id}/done", dependencies=[Depends(auth)])
async def task_done(task_id: str) -> dict:
    async with app_state.db.session() as s:
        await s.execute(update(Task).where(Task.id == task_id).values(done=True))
        await s.commit()
    return {"ok": True}


@api.post("/api/voice/test-call", dependencies=[Depends(auth)])
async def voice_test_call() -> dict:
    """Appel de démonstration (Linphone puis OVH) avec une alerte fictive, aucune donnée réelle."""
    if not app_state.voice.enabled:
        raise HTTPException(409, "aucune ligne configurée (AKASTAN_SIP_TO ou AKASTAN_OVH_* + AKASTAN_PHONE_TO)")
    if app_state.voice.busy:
        raise HTTPException(409, "un appel est déjà en cours")
    alert = Alert(topic="voice:test", level=Level.CALL, title="Appel de test Akastan",
                  body="Ceci est un appel de test : aucune vraie alerte. Monsieur peut demander la météo ou l'ajout d'une tâche.",
                  source="assistant", reason="test demandé depuis le dashboard",
                  public_title="Appel de test")
    return {"reached": await app_state.voice.call(alert)}


class SettingIn(BaseModel):
    key: str
    value: Any = None


class McpIn(BaseModel):
    name: str
    command: str
    args: list[str] = []
    env: dict[str, str] = {}
    autonomous_tools: list[str] = []
    sensitive: bool = True


@api.get("/api/settings", dependencies=[Depends(auth)])
async def settings_get() -> dict:
    """Réglages d'Alfred et état des connecteurs, pour l'app (aucune valeur secrète)."""
    import settings_store as st
    from voice.sip_call import lines
    s = app_state.settings
    return {
        "values": st.editable_values(s),
        "status": {"passphrase_set": bool(s.voice_passphrase), "elevenlabs": bool(s.elevenlabs_api_key),
                   "voice_id_set": bool(s.elevenlabs_voice_id), "lines": [l.name for l in lines(s)],
                   "home": await app_state.presence.is_home(), "wake_listening": app_state.wake.listening,
                   "local_active": app_state.local_voice.active},
        "connectors": [{"name": n, "enabled": c.enabled, "poll_minutes": c.poll_minutes,
                        **app_state.poll_status.get(n, {})} for n, c in app_state.connectors.items()],
        "mcp": st.mcp_public(s.mcp_servers_file),
    }


@api.post("/api/settings", dependencies=[Depends(auth)])
async def settings_set(body: SettingIn) -> dict:
    import settings_store as st
    try:
        restart = st.save_setting(app_state.settings, body.key, body.value)
    except (KeyError, ValueError) as exc:
        raise HTTPException(400, str(exc)) from exc
    if body.key == "voice_wake_word":
        await app_state.update_wake()
    return {"ok": True, "restart_needed": restart}


@api.post("/api/mcp", dependencies=[Depends(auth)])
async def mcp_add(body: McpIn) -> dict:
    import settings_store as st
    try:
        st.add_mcp(app_state.settings.mcp_servers_file, body.name, body.command, body.args, body.env,
                   body.autonomous_tools, body.sensitive)
    except ValueError as exc:
        raise HTTPException(400, str(exc)) from exc
    return {"ok": True, "restart_needed": True}


@api.delete("/api/mcp/{name}", dependencies=[Depends(auth)])
async def mcp_remove(name: str) -> dict:
    import settings_store as st
    st.remove_mcp(app_state.settings.mcp_servers_file, name)
    return {"ok": True, "restart_needed": True}


@api.get("/api/logs", dependencies=[Depends(auth)])
async def logs(lines: int = 200) -> dict:
    import settings_store as st
    return {"lines": st.tail_log(Path("data/logs/backend.log"), lines)}


class PresenceIn(BaseModel):
    home: bool
    source: str = "api"


@api.get("/api/presence", dependencies=[Depends(auth)])
async def presence_get() -> dict:
    return {"home": await app_state.presence.is_home()}


@api.post("/api/presence", dependencies=[Depends(auth)])
async def presence_set(body: PresenceIn) -> dict:
    """Maison / absent : interrupteur de la barre de menu, et plus tard Raccourcis iPhone (arrivée / départ)."""
    await app_state.presence.set(body.home, body.source[:20])
    await app_state.ui.send("presence", home=body.home)
    await app_state.update_wake()
    return {"home": body.home}


@api.post("/api/voice/debrief", dependencies=[Depends(auth)])
async def voice_debrief() -> dict:
    """Alfred appelle maintenant pour le débrief de la journée."""
    if not app_state.voice.enabled:
        raise HTTPException(409, "aucune ligne configurée")
    if app_state.voice.busy:
        raise HTTPException(409, "un appel est déjà en cours")
    return {"reached": await app_state.call_debrief()}


class HudIn(BaseModel):
    op: Literal["card", "remove", "subtitle", "status", "clear"]
    title: str | None = None
    lines: list[str] | None = None
    kind: str = "info"
    meta: str = ""
    id: str | None = None
    text: str | None = None
    who: str = "alfred"
    state: str = "idle"
    fields: list[dict[str, Any]] | None = None
    action: str | None = None
    params: dict[str, Any] | None = None


@api.post("/api/hud", dependencies=[Depends(auth)])
async def hud(body: HudIn) -> dict:
    """Pilotage manuel du HUD (tests, raccourcis) : mêmes opérations que celles d'Alfred."""
    h = app_state.hud
    if body.op == "card":
        return {"id": await h.card(body.title or "", body.lines, body.kind, body.meta, body.id,
                                   body.fields, body.action, body.params)}
    if body.op == "remove" and body.id:
        await h.remove(body.id)
    elif body.op == "subtitle":
        await h.subtitle(body.text or "", body.who)
    elif body.op == "status":
        await h.status(body.state, body.text or "")
    elif body.op == "clear":
        await h.clear()
    return {"ok": True, "hud_connected": h.available}


@api.post("/api/poll/{name}", dependencies=[Depends(auth)])
async def poll_now(name: str) -> dict:
    if name not in app_state.connectors:
        raise HTTPException(404)
    return {"alerts": await app_state.poll(name)}


# ------------------------------------------------------------ Human-in-the-loop
@api.get("/api/actions", dependencies=[Depends(auth)])
async def list_actions(status: str | None = "pending") -> list[dict]:
    return [action_dict(a) for a in await app_state.actions.list(status)]


class DecisionIn(BaseModel):
    option: Literal["raw", "anonymize"] | None = None


@api.post("/api/actions/{action_id}/approve", dependencies=[Depends(auth)])
async def approve(action_id: str, body: DecisionIn | None = None) -> dict:
    return await app_state.actions.approve(action_id, via="ui", option=body.option if body else None)


@api.post("/api/actions/{action_id}/reject", dependencies=[Depends(auth)])
async def reject(action_id: str) -> dict:
    return await app_state.actions.reject(action_id, via="ui")


# ------------------------------------------------------------------ assistant
class ChatIn(BaseModel):
    messages: list[dict[str, Any]]
    tier: Tier = Tier.LOCAL
    cloud_mode: Literal["raw", "anonymize"] | None = None


@api.post("/api/chat", dependencies=[Depends(auth)])
async def chat(body: ChatIn) -> dict:
    try:
        return await app_state.assistant.chat(body.messages, tier=body.tier, cloud_mode=body.cloud_mode)
    except PrivacyBlocked as exc:
        # L'UI affiche l'avertissement et renvoie la requête avec cloud_mode="anonymize" ou "raw".
        raise HTTPException(409, {"code": "privacy_blocked", "message": str(exc),
                                  "options": ["anonymize", "raw", "local"]}) from exc


@api.post("/api/briefing/run", dependencies=[Depends(auth)])
async def briefing_run(force: bool = False) -> dict:
    return await app_state.briefing.deliver(force=force)


@api.get("/api/briefing/today", dependencies=[Depends(auth)])
async def briefing_today() -> dict:
    return await app_state.briefing.run()


@api.get("/audio/{name}")
async def audio(name: str) -> FileResponse:
    path = (AUDIO_DIR / Path(name).name).resolve()
    if not path.is_file() or path.parent != AUDIO_DIR.resolve():
        raise HTTPException(404)
    return FileResponse(path, media_type="audio/mpeg")


# ------------------------------------------------------------------ WebSocket
@api.websocket("/ws")
async def ws(websocket: WebSocket, token: str = Query("")):
    if not _check_token(token):
        await websocket.close(code=4401)
        return
    await app_state.ui.connect(websocket)
    try:
        while True:
            msg = json.loads(await websocket.receive_text())
            kind = msg.get("type")
            if kind == "hello":
                # Première ouverture du jour (login / déverrouillage / réveil) -> briefing s'il n'a pas été joué.
                if msg.get("first_activity"):
                    asyncio.create_task(app_state.briefing.deliver())
            elif kind == "approve":
                res = await app_state.actions.approve(msg["id"], via=msg.get("via", "ui"), option=msg.get("option"))
                await websocket.send_text(json.dumps({"type": "action_result", "action": res}, default=str))
            elif kind == "reject":
                await app_state.actions.reject(msg["id"], via=msg.get("via", "ui"))
            elif kind == "ack":
                await app_state.memory.ack(msg["topic"])
            elif kind == "hud_hello":
                await websocket.send_text(json.dumps({"type": "hud", "op": "snapshot",
                                                      **(await app_state.hud.snapshot())}, default=str))
                await websocket.send_text(json.dumps({"type": "presence", "home": await app_state.presence.is_home()}))
            elif kind == "hud_edit":            # Monsieur a modifié une carte et enregistré
                res = await app_state.hud.apply_edit(str(msg.get("id")), dict(msg.get("values") or {}),
                                                     app_state.actions)
                await websocket.send_text(json.dumps({"type": "hud", "op": "edit_result", "id": msg.get("id"),
                                                      "result": res}, default=str))
            elif kind == "presence_set":        # case « À la maison » de la barre de menu
                await app_state.presence.set(bool(msg.get("home")), "barre de menu")
                await app_state.ui.send("presence", home=bool(msg.get("home")))
                await app_state.update_wake()
            elif kind == "hud_dismiss":         # croix d'un panneau
                app_state.hud.cards.pop(str(msg.get("id")), None)
            elif kind == "hud_dismiss_all":     # « Effacer le HUD » dans la barre de menu
                app_state.hud.cards.clear()
            elif kind in ("hud_ask", "hud_listen"):  # « plus de détails » / clic sur la pastille ALFRED
                await app_state.on_hud_request(kind, msg)
            elif kind == "hud_confirm":         # clic sur Confirmer / Annuler dans le HUD
                verb = app_state.actions.approve if msg.get("approve") else app_state.actions.reject
                await verb(msg["action_id"], via="hud")
                await app_state.hud.remove(f"confirm-{msg['action_id']}")
    except (WebSocketDisconnect, json.JSONDecodeError, KeyError):
        pass
    finally:
        app_state.ui.disconnect(websocket)


# ------------------------------------------------------------------- webhooks
@api.post("/webhooks/github")
async def github_webhook(request: Request, x_hub_signature_256: str | None = Header(None),
                         x_github_event: str = Header("")) -> dict:
    body = await request.body()
    if not settings.github_webhook_secret or not verify_signature(settings.github_webhook_secret, body,
                                                                  x_hub_signature_256):
        raise HTTPException(401)
    events = app_state.github.events_from_webhook(x_github_event, json.loads(body))
    alerts = await app_state.pipeline.ingest(events) if events else []
    return {"events": len(events), "alerts": len(alerts)}


@api.get("/webhooks/whatsapp")
async def whatsapp_verify(mode: str = Query("", alias="hub.mode"), token: str = Query("", alias="hub.verify_token"),
                          challenge: str = Query("", alias="hub.challenge")) -> PlainTextResponse:
    if mode == "subscribe" and settings.whatsapp_verify_token and hmac.compare_digest(token,
                                                                                      settings.whatsapp_verify_token):
        return PlainTextResponse(challenge)
    raise HTTPException(403)


@api.post("/webhooks/whatsapp")
async def whatsapp_webhook(request: Request, x_hub_signature_256: str | None = Header(None)) -> dict:
    body = await request.body()
    if not app_state.whatsapp.verify_signature(body, x_hub_signature_256):
        raise HTTPException(401)
    for button_id in app_state.whatsapp.parse_button_replies(json.loads(body)):
        verb, _, arg = button_id.partition(":")
        msg = await app_state.hub.handle_button(verb, arg, via="whatsapp")
        await app_state.whatsapp.send(msg, "", [])
    return {"ok": True}


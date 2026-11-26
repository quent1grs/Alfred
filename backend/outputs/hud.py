"""HUD : couche transparente plein écran de l'app desktop, pilotée en direct par Akastan / Alfred.

Messages envoyés sur le WebSocket de l'app (type "hud") :
  {"op": "card", "card": {"id", "kind", "title", "lines": [...], "meta",    affiche ou remplace une carte
                          "fields": [{"key","label","value","type"}],   champs modifiables par Monsieur
                          "action": "tasks.update", "params": {...}}}    action Akastan appelée à l'enregistrement
  {"op": "remove", "id"}                                                   retire une carte
  {"op": "confirm", "card": {"id", "text", "action_id"}}                   demande une validation (cliquable)
  {"op": "subtitle", "who": "alfred"|"monsieur", "text"}                   sous-titre en bas d'écran
  {"op": "status", "state": "idle"|"listening"|"speaking", "detail"}        pastille d'état en haut
  {"op": "clear"}                                                          efface tout
Un HUD qui (re)démarre envoie {"type": "hud_hello"} et reçoit l'état courant (op "snapshot").

Le HUD n'affiche rien de sensible tout seul : c'est l'appelant (Alfred à la maison, ou le hub quand
Monsieur est présent) qui décide quoi montrer.
"""
from __future__ import annotations

import logging
import uuid
from typing import Any

from outputs.desktop_ui import DesktopUI

log = logging.getLogger("akastan.hud")
KINDS = {"info", "agenda", "meteo", "liste", "alerte", "tache"}
FIELD_TYPES = {"text", "textarea", "datetime-local", "checkbox"}


class Hud:
    def __init__(self, ui: DesktopUI):
        self.ui = ui
        self.cards: dict[str, dict[str, Any]] = {}
        self.status_state: dict[str, Any] = {"state": "idle", "detail": ""}

    @property
    def available(self) -> bool:
        return self.ui.connected

    async def _send(self, op: str, **payload: Any) -> None:
        await self.ui.send("hud", op=op, **payload)

    async def card(self, title: str, lines: list[str] | None = None, kind: str = "info", meta: str = "",
                   card_id: str | None = None, fields: list[dict] | None = None, action: str | None = None,
                   params: dict | None = None) -> str:
        cid = card_id or uuid.uuid4().hex[:8]
        card = {"id": cid, "kind": kind if kind in KINDS else "info", "title": title[:80],
                "lines": [str(x)[:140] for x in (lines or [])][:8], "meta": meta[:40]}
        if fields and action:            # carte modifiable : l'enregistrement passe par ActionService
            card["fields"] = [{"key": str(f["key"]), "label": str(f.get("label", f["key"]))[:40],
                               "value": f.get("value", ""), "type": f.get("type", "text")}
                              for f in fields if f.get("type", "text") in FIELD_TYPES][:6]
            card["action"], card["params"] = action, dict(params or {})
        self.cards[cid] = card
        await self._send("card", card=card)
        return cid

    async def confirm(self, text: str, action_id: str) -> str:
        cid = f"confirm-{action_id}"
        card = {"id": cid, "kind": "confirm", "text": text[:240], "action_id": action_id}
        self.cards[cid] = card
        await self._send("confirm", card=card)
        return cid

    async def remove(self, card_id: str) -> None:
        self.cards.pop(card_id, None)
        await self._send("remove", id=card_id)

    async def subtitle(self, text: str, who: str = "alfred") -> None:
        await self._send("subtitle", who=who, text=text[:400])

    async def status(self, state: str, detail: str = "") -> None:
        self.status_state = {"state": state, "detail": detail}
        await self._send("status", **self.status_state)

    async def clear(self) -> None:
        self.cards.clear()
        self.status_state = {"state": "idle", "detail": ""}
        await self._send("clear")

    async def apply_edit(self, card_id: str, values: dict[str, Any], actions: Any) -> dict[str, Any]:
        """Monsieur a modifié une carte : l'action est demandée à ActionService (validation si sensible)."""
        card = self.cards.get(card_id)
        if not card or not card.get("action"):
            return {"status": "failed", "error": "carte non modifiable"}
        allowed = {f["key"] for f in card.get("fields", [])}
        payload = {**card.get("params", {}), **{k: v for k, v in values.items() if k in allowed}}
        res = await actions.request(card["action"], payload, origin="hud")
        if res.get("status") == "pending" and res.get("id"):
            await self.confirm(res.get("summary") or "Valider cette modification ?", res["id"])
        else:
            for f in card.get("fields", []):            # la carte reflète la valeur enregistrée
                if f["key"] in payload:
                    f["value"] = payload[f["key"]]
            await self._send("card", card=card)
        return res

    async def snapshot(self) -> dict[str, Any]:
        return {"cards": list(self.cards.values()), "status": self.status_state}

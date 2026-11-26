"""Canal WebSocket vers l'app desktop (Tauri). Le message {"type": "wake"} la fait passer au premier plan."""
from __future__ import annotations

import json
import logging
from typing import Any

from fastapi import WebSocket

log = logging.getLogger("akastan.ui")


class DesktopUI:
    def __init__(self) -> None:
        self.clients: set[WebSocket] = set()

    @property
    def connected(self) -> bool:
        return bool(self.clients)

    async def connect(self, ws: WebSocket) -> None:
        await ws.accept()
        self.clients.add(ws)

    def disconnect(self, ws: WebSocket) -> None:
        self.clients.discard(ws)

    async def send(self, type_: str, **payload: Any) -> None:
        msg = json.dumps({"type": type_, **payload}, default=str, ensure_ascii=False)
        for ws in list(self.clients):
            try:
                await ws.send_text(msg)
            except Exception:
                self.disconnect(ws)

    async def wake(self, reason: str) -> None:
        await self.send("wake", reason=reason)

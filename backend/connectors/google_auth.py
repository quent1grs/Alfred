"""Identifiants OAuth Google partagés par Gmail et Calendar (token créé par scripts/google_auth.py)."""
from __future__ import annotations

import asyncio
from pathlib import Path

from google.auth.transport.requests import Request
from google.oauth2.credentials import Credentials

SCOPES = [
    "https://www.googleapis.com/auth/gmail.modify",   # lire, labelliser, brouillons
    "https://www.googleapis.com/auth/gmail.send",
    "https://www.googleapis.com/auth/calendar.events",
]


class GoogleAuth:
    def __init__(self, token_file: Path):
        self.token_file = token_file
        self._creds: Credentials | None = None
        self._lock = asyncio.Lock()

    @property
    def available(self) -> bool:
        return self.token_file.exists()

    async def token(self) -> str:
        async with self._lock:
            if self._creds is None:
                self._creds = Credentials.from_authorized_user_file(str(self.token_file), SCOPES)
            if not self._creds.valid:
                await asyncio.to_thread(self._creds.refresh, Request())
                self.token_file.write_text(self._creds.to_json())
            return self._creds.token

    async def headers(self) -> dict[str, str]:
        return {"Authorization": f"Bearer {await self.token()}"}

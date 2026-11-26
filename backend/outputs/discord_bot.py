"""Bot Discord : DM interactifs avec boutons (acquitter / valider / refuser / anonymiser).

Les boutons utilisent des custom_id stables ("ack:<topic>", "approve:<id>"...) traités dans
on_interaction : ils restent fonctionnels après un redémarrage du backend.
Seul `discord_user_id` est autorisé à cliquer.
"""
from __future__ import annotations

import asyncio
import logging
from collections.abc import Awaitable, Callable

import discord

log = logging.getLogger("akastan.discord")

ButtonHandler = Callable[[str, str], Awaitable[str]]   # (verbe, argument) -> message de confirmation


class DiscordNotifier:
    def __init__(self, token: str | None, user_id: int | None):
        self.token = token
        self.user_id = user_id
        self.on_button: ButtonHandler | None = None
        self._ready = asyncio.Event()
        intents = discord.Intents.none()
        intents.dm_messages = True
        self.client = discord.Client(intents=intents)
        self.client.event(self.on_ready)
        self.client.event(self.on_interaction)
        self._task: asyncio.Task | None = None

    @property
    def enabled(self) -> bool:
        return bool(self.token and self.user_id)

    def start(self) -> None:
        if self.enabled:
            self._task = asyncio.create_task(self.client.start(self.token))

    async def stop(self) -> None:
        if self.enabled and not self.client.is_closed():
            await self.client.close()

    async def on_ready(self) -> None:
        log.info("Discord connecté en tant que %s", self.client.user)
        self._ready.set()

    async def send(self, title: str, body: str, buttons: list[tuple[str, str, str]]) -> None:
        """buttons : [(label, custom_id, style)] avec style in {primary, success, danger, secondary}."""
        await asyncio.wait_for(self._ready.wait(), timeout=30)
        user = self.client.get_user(self.user_id) or await self.client.fetch_user(self.user_id)
        view = discord.ui.View(timeout=None)
        for label, cid, style in buttons[:5]:
            view.add_item(discord.ui.Button(label=label, custom_id=cid[:100],
                                            style=getattr(discord.ButtonStyle, style)))
        embed = discord.Embed(title=title[:256], description=body[:4000])
        await user.send(embed=embed, view=view if buttons else None)

    async def on_interaction(self, interaction: discord.Interaction) -> None:
        if interaction.type != discord.InteractionType.component:
            return
        if interaction.user.id != self.user_id:
            await interaction.response.send_message("Non autorisé.", ephemeral=True)
            return
        cid = (interaction.data or {}).get("custom_id", "")
        verb, _, arg = cid.partition(":")
        await interaction.response.defer()
        msg = await self.on_button(verb, arg) if self.on_button else "Indisponible."
        await interaction.followup.send(msg)

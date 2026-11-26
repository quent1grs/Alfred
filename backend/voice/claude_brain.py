"""« Cerveau » Claude pour l'appel vocal, via l'abonnement Claude de Monsieur (AKASTAN_VOICE_BRAIN=claude).

Passe par le SDK officiel Claude Agent, qui pilote le binaire Claude Code non modifié avec la connexion
déjà faite par Monsieur (`claude` puis /login, flux d'Anthropic) : Akastan ne voit ni ne stocke aucun
identifiant. Usage strictement personnel, pour le seul compte de Monsieur.

Ce que Claude reçoit : la consigne de personnalité, puis — seulement après la phrase secrète, vérifiée en
local et jamais transmise — les détails de l'alerte, ce que dit Monsieur et les résultats des outils.
Isolation : aucun outil intégré de Claude Code (ni fichiers, ni shell), aucun réglage ni CLAUDE.md chargé,
uniquement les outils d'Akastan exposés ici, qui passent tous par ActionService et sa validation.
"""
from __future__ import annotations

import asyncio
import json
import logging
import tempfile
import time

from pipecat.frames.frames import (Frame, InterruptionFrame, LLMContextFrame,
                                   LLMFullResponseEndFrame, LLMFullResponseStartFrame, LLMSetToolsFrame,
                                   LLMTextFrame, TTSSpeakFrame)
from pipecat.processors.frame_processor import FrameDirection, FrameProcessor

from voice.agent import HangupAfterSpeech, Tool, filler_for

log = logging.getLogger("akastan.voice")
SERVER = "akastan"


def _text(content) -> str:
    if isinstance(content, str):
        return content
    return " ".join(p.get("text", "") for p in content or [] if isinstance(p, dict))


class ClaudeBrain(FrameProcessor):
    """Remplace le LLM local dans le pipeline : reçoit le contexte, renvoie le texte de Claude en flux.

    Le client du SDK ne supporte pas d'être utilisé depuis une autre tâche que celle qui l'a ouvert :
    une tâche unique (_worker) ouvre la session, traite les questions d'une file, puis la ferme.
    """

    def __init__(self, model: str, system_prompt: str, tools: list[Tool]):
        super().__init__()
        self.model, self.system_prompt, self.tools = model, system_prompt, tools
        self._seen = 0                       # messages du contexte déjà transmis à Claude
        self._queue: asyncio.Queue[str | None] = asyncio.Queue()
        self._worker_task: asyncio.Task | None = None
        self._client = None
        self._turn = 0                       # incrémenté à chaque interruption : le texte d'un tour périmé est jeté
        self._busy = False
        self._hangup = False
        self._workdir = tempfile.TemporaryDirectory(prefix="akastan-claude-")
        self._ready = asyncio.Event()

    # ------------------------------------------------------------------ session
    def _options(self):
        from claude_agent_sdk import ClaudeAgentOptions, create_sdk_mcp_server, tool

        sdk_tools = []
        for t in self.tools:
            schema = {"type": "object", "properties": t.properties, "required": t.required}

            async def handler(args: dict, t: Tool = t) -> dict:
                log.info("Claude appelle l'outil %s", t.name)
                res = await t.fn(dict(args or {}))
                if t.hangup:
                    self._hangup = True
                return {"content": [{"type": "text", "text": json.dumps(res, default=str, ensure_ascii=False)}]}
            sdk_tools.append(tool(t.name, t.description, schema)(handler))

        return ClaudeAgentOptions(
            model=self.model, system_prompt=self.system_prompt,
            tools=[],                                   # aucun outil intégré (fichiers, shell, web…)
            mcp_servers={SERVER: create_sdk_mcp_server(SERVER, tools=sdk_tools)}, strict_mcp_config=True,
            allowed_tools=[f"mcp__{SERVER}__{t.name}" for t in self.tools], permission_mode="dontAsk",
            setting_sources=[],                         # ni réglages, ni CLAUDE.md, ni plugins de la machine
            include_partial_messages=True, cwd=self._workdir.name,
            thinking={"type": "disabled"}, effort="low")   # la réflexion préalable ajoutait des pics à 5 s

    async def connect(self) -> None:
        """Ouvre la session Claude (≈ 1 à 5 s) : à lancer pendant que le téléphone sonne."""
        self._worker_task = asyncio.create_task(self._worker())
        await asyncio.wait_for(self._ready.wait(), 30)

    async def close(self) -> None:
        if self._worker_task and not self._worker_task.done():
            await self._queue.put(None)
            try:
                await asyncio.wait_for(self._worker_task, 10)
            except (TimeoutError, asyncio.CancelledError, Exception):
                self._worker_task.cancel()
        self._workdir.cleanup()

    async def _worker(self) -> None:
        from claude_agent_sdk import ClaudeSDKClient
        async with ClaudeSDKClient(options=self._options()) as client:
            self._client = client
            self._ready.set()
            log.info("session Claude ouverte (%s)", self.model)
            while (prompt := await self._queue.get()) is not None:
                self._busy = True
                try:
                    await self._answer(client, prompt, self._turn)
                finally:
                    self._busy = False
        self._client = None

    # ------------------------------------------------------------------ pipeline
    async def process_frame(self, frame: Frame, direction: FrameDirection) -> None:
        await super().process_frame(frame, direction)
        if isinstance(frame, LLMSetToolsFrame):
            return                                      # Claude a déjà tous les outils depuis l'ouverture
        if isinstance(frame, LLMContextFrame):
            messages = frame.context.get_messages()
            new = [_text(m.get("content")) for m in messages[self._seen:] if m.get("role") == "user"]
            self._seen = len(messages)
            prompt = "\n".join(x for x in new if x.strip())
            if prompt:
                await self._queue.put(prompt)
            return
        if isinstance(frame, InterruptionFrame):
            self._turn += 1                             # le texte en cours ne sera plus dit
            if self._busy and self._client:
                # en arrière-plan : attendre Claude retarderait l'interruption de la voix et de la ligne
                asyncio.create_task(self._interrupt_claude())
        await self.push_frame(frame, direction)

    async def _interrupt_claude(self) -> None:
        t = time.perf_counter()
        try:
            await self._client.interrupt()
        except Exception:
            log.debug("interruption Claude", exc_info=True)
        log.info("Claude interrompu en %.2f s", time.perf_counter() - t)

    async def _answer(self, client, prompt: str, turn: int) -> None:
        from claude_agent_sdk.types import ResultMessage, StreamEvent

        t0 = time.perf_counter()
        first = None

        async def say(frame: Frame) -> None:
            if turn == self._turn:                      # tour interrompu : on n'émet plus rien
                await self.push_frame(frame)

        await say(LLMFullResponseStartFrame())
        ok = True
        try:
            await client.query(prompt)
            spoken = False                              # texte déjà écrit depuis le dernier outil
            closing = False                             # adieu déjà dit puis « raccrocher » : plus un mot
            said = False                                # du texte a déjà été dit dans cette réponse
            async for msg in client.receive_response():
                ev = msg.event if isinstance(msg, StreamEvent) else {}
                if ev.get("type") == "content_block_delta":
                    text = ev.get("delta", {}).get("text")
                    if text and not closing:
                        said = True
                        if first is None:
                            first = time.perf_counter() - t0
                            log.info("Claude : premier mot en %.2f s", first)
                        spoken = True
                        await say(LLMTextFrame(text))
                elif ev.get("type") == "content_block_start" and ev.get("content_block", {}).get("type") == "tool_use":
                    if ev["content_block"].get("name", "").endswith("raccrocher") and said:
                        closing = True          # sinon il n'a pas encore pris congé : sa phrase d'adieu passe
                    if spoken:       # « Je regarde… » déjà écrit : on le fait dire maintenant, sans attendre la suite
                        await say(LLMFullResponseEndFrame())
                        await say(LLMFullResponseStartFrame())
                    elif not closing and (filler := filler_for(ev["content_block"].get("name", ""))):
                        await say(TTSSpeakFrame(filler))
                    spoken = False
                elif isinstance(msg, ResultMessage):
                    log.info("Claude : réponse terminée en %.2f s%s", time.perf_counter() - t0,
                             " (erreur)" if msg.is_error else "")
        except Exception:
            ok = False
            log.exception("Claude injoignable pendant l'appel")
            await say(LLMTextFrame("Je suis navré, Monsieur, je n'arrive plus à réfléchir. Je vous rappellerai."))
        await say(LLMFullResponseEndFrame())
        if self._hangup or not ok:   # Intents raccroche dès la fin de la dernière phrase
            await self.push_frame(HangupAfterSpeech(), FrameDirection.UPSTREAM)

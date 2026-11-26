"""Orchestration d'un appel : tout démarre à la demande et s'arrête au raccrochage.

  1. préchauffage des modèles locaux (Whisper, LLM) ;
  2. appel Linphone (HD, chiffré) ; s'il n'est pas décroché, appel du portable par la ligne OVH ;
  3. la conversation tourne ; à la fin (ou après voice_max_minutes) : raccrochage, ligne SIP fermée,
     modèles libérés.

L'appel ne compte comme « joint » que si la phrase secrète a été donnée : une messagerie vocale qui
décroche n'empêche donc pas la notification « appel manqué ».
"""
from __future__ import annotations

import asyncio
import logging
from typing import Any, Callable

from config import Settings
from domain import Alert
from voice.sip_call import Line, lines, open_transport

log = logging.getLogger("akastan.voice")


class VoiceCaller:
    def __init__(self, settings: Settings, deps_factory: Callable[[Alert], Any]):
        self.s = settings
        self.deps_factory = deps_factory      # Alert -> CallDeps (actions, registre, ack/snooze, météo)
        self._lock = asyncio.Lock()

    @property
    def enabled(self) -> bool:
        return bool(lines(self.s))

    @property
    def busy(self) -> bool:
        return self._lock.locked()

    async def call(self, alert: Alert, answer_timeout: float | None = None) -> bool:
        """Lance l'appel ; renvoie True dès que Monsieur s'est identifié, False si personne n'a été joint.

        La conversation continue ensuite en tâche de fond.
        """
        if self.busy:
            log.warning("appel déjà en cours : %s non appelé", alert.topic)
            return False
        reached: asyncio.Future[bool] = asyncio.get_running_loop().create_future()
        asyncio.create_task(self._run(alert, reached))
        timeout = answer_timeout or (self.s.voice_ring_seconds + 60) * max(1, len(lines(self.s)))
        try:
            return await asyncio.wait_for(asyncio.shield(reached), timeout)
        except TimeoutError:
            return False

    async def _run(self, alert: Alert, reached: asyncio.Future[bool]) -> None:
        from voice.services import warm_local
        async with self._lock:
            try:
                await warm_local(self.s)
                for line in lines(self.s):
                    answered = await self._call_line(line, alert, reached)
                    if answered or reached.done():
                        break                     # quelqu'un a décroché : on ne rappelle pas sur une autre ligne
                    log.info("ligne %s : pas de réponse", line.name)
            except Exception:
                log.exception("appel vocal impossible")
            finally:
                _resolve(reached, False)

    async def _call_line(self, line: Line, alert: Alert, reached: asyncio.Future[bool]) -> bool:
        from voice.agent import VoiceServices, run_call
        from voice.services import make_cloud_stt, make_llm, make_stt, make_tts

        deps = self.deps_factory(alert)
        answered = False

        async def on_answered() -> None:
            nonlocal answered
            answered = True
            log.info("ligne %s : décroché", line.name)

        async def watch_unlock() -> None:
            await deps.unlocked.wait()
            _resolve(reached, True)

        watcher = asyncio.create_task(watch_unlock())
        brain = None
        if self.s.voice_brain == "claude":
            from voice.agent import call_tools, claude_system_prompt
            from voice.claude_brain import ClaudeBrain
            brain = ClaudeBrain(self.s.voice_claude_model, claude_system_prompt(deps),
                                call_tools(deps, with_akastan=True))
            connecting = asyncio.create_task(brain.connect())    # pendant la sonnerie (tâche dédiée)
        transport = open_transport(self.s, line, self.s.voice_ring_seconds)
        services = VoiceServices(stt=make_stt(self.s), llm=brain or make_llm(self.s),
                                 tts=await make_tts(self.s, line.out_sample_rate), gain=line.gain,
                                 cloud_stt=make_cloud_stt(self.s))
        log.info("appel par la ligne %s (cerveau : %s)", line.name, self.s.voice_brain)
        try:
            await asyncio.wait_for(run_call(transport, deps, services, line.out_sample_rate, on_answered),
                                   self.s.voice_ring_seconds + self.s.voice_max_minutes * 60)
        except TimeoutError:
            log.warning("ligne %s : appel coupé, durée maximale atteinte", line.name)
        finally:
            watcher.cancel()
            if brain:
                connecting.cancel()
                await brain.close()
        return answered


def _resolve(fut: asyncio.Future, value: bool) -> None:
    if not fut.done():
        fut.set_result(value)

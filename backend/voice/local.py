"""Alfred sur le Mac : conversation par le micro et les haut-parleurs, avec le HUD en surimpression.

Monsieur est devant son Mac : pas de phrase secrète. Mêmes cerveau, voix et outils qu'au téléphone, plus
les outils du HUD. Lancée par la pastille du HUD, un raccourci, le mot « Alfred », ou par Akastan quand
une alerte ou le débrief arrive alors que Monsieur est à la maison.

Haut-parleurs du Mac sans annulation d'écho : par défaut Alfred n'écoute pas pendant qu'il parle (sinon il
s'interromprait lui-même) ; AKASTAN_VOICE_LOCAL_BARGE_IN=true avec un casque pour pouvoir lui couper la parole.
"""
from __future__ import annotations

import asyncio
import logging
from typing import Any, Awaitable, Callable

from config import Settings
from domain import Alert, Level, Sensitivity

log = logging.getLogger("akastan.voice")
OUT_RATE = 24000


def local_alert(reason: str = "conversation") -> Alert:
    return Alert(topic=f"local:{reason}", level=Level.DASHBOARD, source="local", sensitivity=Sensitivity.SENSITIVE,
                 title="Conversation avec Monsieur", public_title="conversation", reason=reason, body="")


def opening_note(context: str | None) -> str:
    base = ("Monsieur vous parle depuis son Mac, chez lui. Vous pouvez lui montrer des choses sur son écran avec "
            "les outils hud_* (agenda, météo, tâches modifiables…) quand voir aide plus qu'entendre, et les retirer "
            "quand ils ne servent plus. ")
    return base + (context or "Il vient de vous solliciter : saluez-le en quelques mots et demandez-lui ce "
                               "que vous pouvez faire.")


class LocalVoice:
    def __init__(self, settings: Settings, deps_factory: Callable[[Alert], Any], hud: Any):
        self.s = settings
        self.deps_factory = deps_factory
        self.hud = hud
        self._task: asyncio.Task | None = None
        self._stop: asyncio.Event | None = None
        self.on_end: Callable[[], Awaitable[None]] | None = None     # ex. relancer l'écoute du mot « Alfred »
        self.before_start: Callable[[], None] | None = None          # ex. libérer le micro

    @property
    def active(self) -> bool:
        return bool(self._task and not self._task.done())

    async def toggle(self) -> None:
        await (self.stop() if self.active else self.start())

    async def start(self, context: str | None = None, alert: Alert | None = None) -> bool:
        """Démarre une conversation sur le Mac (ignoré si une conversation est déjà en cours)."""
        if self.active:
            return False
        if self.before_start:
            self.before_start()
        self._stop = asyncio.Event()
        self._task = asyncio.create_task(self._run(context, alert or local_alert()))
        return True

    async def stop(self) -> None:
        if self._stop:
            self._stop.set()
        if self._task:
            try:
                await asyncio.wait_for(asyncio.shield(self._task), 5)
            except (TimeoutError, asyncio.CancelledError, Exception):
                self._task.cancel()

    async def _run(self, context: str | None, alert: Alert) -> None:
        try:
            await self._converse(context, alert)
        except Exception:
            log.exception("conversation sur le Mac interrompue")
        finally:
            await self.hud.status("idle")
            if self.on_end:
                await self.on_end()

    async def _converse(self, context: str | None, alert: Alert) -> None:
        from pipecat.adapters.llm.schemas.tools_schema import ToolsSchema
        from pipecat.audio.vad.silero import SileroVADAnalyzer
        from pipecat.audio.vad.vad_analyzer import VADParams
        from pipecat.frames.frames import BotStartedSpeakingFrame, BotStoppedSpeakingFrame, Frame
        from pipecat.pipeline.pipeline import Pipeline
        from pipecat.pipeline.worker import PipelineParams, PipelineWorker
        from pipecat.processors.aggregators.llm_context import LLMContext
        from pipecat.processors.aggregators.llm_response_universal import (LLMContextAggregatorPair,
                                                                           LLMUserAggregatorParams)
        from pipecat.turns.empty_user_turn import EmptyUserTurnConfig
        from pipecat.turns.user_mute.mute_until_first_bot_complete_user_mute_strategy import (
            MuteUntilFirstBotCompleteUserMuteStrategy)
        from pipecat.turns.user_start.min_words_user_turn_start_strategy import MinWordsUserTurnStartStrategy
        from pipecat.turns.user_turn_strategies import UserTurnStrategies
        from pipecat.processors.frame_processor import FrameDirection, FrameProcessor
        from pipecat.transports.local.audio import LocalAudioTransport, LocalAudioTransportParams
        from pipecat.turns.user_mute.always_user_mute_strategy import AlwaysUserMuteStrategy  # noqa: F401  (appels téléphoniques)
        from pipecat.workers.runner import WorkerRunner

        from voice.agent import (PERSONA, Gate, Intents, Latency, _note, call_tools, function_schemas)
        from voice.services import make_cloud_stt, make_llm, make_stt, make_tts, warm_local

        hud = self.hud

        class HudStatus(FrameProcessor):
            """La pastille du HUD suit Alfred : « parle » / « à l'écoute »."""

            async def process_frame(self, frame: Frame, direction: FrameDirection) -> None:
                await super().process_frame(frame, direction)
                if isinstance(frame, BotStartedSpeakingFrame):
                    await hud.status("speaking", "parle")
                elif isinstance(frame, BotStoppedSpeakingFrame):
                    await hud.status("listening", "à l'écoute")
                await self.push_frame(frame, direction)

        deps = self.deps_factory(alert)
        deps.passphrase, deps.trusted, deps.hud = None, True, hud
        await hud.status("listening", "un instant…")

        brain = None
        if self.s.voice_brain == "claude":
            from voice.claude_brain import ClaudeBrain
            brain = ClaudeBrain(self.s.voice_claude_model, f"{PERSONA}\n{opening_note(None)}",
                                call_tools(deps, with_akastan=True))
            connecting = asyncio.create_task(brain.connect())
        else:
            await warm_local(self.s)
        cloud = make_cloud_stt(self.s)
        if cloud:
            cloud.active = True                  # à la maison, pas de phase verrouillée
        stt = cloud or make_stt(self.s)
        llm = brain or make_llm(self.s)
        tts = await make_tts(self.s, OUT_RATE)

        transport = LocalAudioTransport(LocalAudioTransportParams(audio_in_enabled=True, audio_out_enabled=True))
        tools = function_schemas(call_tools(deps, with_akastan=True))
        # « context » est déjà le texte d'amorce (str) : le LLMContext porte un autre nom, sinon il l'écrase.
        llm_context = LLMContext([{"role": "system", "content": PERSONA}], tools=ToolsSchema(standard_tools=tools))
        # À la maison, le bruit ambiant (rue, ventilateur, vaisselle) déclenche le VAD en permanence : avec la
        # stratégie par défaut, chaque bruit interrompt Alfred et il ne finit jamais sa phrase. On n'accepte
        # donc de commencer un tour que sur une transcription réelle d'au moins deux mots.
        start = [MinWordsUserTurnStartStrategy(min_words=2, use_interim=False)]
        # Le micro n'est muet que pendant la première phrase (le bonjour) : sans cela, les haut-parleurs du Mac
        # renvoient sa propre voix et il s'interrompt lui-même. Ensuite Monsieur peut lui couper la parole ;
        # avec un casque, AKASTAN_VOICE_LOCAL_BARGE_IN=true supprime même ce silence initial.
        mute = [] if self.s.voice_local_barge_in else [MuteUntilFirstBotCompleteUserMuteStrategy()]
        user_agg, assistant_agg = LLMContextAggregatorPair(llm_context, user_params=LLMUserAggregatorParams(
            vad_analyzer=SileroVADAnalyzer(params=VADParams(confidence=0.8, start_secs=0.3, stop_secs=0.7)),
            user_mute_strategies=mute, user_idle_timeout=float(self.s.voice_local_idle_secs),
            user_turn_strategies=UserTurnStrategies(start=start),
            # Dehors ou dans une pièce bruyante, une toux ou un bruit de rue ouvre un « tour » que la
            # transcription ne rend pas. Le défaut de Pipecat relance alors le LLM pour s'excuser : il coupe
            # la réponse en cours et Alfred ne dit jamais rien. On préfère le silence sur ces tours-là.
            empty_user_turn=EmptyUserTurnConfig(interrupted_prompt=None, idle_prompt=None)))

        pipeline = Pipeline([transport.input(), stt, Gate(deps, tools), Intents(deps), user_agg, llm, Latency(),
                             tts, HudStatus(), transport.output(), assistant_agg])
        worker = PipelineWorker(pipeline, params=PipelineParams(audio_in_sample_rate=16000,
                                                                audio_out_sample_rate=OUT_RATE))
        runner = WorkerRunner(handle_sigint=False)
        await runner.add_workers(worker)

        @user_agg.event_handler("on_user_turn_idle")
        async def _idle(_agg):
            log.info("conversation sur le Mac : silence prolongé, fin")
            deps.hangup.set()

        async def end_when_asked():
            stop = asyncio.create_task(self._stop.wait())
            hang = asyncio.create_task(deps.hangup.wait())
            await asyncio.wait({stop, hang}, return_when=asyncio.FIRST_COMPLETED)
            await runner.cancel()

        watcher = asyncio.create_task(end_when_asked())
        await worker.queue_frames([_note(opening_note(context_hint(alert, context)))])
        log.info("conversation sur le Mac (cerveau : %s)", self.s.voice_brain)
        try:
            await runner.run()
        finally:
            watcher.cancel()
            if brain:
                connecting.cancel()
                await brain.close()
            await hud.status("idle")
            log.info("conversation sur le Mac terminée")


def context_hint(alert: Alert, context: str | None) -> str | None:
    """Ce qu'Alfred doit aborder d'emblée : une alerte, le débrief, un panneau du HUD, ou rien."""
    if context:
        return context
    if alert.source == "debrief":
        return (f"C'est l'heure de son débrief. Éléments :\n{alert.body}\nFaites-lui un débrief vivant en trois ou "
                "quatre phrases (noms courts pour les rendez-vous) et affichez le programme de demain sur le HUD.")
    if alert.source != "local":
        return (f"Une alerte requiert son attention. Titre : {alert.title}. Pourquoi : {alert.reason}. Contenu : "
                f"{alert.body[:1500]}\nDites l'essentiel en une phrase, montrez-le sur le HUD si c'est utile, "
                "puis demandez-lui ce qu'il souhaite faire.")
    return None

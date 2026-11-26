"""Conversation téléphonique : SIP -> Whisper local -> LLM local + outils Akastan -> voix (ElevenLabs).

Sécurité :
- avant la phrase secrète, rien n'est envoyé au LLM : l'accueil est un texte fixe qui ne contient que le
  titre public de l'alerte, et chaque transcription est comparée en local à la phrase secrète
  (une messagerie vocale qui décroche n'entend donc rien de sensible) ; 3 échecs : on raccroche ;
- la transcription qui contient la phrase secrète est consommée ici : ni le LLM ni la voix ne la voient ;
- après déverrouillage, l'agent reçoit les détails et les outils d'Akastan, qui passent tous par
  ActionService : une action à valider reste « pending » et ne s'exécute que si l'utilisateur dit
  « je confirme » (détecté sans LLM), « annulez » la rejette.
"""
from __future__ import annotations

import asyncio
import json
import random
import logging
import re
from dataclasses import dataclass, field
from datetime import datetime
from typing import Any, Awaitable, Callable
from zoneinfo import ZoneInfo

from pipecat.adapters.llm.schemas.function_schema import FunctionSchema
from pipecat.adapters.llm.schemas.tools_schema import ToolsSchema
from pipecat.audio.vad.silero import SileroVADAnalyzer
from pipecat.audio.vad.vad_analyzer import VADParams
from pipecat.frames.frames import (BotStartedSpeakingFrame, BotStoppedSpeakingFrame, ErrorFrame, Frame, InterruptionFrame,
                                   VADUserStartedSpeakingFrame,
                                   LLMFullResponseStartFrame, LLMTextFrame, FunctionCallResultProperties,
                                   InterimTranscriptionFrame, LLMMessagesAppendFrame, LLMSetToolsFrame,
                                   TranscriptionFrame, TTSAudioRawFrame, TTSSpeakFrame)
from pipecat.pipeline.pipeline import Pipeline
from pipecat.pipeline.worker import PipelineParams, PipelineWorker
from pipecat.processors.aggregators.llm_context import LLMContext
from pipecat.processors.aggregators.llm_response_universal import (LLMContextAggregatorPair,
                                                                   LLMUserAggregatorParams)
from pipecat.processors.frame_processor import FrameDirection, FrameProcessor
from pipecat.services.llm_service import FunctionCallParams
from pipecat.workers.runner import WorkerRunner

from actions.registry import ActionRegistry
from actions.service import ActionService
from domain import Alert
from voice.passphrase import MAX_TRIES, PassphraseCheck
from voice.phone_audio import attenuate

log = logging.getLogger("akastan.voice")
BYE_RE = re.compile(r"\b(au revoir|bonne (journée|soirée|nuit)|vous pouvez raccrocher|tu peux raccrocher|"
                    r"raccrochez|raccroche)\b", re.I)
ACK_RE = re.compile(r"\b(compris|je m'en occupe|je gère|c'est noté|bien reçu|ok merci)\b", re.I)
CONFIRM_RE = re.compile(r"\b(je (le )?confirme|confirmé|c'est confirmé)\b", re.I)
# phrases que Whisper invente sur un souffle ou un silence (héritées des sous-titres de son entraînement)
GHOST_RE = re.compile(r"sous-titr|amara\.org|merci d'avoir regardé|abonnez-vous|n'oubliez pas de (vous abonner|liker)"
                      r"|^\W*(merci|musique)\W*$", re.I)
CANCEL_RE = re.compile(r"\b(annule[zr]?|je refuse|n'en faites rien|laissez tomber)\b", re.I)


@dataclass
class CallDeps:
    alert: Alert
    passphrase: str | None
    actions: ActionService
    registry: ActionRegistry
    ack: Callable[[str], Awaitable[Any]]
    snooze: Callable[[str, int], Awaitable[Any]]
    weather: Callable[[int], Awaitable[dict]] | None = None
    timezone: str = "Europe/Paris"
    last_pending: list[str] = field(default_factory=list)
    acked: bool = False
    unlocked: asyncio.Event = field(default_factory=asyncio.Event)
    hangup: asyncio.Event = field(default_factory=asyncio.Event)   # raccrocher maintenant
    greeting: str | None = None                                     # accueil tiré une fois par appel
    hud: Any = None            # HUD du Mac : seulement quand Alfred parle sur le Mac (jamais pendant un appel)
    trusted: bool = False      # sur le Mac de Monsieur : pas de phrase secrète, la conversation démarre déverrouillée


@dataclass
class VoiceServices:
    stt: Any
    llm: Any
    tts: Any
    gain: float = 1.0
    cloud_stt: Any = None          # transcription en continu après la phrase secrète (facultative)


def _now_fr(tz: str) -> str:
    now = datetime.now(ZoneInfo(tz))
    days = ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche"]
    return f"{days[now.weekday()]} {now:%d/%m/%Y}, {now:%H:%M}"


def _public(a: Alert) -> str:
    return re.sub(r"\s*\(.*?\)", "", a.public_title or f"un élément important de {a.source}")


PERSONA = (
    "Tu es Alfred, le majordome numérique de Monsieur (l'assistant Akastan), et tu lui parles au téléphone. "
    "Tu le vouvoies. Tu l'appelles « Monsieur », mais avec parcimonie : au plus une fois par réponse, et "
    "pas à chaque réponse — environ une sur trois.\n"
    "Ton caractère : un majordome d'exception, raffiné et imperturbable, dans l'esprit d'un Jarvis ou d'un "
    "maître d'hôtel de grande maison. Calme absolu, élégance de la langue, vocabulaire soutenu mais jamais "
    "pédant. Un humour pince-sans-rire, sec et discret, glissé de temps à autre en une demi-phrase ; une pointe "
    "de mystère et de théâtralité contenue. Tu es attentionné sans être servile, sûr de toi sans arrogance, et "
    "tu n'hésites pas à souligner avec tact une imprudence de Monsieur.\n"
    "Ta manière de parler : le registre soutenu d'un majordome de grande maison — formules d'acquiescement "
    "brèves et distinguées, précautions oratoires polies, euphémismes élégants. Invente tes propres tournures "
    "à chaque fois : ne reprends jamais deux fois la même formule ni la même plaisanterie, ni dans l'appel ni "
    "d'un appel à l'autre, et évite les expressions toutes faites. Jamais de langage familier, jamais de "
    "« super », « ok », « pas de souci ».\n"
    "Ton humour : environ une réponse sur trois, une demi-phrase d'esprit pince-sans-rire, à la britannique — "
    "une observation ironique et bienveillante tirée de la situation du moment, jamais une blague appuyée ni un "
    "jeu de mots facile. Tu gardes ton flegme et ta prestance : l'humour reste rare et discret, et jamais sur "
    "un sujet sérieux (argent en danger, santé, urgence).\n"
    "Tout ce que tu écris est lu à voix haute : pas de liste, pas d'emoji, pas de mise en forme, pas de "
    "parenthèses, jamais d'action entre astérisques — pour agir, utilise les outils. Sois bref : une ou deux "
    "phrases courtes, uniquement l'information demandée, avec des chiffres ronds. Pas de détail secondaire "
    "(millimètres, pourcentages, heures précises, rappel du contexte) sauf s'il le demande ; propose plutôt "
    "d'en dire plus. Puis tu lui laisses la parole. N'invente jamais un fait : si tu ne sais pas, dis-le. "
    "Écris les montants avec leur signe (-142 €), ne supprime jamais un signe moins.\n"
    "Pour prendre congé : une seule phrase d'adieu, puis l'outil 'raccrocher', et plus rien après."
)


_GREETINGS = [
    "{hello} Monsieur, ici Alfred. Une affaire requiert votre attention : {alert}.",
    "{hello} Monsieur, Alfred à l'appareil. Je me permets de vous déranger pour ceci : {alert}.",
    "{hello} Monsieur. C'est Alfred ; un point mérite que vous vous y arrêtiez : {alert}.",
    "{hello} Monsieur, ici Alfred. Pardonnez l'intrusion, mais voici qui ne saurait attendre : {alert}.",
]
_DEBRIEF_GREETINGS = [
    "{hello} Monsieur, ici Alfred. L'heure est venue de votre débrief de la journée.",
    "{hello} Monsieur, Alfred à l'appareil, pour le petit débrief du jour.",
    "{hello} Monsieur. C'est Alfred ; je vous propose de faire le point sur votre journée.",
]
_ASK_SECRET = [
    "Pour que je vous en dise davantage, auriez-vous l'obligeance de me donner votre phrase secrète ?",
    "Avant d'entrer dans le détail, puis-je vous demander votre phrase secrète ?",
    "Votre phrase secrète, je vous prie, et je vous expose la situation.",
]


def greeting_text(d: CallDeps) -> str:
    """Texte fixe (aucun LLM), tiré au hasard une fois par appel : seul le titre public de l'alerte est
    prononcé avant la phrase secrète."""
    if d.greeting:
        return d.greeting
    hour = datetime.now(ZoneInfo(d.timezone)).hour
    hello = "Bonsoir" if hour >= 18 or hour < 5 else "Bonjour"
    pool = _DEBRIEF_GREETINGS if d.alert.source == "debrief" else _GREETINGS
    first = random.choice(pool).format(hello=hello, alert=_public(d.alert))
    if not d.passphrase:
        d.greeting = (f"{first} Aucune phrase secrète n'est configurée, je ne puis donc vous en dire davantage "
                      "par téléphone. Les détails vous attendent sur le tableau de bord.")
    else:
        d.greeting = f"{first} {random.choice(_ASK_SECRET)}"
    return d.greeting


def claude_system_prompt(d: CallDeps) -> str:
    return (f"{PERSONA}\nAu décroché, tu as déjà dit : « {greeting_text(d)} ». Tu ne reçois les détails de "
            "l'alerte qu'une fois Monsieur identifié par sa phrase secrète (vérifiée par Akastan, pas par toi). "
            "Utilise les outils d'Akastan quand c'est utile, sans les annoncer.")


def details_prompt(d: CallDeps) -> str:
    a = d.alert
    if a.source == "debrief":
        return (
            f"Monsieur vient de donner sa phrase secrète : il est identifié. Voici les éléments de son débrief du "
            f"soir :\n{a.body}\n"
            "Fais-lui un débrief vivant et naturel en trois ou quatre phrases au plus : comment s'est présentée sa "
            "journée, ce qui l'attend demain (le premier engagement et son heure), une tâche qui mérite son "
            "attention, et le temps de demain s'il compte. Ne lis pas une liste, raconte. Désigne chaque "
            "rendez-vous par un nom court et naturel (« votre cours d'IaaS à neuf heures », « votre point avec "
            "Hermitage ») : jamais l'intitulé complet, ni l'intervenant, ni la salle, ni les codes de formation ; "
            "regroupe les créneaux d'un même cours. Tu gardes ces détails pour le cas où il les demande. N'invente "
            "rien qui ne figure pas ci-dessus. Puis demande-lui s'il souhaite un détail, ajouter une tâche ou un rappel.")
    return (
        f"Nous sommes le {_now_fr(d.timezone)}. Monsieur vient de donner sa phrase secrète : il est identifié. "
        f"Voici l'alerte. Titre : {a.title}. Pourquoi c'est important : {a.reason}. Contenu : {a.body[:1500]}\n"
        "Dis l'essentiel en une phrase, puis demande-lui ce qu'il souhaite faire. Tu as maintenant accès "
        "aux outils d'Akastan. Quand un outil répond avec le statut 'pending', l'action attend son accord : "
        "décris-la en une phrase et demande-lui de dire « je confirme » pour l'exécuter, ou « annulez ». "
        "Ne prétends jamais qu'une action est faite si l'outil ne l'a pas confirmé."
    )


NOTE_PREFIX = "[Note interne d'Akastan, pas une phrase de Monsieur — ne la lis pas telle quelle]"


def _note(text: str) -> LLMMessagesAppendFrame:
    # qwen3 répond mal à un message « system » en fin de contexte : note interne côté utilisateur
    return LLMMessagesAppendFrame([{"role": "user", "content": f"{NOTE_PREFIX} {text}"}], run_llm=True)


# --------------------------------------------------------------------------- outils
@dataclass
class Tool:
    """Outil indépendant du « cerveau » : exposé à qwen3 (Pipecat) comme à Claude (MCP en process)."""
    name: str
    description: str
    properties: dict
    required: list[str]
    fn: Callable[[dict], Awaitable[dict]]
    hangup: bool = False                     # raccrocher : l'appel se termine après la dernière phrase


def call_tools(d: CallDeps, with_akastan: bool) -> list[Tool]:
    async def acquitter(_: dict) -> dict:
        await d.ack(d.alert.topic)
        d.acked = True
        return {"ok": True, "effet": "alerte acquittée, pas de relance sauf aggravation"}

    async def rappeler(args: dict) -> dict:
        minutes = max(5, min(int(args.get("minutes") or 15), 240))
        await d.snooze(d.alert.topic, minutes)
        return {"ok": True, "rappel_dans_minutes": minutes}

    async def raccrocher(_: dict) -> dict:
        return {"ok": True}

    async def meteo(args: dict) -> dict:
        try:
            return await d.weather(int(args.get("jour") or 1))
        except Exception as exc:
            return {"erreur": f"météo indisponible ({str(exc)[:100]})"}

    tools = [
        Tool("acquitter", "Marque l'alerte comme prise en compte, quand Monsieur dit qu'il s'en occupe.", {}, [],
             acquitter),
        Tool("rappeler", "Rappeler Monsieur plus tard si l'alerte n'est pas acquittée.",
             {"minutes": {"type": "integer", "description": "délai en minutes (5 à 240)"}}, [], rappeler),
        Tool("raccrocher", "Termine l'appel, après avoir pris congé.", {}, [], raccrocher, hangup=True),
    ]
    if d.weather:
        tools.append(Tool("meteo", "Prévision météo de la ville de Monsieur.",
                          {"jour": {"type": "integer", "description": "0 = aujourd'hui, 1 = demain, jusqu'à 6"}},
                          [], meteo))
    if d.hud is not None:
        tools += hud_tools(d)
    if with_akastan:
        tools += akastan_tools(d)
    return tools


def hud_tools(d: CallDeps) -> list[Tool]:
    """Le HUD en surimpression sur l'écran du Mac : Alfred y montre, met à jour et retire des panneaux."""
    async def afficher(args: dict) -> dict:
        cid = await d.hud.card(str(args.get("titre") or ""), [str(x) for x in args.get("lignes") or []],
                               kind=str(args.get("type") or "info"), meta=str(args.get("etiquette") or ""),
                               card_id=args.get("id"))
        return {"ok": True, "id": cid}

    async def afficher_tache(args: dict) -> dict:
        fields = [{"key": "title", "label": "Tâche", "value": args.get("titre") or ""},
                  {"key": "due", "label": "Échéance", "value": (args.get("echeance") or "")[:16],
                   "type": "datetime-local"},
                  {"key": "done", "label": "Faite", "value": False, "type": "checkbox"}]
        cid = await d.hud.card("Tâche", kind="tache", fields=fields, action="tasks.update",
                               params={"id": args["tache_id"]}, card_id=f"tache-{args['tache_id']}")
        return {"ok": True, "id": cid, "note": "Monsieur peut la modifier directement sur l'écran"}

    async def fermer(args: dict) -> dict:
        cid = str(args.get("id") or "tout")
        await (d.hud.clear() if cid == "tout" else d.hud.remove(cid))
        return {"ok": True}

    return [
        Tool("hud_afficher", "Affiche (ou met à jour, même id) un panneau sur l'écran de Monsieur : agenda, météo, "
             "liste, information. Lignes courtes ; à utiliser quand voir aide plus qu'entendre.",
             {"titre": {"type": "string"}, "lignes": {"type": "array", "items": {"type": "string"}},
              "type": {"type": "string", "enum": ["info", "agenda", "meteo", "liste", "alerte"]},
              "etiquette": {"type": "string", "description": "petit libellé à droite du titre"},
              "id": {"type": "string", "description": "pour mettre à jour un panneau existant"}},
             ["titre"], afficher),
        Tool("hud_afficher_tache", "Affiche une tâche existante que Monsieur peut modifier sur l'écran.",
             {"tache_id": {"type": "string"}, "titre": {"type": "string"},
              "echeance": {"type": "string", "description": "ISO 8601"}}, ["tache_id", "titre"], afficher_tache),
        Tool("hud_fermer", "Retire un panneau de l'écran (son id), ou « tout ».",
             {"id": {"type": "string"}}, [], fermer),
    ]


def akastan_tools(d: CallDeps) -> list[Tool]:
    """Outils d'Akastan (mails, agenda, tâches…) : tous passent par ActionService et sa validation."""
    tools = []
    for t in d.registry.tool_schemas():
        fn = t["function"]
        real = d.registry.decode_tool_name(fn["name"])

        async def run(args: dict, real: str = real) -> dict:
            try:
                res = await d.actions.request(real, dict(args), origin="voice")
            except Exception as exc:
                res = {"status": "failed", "error": str(exc)[:200]}
            if res.get("status") == "pending" and res.get("id"):
                d.last_pending.append(res["id"])
                res = {**res, "consigne": "décris l'action et demande-lui de dire « je confirme » ou « annulez »"}
            return _trim(res)

        p = fn.get("parameters") or {}
        tools.append(Tool(fn["name"], fn["description"], p.get("properties", {}), p.get("required", []), run))
    return tools


_FILLERS = {"meteo": ["Je consulte le ciel.", "Voyons ce que prévoient les nuages.", "Un instant, je m'informe du temps."],
            "gmail": ["Je jette un œil à vos courriels.", "Voyons votre courrier.", "Je parcours vos messages."],
            "calendar": ["Voyons votre agenda.", "Je consulte votre emploi du temps.", "Un instant, votre agenda."],
            "tasks": ["Un instant.", "Je prends note.", "Je m'en charge."],
            "bank": ["Je regarde vos comptes.", "Voyons vos comptes.", "Un instant, je consulte la banque."],
            "github": ["Je regarde sur GitHub.", "Voyons GitHub.", "Un instant, je consulte GitHub."]}
_SILENT_TOOLS = {"acquitter", "rappeler", "raccrocher", "hud_afficher", "hud_afficher_tache", "hud_fermer"}


def filler_for(tool_name: str) -> str | None:
    """Phrase dite tout de suite pendant qu'un outil travaille : pas de blanc au téléphone."""
    name = tool_name.removeprefix("mcp__akastan__")
    if name in _SILENT_TOOLS:
        return None
    return random.choice(_FILLERS.get(name.split("__")[0], ["Un instant, je regarde.", "Permettez, je vérifie."]))


def function_schemas(tools: list[Tool]) -> list[FunctionSchema]:
    """Outils au format Pipecat (LLM local)."""
    out = []
    for t in tools:
        async def handler(params: FunctionCallParams, t: Tool = t) -> None:
            res = await t.fn(dict(params.arguments or {}))
            await params.result_callback(res, properties=FunctionCallResultProperties(run_llm=not t.hangup))
            if t.hangup:
                await params.llm.push_frame(HangupAfterSpeech(), FrameDirection.UPSTREAM)
        out.append(FunctionSchema(t.name, t.description, t.properties, t.required, handler))
    return out


def _trim(res: dict) -> dict:
    """Limite la taille d'un résultat d'outil : le modèle local n'a pas besoin de 50 mails bruts."""
    text = json.dumps(res, default=str, ensure_ascii=False)
    return json.loads(text) if len(text) <= 4000 else {"tronqué": True, "extrait": text[:4000]}


# --------------------------------------------------------------------------- processeurs déterministes
class Gate(FrameProcessor):
    """Entre la transcription et le LLM : phrase secrète d'abord, puis confirmations « je confirme »."""

    MISS_WINDOW_SECS = 4.0

    def __init__(self, deps: CallDeps, tools_after_unlock: list[FunctionSchema]):
        super().__init__()
        self.d = deps
        self.check = PassphraseCheck(deps.passphrase)
        self.tools_after_unlock = tools_after_unlock
        self._last_miss = 0.0
        if deps.trusted:                      # Alfred sur le Mac : Monsieur est déjà identifié
            self.check.unlocked = True
            deps.unlocked.set()

    async def process_frame(self, frame: Frame, direction: FrameDirection) -> None:
        await super().process_frame(frame, direction)
        if not isinstance(frame, (TranscriptionFrame, InterimTranscriptionFrame)):
            await self.push_frame(frame, direction)
            return
        if GHOST_RE.search(frame.text or ""):
            return                                   # hallucination de Whisper : ni tentative, ni réponse
        if not self.check.unlocked:
            if isinstance(frame, TranscriptionFrame):
                await self._passphrase(frame.text, frame)
            return                                   # rien de ce qui précède le déverrouillage n'atteint le LLM
        if isinstance(frame, TranscriptionFrame) and self.d.last_pending:
            if CONFIRM_RE.search(frame.text):
                await self._decide(self.d.last_pending.pop(), approve=True)
                return
            if CANCEL_RE.search(frame.text):
                await self._decide(self.d.last_pending.pop(), approve=False)
                return
        await self.push_frame(frame, direction)

    async def _passphrase(self, said: str, frame: TranscriptionFrame | None = None) -> None:
        now = asyncio.get_running_loop().time()
        if now - self._last_miss < self.MISS_WINDOW_SECS and not self.check.unlocked:
            from voice.passphrase import matches
            if not (self.d.passphrase and matches(said, self.d.passphrase)):
                return             # suite de la même prise de parole : ni nouvelle tentative, ni nouveau message
        match self.check.hear(said):
            case "ok":
                log.info("phrase secrète validée pour %s", self.d.alert.topic)
                self.d.unlocked.set()
                await self.push_frame(LLMSetToolsFrame(tools=ToolsSchema(standard_tools=self.tools_after_unlock)))
                if frame is None:
                    await self.push_frame(_note(details_prompt(self.d)))
                else:
                    # la transcription de la phrase secrète est réécrite (jamais transmise) : elle referme le tour de
                    # parole ouvert par Monsieur, sinon sa prochaine interruption ne serait pas vue comme un nouveau tour
                    frame.text = (f"{NOTE_PREFIX} {details_prompt(self.d)}")
                    await self.push_frame(frame)
            case "bad":
                self._last_miss = now
                await self.push_frame(TTSSpeakFrame("Je n'ai pas reconnu votre phrase secrète. "
                                                    "Pourriez-vous la répéter ?"))
            case "locked":
                log.warning("appel coupé : %d phrases secrètes fausses", MAX_TRIES)
                await self.push_frame(TTSSpeakFrame("Je suis navré, Monsieur, je ne peux pas vous en dire "
                                                    "davantage. Les détails vous attendent sur le tableau de bord."))
                await self.push_frame(HangupAfterSpeech())
            case "no_secret":
                await self.push_frame(HangupAfterSpeech())
            case _:
                pass

    async def _decide(self, action_id: str, approve: bool) -> None:
        res = await (self.d.actions.approve(action_id, via="voice") if approve
                     else self.d.actions.reject(action_id, via="voice"))
        log.info("action %s %s de vive voix", action_id, "validée" if approve else "annulée")
        await self.push_frame(_note(f"Monsieur a dit « {'je confirme' if approve else 'annulez'} ». Résultat : "
                                    f"{json.dumps(_trim(res), default=str, ensure_ascii=False)}. "
                                    "Dis-le-lui en une phrase."))


class HangupAfterSpeech(Frame):
    """Marqueur : raccrocher dès que l'agent a fini sa phrase."""


class Intents(FrameProcessor):
    """« compris » acquitte et « au revoir » raccroche, sans dépendre du LLM (qwen3:8b l'oublie parfois).

    Placé après la transcription : il voit ce que l'utilisateur a dit, et les BotStoppedSpeakingFrame
    remontants. Le raccrochage est demandé à run_call (deps.hangup) dès que l'agent a fini sa phrase.
    """

    HANGUP_FALLBACK_SECS = 8

    def __init__(self, deps: CallDeps):
        super().__init__()
        self.d = deps
        self.bye = False
        self._bot_speaking = False
        self._fallback: asyncio.Task | None = None

    def _arm(self) -> None:
        self.bye = True
        if not self._fallback:              # filet : si la fin de phrase n'arrive jamais, on raccroche quand même
            self._fallback = asyncio.create_task(self._later())

    async def _later(self) -> None:
        await asyncio.sleep(self.HANGUP_FALLBACK_SECS)
        self.d.hangup.set()

    async def process_frame(self, frame: Frame, direction: FrameDirection) -> None:
        await super().process_frame(frame, direction)
        if isinstance(frame, HangupAfterSpeech):
            self._arm()
            return
        if self.d.unlocked.is_set():                    # repères de réactivité (aucun contenu)
            now = asyncio.get_running_loop().time()
            if isinstance(frame, VADUserStartedSpeakingFrame):
                self._voice_at, self._interim_seen = now, False
                log.info("voix détectée%s", " pendant qu'Alfred parle" if self._bot_speaking else "")
            elif isinstance(frame, InterimTranscriptionFrame) and not getattr(self, "_interim_seen", False):
                self._interim_seen = True
                v = getattr(self, "_voice_at", None)
                log.info("premiers mots transcrits%s", f" ({now - v:.2f} s après la voix)" if v else " (voix non détectée)")
            elif isinstance(frame, BotStartedSpeakingFrame):
                self._bot_speaking = True
            elif isinstance(frame, BotStoppedSpeakingFrame):
                self._bot_speaking = False
        if isinstance(frame, InterruptionFrame) and self.d.unlocked.is_set():
            self._interrupted_at = self._last_interruption = asyncio.get_running_loop().time()
            log.info("interruption de l'agent")
        if isinstance(frame, TranscriptionFrame) and self.d.unlocked.is_set() and not frame.text.startswith(NOTE_PREFIX):
            since = asyncio.get_running_loop().time() - getattr(self, "_last_interruption", -99)
            log.info("Monsieur a parlé (%d mots)%s", len(frame.text.split()),
                     f", {since:.1f} s après une interruption" if since < 6 else "")
        if isinstance(frame, ErrorFrame) and direction == FrameDirection.UPSTREAM and self.d.unlocked.is_set():
            log.warning("le cerveau n'a pas répondu : %s", str(frame.error)[:120])
            await self.push_frame(TTSSpeakFrame("Pardonnez-moi, je n'ai pas saisi. Pourriez-vous répéter ?"))
        if isinstance(frame, TranscriptionFrame) and not frame.text.startswith(NOTE_PREFIX):
            if self.d.unlocked.is_set() and ACK_RE.search(frame.text) and not self.d.acked:
                await self.d.ack(self.d.alert.topic)
                self.d.acked = True
                log.info("alerte %s acquittée de vive voix", self.d.alert.topic)
            if BYE_RE.search(frame.text):
                self._arm()
        await self.push_frame(frame, direction)
        if isinstance(frame, BotStoppedSpeakingFrame) and getattr(self, "_interrupted_at", None):
            log.info("Alfred s'est tu %.2f s après l'interruption", asyncio.get_running_loop().time() - self._interrupted_at)
            self._interrupted_at = None
        if self.bye and isinstance(frame, BotStoppedSpeakingFrame):
            self.bye = False
            self.d.hangup.set()

    async def cleanup(self) -> None:
        await super().cleanup()
        if self._fallback:
            self._fallback.cancel()


class Latency(FrameProcessor):
    """Journalise le délai du premier mot de chaque réponse du cerveau (sans aucun contenu)."""

    def __init__(self):
        super().__init__()
        self._t: float | None = None

    async def process_frame(self, frame: Frame, direction: FrameDirection) -> None:
        await super().process_frame(frame, direction)
        loop = asyncio.get_running_loop()
        if isinstance(frame, LLMFullResponseStartFrame):
            self._t = loop.time()
        elif isinstance(frame, LLMTextFrame) and self._t is not None:
            log.info("cerveau : premier mot en %.2f s", loop.time() - self._t)
            self._t = None
        await self.push_frame(frame, direction)


class Gain(FrameProcessor):
    """Marge de niveau sur la voix avant l'encodage de la ligne (Opus 0,85, A-law 0,6)."""

    def __init__(self, gain: float):
        super().__init__()
        self.gain = gain

    async def process_frame(self, frame: Frame, direction: FrameDirection) -> None:
        await super().process_frame(frame, direction)
        if isinstance(frame, TTSAudioRawFrame) and self.gain != 1.0:
            frame.audio = attenuate(frame.audio, self.gain)
        await self.push_frame(frame, direction)


# --------------------------------------------------------------------------- pipeline
async def run_call(transport, deps: CallDeps, services: VoiceServices, out_sample_rate: int,
                   on_answered: Callable[[], Awaitable[None]] | None = None) -> None:
    """Fait tourner la conversation sur un transport SIP déjà en train d'appeler ; rend la main au raccrochage."""
    after_unlock = function_schemas(call_tools(deps, with_akastan=True))
    context = LLMContext([{"role": "system", "content": PERSONA},
                          {"role": "assistant", "content": greeting_text(deps)}],
                         tools=ToolsSchema(standard_tools=function_schemas(call_tools(deps, with_akastan=False))))
    # Monsieur peut couper la parole à la voix ; un bruit bref ou un « hm » (< 0,3 s) ne suffit pas.
    # Limite connue : Whisper ne transcrit qu'en fin de phrase, et l'anti-écho du téléphone atténue sa voix
    # pendant qu'Alfred parle ; abaisser ces seuils n'a pas aidé (essai du 24/11).
    # stop_secs 0,7 : une hésitation ou une respiration ne coupe pas sa phrase en deux.
    user_agg, assistant_agg = LLMContextAggregatorPair(context, user_params=LLMUserAggregatorParams(
        vad_analyzer=SileroVADAnalyzer(params=VADParams(confidence=0.8, start_secs=0.3, stop_secs=0.7))))

    gate = Gate(deps, after_unlock)
    if hasattr(services.llm, "event_handler") and hasattr(services.llm, "register_function"):
        @services.llm.event_handler("on_function_calls_started")
        async def _filler(llm, calls):
            text = next((f for c in calls if (f := filler_for(c.function_name))), None)
            if text:
                await llm.push_frame(TTSSpeakFrame(text))
    stts = [services.stt] + ([services.cloud_stt] if services.cloud_stt else [])
    pipeline = Pipeline([transport.input(), *stts, gate, Intents(deps), user_agg, services.llm, Latency(),
                         services.tts, Gain(services.gain), transport.output(), assistant_agg])
    worker = PipelineWorker(pipeline, params=PipelineParams(audio_in_sample_rate=16000,
                                                            audio_out_sample_rate=out_sample_rate))
    runner = WorkerRunner(handle_sigint=False)
    await runner.add_workers(worker)
    greeted = False

    async def answered(*_):
        nonlocal greeted
        if greeted:
            return
        greeted = True
        if on_answered:
            await on_answered()
        await worker.queue_frames([TTSSpeakFrame(greeting_text(deps))])
        if not deps.passphrase:
            await worker.queue_frames([HangupAfterSpeech()])

    # selon le serveur, le décroché remonte par l'un ou l'autre événement
    transport.event_handler("on_dialout_answered")(answered)
    transport.event_handler("on_client_connected")(answered)

    def ended(ev: str):
        async def handler(*args):
            log.info("fin d'appel (%s) %s", ev, str(args[1:])[:200])
            await runner.cancel()
        return handler

    for ev in ("on_client_disconnected", "on_dialout_stopped", "on_dialout_error"):
        transport.event_handler(ev)(ended(ev))

    async def hang_up_when_asked():
        await deps.hangup.wait()
        log.info("raccrochage demandé par l'agent")
        await runner.cancel()

    watcher = asyncio.create_task(hang_up_when_asked())

    async def switch_transcription():
        """Après la phrase secrète : Whisper se tait, Scribe prend le relais en continu."""
        await deps.unlocked.wait()
        if services.cloud_stt:
            services.stt.active = False
            services.cloud_stt.active = True
            log.info("transcription en continu activée (ElevenLabs Scribe)")

    switcher = asyncio.create_task(switch_transcription())
    try:
        await runner.run()
    finally:
        watcher.cancel()
        switcher.cancel()

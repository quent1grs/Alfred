"""Agent vocal téléphonique : appel SIP (Linphone HD chiffré, OVH en secours) ; transcription et LLM en local,
   voix ElevenLabs (ou Kokoro en local)."""
import sys

from loguru import logger as _pipecat_logger

# Pipecat journalise en DEBUG chaque transcription (donc la phrase secrète) et tout le contexte du LLM
# (détails des alertes) : on ne garde que les niveaux INFO et plus, sans aucun texte transcrit.
_pipecat_logger.remove()
_pipecat_logger.add(sys.stderr, level="INFO",
                    filter=lambda r: "Transcription" not in r["message"] and "Generating" not in r["message"])

"""Phrase secrète dite à voix haute, vérifiée en local sur la transcription Whisper.

La phrase n'est jamais transmise au LLM ni à la voix (ElevenLabs) : la transcription qui la contient
est consommée ici. La comparaison tolère les petites erreurs de transcription (accents, ponctuation,
un mot mal entendu), pas une phrase différente.
"""
from __future__ import annotations

import hmac
import re
import unicodedata
from dataclasses import dataclass
from difflib import SequenceMatcher

MAX_TRIES = 3
MIN_RATIO = 0.85
# réponses réflexes au décroché : ni une tentative, ni une erreur
FILLERS = {"allo", "oui", "bonjour", "bonsoir", "hello", "ouais", "salut", "pardon", "quoi", "comment", "euh", "ok"}


def normalize(text: str) -> str:
    text = unicodedata.normalize("NFKD", text.lower())
    text = "".join(c for c in text if not unicodedata.combining(c))
    return " ".join(re.findall(r"[a-z0-9]+", text))


def matches(said: str, secret: str) -> bool:
    s, ref = normalize(said), normalize(secret)
    if not ref:
        return False
    if hmac.compare_digest(s, ref) or f" {ref} " in f" {s} ":
        return True
    words, n = s.split(), len(ref.split())
    # meilleure fenêtre de même longueur (± 1 mot) dans ce qui a été dit
    for size in {max(1, n - 1), n, n + 1}:
        for i in range(max(1, len(words) - size + 1)):
            if SequenceMatcher(None, " ".join(words[i:i + size]), ref).ratio() >= MIN_RATIO:
                return True
    return False


@dataclass
class PassphraseCheck:
    secret: str | None
    tries: int = 0
    unlocked: bool = False

    def hear(self, said: str) -> str:
        """'ok', 'bad', 'locked', 'ignore' (simple « allô ? ») ou 'no_secret'."""
        if not self.secret:
            return "no_secret"
        if matches(said, self.secret):
            self.unlocked = True
            return "ok"
        words = normalize(said).split()
        if not words or (len(words) <= 2 and set(words) <= FILLERS):
            return "ignore"
        self.tries += 1
        return "locked" if self.tries >= MAX_TRIES else "bad"

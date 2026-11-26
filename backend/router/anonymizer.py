"""Pseudonymisation locale et réversible avant tout envoi vers un modèle cloud.

1) Regex (IBAN, cartes, emails, téléphones, URLs avec jetons) : déterministe, toujours actif.
2) NER optionnelle via le modèle LOCAL (personnes, organisations, adresses).
Les jetons [PERSON_1], [IBAN_1]... sont restaurés dans la réponse du cloud.
"""
from __future__ import annotations

import re
from collections.abc import Awaitable, Callable

PATTERNS: list[tuple[str, re.Pattern[str]]] = [
    ("IBAN", re.compile(r"\b[A-Z]{2}\d{2}(?:\s?[A-Z0-9]{4}){2,7}(?:\s?[A-Z0-9]{1,4})?\b")),
    ("CARD", re.compile(r"\b(?:\d[ -]?){13,19}\b")),
    ("EMAIL", re.compile(r"\b[\w.+-]+@[\w-]+\.[\w.-]+\b")),
    ("URL", re.compile(r"https?://\S+[?&](?:token|key|sig|code)=\S+", re.I)),
    ("PHONE", re.compile(r"(?:\+\d{1,3}[\s.]?|\b0)[1-9](?:[\s.-]?\d{2}){4}\b")),
]

NerFn = Callable[[str], Awaitable[list[tuple[str, str]]]]  # texte -> [(entité, type)]


class Anonymizer:
    def __init__(self, ner: NerFn | None = None):
        self.ner = ner

    async def anonymize(self, texts: list[str]) -> tuple[list[str], dict[str, str]]:
        mapping: dict[str, str] = {}      # jeton -> valeur originale
        reverse: dict[str, str] = {}      # valeur -> jeton (même valeur = même jeton partout)
        counters: dict[str, int] = {}

        def token_for(value: str, kind: str) -> str:
            if value not in reverse:
                counters[kind] = counters.get(kind, 0) + 1
                tok = f"[{kind}_{counters[kind]}]"
                reverse[value], mapping[tok] = tok, value
            return reverse[value]

        out = []
        for text in texts:
            for kind, pat in PATTERNS:
                text = pat.sub(lambda m, k=kind: token_for(m.group(0), k), text)
            out.append(text)

        if self.ner:
            entities: list[tuple[str, str]] = []
            for text in out:
                entities += await self.ner(text)
            # les plus longues d'abord pour ne pas couper "Jean Dupont" en "Jean"
            for value, kind in sorted(set(entities), key=lambda e: -len(e[0])):
                if len(value) < 3 or value.startswith("["):
                    continue
                tok = token_for(value, kind.upper()[:12])
                out = [re.sub(rf"\b{re.escape(value)}\b", tok, t) for t in out]
        return out, mapping

    @staticmethod
    def restore(text: str, mapping: dict[str, str]) -> str:
        for tok, value in mapping.items():
            text = text.replace(tok, value)
        return text

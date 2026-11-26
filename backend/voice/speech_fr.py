"""Texte -> français parlé, juste avant la synthèse vocale.

Sans ça, Kokoro lit « -142 € » comme « cent quarante-deux euros » : le signe moins disparaît,
ce qui inverse le sens d'une alerte de trésorerie.
"""
from __future__ import annotations

import re
from datetime import date

from num2words import num2words

MONTHS = ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre",
          "novembre", "décembre"]
_MINUS = r"[-−–]"
_AMOUNT = re.compile(rf"(?P<neg>{_MINUS}\s?)?(?P<int>\d{{1,3}}(?:[  .]\d{{3}})*|\d+)(?:,(?P<dec>\d{{1,2}}))?\s?(?:€|EUR\b|euros?\b)")
_DATE = re.compile(r"\b(?P<d>[0-3]?\d)/(?P<m>[01]?\d)(?:/(?P<y>\d{2,4}))?\b")
_NEG_NUMBER = re.compile(rf"(?<![\w\d]){_MINUS}(?=\d)")
WORDS = [(re.compile(r"\bdashboard\b", re.I), "tableau de bord"), (re.compile(r"\bAkastan\b"), "Akastane")]


def _amount(m: re.Match) -> str:
    n = int(re.sub(r"[  .]", "", m["int"]))
    out = ("moins " if m["neg"] else "") + num2words(n, lang="fr") + (" euro" if n in (0, 1) else " euros")
    if m["dec"] and int(m["dec"]):
        out += " " + num2words(int(m["dec"].ljust(2, "0")), lang="fr")
    return out


def _date(m: re.Match) -> str:
    d, mo = int(m["d"]), int(m["m"])
    try:
        date(2024, mo, d)           # année bissextile : le 29/02 reste valide
    except ValueError:
        return m[0]
    return f"{'premier' if d == 1 else d} {MONTHS[mo - 1]}" + (f" {m['y']}" if m["y"] else "")


_STAGE = re.compile(r"\*[^*\n]{1,40}\*|\[[^\]\n]{1,40}\]")   # « *raccrocher* », « [pause] » : jamais lus


def to_spoken(text: str) -> str:
    text = _STAGE.sub("", text)
    text = _AMOUNT.sub(_amount, text)
    text = _DATE.sub(_date, text)
    text = _NEG_NUMBER.sub("moins ", text)
    for pat, rep in WORDS:
        text = pat.sub(rep, text)
    return text


async def spoken_fr(text: str, text_type=None) -> str:
    """Signature attendue par les text_transforms de Pipecat."""
    return to_spoken(text)

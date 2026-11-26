"""Règles financières déterministes (0 token).

DSP2 n'expose pas les "prélèvements à venir" : on les reconstruit à partir
1) des transactions `pending` renvoyées par la banque,
2) des prélèvements récurrents détectés dans l'historique (même contrepartie, montant stable, cadence régulière).
"""
from __future__ import annotations

import calendar
import re
import statistics
from dataclasses import dataclass, field
from datetime import date, timedelta

from domain import Alert, Level, Sensitivity


@dataclass(frozen=True)
class Transaction:
    id: str
    booked: date
    amount: float               # négatif = débit
    label: str
    pending: bool = False


@dataclass(frozen=True)
class RecurringDebit:
    label: str
    amount: float               # négatif
    period_days: int
    last_date: date
    next_date: date
    months: int = 0             # >0 : cadence calendaire (même jour du mois), sinon période en jours

    def step(self, d: date) -> date:
        return add_months(d, self.months, self.last_date.day) if self.months else d + timedelta(days=self.period_days)


def add_months(d: date, months: int, day: int | None = None) -> date:
    m = d.month - 1 + months
    y, m = d.year + m // 12, m % 12 + 1
    return date(y, m, min(day or d.day, calendar.monthrange(y, m)[1]))


@dataclass
class Projection:
    account_id: str
    balance: float
    balance_includes_pending: bool
    upcoming: list[tuple[date, float, str]] = field(default_factory=list)  # (date, montant, libellé)
    threshold: float = 0.0

    @property
    def projected(self) -> float:
        return self.balance + sum(a for _, a, _ in self.upcoming)

    def first_breach(self, limit: float) -> date | None:
        """Première date où le solde courant passe sous `limit`."""
        running = self.balance
        for d, amount, _ in sorted(self.upcoming):
            running += amount
            if running < limit:
                return d
        return None


_NOISE = re.compile(r"[\d/*#.:\-]+|\b(prlv|sepa|cb|carte|ech|prel(?:evement)?|du|le|de)\b", re.I)


def normalize_label(label: str) -> str:
    return " ".join(_NOISE.sub(" ", label.lower()).split())[:40]


def detect_recurring(transactions: list[Transaction], min_occurrences: int = 2) -> list[RecurringDebit]:
    groups: dict[str, list[Transaction]] = {}
    for t in transactions:
        if t.amount < 0 and not t.pending:
            key = normalize_label(t.label)
            if key:
                groups.setdefault(key, []).append(t)

    found: list[RecurringDebit] = []
    for key, txs in groups.items():
        if len(txs) < min_occurrences:
            continue
        txs.sort(key=lambda t: t.booked)
        intervals = [(b.booked - a.booked).days for a, b in zip(txs, txs[1:])]
        period = int(statistics.median(intervals))
        if not (6 <= period <= 8 or 26 <= period <= 35 or 85 <= period <= 95):
            continue
        if any(abs(i - period) > max(3, period * 0.15) for i in intervals):
            continue
        amounts = [t.amount for t in txs]
        median_amount = statistics.median(amounts)
        if any(abs(a - median_amount) > abs(median_amount) * 0.25 for a in amounts):
            continue
        last = txs[-1]
        months = 1 if 26 <= period <= 35 else 3 if 85 <= period <= 95 else 0
        nxt = add_months(last.booked, months) if months else last.booked + timedelta(days=period)
        found.append(RecurringDebit(key, round(median_amount, 2), period, last.booked, nxt, months))
    return found


def project(
    account_id: str,
    balance: float,
    transactions: list[Transaction],
    today: date,
    horizon_days: int,
    threshold: float,
    balance_includes_pending: bool = False,
) -> Projection:
    proj = Projection(account_id, balance, balance_includes_pending, threshold=threshold)
    end = today + timedelta(days=horizon_days)

    pending = [t for t in transactions if t.pending and t.amount < 0]
    if not balance_includes_pending:
        for t in pending:
            proj.upcoming.append((max(t.booked, today), t.amount, t.label))
    pending_keys = {normalize_label(t.label) for t in pending}

    for r in detect_recurring(transactions):
        if r.label in pending_keys:          # déjà compté via pending
            continue
        nxt = r.next_date
        while nxt < today:                   # échéance manquée dans l'historique -> on décale
            nxt = r.step(nxt)
        while nxt <= end:
            proj.upcoming.append((nxt, r.amount, f"{r.label} (récurrent)"))
            nxt = r.step(nxt)
    proj.upcoming.sort()
    return proj


def treasury_alert(p: Projection, today: date, currency: str = "EUR", critical_days: int = 3) -> Alert | None:
    """solde_actuel - prélèvements_à_venir < seuil -> alerte. Passe sous 0 à ≤ `critical_days` -> CALL."""
    if p.projected >= p.threshold:
        return None
    zero_day = p.first_breach(0.0)
    if zero_day is not None and (zero_day - today).days <= critical_days:
        level = Level.CALL
        when = "aujourd'hui" if zero_day == today else f"le {zero_day:%d/%m}"
        title = f"Découvert imminent {when}"
    else:
        level = Level.NOTIFY
        title = "Trésorerie sous le seuil de sécurité"
    lines = [f"Solde actuel : {p.balance:.2f} {currency}",
             f"Projeté : {p.projected:.2f} {currency} (seuil {p.threshold:.0f})", "Échéances :"]
    lines += [f"- {d:%d/%m} {a:.2f} {label}" for d, a, label in p.upcoming[:10]]
    return Alert(
        topic=f"bank:treasury:{p.account_id}",
        level=level,
        title=title,
        public_title="Alerte trésorerie (détails sur le dashboard)",
        body="\n".join(lines),
        source="bank",
        sensitivity=Sensitivity.SENSITIVE,
        reason="rule:treasury",
        origin="rule:treasury",
    )

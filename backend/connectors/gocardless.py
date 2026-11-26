"""Banque via GoCardless Bank Account Data (DSP2, lecture seule).

Attention aux limites DSP2 : la plupart des banques n'autorisent que ~4 accès/jour/compte/endpoint
sans présence de l'utilisateur -> poll_bank_min = 360 par défaut. Le consentement (EUA) expire
(90 jours en général) : un 401/403 déclenche une alerte "reconnecte ta banque".
"""
from __future__ import annotations

import logging
import time
from datetime import date, datetime, timedelta
from typing import Any
from zoneinfo import ZoneInfo

import httpx

from actions.registry import ActionRegistry, ActionSpec, Policy
from config import Settings
from connectors.base import Connector, ConnectorError
from db import Database
from domain import Event, Sensitivity
from watcher import finance

log = logging.getLogger("akastan.bank")
BASE = "https://bankaccountdata.gocardless.com/api/v2"
# Soldes "booked" (hors pending) en priorité : on retranche ensuite nous-mêmes les opérations en attente.
BOOKED_TYPES = ("interimBooked", "closingBooked", "expected")
AVAILABLE_TYPES = ("interimAvailable", "closingAvailable", "forwardAvailable")


class GoCardlessConnector(Connector):
    name = "bank"

    def __init__(self, settings: Settings, db: Database):
        self.s = settings
        self.db = db
        self.poll_minutes = settings.poll_bank_min
        self.http = httpx.AsyncClient(base_url=BASE, timeout=30)
        self.projections: list[finance.Projection] = []
        self._balances: dict[str, float] = {}

    @property
    def enabled(self) -> bool:
        return bool(self.s.gocardless_secret_id and self.s.gocardless_secret_key and self.s.gocardless_account_ids)

    async def _token(self) -> str:
        tok = await self.db.kv_get("gocardless:token")
        now = time.time()
        if tok.get("access") and tok.get("access_exp", 0) > now + 60:
            return tok["access"]
        if tok.get("refresh") and tok.get("refresh_exp", 0) > now + 60:
            r = await self.http.post("/token/refresh/", json={"refresh": tok["refresh"]})
        else:
            r = await self.http.post("/token/new/", json={"secret_id": self.s.gocardless_secret_id,
                                                          "secret_key": self.s.gocardless_secret_key})
        r.raise_for_status()
        data = r.json()
        tok["access"], tok["access_exp"] = data["access"], now + data["access_expires"]
        if "refresh" in data:
            tok["refresh"], tok["refresh_exp"] = data["refresh"], now + data["refresh_expires"]
        await self.db.kv_set("gocardless:token", tok)
        return tok["access"]

    async def _get(self, path: str) -> dict[str, Any]:
        r = await self.http.get(path, headers={"Authorization": f"Bearer {await self._token()}"})
        if r.status_code == 429:
            raise ConnectorError(f"limite DSP2 atteinte ({r.headers.get('HTTP_X_RATELIMIT_ACCOUNT_SUCCESS_RESET', '?')}s)")
        if r.status_code in (401, 403):
            raise PermissionError(r.text[:300])
        r.raise_for_status()
        return r.json()

    async def poll(self) -> list[Event]:
        events: list[Event] = []
        projections: list[finance.Projection] = []
        today = datetime.now(ZoneInfo(self.s.timezone)).date()
        for acc in self.s.gocardless_account_ids:
            try:
                bal = await self._get(f"/accounts/{acc}/balances/")
                txs = await self._get(f"/accounts/{acc}/transactions/?date_from={today - timedelta(days=120)}")
            except PermissionError as exc:
                events.append(Event(
                    source="bank", kind="consent_expired", external_id=acc, revision=str(today),
                    title="Accès bancaire expiré : reconnecte ta banque (consentement DSP2)", body=str(exc),
                    topic=f"bank:consent:{acc}", data={"force_level": "NOTIFY",
                                                      "public_title": "Accès bancaire à renouveler"}))
                continue
            except ConnectorError as exc:
                log.warning("banque %s : %s", acc, exc)
                continue

            balance, includes_pending = _pick_balance(bal.get("balances", []))
            transactions = _parse_transactions(txs.get("transactions", {}))
            self._balances[acc] = balance
            projections.append(finance.project(acc, balance, transactions, today, self.s.treasury_horizon_days,
                                               self.s.treasury_threshold, includes_pending))
            for t in transactions:
                if t.pending:
                    continue
                events.append(Event(
                    source="bank", kind="transaction", external_id=t.id,
                    title=f"{t.amount:+.2f} {self.s.currency} — {t.label}",
                    occurred_at=datetime.combine(t.booked, datetime.min.time(), ZoneInfo(self.s.timezone)),
                    sensitivity=Sensitivity.SENSITIVE,
                    data={"amount": t.amount, "public_title": "Nouvelle opération bancaire"}))
        self.projections = projections
        await self.db.kv_set("bank:snapshot", {**await self.snapshot(), "polled_at": time.time()})
        # On ne soumet au Vigile que les opérations récentes (le premier poll ramène 120 jours d'historique).
        cutoff = datetime.now(ZoneInfo(self.s.timezone)) - timedelta(days=3)
        return [e for e in events if e.kind != "transaction" or e.occurred_at >= cutoff]

    async def snapshot(self) -> dict[str, Any]:
        if not self.projections:  # après un redémarrage : dernier état connu (évite de griller un appel DSP2)
            return await self.db.kv_get("bank:snapshot", {"accounts": []})
        return {"accounts": [
            {"account_id": p.account_id, "balance": p.balance, "projected": round(p.projected, 2),
             "threshold": p.threshold,
             "upcoming": [{"date": d.isoformat(), "amount": a, "label": label} for d, a, label in p.upcoming]}
            for p in self.projections]}

    def register_actions(self, registry: ActionRegistry) -> None:
        async def summary(_: dict) -> dict:
            return await self.snapshot()
        registry.register(ActionSpec("bank.summary", "Soldes, solde projeté et prélèvements à venir.",
                                     summary, Policy.AUTONOMOUS))

    async def aclose(self) -> None:
        await self.http.aclose()


def _pick_balance(balances: list[dict]) -> tuple[float, bool]:
    by_type = {b.get("balanceType"): float(b["balanceAmount"]["amount"]) for b in balances}
    for t in BOOKED_TYPES:
        if t in by_type:
            return by_type[t], False
    for t in AVAILABLE_TYPES:
        if t in by_type:
            return by_type[t], True
    if balances:
        return float(balances[0]["balanceAmount"]["amount"]), True
    raise ConnectorError("aucun solde renvoyé")


def _parse_transactions(payload: dict) -> list[finance.Transaction]:
    out: list[finance.Transaction] = []
    for pending, key in ((False, "booked"), (True, "pending")):
        for t in payload.get(key, []):
            d = t.get("bookingDate") or t.get("valueDate")
            label = (t.get("creditorName") or t.get("debtorName") or t.get("remittanceInformationUnstructured")
                     or " ".join(t.get("remittanceInformationUnstructuredArray", [])) or "?")
            tid = t.get("transactionId") or t.get("internalTransactionId") or f"{d}:{t['transactionAmount']['amount']}:{label}"
            out.append(finance.Transaction(
                id=str(tid), booked=date.fromisoformat(d) if d else date.today(),
                amount=float(t["transactionAmount"]["amount"]), label=label[:120], pending=pending))
    return out

from datetime import date, timedelta

from domain import Level
from watcher.finance import Transaction, detect_recurring, project, treasury_alert

TODAY = date(2026, 11, 23)


def monthly(label: str, amount: float, last: date, n: int = 3) -> list[Transaction]:
    return [Transaction(f"{label}{i}", last - timedelta(days=30 * i), amount, label) for i in range(n)]


def test_detects_monthly_debit_with_noisy_labels():
    txs = [Transaction("1", date(2026, 8, 5), -850.0, "PRLV SEPA LOYER 08/2026"),
           Transaction("2", date(2026, 9, 5), -850.0, "PRLV SEPA LOYER 09/2026"),
           Transaction("3", date(2026, 10, 5), -850.0, "PRLV SEPA LOYER 10/2026")]
    rec = detect_recurring(txs)
    assert len(rec) == 1
    assert rec[0].amount == -850.0 and rec[0].next_date == date(2026, 11, 5)


def test_irregular_amounts_are_not_recurring():
    txs = [Transaction("1", date(2026, 9, 1), -20.0, "Boulangerie"),
           Transaction("2", date(2026, 10, 1), -95.0, "Boulangerie")]
    assert detect_recurring(txs) == []


def test_projection_includes_pending_and_recurring():
    txs = monthly("Netflix", -15.0, TODAY - timedelta(days=27)) + [
        Transaction("p1", TODAY, -100.0, "Amazon", pending=True)]
    p = project("A", 500.0, txs, TODAY, horizon_days=10, threshold=200)
    assert p.projected == 500 - 100 - 15


def test_balance_including_pending_not_double_counted():
    txs = [Transaction("p1", TODAY, -100.0, "Amazon", pending=True)]
    p = project("A", 400.0, txs, TODAY, 10, 200, balance_includes_pending=True)
    assert p.projected == 400


def test_alert_levels():
    ok = project("A", 1000.0, monthly("Loyer", -500.0, TODAY - timedelta(days=28)), TODAY, 10, 200)
    assert treasury_alert(ok, TODAY) is None

    low = project("A", 600.0, monthly("Loyer", -500.0, TODAY - timedelta(days=22)), TODAY, 10, 200)
    a = treasury_alert(low, TODAY)
    assert a and a.level == Level.NOTIFY  # sous le seuil mais pas de découvert

    critical = project("A", 300.0, monthly("Loyer", -500.0, TODAY - timedelta(days=28)), TODAY, 10, 200)
    a = treasury_alert(critical, TODAY)
    assert a and a.level == Level.CALL   # découvert dans 2 jours
    assert "300" not in (a.public_title or "")  # rien de chiffré dans la version externe

"""Relier un compte bancaire via GoCardless Bank Account Data.

  uv run python -m scripts.gocardless_link institutions FR          # trouver l'id de ta banque
  uv run python -m scripts.gocardless_link link BOURSORAMA_BOUSFRPP  # ouvre le lien de consentement
  uv run python -m scripts.gocardless_link accounts <requisition_id> # récupère les account ids
Puis renseigner AKASTAN_GOCARDLESS_ACCOUNT_IDS='["id1","id2"]' dans .env.
"""
import sys

import httpx

from config import get_settings

BASE = "https://bankaccountdata.gocardless.com/api/v2"


def token(http: httpx.Client) -> str:
    s = get_settings()
    r = http.post(f"{BASE}/token/new/", json={"secret_id": s.gocardless_secret_id, "secret_key": s.gocardless_secret_key})
    r.raise_for_status()
    return r.json()["access"]


def main() -> None:
    cmd, arg = sys.argv[1], sys.argv[2]
    with httpx.Client(timeout=30) as http:
        h = {"Authorization": f"Bearer {token(http)}"}
        if cmd == "institutions":
            for i in http.get(f"{BASE}/institutions/", params={"country": arg}, headers=h).json():
                print(f"{i['id']:40} {i['name']}  (historique {i['transaction_total_days']} j)")
        elif cmd == "link":
            agreement = http.post(f"{BASE}/agreements/enduser/", headers=h, json={
                "institution_id": arg, "max_historical_days": 180, "access_valid_for_days": 180,
                "access_scope": ["balances", "details", "transactions"]})
            agreement.raise_for_status()
            req = http.post(f"{BASE}/requisitions/", headers=h, json={
                "redirect": "http://localhost:8310/", "institution_id": arg,
                "agreement": agreement.json()["id"], "user_language": "FR"})
            req.raise_for_status()
            print("Ouvre ce lien pour donner ton consentement :", req.json()["link"])
            print("Puis : uv run python -m scripts.gocardless_link accounts", req.json()["id"])
        elif cmd == "accounts":
            print(http.get(f"{BASE}/requisitions/{arg}/", headers=h).json().get("accounts"))


if __name__ == "__main__":
    main()

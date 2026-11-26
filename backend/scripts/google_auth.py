"""Autorisation OAuth Google (une seule fois, sur ta machine).

1. Console Google Cloud > APIs : activer Gmail API + Google Calendar API.
2. Créer un identifiant OAuth "Application de bureau", télécharger credentials.json dans backend/data/.
3. uv run python -m scripts.google_auth  -> crée data/google_token.json (refresh token).
"""
from pathlib import Path

from google_auth_oauthlib.flow import InstalledAppFlow

from connectors.google_auth import SCOPES

DATA = Path(__file__).resolve().parents[1] / "data"

if __name__ == "__main__":
    flow = InstalledAppFlow.from_client_secrets_file(str(DATA / "credentials.json"), SCOPES)
    creds = flow.run_local_server(port=0, access_type="offline", prompt="consent")
    (DATA / "google_token.json").write_text(creds.to_json())
    print("OK -> data/google_token.json")

"""GitHub : notifications (polling conditionnel, gratuit en 304) + webhooks signés + actions."""
from __future__ import annotations

import hashlib
import hmac
from typing import Any

import httpx

from actions.registry import ActionRegistry, ActionSpec, Policy
from config import Settings
from connectors.base import Connector
from domain import Event, Sensitivity

API = "https://api.github.com"
IMPORTANT_REASONS = {"review_requested", "mention", "assign", "security_alert", "ci_activity", "author"}


def verify_signature(secret: str, body: bytes, header: str | None) -> bool:
    if not header or not header.startswith("sha256="):
        return False
    expected = hmac.new(secret.encode(), body, hashlib.sha256).hexdigest()
    return hmac.compare_digest(expected, header.removeprefix("sha256="))


class GitHubConnector(Connector):
    name = "github"

    def __init__(self, settings: Settings):
        self.s = settings
        self.poll_minutes = settings.poll_github_min
        self.http = httpx.AsyncClient(base_url=API, timeout=30, headers={
            "Accept": "application/vnd.github+json", "X-GitHub-Api-Version": "2022-11-28",
            **({"Authorization": f"Bearer {settings.github_token}"} if settings.github_token else {})})
        self._last_modified: str | None = None
        self._notifications: list[dict] = []
        self._visibility: dict[str, bool] = {}

    @property
    def enabled(self) -> bool:
        return bool(self.s.github_token)

    async def poll(self) -> list[Event]:
        headers = {"If-Modified-Since": self._last_modified} if self._last_modified else {}
        r = await self.http.get("/notifications", headers=headers, params={"per_page": 50})
        if r.status_code == 304:
            return []
        r.raise_for_status()
        self._last_modified = r.headers.get("Last-Modified")
        self._notifications = r.json()
        return [self._from_notification(n) for n in self._notifications]

    def _from_notification(self, n: dict) -> Event:
        repo = n["repository"]
        return Event(
            source="github", kind="notification", external_id=n["id"], revision=n["updated_at"],
            title=f"[{repo['full_name']}] {n['subject']['title']}",
            body=f"{n['subject']['type']} — raison : {n['reason']}",
            sensitivity=Sensitivity.SENSITIVE if repo.get("private") else Sensitivity.STANDARD,
            topic=f"github:{repo['full_name']}:{n['subject'].get('url') or n['id']}",
            data={"repo": repo["full_name"], "reason": n["reason"], "type": n["subject"]["type"],
                  **({} if n["reason"] in IMPORTANT_REASONS else {"force_level": "DASHBOARD"})})

    def events_from_webhook(self, event_type: str, payload: dict) -> list[Event]:
        """Traduit les webhooks utiles en Events. Les autres sont ignorés (0 token)."""
        repo = payload.get("repository", {})
        full = repo.get("full_name", "?")
        sens = Sensitivity.SENSITIVE if repo.get("private") else Sensitivity.STANDARD
        action = payload.get("action", "")

        if event_type == "workflow_run" and action == "completed":
            run = payload["workflow_run"]
            if run.get("conclusion") not in ("failure", "timed_out"):
                return []
            mine = run.get("actor", {}).get("login") == self.s.github_login
            return [Event(source="github", kind="ci_failure", external_id=str(run["id"]),
                          title=f"[{full}] CI en échec : {run['name']} sur {run['head_branch']}",
                          body=run.get("html_url", ""), sensitivity=sens,
                          topic=f"github:{full}:ci:{run['head_branch']}",
                          data={"repo": full, "reason": "ci_failure",
                                **({} if mine else {"force_level": "DASHBOARD"})})]
        if event_type == "pull_request" and action == "review_requested":
            pr = payload["pull_request"]
            if payload.get("requested_reviewer", {}).get("login") != self.s.github_login:
                return []
            return [Event(source="github", kind="review_requested", external_id=str(pr["id"]),
                          revision=pr["updated_at"], title=f"[{full}] Review demandée : {pr['title']}",
                          body=pr.get("html_url", ""), sensitivity=sens, topic=f"github:{full}:pr:{pr['number']}",
                          data={"repo": full, "reason": "review_requested"})]
        if event_type == "issues" and action in ("opened", "assigned"):
            issue = payload["issue"]
            return [Event(source="github", kind=f"issue_{action}", external_id=str(issue["id"]),
                          revision=issue["updated_at"], title=f"[{full}] Issue {action} : {issue['title']}",
                          body=(issue.get("body") or "")[:500], sensitivity=sens,
                          topic=f"github:{full}:issue:{issue['number']}", data={"repo": full})]
        if event_type in ("dependabot_alert", "secret_scanning_alert", "code_scanning_alert") and action == "created":
            alert = payload["alert"]
            return [Event(source="github", kind="security_alert", external_id=f"{event_type}:{alert['number']}",
                          title=f"[{full}] Alerte sécurité ({event_type})", body=alert.get("html_url", ""),
                          sensitivity=sens, data={"repo": full, "reason": "security_alert",
                                                  "force_level": "NOTIFY"})]
        return []

    async def snapshot(self) -> dict[str, Any]:
        return {"notifications": [
            {"id": n["id"], "repo": n["repository"]["full_name"], "title": n["subject"]["title"],
             "type": n["subject"]["type"], "reason": n["reason"], "updated_at": n["updated_at"]}
            for n in self._notifications[:20]]}

    async def _is_private(self, repo: str) -> bool:
        if repo not in self._visibility:
            r = await self.http.get(f"/repos/{repo}")
            r.raise_for_status()
            self._visibility[repo] = bool(r.json().get("private"))
        return self._visibility[repo]

    def register_actions(self, registry: ActionRegistry) -> None:
        async def public_needs_approval(p: dict) -> Policy:
            return Policy.AUTONOMOUS if await self._is_private(p["repo"]) else Policy.APPROVAL

        async def comment(p: dict) -> dict:
            r = await self.http.post(f"/repos/{p['repo']}/issues/{p['number']}/comments", json={"body": p["body"]})
            r.raise_for_status()
            return {"url": r.json()["html_url"]}

        async def create_issue(p: dict) -> dict:
            r = await self.http.post(f"/repos/{p['repo']}/issues",
                                     json={"title": p["title"], "body": p.get("body", ""),
                                           "labels": p.get("labels", [])})
            r.raise_for_status()
            return {"url": r.json()["html_url"]}

        async def mark_read(p: dict) -> dict:
            r = await self.http.patch(f"/notifications/threads/{p['thread_id']}")
            r.raise_for_status()
            return {"ok": True}

        repo = {"type": "string", "description": "owner/name"}
        registry.register(ActionSpec(
            "github.comment", "Commenter une issue/PR (validation si repo public).", comment, public_needs_approval,
            {"type": "object", "required": ["repo", "number", "body"],
             "properties": {"repo": repo, "number": {"type": "integer"}, "body": {"type": "string"}}},
            lambda p: f"Commenter {p['repo']}#{p['number']} :\n{p['body'][:400]}"))
        registry.register(ActionSpec(
            "github.create_issue", "Créer une issue (validation si repo public).", create_issue, public_needs_approval,
            {"type": "object", "required": ["repo", "title"], "properties": {
                "repo": repo, "title": {"type": "string"}, "body": {"type": "string"},
                "labels": {"type": "array", "items": {"type": "string"}}}},
            lambda p: f"Créer l'issue « {p['title']} » sur {p['repo']}"))
        registry.register(ActionSpec(
            "github.mark_read", "Marquer une notification comme lue.", mark_read, Policy.AUTONOMOUS,
            {"type": "object", "required": ["thread_id"], "properties": {"thread_id": {"type": "string"}}}))

    async def aclose(self) -> None:
        await self.http.aclose()

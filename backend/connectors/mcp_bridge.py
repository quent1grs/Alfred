"""Extension par MCP : chaque serveur MCP déclaré devient un connecteur.

mcp_servers.json :
{
  "servers": {
    "notion": {
      "command": "npx", "args": ["-y", "@notionhq/notion-mcp-server"], "env": {"NOTION_TOKEN": "..."},
      "sensitivity": "SENSITIVE",
      "autonomous_tools": ["search"],              # tout le reste = validation humaine
      "poll": {"tool": "search", "arguments": {"query": "assigned to me"}, "minutes": 30}
    }
  }
}
Les outils sont exposés au LLM sous le nom mcp.<serveur>.<outil>. Le capteur (optionnel) appelle
`poll.tool` et attend une liste JSON d'objets {id, title, body?, updated_at?}.
"""
from __future__ import annotations

import json
import logging
from contextlib import AsyncExitStack
from pathlib import Path
from typing import Any

from mcp import ClientSession, StdioServerParameters
from mcp.client.stdio import stdio_client

from actions.registry import ActionRegistry, ActionSpec, Policy
from connectors.base import Connector
from domain import Event, Sensitivity

log = logging.getLogger("akastan.mcp")


def _attr(obj: Any, *names: str, default: Any = None) -> Any:
    """Compatibilité SDK MCP v1 (camelCase) / v2 (snake_case)."""
    for n in names:
        if hasattr(obj, n):
            return getattr(obj, n)
    return default


def _result_payload(result: Any) -> Any:
    structured = _attr(result, "structured_content", "structuredContent")
    if structured is not None:
        return structured
    texts = [c.text for c in _attr(result, "content", default=[]) if getattr(c, "type", "") == "text"]
    joined = "\n".join(texts)
    try:
        return json.loads(joined)
    except (json.JSONDecodeError, TypeError):
        return joined


class MCPServerConnector(Connector):
    def __init__(self, name: str, conf: dict[str, Any]):
        self.name = f"mcp:{name}"
        self.server = name
        self.conf = conf
        self.sensitivity = Sensitivity(conf.get("sensitivity", "SENSITIVE"))
        self.poll_conf = conf.get("poll")
        self.poll_minutes = (self.poll_conf or {}).get("minutes", 30)
        self._stack = AsyncExitStack()
        self.session: ClientSession | None = None
        self.tools: list[Any] = []

    @property
    def enabled(self) -> bool:
        return self.session is not None and self.poll_conf is not None

    async def start(self) -> None:
        from settings_store import resolve_env           # ${AKASTAN_MCP_…} -> valeur rangée dans .env
        params = StdioServerParameters(command=self.conf["command"], args=self.conf.get("args", []),
                                       env=resolve_env(self.conf.get("env")))
        read, write = await self._stack.enter_async_context(stdio_client(params))
        self.session = await self._stack.enter_async_context(ClientSession(read, write))
        await self.session.initialize()
        self.tools = (await self.session.list_tools()).tools
        log.info("MCP %s : %d outils", self.server, len(self.tools))

    async def call(self, tool: str, arguments: dict[str, Any]) -> Any:
        assert self.session is not None
        result = await self.session.call_tool(tool, arguments=arguments)
        if _attr(result, "is_error", "isError", default=False):
            raise RuntimeError(f"MCP {self.server}.{tool} : {_result_payload(result)}")
        return _result_payload(result)

    async def poll(self) -> list[Event]:
        assert self.poll_conf
        items = await self.call(self.poll_conf["tool"], self.poll_conf.get("arguments", {}))
        if isinstance(items, dict):
            items = items.get("items") or items.get("results") or []
        events = []
        for it in items if isinstance(items, list) else []:
            if not isinstance(it, dict) or "id" not in it:
                continue
            events.append(Event(source=self.name, kind="item", external_id=str(it["id"]),
                                revision=str(it.get("updated_at", "")), title=str(it.get("title", it["id"]))[:200],
                                body=str(it.get("body", ""))[:1000], sensitivity=self.sensitivity))
        return events

    def register_actions(self, registry: ActionRegistry) -> None:
        autonomous = set(self.conf.get("autonomous_tools", []))
        for tool in self.tools:
            def make(tool_name: str):
                async def handler(p: dict) -> Any:
                    return await self.call(tool_name, {k: v for k, v in p.items() if not k.startswith("_")})
                return handler
            registry.register(ActionSpec(
                name=f"mcp.{self.server}.{tool.name}",
                description=(tool.description or tool.name)[:1000],
                handler=make(tool.name),
                policy=Policy.AUTONOMOUS if tool.name in autonomous else Policy.APPROVAL,
                parameters=_attr(tool, "input_schema", "inputSchema", default={"type": "object", "properties": {}}),
            ))

    async def aclose(self) -> None:
        await self._stack.aclose()


async def load_mcp_connectors(path: Path) -> list[MCPServerConnector]:
    if not path.exists():
        return []
    servers = json.loads(path.read_text()).get("servers", {})
    out = []
    for name, conf in servers.items():
        c = MCPServerConnector(name, conf)
        try:
            await c.start()
            out.append(c)
        except Exception:
            log.exception("serveur MCP %s indisponible", name)
            await c.aclose()
    return out

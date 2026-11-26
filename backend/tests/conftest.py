import pytest

from config import Settings
from db import Database


@pytest.fixture
def settings(tmp_path) -> Settings:
    return Settings(_env_file=None, database_url=f"sqlite+aiosqlite:///{tmp_path}/t.db", quiet_hours=(0, 0),
                    google_token_file=tmp_path / "none.json", mcp_servers_file=tmp_path / "none.json")


@pytest.fixture
async def db(settings) -> Database:
    d = Database(settings.database_url)
    await d.create_all()
    yield d
    await d.engine.dispose()

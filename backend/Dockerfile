FROM python:3.12-slim
COPY --from=ghcr.io/astral-sh/uv:latest /uv /usr/local/bin/uv
WORKDIR /app
ENV UV_COMPILE_BYTECODE=1 UV_LINK_MODE=copy PYTHONUNBUFFERED=1
COPY pyproject.toml uv.lock* ./
RUN uv sync --no-dev --no-install-project
COPY . .
RUN useradd -m akastan && mkdir -p data && chown -R akastan /app/data
USER akastan
EXPOSE 8000
CMD ["uv", "run", "--no-dev", "uvicorn", "main:api", "--host", "0.0.0.0", "--port", "8000"]

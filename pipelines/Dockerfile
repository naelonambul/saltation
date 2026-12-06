# syntax=docker/dockerfile:1
FROM ghcr.io/astral-sh/uv:0.9.0-python3.14-bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends openjdk-17-jre-headless \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 10001 --create-home --user-group spark
ENV TZ=UTC
ENV UV_COMPILE_BYTECODE=1 UV_LINK_MODE=copy UV_PROJECT_ENVIRONMENT=/opt/venv PATH="/opt/venv/bin:${PATH}"
WORKDIR /app
COPY pyproject.toml uv.lock ./
RUN --mount=type=cache,target=/root/.cache/uv uv sync --frozen --no-dev --no-install-project
COPY saltation_pipelines saltation_pipelines
RUN --mount=type=cache,target=/root/.cache/uv uv sync --frozen --no-dev
USER 10001:10001
ENTRYPOINT ["python", "-m", "saltation_pipelines"]

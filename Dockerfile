# syntax=docker/dockerfile:1
# Weftcheck: the server with its dashboard, plus the CLI. Multi-stage; the runtime image has no shell and runs as a
# non-root user. Nothing secret is built in: credentials are entered in the dashboard and sealed in /data.

FROM node:26-bookworm-slim AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
RUN npm run build

FROM rust:1-bookworm AS rust
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p weftcheck-server -p weftcheck-cli \
 && mkdir -p /out/data/sqlite \
 && cp target/release/weftcheck-server target/release/weftcheck /out/

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=rust /out/weftcheck-server /out/weftcheck /usr/local/bin/
COPY --from=web /src/web/dist /usr/share/weftcheck/web
COPY --from=rust --chown=nonroot:nonroot /out/data /data
# The server refuses plain HTTP on a non-loopback address: set WEFTCHECK_BEHIND_PROXY=true and
# WEFTCHECK_PUBLIC_URL=https://… (see compose.yaml), or mount a certificate and set WEFTCHECK_TLS_CERT/KEY.
ENV WEFTCHECK_BIND=0.0.0.0:8080 \
    WEFTCHECK_DATA_DIR=/data \
    WEFTCHECK_WEB_DIR=/usr/share/weftcheck/web
USER nonroot
VOLUME ["/data"]
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 CMD ["/usr/local/bin/weftcheck-server", "health"]
ENTRYPOINT ["/usr/local/bin/weftcheck-server"]
CMD ["serve"]

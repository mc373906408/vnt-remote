FROM rust:1-bookworm AS rust
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY vendor vendor
COPY desktop/Cargo.toml desktop/
COPY desktop/src desktop/src

FROM rust AS signal-build
RUN cargo build --locked --release -p vnt-signal

FROM rust AS keyboard
RUN rustup target add wasm32-unknown-unknown && \
    cargo build --locked --release --target wasm32-unknown-unknown -p vnt-keymap && \
    cargo install wasm-bindgen-cli --locked --version 0.2.129 && \
    wasm-bindgen --target web --out-dir /generated target/wasm32-unknown-unknown/release/vnt_keymap.wasm

FROM node:24-bookworm-slim AS browser
WORKDIR /build/web
COPY web/package*.json ./
RUN npm ci --no-audit --no-fund
COPY web/index.html web/tsconfig.json web/vite.config.ts ./
COPY web/src ./src
COPY desktop/icons/64x64.png ../desktop/icons/
COPY --from=keyboard /generated src/generated
RUN npx vue-tsc --noEmit && npx vite build

FROM debian:bookworm-slim AS signal-runtime
RUN mkdir /data && chown 10001:10001 /data
USER 10001:10001
EXPOSE 8787
ENTRYPOINT ["/usr/local/bin/vnt-signal"]

FROM signal-runtime AS bundle-signal
COPY --chmod=0755 vnt-signal /usr/local/bin/vnt-signal

FROM signal-runtime AS signal
COPY --from=signal-build /build/target/release/vnt-signal /usr/local/bin/vnt-signal

FROM caddy:2-alpine AS web-runtime
COPY deploy/Caddyfile /etc/caddy/Caddyfile

FROM web-runtime AS bundle-web
COPY web/dist/index.html /srv/index.html
COPY web/dist/assets /srv/assets

FROM web-runtime AS web
COPY --from=browser /build/web/dist /srv

ARG RUST_VERSION
FROM rust:${RUST_VERSION}-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends xvfb xauth xdotool python3-pil fonts-dejavu-core libxkbcommon-x11-0 libx11-xcb1 libxi6 libxrandr2 libxcursor1 libgl1 libdbus-1-dev libudev-dev && rm -rf /var/lib/apt/lists/*
ENV CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
WORKDIR /src/desktop
COPY desktop/ /src/desktop/
COPY protocol/ /src/protocol/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/desktop/target \
    cargo build -j4 -p etphonehome-gui && cp target/debug/etphonehome-gui /usr/local/bin/
COPY ci/pictures.py /src/ci/
# the window runs as an ordinary user; it only writes ./pictures
RUN useradd -m pictures && chown pictures: /src/desktop
USER pictures

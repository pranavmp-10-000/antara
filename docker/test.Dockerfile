# Ubuntu image that runs the same checks as CI. Use it through scripts/test.sh.
FROM ubuntu:24.04

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl gcc git libc6-dev \
    && rm -rf /var/lib/apt/lists/*

ARG DENY_VERSION=0.22.3
RUN set -eu; \
    name="cargo-deny-${DENY_VERSION}-$(uname -m)-unknown-linux-musl"; \
    url="https://github.com/EmbarkStudios/cargo-deny/releases/download/${DENY_VERSION}/${name}.tar.gz"; \
    cd /tmp; \
    curl -fsSL "$url" -o deny.tar.gz; \
    echo "$(curl -fsSL "$url.sha256" | cut -d' ' -f1)  deny.tar.gz" | sha256sum -c -; \
    tar -xzf deny.tar.gz --strip-components=1 -C /usr/local/bin "${name}/cargo-deny"; \
    rm deny.tar.gz

# Match the host user so that the cache volume has the right owner.
ARG UID=1000
RUN userdel -r ubuntu 2>/dev/null || true; \
    useradd --create-home --uid "$UID" dev \
    && install -d -o dev /cache /src
USER dev
WORKDIR /src

ENV PATH=/home/dev/.cargo/bin:$PATH
COPY rust-toolchain.toml ./
RUN curl --proto '=https' -fsSL https://sh.rustup.rs \
    | sh -s -- -y --profile minimal --default-toolchain none \
    && rustup toolchain install

# Downloads and build output go to the volume; the source is mounted read-only.
ENV CARGO_HOME=/cache/cargo
COPY docker/checks.sh /usr/local/bin/checks
ENTRYPOINT ["checks"]

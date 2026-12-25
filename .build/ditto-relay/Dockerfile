FROM rust:1.99.0-trixie@sha256:81015672d6939b0265f09adf96d5de125482bb1330106076956b0518e74edc90 AS source
WORKDIR /src
RUN apt-get update \
    && apt-get install -y --no-install-recommends cmake \
    && rm -rf /var/lib/apt/lists/*
RUN git clone --branch v2.5.3 --depth 1 https://git.shakespeare.diy/npub1scvyzz02ayma34hesz62pdrd5nhsmxp74hjq8msmfs9khh3r3drsnw68d8/ditto-relay.git . \
    && test "$(git rev-parse HEAD)" = 7ec9216394841e9239831d5f17a21dee247c4304
COPY relay-url-aliases.patch umbrel-sync.patch landing-tor-tabs.patch /tmp/
COPY sync/ /src/src/umbrel_sync/
ENV CARGO_NET_GIT_FETCH_WITH_CLI=true
RUN git apply /tmp/relay-url-aliases.patch /tmp/umbrel-sync.patch /tmp/landing-tor-tabs.patch

FROM source AS test
RUN cargo +1.99.0 test --locked --lib umbrel_sync::

FROM source AS build
RUN cargo +1.99.0 build --release --locked --bin ditto-relay

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
LABEL org.opencontainers.image.revision="7ec9216394841e9239831d5f17a21dee247c4304"
RUN mkdir /data && chown 1000:1000 /data
COPY --from=build /src/target/release/ditto-relay /usr/local/bin/ditto-relay
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=build /src/LICENSE /usr/share/doc/ditto-relay/LICENSE
COPY docker-entrypoint.sh /usr/local/bin/docker-entrypoint.sh
USER 1000:1000
EXPOSE 13131
HEALTHCHECK NONE
VOLUME ["/data"]
ENTRYPOINT ["/usr/local/bin/docker-entrypoint.sh"]

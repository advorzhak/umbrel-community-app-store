FROM rust:1.99.0-bookworm@sha256:114c7a4425406451c2866b6aafe69fe29b1b298832db1277d411ac73c82d04d6 AS source
WORKDIR /src
RUN git clone --branch v2.5.2 --depth 1 https://git.shakespeare.diy/npub1scvyzz02ayma34hesz62pdrd5nhsmxp74hjq8msmfs9khh3r3drsnw68d8/ditto-relay.git . \
    && test "$(git rev-parse HEAD)" = 8d0dff52a644dfedd8ca503fa101d38ba87ed7ff
COPY relay-url-aliases.patch umbrel-sync.patch /tmp/
COPY sync/ /src/src/umbrel_sync/
ENV CARGO_NET_GIT_FETCH_WITH_CLI=true
RUN git apply /tmp/relay-url-aliases.patch /tmp/umbrel-sync.patch

FROM source AS test
RUN cargo +1.99.0 test --locked --lib umbrel_sync::

FROM source AS build
RUN cargo +1.99.0 build --release --locked --bin ditto-relay

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e
LABEL org.opencontainers.image.revision="8d0dff52a644dfedd8ca503fa101d38ba87ed7ff"
RUN mkdir /data && chown 1000:1000 /data
COPY --from=build /src/target/release/ditto-relay /usr/local/bin/ditto-relay
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=build /src/LICENSE /usr/share/doc/ditto-relay/LICENSE
COPY docker-entrypoint.sh /usr/local/bin/docker-entrypoint.sh
USER 1000:1000
EXPOSE 13131
VOLUME ["/data"]
ENTRYPOINT ["/usr/local/bin/docker-entrypoint.sh"]

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl libvips42t64 util-linux \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /opt/zulip
COPY attachment-storage.json /opt/zulip/attachment-storage.json
COPY start-listener.sh start-activity-worker.sh start-event-notice-worker.sh runtime-connections.sh /opt/zulip/
ENTRYPOINT ["/opt/zulip/start-listener.sh"]

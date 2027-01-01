FROM ubuntu:24.04

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates git openssh-client libgcc-s1 \
    && rm -rf /var/lib/apt/lists/* \
    && install -d -o 1000 -g 1000 -m 0700 /var/lib/morino /run/morino /workspaces

COPY --chmod=0755 morino-daemon /usr/local/bin/morino-daemon
COPY --chmod=0644 morino-daemon.build.json /usr/local/bin/morino-daemon.build.json
COPY licenses/ /usr/local/share/morino/licenses/

ENV HOME=/var/lib/morino \
    MORINO_UI_DATA_DIR=/var/lib/morino/data \
    MORINO_LOG_DIR=/var/lib/morino/logs
USER 1000:1000
STOPSIGNAL SIGTERM
HEALTHCHECK --interval=15s --timeout=4s --start-period=20s --retries=3 \
    CMD ["/usr/local/bin/morino-daemon", "health", "--socket", "/run/morino/daemon.sock"]
ENTRYPOINT ["/usr/local/bin/morino-daemon", "--unix-only", "--listen", "/run/morino/daemon.sock"]

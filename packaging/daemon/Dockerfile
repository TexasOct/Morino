FROM ubuntu:24.04

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates git openssh-client libgcc-s1 \
    && rm -rf /var/lib/apt/lists/* \
    && install -d -o 1000 -g 1000 -m 0700 /var/lib/octarium /run/octarium /workspaces

COPY --chmod=0755 octarium-daemon /usr/local/bin/octarium-daemon
COPY licenses/ /usr/local/share/octarium/licenses/

ENV HOME=/var/lib/octarium \
    OCTARIUM_UI_DATA_DIR=/var/lib/octarium/data \
    OCTARIUM_LOG_DIR=/var/lib/octarium/logs
USER 1000:1000
STOPSIGNAL SIGTERM
HEALTHCHECK --interval=15s --timeout=4s --start-period=20s --retries=3 \
    CMD ["/usr/local/bin/octarium-daemon", "health", "--socket", "/run/octarium/daemon.sock"]
ENTRYPOINT ["/usr/local/bin/octarium-daemon", "--unix-only", "--listen", "/run/octarium/daemon.sock"]

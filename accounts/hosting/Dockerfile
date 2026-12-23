# Build context contains this Dockerfile, start.sh and the Linux musl hx-server.
FROM alpine:3.23
RUN apk add --no-cache ca-certificates tzdata socat sqlite tar
RUN ln -sf /usr/share/zoneinfo/UTC /etc/localtime
COPY hx-server start.sh export.sh /usr/local/bin/
USER 65534:65534
ENV HOME=/data HX_STATE_DIR=/data/state TMPDIR=/tmp
WORKDIR /data
CMD ["/usr/local/bin/start.sh"]

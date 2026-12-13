# syntax=docker/dockerfile:1
FROM rust:1.99-alpine AS builder

# build-base, cmake and perl build the C the crypto crates carry; clang-libs
# is what the store's bindings generator looks for.
RUN apk add --no-cache musl-dev build-base cmake perl clang-libs ca-certificates

WORKDIR /app

COPY . .

RUN cargo build --release --locked

# The directories the image needs besides the binary, laid out as they will
# sit in it: copying their parent keeps each one's owner and mode, which
# copying a directory itself does not.
RUN mkdir -p /out/tmp /out/var/lib/storefront \
 && chown 10001:10001 /out/var/lib/storefront \
 && chmod 1777 /out/tmp

FROM scratch

COPY --from=builder /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=builder /app/target/release/storefront /usr/bin/storefront
# /tmp, and /var/lib/storefront: where the shop keeps its copy of the
# catalogue (`storefront.db` under the working directory). It fills again
# from the store when it is lost; a volume here spares a restart that wait.
COPY --from=builder /out/ /

USER 10001:10001
WORKDIR /var/lib/storefront

# Inside a container the shop is reached from outside it.
ENV HOST=0.0.0.0
EXPOSE 3457

ENTRYPOINT [ "storefront" ]

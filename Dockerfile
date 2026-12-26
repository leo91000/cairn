# syntax=docker/dockerfile:1
FROM node:24-bookworm-slim AS base
ENV PNPM_HOME=/pnpm
ENV PATH=$PNPM_HOME/bin:$PNPM_HOME:$PATH
RUN npm install --global pnpm@12.3.4
WORKDIR /app

FROM base AS build
COPY package.json pnpm-lock.yaml pnpm-workspace.yaml ./
RUN --mount=type=cache,id=pnpm-store,target=/pnpm/store pnpm install --frozen-lockfile
COPY apps/web ./apps/web
COPY packages/contracts ./packages/contracts
RUN pnpm build

# The manager also serves the Windows build of the same release to its nodes.
FROM rust:1.97.1-bookworm AS backend
RUN apt-get update && apt-get install -y --no-install-recommends clang libclang-dev g++-mingw-w64-x86-64-posix \
    && rm -rf /var/lib/apt/lists/* \
    && rustup target add x86_64-pc-windows-gnu \
    && mkdir /opt/mingw-static \
    && ln -s "$(x86_64-w64-mingw32-g++ -print-file-name=libstdc++.a)" "$(x86_64-w64-mingw32-g++ -print-file-name=libwinpthread.a)" /opt/mingw-static/
# Windows has no GNU C++ runtime. The linker finds only its static library here.
ENV CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS="-L native=/opt/mingw-static"
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY crates/code-mode/Cargo.toml ./crates/code-mode/Cargo.toml
COPY crates/contracts/Cargo.toml ./crates/contracts/Cargo.toml
COPY crates/direct-peer/Cargo.toml ./crates/direct-peer/Cargo.toml
COPY vendor ./vendor
COPY crates/installation/Cargo.toml ./crates/installation/Cargo.toml
COPY crates/installation-core/Cargo.toml ./crates/installation-core/Cargo.toml
COPY crates/beacon/Cargo.toml ./crates/beacon/Cargo.toml
COPY crates/protocol/Cargo.toml ./crates/protocol/Cargo.toml
COPY crates/plugin-api/Cargo.toml ./crates/plugin-api/Cargo.toml
COPY crates/plugin-host/Cargo.toml ./crates/plugin-host/Cargo.toml
COPY crates/plugin-runtime/Cargo.toml ./crates/plugin-runtime/Cargo.toml
COPY crates/node-gateway/Cargo.toml ./crates/node-gateway/Cargo.toml
COPY crates/node-transport/Cargo.toml ./crates/node-transport/Cargo.toml
COPY crates/rules-eval/Cargo.toml ./crates/rules-eval/Cargo.toml
# A separate dependency layer survives application edits in remote BuildKit
# caches. Cargo cache mounts alone do not persist on fresh GitHub runners.
# Cargo's package lock lives outside this mount. Serialize registry writers
# across build stages, including the independently pinned Firecracker toolchain.
RUN --mount=type=cache,id=cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    mkdir -p crates/code-mode/src crates/contracts/src crates/direct-peer/src crates/installation/src crates/installation/examples crates/installation/tests crates/installation-core/src crates/beacon/src crates/beacon/tests crates/protocol/src crates/plugin-api/src crates/plugin-host/src crates/plugin-runtime/src crates/node-gateway/src crates/node-transport/src crates/rules-eval/src \
    && printf '' > crates/code-mode/src/lib.rs \
    && printf '' > crates/contracts/src/lib.rs \
    && printf '' > crates/direct-peer/src/lib.rs \
    && printf '' > crates/installation-core/src/lib.rs \
    && printf '' > crates/node-gateway/src/lib.rs \
    && printf '' > crates/node-transport/src/lib.rs \
    && printf 'fn main() {}\n' > crates/node-gateway/src/main.rs \
    && printf '' > crates/plugin-api/src/lib.rs \
    && printf '' > crates/plugin-host/src/lib.rs \
    && printf '' > crates/plugin-runtime/src/lib.rs \
    && printf '' > crates/rules-eval/src/lib.rs \
    && printf 'fn main() {}\n' > crates/installation/src/main.rs \
    && printf 'fn main() {}\n' > crates/installation/examples/native_storage_qualifier.rs \
    && printf '' > crates/installation/tests/integration.rs \
    && printf '' > crates/installation/tests/cli_qualification.rs \
    && printf '' > crates/installation/tests/worker.rs \
    && printf '' > crates/installation/tests/project_measurement.rs \
    && printf '' > crates/installation/src/lib.rs \
    && printf 'fn main() {}\n' > crates/beacon/src/main.rs \
    && printf '' > crates/beacon/tests/integration.rs \
    && printf '' > crates/protocol/src/lib.rs \
    && printf '' > crates/beacon/src/lib.rs \
    && cargo build --locked --release --bin cairn \
    && cargo build --locked --release --target x86_64-pc-windows-gnu --bin cairn
COPY crates/code-mode/src ./crates/code-mode/src
COPY crates/contracts/src ./crates/contracts/src
COPY crates/direct-peer/src ./crates/direct-peer/src
COPY crates/installation-core/src ./crates/installation-core/src
COPY crates/plugin-api/src ./crates/plugin-api/src
COPY crates/plugin-host/src ./crates/plugin-host/src
COPY crates/plugin-runtime/src ./crates/plugin-runtime/src
COPY crates/rules-eval/src ./crates/rules-eval/src
COPY plugins ./plugins
COPY crates/installation/build.rs ./crates/installation/build.rs
COPY crates/installation/schemas ./crates/installation/schemas
COPY crates/installation/src ./crates/installation/src
COPY live/browser.py ./live/browser.py
COPY crates/node-transport/src ./crates/node-transport/src
COPY crates/protocol/src ./crates/protocol/src
# Not the macOS release files, which would rebuild everything below.
COPY deploy/nodes/*.py deploy/nodes/*.sh deploy/nodes/*.ps1 deploy/nodes/docker-administrator ./deploy/nodes/
RUN --mount=type=cache,id=cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    touch crates/code-mode/src/lib.rs crates/contracts/src/lib.rs crates/direct-peer/src/lib.rs crates/installation-core/src/lib.rs crates/installation/src/main.rs crates/installation/src/lib.rs crates/node-transport/src/lib.rs crates/protocol/src/lib.rs \
    crates/plugin-api/src/lib.rs crates/plugin-host/src/lib.rs crates/plugin-runtime/src/lib.rs crates/rules-eval/src/lib.rs && \
    cargo build --locked --release --bin cairn && cp target/release/cairn /usr/local/bin/cairn \
    && cargo build --locked --release --target x86_64-pc-windows-gnu --bin cairn \
    && ! x86_64-w64-mingw32-objdump -p target/x86_64-pc-windows-gnu/release/cairn.exe | grep -i 'DLL Name: lib' \
    && install -D -m 0644 target/x86_64-pc-windows-gnu/release/cairn.exe /usr/local/lib/cairn-windows/cairn.exe

# Beacon builds independently: no worker CLI, VM or kernel layers.
FROM rust:1.97.1-bookworm AS beacon-backend
ENV CARGO_BUILD_JOBS=4 CC_x86_64_unknown_linux_musl=musl-gcc
# The node gateway Beacon serves is static: it runs on any x86-64 Linux node.
RUN apt-get update && apt-get install -y --no-install-recommends musl-tools g++-mingw-w64-x86-64-posix \
    && rm -rf /var/lib/apt/lists/* \
    && ln -s /usr/include/linux /usr/include/x86_64-linux-musl/linux \
    && ln -s /usr/include/asm-generic /usr/include/x86_64-linux-musl/asm-generic \
    && ln -s /usr/include/x86_64-linux-gnu/asm /usr/include/x86_64-linux-musl/asm \
    && rustup target add x86_64-unknown-linux-musl x86_64-pc-windows-gnu
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY crates/code-mode/Cargo.toml ./crates/code-mode/Cargo.toml
COPY crates/contracts/Cargo.toml ./crates/contracts/Cargo.toml
COPY crates/direct-peer/Cargo.toml ./crates/direct-peer/Cargo.toml
COPY vendor ./vendor
COPY crates/installation/Cargo.toml ./crates/installation/Cargo.toml
COPY crates/installation-core/Cargo.toml ./crates/installation-core/Cargo.toml
COPY crates/beacon/Cargo.toml ./crates/beacon/Cargo.toml
COPY crates/protocol/Cargo.toml ./crates/protocol/Cargo.toml
COPY crates/plugin-api/Cargo.toml ./crates/plugin-api/Cargo.toml
COPY crates/plugin-host/Cargo.toml ./crates/plugin-host/Cargo.toml
COPY crates/plugin-runtime/Cargo.toml ./crates/plugin-runtime/Cargo.toml
COPY crates/node-gateway/Cargo.toml ./crates/node-gateway/Cargo.toml
COPY crates/node-transport/Cargo.toml ./crates/node-transport/Cargo.toml
COPY crates/rules-eval/Cargo.toml ./crates/rules-eval/Cargo.toml
RUN --mount=type=cache,id=cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    mkdir -p crates/code-mode/src crates/contracts/src crates/direct-peer/src crates/installation/src crates/installation/examples crates/installation/tests crates/installation-core/src crates/beacon/src crates/beacon/tests crates/protocol/src crates/plugin-api/src crates/plugin-host/src crates/plugin-runtime/src crates/node-gateway/src crates/node-transport/src crates/rules-eval/src \
    && printf '' > crates/code-mode/src/lib.rs \
    && printf '' > crates/contracts/src/lib.rs \
    && printf '' > crates/direct-peer/src/lib.rs \
    && printf '' > crates/installation-core/src/lib.rs \
    && printf '' > crates/node-gateway/src/lib.rs \
    && printf '' > crates/node-transport/src/lib.rs \
    && printf 'fn main() {}\n' > crates/node-gateway/src/main.rs \
    && printf '' > crates/plugin-api/src/lib.rs \
    && printf '' > crates/plugin-host/src/lib.rs \
    && printf '' > crates/plugin-runtime/src/lib.rs \
    && printf '' > crates/rules-eval/src/lib.rs \
    && printf 'fn main() {}\n' > crates/installation/src/main.rs \
    && printf '' > crates/installation/src/lib.rs \
    && printf 'fn main() {}\n' > crates/installation/examples/native_storage_qualifier.rs \
    && printf '' > crates/installation/tests/integration.rs \
    && printf '' > crates/installation/tests/cli_qualification.rs \
    && printf '' > crates/installation/tests/worker.rs \
    && printf '' > crates/installation/tests/project_measurement.rs \
    && printf 'fn main() {}\n' > crates/beacon/src/main.rs \
    && printf '' > crates/beacon/src/lib.rs \
    && printf '' > crates/beacon/tests/integration.rs \
    && printf '' > crates/protocol/src/lib.rs \
    && cargo build --locked --release --bin cairn-beacon \
    && cargo build --locked --release --target x86_64-unknown-linux-musl --bin cairn-node-gateway \
    && cargo build --locked --release --target x86_64-pc-windows-gnu --bin cairn-node-gateway
COPY crates/contracts/src ./crates/contracts/src
COPY crates/plugin-api/src ./crates/plugin-api/src
COPY crates/beacon/build.rs ./crates/beacon/build.rs
COPY crates/beacon/migrations ./crates/beacon/migrations
COPY crates/beacon/src ./crates/beacon/src
COPY crates/protocol/src ./crates/protocol/src
COPY crates/node-gateway/src ./crates/node-gateway/src
COPY crates/node-transport/src ./crates/node-transport/src
COPY deploy/installations ./deploy/installations
# Not the macOS release files, which would rebuild everything below.
COPY deploy/nodes/*.py deploy/nodes/*.sh deploy/nodes/*.ps1 deploy/nodes/docker-administrator ./deploy/nodes/
# Beacon serves the node gateway to machines added without a manager address.
RUN --mount=type=cache,id=cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    touch crates/contracts/src/lib.rs crates/plugin-api/src/lib.rs crates/beacon/src/main.rs crates/beacon/src/lib.rs crates/protocol/src/lib.rs \
    crates/node-gateway/src/main.rs crates/node-gateway/src/lib.rs crates/node-transport/src/lib.rs \
    && cargo build --locked --release --bin cairn-beacon \
    && cargo build --locked --release --target x86_64-unknown-linux-musl --bin cairn-node-gateway \
    && cargo build --locked --release --target x86_64-pc-windows-gnu --bin cairn-node-gateway \
    && ! x86_64-w64-mingw32-objdump -p target/x86_64-pc-windows-gnu/release/cairn-node-gateway.exe | grep -i 'DLL Name: lib' \
    && cp target/release/cairn-beacon /usr/local/bin/cairn-beacon \
    && install -D -m 0755 target/x86_64-unknown-linux-musl/release/cairn-node-gateway /usr/local/lib/cairn/cairn-node-gateway \
    && install -D -m 0644 target/x86_64-pc-windows-gnu/release/cairn-node-gateway.exe /usr/local/lib/cairn/cairn-node-gateway.exe

FROM debian:bookworm-slim AS beacon
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 1000 cairn && useradd --uid 1000 --gid cairn cairn
WORKDIR /app
COPY --from=beacon-backend /usr/local/bin/cairn-beacon /usr/local/bin/cairn-beacon
COPY --from=beacon-backend /usr/local/lib/cairn/ /usr/local/lib/cairn/
# Only release builds have the macOS gateway (macos-release.yaml). A pattern without
# a match would fail alone, so the README comes with it.
COPY --chmod=755 deploy/nodes/macos/README.md deploy/nodes/macos/cairn-node-gateway-macos-arm64* /usr/local/lib/cairn/
COPY --from=build /app/dist ./dist
ARG VCS_REF=development
ENV APP_COMMIT=$VCS_REF APP_RUNTIME_ID=$VCS_REF CAIRN_BEACON_LISTEN=0.0.0.0:4311 CAIRN_BEACON_WEB_DIR=/app/dist
USER cairn
EXPOSE 4311
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --start-interval=1s CMD curl --fail --silent --output /dev/null http://127.0.0.1:4311/health
CMD ["/usr/local/bin/cairn-beacon"]

# Keep native block discard pinned and tested; retain upstream seccomp policy.
FROM rust:1.97.0-bookworm AS firecracker
RUN apt-get update && apt-get install -y --no-install-recommends \
    musl-tools clang libclang-dev libseccomp-dev cmake && rm -rf /var/lib/apt/lists/* \
    && ln -s /usr/include/linux /usr/include/x86_64-linux-musl/linux \
    && ln -s /usr/include/asm-generic /usr/include/x86_64-linux-musl/asm-generic \
    && ln -s /usr/include/x86_64-linux-gnu/asm /usr/include/x86_64-linux-musl/asm
WORKDIR /firecracker
RUN curl -fsSL https://codeload.github.com/firecracker-microvm/firecracker/tar.gz/95f868c8e345b1cc8faccd1a3c910b4989dc3f58 -o /tmp/firecracker-source.tar.gz \
    && echo '27280787407229c412901dfcf74cd378f1336010e71050aba43ace51cd4a0f4f  /tmp/firecracker-source.tar.gz' | sha256sum -c - \
    && tar -xzf /tmp/firecracker-source.tar.gz --strip-components=1 \
    && rm /tmp/firecracker-source.tar.gz
# Native CI runs the async engine tests; build sandboxes may deny io_uring.
COPY deploy/microvm/firecracker-discard.patch /tmp/firecracker-discard.patch
RUN git apply /tmp/firecracker-discard.patch
RUN --mount=type=cache,id=cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=firecracker-git,target=/usr/local/cargo/git \
    cargo test --locked -p vmm --lib test_discard_range \
    && cargo test --locked -p vmm --lib test_parse_discard \
    && cargo test --locked -p vmm --lib test_new_all_features \
    && cargo build --locked --release --bin firecracker --target x86_64-unknown-linux-musl \
    && cp build/cargo_target/x86_64-unknown-linux-musl/release/firecracker /usr/local/bin/firecracker

FROM base AS runtime-base
ARG PLAYWRIGHT_VERSION=1.63.0
# OS libraries are shared by project-pinned browser versions in the persistent home.
# Keep this layer independent of application code and package versions.
RUN npm exec --yes --package="playwright@${PLAYWRIGHT_VERSION}" -- playwright install-deps chromium firefox webkit \
    && rm -rf /var/lib/apt/lists/* /root/.npm
ENV HOST=0.0.0.0 PORT=4310 DATA_DIR=/data AGENT_HOME=/home/node WORKSPACE_ROOTS=/workspaces
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl wget git git-lfs openssh-client python3 python3-aiohttp awscli build-essential bubblewrap socat \
    binutils zip unzip xz-utils zstd bzip2 rsync file less tree sqlite3 postgresql-client util-linux \
    dnsutils iproute2 iputils-ping netcat-openbsd procps lsof strace patch diffutils \
    pkg-config libssl-dev libffi-dev ninja-build poppler-utils imagemagick ffmpeg xvfb \
    && rm -rf /var/lib/apt/lists/*
# Resolve stable tool versions before building, then validate this exact image.
ARG GH_VERSION
ARG CODEX_VERSION
ARG CLAUDE_VERSION
ARG OPENCODE_VERSION
ARG ANTIGRAVITY_VERSION
ARG ANTIGRAVITY_URL
ARG ANTIGRAVITY_SHA512
ARG PATCHRIGHT_VERSION
ARG CHROME_VERSION
ARG CHROME_URL
ARG CHROME_SHA256
ARG TARGETARCH
RUN test -n "$CODEX_VERSION" && test -n "$GH_VERSION" && test -n "$CLAUDE_VERSION" && test -n "$OPENCODE_VERSION" \
    && test -n "$ANTIGRAVITY_VERSION" && test -n "$ANTIGRAVITY_URL" && test -n "$ANTIGRAVITY_SHA512" \
    && test -n "$PATCHRIGHT_VERSION" && test -n "$CHROME_VERSION" && test -n "$CHROME_URL" && test -n "$CHROME_SHA256"
RUN arch="${TARGETARCH:-amd64}" \
    && curl -fsSL "https://github.com/cli/cli/releases/download/v${GH_VERSION}/gh_${GH_VERSION}_linux_${arch}.tar.gz" -o /tmp/gh.tar.gz \
    && curl -fsSL "https://github.com/cli/cli/releases/download/v${GH_VERSION}/gh_${GH_VERSION}_checksums.txt" -o /tmp/gh-checksums.txt \
    && expected=$(awk -v name="gh_${GH_VERSION}_linux_${arch}.tar.gz" '$2 == name {print $1}' /tmp/gh-checksums.txt) \
    && test -n "$expected" && printf '%s  /tmp/gh.tar.gz\n' "$expected" | sha256sum --check - \
    && tar -xzf /tmp/gh.tar.gz -C /tmp \
    && cp "/tmp/gh_${GH_VERSION}_linux_${arch}/bin/gh" /usr/local/bin/gh \
    && rm -rf /tmp/gh*
# Claude's pinned postinstall places the native executable; pnpm otherwise skips it.
RUN pnpm add --global --allow-build @anthropic-ai/claude-code "@openai/codex@${CODEX_VERSION}" "@anthropic-ai/claude-code@${CLAUDE_VERSION}" \
    && test "$(claude --version)" = "${CLAUDE_VERSION} (Claude Code)" \
    && test "$(codex --version)" = "codex-cli ${CODEX_VERSION}"
RUN pnpm add --global --allow-build @opencode/cli "@opencode/cli@${OPENCODE_VERSION}" \
    && test "$(opencode --version)" = "opencode v$OPENCODE_VERSION"
# Antigravity ships no npm package: its resolved linux-x64 archive is checked against the
# SHA-512 its updater manifest published. Cairn pins the release, so the CLI never updates itself.
ENV AGY_CLI_DISABLE_AUTO_UPDATE=true
RUN test "${TARGETARCH:-amd64}" = amd64 \
    && curl -fsSL "$ANTIGRAVITY_URL" -o /tmp/antigravity.tar.gz \
    && printf '%s  /tmp/antigravity.tar.gz\n' "$ANTIGRAVITY_SHA512" | sha512sum --check - \
    && mkdir /tmp/antigravity /tmp/antigravity-home \
    && tar -xzf /tmp/antigravity.tar.gz -C /tmp/antigravity antigravity \
    && install -m 0755 /tmp/antigravity/antigravity /usr/local/bin/agy \
    && test "$(HOME=/tmp/antigravity-home agy --version)" = "$ANTIGRAVITY_VERSION" \
    && rm -rf /tmp/antigravity*
COPY deploy/browser /opt/cairn-browser
# Google Chrome is extracted beside its driver, not installed: no launcher, updater or
# APT source. Native nodes receive the same directory in their browser bundle.
RUN npm install --prefix /opt/cairn-browser --no-save --omit=dev "patchright@${PATCHRIGHT_VERSION}" \
    && test "$(node -p "require('/opt/cairn-browser/node_modules/patchright/package.json').version")" = "$PATCHRIGHT_VERSION" \
    && curl -fsSL "$CHROME_URL" -o /tmp/chrome.deb \
    && printf '%s  /tmp/chrome.deb\n' "$CHROME_SHA256" | sha256sum --check - \
    && dpkg-deb --extract /tmp/chrome.deb /tmp/chrome \
    && mv /tmp/chrome/opt/google/chrome /opt/cairn-browser/chrome \
    && chmod u-s /opt/cairn-browser/chrome/chrome-sandbox \
    && chmod -R a+rX /opt/cairn-browser \
    && test "$(/opt/cairn-browser/chrome/chrome --version | xargs)" = "Google Chrome $CHROME_VERSION" \
    && command -v Xvfb \
    && rm -rf /root/.npm /tmp/chrome /tmp/chrome.deb
ENV CAIRN_BROWSER_DIR=/opt/cairn-browser
COPY deploy/codex-state/prepare.mjs /opt/cairn-codex-state-builder.mjs
RUN --network=none node /opt/cairn-codex-state-builder.mjs /opt/cairn-codex-state
COPY deploy/toolkit /opt/cairn-toolkit
RUN chmod +x /opt/cairn-toolkit/android.mjs && ln -s /opt/cairn-toolkit/android.mjs /usr/local/bin/cairn-android
RUN --mount=type=secret,id=github_token,env=GITHUB_TOKEN /usr/local/bin/node /opt/cairn-toolkit/manage.mjs install
# Keep the Codex npm launcher on the manager runtime even in older Node projects.
RUN ln -s /usr/local/bin/node /pnpm/bin/node
COPY deploy/toolkit/profile.sh /etc/profile.d/cairn-toolkit.sh
ENV CAIRN_TOOLKIT_DIR=/opt/cairn-toolkit
ENV PATH=/usr/local/bin:/home/node/.local/share/mise/shims:/usr/local/share/mise/shims:$PATH
RUN install -d -o node -g node /data /workspaces /home/node/.agents /home/node/.agents/skills /home/node/.codex \
    && chown node:node /home/node /app
ENV APP_CODEX_VERSION=$CODEX_VERSION APP_GH_VERSION=$GH_VERSION APP_CLAUDE_VERSION=$CLAUDE_VERSION APP_OPENCODE_VERSION=$OPENCODE_VERSION \
    APP_ANTIGRAVITY_VERSION=$ANTIGRAVITY_VERSION APP_PATCHRIGHT_VERSION=$PATCHRIGHT_VERSION APP_CHROME_VERSION=$CHROME_VERSION
VOLUME ["/data", "/home/node", "/workspaces"]
EXPOSE 4310
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --start-interval=1s CMD /usr/local/bin/node -e "fetch('http://127.0.0.1:4310/health').then(r=>process.exit(r.ok?0:1)).catch(()=>process.exit(1))"
CMD ["/usr/local/bin/cairn", "serve"]

FROM runtime-base AS runtime
COPY --from=backend /usr/local/bin/cairn /usr/local/bin/cairn
COPY --from=build --chown=node:node /app/dist ./dist
COPY --from=build --chown=node:node /app/package.json ./package.json
USER node

# Windows builds of the same pinned tools. Nothing here runs in this image.
FROM base AS windows-tools
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates bzip2 unzip zip \
    && rm -rf /var/lib/apt/lists/*
ARG GH_VERSION
ARG CODEX_VERSION
ARG CLAUDE_VERSION
ARG OPENCODE_VERSION
COPY deploy/nodes/bundle-windows-tools.mjs /opt/cairn-node/bundle-windows-tools.mjs
RUN APP_GH_VERSION=$GH_VERSION APP_CODEX_VERSION=$CODEX_VERSION APP_CLAUDE_VERSION=$CLAUDE_VERSION APP_OPENCODE_VERSION=$OPENCODE_VERSION \
    node /opt/cairn-node/bundle-windows-tools.mjs /opt/cairn-windows/tools.zip

# Guest kernel is built from a pinned upstream LTS source, not demo VM assets.
FROM debian:bookworm-slim AS guest-kernel
RUN apt-get update && apt-get install -y --no-install-recommends build-essential bc bison flex libssl-dev libelf-dev curl ca-certificates xz-utils && rm -rf /var/lib/apt/lists/*
WORKDIR /kernel
RUN curl -fsSL https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-6.12.109.tar.xz -o linux.tar.xz \
    && echo '5484e552a334e15019f4aeba89e5b58f04651cf2f4e24e04de9f152f1c38e3fa  linux.tar.xz' | sha256sum -c - \
    && tar -xf linux.tar.xz --strip-components=1 && rm linux.tar.xz
COPY deploy/microvm/kernel.config /tmp/cairn.config
# Guests use virtio and a serial console; omit unused physical-device families.
RUN make x86_64_defconfig && scripts/kconfig/merge_config.sh -m .config /tmp/cairn.config \
    && scripts/config --disable USB --disable DRM --disable FB --disable SOUND --disable MEDIA_SUPPORT \
        --disable WLAN --disable WIRELESS --disable BT --disable HID --disable INPUT --disable FUSE_FS \
        --disable SCSI --disable ATA --disable BLK_DEV_MD --disable MMC --disable FIREWIRE \
        --disable MODULES --disable DEBUG_INFO --disable DEBUG_INFO_DWARF_TOOLCHAIN_DEFAULT \
    && make olddefconfig \
    && for option in KVM KVM_INTEL KVM_AMD VMGENID NETFILTER_XT_MATCH_HASHLIMIT PROC_CHILDREN SQUASHFS SQUASHFS_XZ; do grep -qx "CONFIG_${option}=y" .config || exit 1; done \
    && make -j8 vmlinux && strip --strip-debug vmlinux \
    && mv vmlinux /tmp/cairn-vmlinux && make clean && mv /tmp/cairn-vmlinux vmlinux

FROM runtime-base AS guest
USER root
COPY --chmod=755 deploy/microvm/install-docker /opt/cairn-vm/install-docker
RUN /opt/cairn-vm/install-docker
COPY --chmod=755 deploy/microvm/init /sbin/cairn-init
COPY --chmod=755 deploy/microvm/docker /usr/local/bin/docker
# Copy the guest binary last so Docker installation stays cached across code changes
# and web-only changes do not invalidate guest-disk.
COPY --from=backend /usr/local/bin/cairn /usr/local/bin/cairn

FROM debian:bookworm-slim AS guest-disk
RUN apt-get update && apt-get install -y --no-install-recommends e2fsprogs zstd && rm -rf /var/lib/apt/lists/*
RUN --mount=from=guest,target=/rootfs,ro truncate -s 8G /root.ext4 && mkfs.ext4 -q -F -d /rootfs /root.ext4 \
    && zstd -T2 -3 /root.ext4 -o /root.ext4.zst && rm /root.ext4

# Independent of retained conversation images. The node attaches this immutable
# maintenance binary and init to both old and new guests without rewriting them.
FROM debian:bookworm-slim AS guest-control
RUN apt-get update && apt-get install -y --no-install-recommends squashfs-tools busybox-static && rm -rf /var/lib/apt/lists/*
RUN mkdir /control && cp /bin/busybox /control/busybox
COPY --chmod=644 deploy/microvm/trim.py deploy/microvm/docker-service.py /control/
COPY --chmod=755 deploy/microvm/docker-client deploy/microvm/docker-dispatch /control/
COPY --chmod=644 deploy/microvm/docker-config.json /control/docker-config/config.json
COPY --chmod=755 deploy/microvm/docker-activate /control/docker-plugins/docker-cairngueststart
COPY --chmod=755 deploy/microvm/init /control/cairn-init
RUN mksquashfs /control /control.squashfs -comp xz -processors 2 -noappend -all-root -no-progress

FROM runtime-base AS final
USER root
RUN apt-get update && apt-get install -y --no-install-recommends iptables e2fsprogs fakeroot util-linux \
    && rm -rf /var/lib/apt/lists/* \
    && curl -fsSL https://github.com/firecracker-microvm/firecracker/releases/download/v1.17.0/firecracker-v1.17.0-x86_64.tgz -o /tmp/firecracker.tgz \
    && echo '06094a1108ae9e82aa4c23a775aa92758f53f1175d422270d9d6162cb9ade558  /tmp/firecracker.tgz' | sha256sum -c - \
    && tar -xzf /tmp/firecracker.tgz -C /tmp \
    && cp /tmp/release-v1.17.0-x86_64/jailer-v1.17.0-x86_64 /usr/local/bin/jailer \
    && rm -rf /tmp/firecracker.tgz /tmp/release-v1.17.0-x86_64
COPY --from=firecracker /usr/local/bin/firecracker /usr/local/bin/firecracker
COPY --from=guest-kernel /kernel/vmlinux /opt/cairn-vm/vmlinux
COPY --from=guest-kernel /kernel/.config /opt/cairn-vm/kernel.config
COPY --from=guest-kernel /kernel/COPYING /opt/cairn-vm/KERNEL-COPYING
COPY --from=guest-kernel /kernel/LICENSES /opt/cairn-vm/kernel-licenses
COPY --from=guest-control /control.squashfs /opt/cairn-vm/control.squashfs
# Bundle native CLI tools and browser before application layers so code and web
# edits reuse the cached archives.
COPY --chmod=755 deploy/nodes/bundle-native-tools.mjs deploy/nodes/bundle-native-browser.mjs /opt/cairn-node/
RUN node /opt/cairn-node/bundle-native-tools.mjs && rm -rf /opt/cairn-native-tools \
    && node /opt/cairn-node/bundle-native-browser.mjs && rm -rf /opt/cairn-native-browser
COPY --from=windows-tools /opt/cairn-windows/tools.zip /opt/cairn-windows/tools.zip
COPY --from=guest-disk /root.ext4.zst /opt/cairn-vm/root.ext4.zst
COPY --chmod=755 deploy/microvm/init deploy/microvm/docker deploy/microvm/install-docker /opt/cairn-vm/
COPY --chmod=755 deploy/nodes /opt/cairn-node
COPY --from=backend /usr/local/bin/cairn /usr/local/bin/cairn
COPY --from=backend /usr/local/lib/cairn-windows/cairn.exe /opt/cairn-windows/cairn.exe
COPY --from=build --chown=node:node /app/dist ./dist
COPY --from=build --chown=node:node /app/package.json ./package.json
# Build identity belongs to the shipped image; metadata-only commits must not
# invalidate the guest filesystem's package installation and compression layers.
ARG VCS_REF=development
ENV APP_COMMIT=$VCS_REF APP_RUNTIME_ID=$VCS_REF
USER node

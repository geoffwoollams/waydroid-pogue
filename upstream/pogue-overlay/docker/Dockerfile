# What building and testing needs. Ubuntu 22.04, so that what is built runs on anything newer.
FROM ubuntu:22.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    build-essential ca-certificates cmake curl dbus fontconfig glslang-tools ninja-build openbox pkg-config python3 sway xauth xvfb \
    libdrm-dev libegl1-mesa-dev libgbm-dev libgl1-mesa-dev libgl1-mesa-dri libudev-dev libvulkan-dev \
    libwayland-dev wayland-protocols libdecor-0-dev libxkbcommon-dev \
    libx11-dev libxcursor-dev libxext-dev libxfixes-dev libxi-dev libxrandr-dev libxss-dev libxtst-dev libxtst6 \
    mesa-vulkan-drivers vulkan-validationlayers \
 && rm -rf /var/lib/apt/lists/*

# SDL3, static, for the demo. A host uses its own.
ARG SDL=3.4.8
RUN curl -fsSL "https://github.com/libsdl-org/SDL/releases/download/release-$SDL/SDL3-$SDL.tar.gz" | tar xz -C /tmp \
 && cmake -G Ninja -S "/tmp/SDL3-$SDL" -B /tmp/sdl -DCMAKE_BUILD_TYPE=Release -DSDL_SHARED=OFF -DSDL_STATIC=ON \
      -DSDL_TESTS=OFF -DSDL_EXAMPLES=OFF -DCMAKE_INSTALL_PREFIX=/usr/local \
 && nice cmake --build /tmp/sdl && cmake --install /tmp/sdl && rm -rf /tmp/sdl "/tmp/SDL3-$SDL"

ARG RUST=1.97.1
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain $RUST && chmod -R a+rX /opt
